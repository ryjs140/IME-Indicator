#![windows_subsystem = "windows"]

mod autostart;
mod caret_detector;
mod config;
mod config_store;
mod config_watch;
mod cursor_detector;
mod diag;
mod dpi;
mod ime_comp;
mod ime_detector;
mod ime_switcher;
mod keyboard;
mod logger;
mod overlay;
mod settings;
mod state;
mod tray;
mod ui;
mod wps_caret;

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use log::debug;
use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, POINT};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, LoadIconW, IDI_APPLICATION};

use caret_detector::{CaretDetector, CaretPos, DetectionSource};
use cursor_detector::CursorDetector;
use ime_detector::ime_state;
use overlay::{IndicatorOverlay, Style};
use state::{IndicatorState, InputState};
use tray::TrayManager;

/// 从配置快照构造某一路指示器的样式
fn style_of(cfg: &config::Config, caret: bool) -> Style {
    if caret {
        Style {
            size: cfg.caret_size,
            color_cn: cfg.caret_color_cn,
            color_en: cfg.caret_color_en,
            color_caps: cfg.caret_color_caps,
            offset_x: cfg.caret_offset_x,
            offset_y: cfg.caret_offset_y,
        }
    } else {
        Style {
            size: cfg.mouse_size,
            color_cn: cfg.mouse_color_cn,
            color_en: cfg.mouse_color_en,
            color_caps: cfg.mouse_color_caps,
            offset_x: cfg.mouse_offset_x,
            offset_y: cfg.mouse_offset_y,
        }
    }
}

fn main() {
    // 看门狗模式：不初始化配置/托盘，只等目标进程退出并记录退出码
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--watchdog") {
        if let Some(pid) = args.get(i + 1).and_then(|s| s.parse().ok()) {
            diag::run_watchdog(pid);
            return;
        }
    }

    // 配置先于日志：日志级别、日志路径都要从配置来
    config_store::init();

    // 日志先于一切初始化：单实例检测的退出原因也要进文件。
    // 同步写（Mutex<File>），不用非阻塞 writer——日志按变化节流，量太小不值一套后台线程
    logger::init();

    // 无控制台的 windows 子系统程序：panic 默认只写 stderr（看不见），转进日志文件
    std::panic::set_hook(Box::new(|info| {
        log::error!("[panic] {info}");
    }));

    // 原生崩溃（访问违例等）写 crash.log + minidump：WER 被关时事件查看器不会留记录
    diag::install();
    diag::lifecycle(&format!(
        "START v{} pid={} exe={:?}",
        env!("CARGO_PKG_VERSION"),
        std::process::id(),
        std::env::current_exe().ok()
    ));
    log::info!(
        "[app] 启动 v{} pid={} exe={:?}",
        env!("CARGO_PKG_VERSION"),
        std::process::id(),
        std::env::current_exe().ok()
    );

    // 配置监听：外部改 config.toml 自动重载；GUI 改动防抖落盘
    config_watch::spawn();

    // 单实例：双开会有两个托盘图标/指示球；ime_comp 的命名共享段与注入缓存
    // 都是进程内的，双开会让目标进程驻留两个 worker 互踩同一段。
    // 重启路（托盘菜单）带 "restart" 参数：旧实例 spawn 完新进程才 quit，
    // 新实例在这里等旧实例退出（互斥锁名消失）再继续，上限 5s 防卡死。
    // 命名互斥锁故意不关，随进程退出由内核释放
    let waiting_restart = std::env::args().nth(1).is_some_and(|a| a == "restart");
    let restart_deadline = Instant::now() + Duration::from_secs(5);
    unsafe {
        let mutex = loop {
            let mutex = CreateMutexW(None, false, w!("Local\\ime_indicator_instance"))
                .unwrap_or_else(|e| panic!("单实例锁创建失败：{e}"));
            if GetLastError() != ERROR_ALREADY_EXISTS {
                break mutex;
            }
            if !waiting_restart || Instant::now() >= restart_deadline {
                log::error!("IME 指示器已在运行（看托盘），本实例退出");
                std::process::exit(0);
            }
            let _ = CloseHandle(mutex);
            std::thread::sleep(Duration::from_millis(50));
        };
        // HANDLE 无 Drop（不会误关），随作用域丢弃即可，锁归内核管理
        let _ = mutex;
    }

    // 单实例锁拿到后再起看门狗：重复启动的副本会立刻 exit(0)，不必监控
    diag::spawn_watchdog();

    // 初始化 GDI+ (IndicatorOverlay 内部会处理，但这里为了可能需要的图标加载，我们显示初始化)
    // 实际上 IndicatorOverlay::new 内部会调用 GdiplusStartup

    // 配置高 DPI 感知
    set_dpi_awareness();

    // 自动切换的初始开关来自配置（运行时由托盘菜单切换）
    ime_switcher::init(config::autoswitch_enable());

    // 设置运行状态
    let running = Arc::new(AtomicBool::new(true));
    let shared = Arc::new(SharedState {
        running: running.clone(),
        // InputState::to_u8：0 未知 / 1 中文 / 2 英文 / 3 Caps
        ime: AtomicU8::new(0),
        input: AtomicU8::new(0),
        mouse_active: AtomicBool::new(false),
        mouse_indicator: AtomicU8::new(0),
    });

    // 鼠标跟随线程：轻量循环（GetCursorPos + 重绘），与阻塞型检测隔离。
    // 常驻：鼠标模式可以运行时打开（M2 要求），不能因为启动时 enable=false 就不建线程
    {
        let s = shared.clone();
        thread::spawn(move || run_mouse_follower(s));
    }

    // 检测线程：caret 检测、状态判断、IME 读写（内含可能阻塞的跨进程 COM）
    let s_clone = shared.clone();
    thread::spawn(move || {
        run_detector_loop(s_clone);
    });

    // 心跳：进程若被静默结束/崩溃，日志会停在最后一条心跳，能确定死亡时间窗口
    {
        let started = Instant::now();
        thread::spawn(move || loop {
            thread::sleep(Duration::from_secs(60));
            let up = started.elapsed().as_secs();
            diag::lifecycle(&format!("ALIVE pid={} uptime={}s", std::process::id(), up));
            log::debug!("[alive] pid={} uptime={}s", std::process::id(), up);
        });
    }

    // 主线程：根据配置决定是否创建系统托盘
    unsafe {
        // 先手动初始化一下 GDI+，因为托盘图标加载可能需要它
        let mut token = 0;
        let input = windows::Win32::Graphics::GdiPlus::GdiplusStartupInput {
            GdiplusVersion: 1,
            ..Default::default()
        };
        let _ = windows::Win32::Graphics::GdiPlus::GdiplusStartup(&mut token, &input, std::ptr::null_mut());

        if config::tray_enable() {
            // 尝试加载图标
            let h_instance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap();
            // 这里的 1 对应 resource.rc 中的 ID
            let mut icon = LoadIconW(h_instance, windows::core::PCWSTR(1 as _)).unwrap_or_else(|_| {
                LoadIconW(None, IDI_APPLICATION).unwrap()
            });
            
            // 1. 尝试从可执行文件同目录加载外部 icon.png (允许用户自定义)
            let mut loaded = false;
            if let Ok(exe_path) = std::env::current_exe() {
                if let Some(dir) = exe_path.parent() {
                    let external_icon = dir.join("icon.png");
                    if let Some(h) = TrayManager::load_icon_from_file(&external_icon) {
                        icon = h;
                        loaded = true;
                    }
                }
            }

            // 2. 如果没找到外部图标，使用内嵌在 EXE 资源中的 ICO (ID 为 1)
            if !loaded {
                // 我们在 main 顶部已经尝试加载了基于资源的 icon，此处保持逻辑一致。
                // 实际上由于 main 已经做好了，这里直接传进去即可。
            }

            let tray = TrayManager::new(icon);
            
            // 这将阻塞直到用户退出（主窗口收到 WM_QUIT）
            tray.run_message_loop();
            log::info!("[app] 消息循环退出，进入正常退出流程");
            diag::lifecycle("EXIT message-loop");
            
            // 退出后清理
            running.store(false, Ordering::SeqCst);
            // 内存里可能还有未落盘的配置改动（防抖窗口内退出），强制写一次
            config_store::flush();
            tray.destroy();
        } else {
            // 不创建托盘，主线程进入等待循环
            // 用户只能通过任务管理器结束进程
            while running.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        
        windows::Win32::Graphics::GdiPlus::GdiplusShutdown(token);
    }
}

/// 跟随线程与检测线程之间共享的状态
struct SharedState {
    running: Arc<AtomicBool>,
    /// 原始 IME 读值（InputState::to_u8，不含 Caps），供追帧时复用，避免重复跨进程查询
    ime: AtomicU8,
    /// 当前输入状态（InputState::to_u8），供日志与鼠标线程取色
    input: AtomicU8,
    /// 鼠标指示器是否应显示
    mouse_active: AtomicBool,
    /// 鼠标指示器要画的颜色态（IndicatorState::to_u8，0 = 隐藏）
    mouse_indicator: AtomicU8,
}

fn run_mouse_follower(shared: Arc<SharedState>) {
    // 鼠标 overlay 归跟随线程所有：跟随是轻活（GetCursorPos + 重绘，微秒级），
    // 不与检测线程（跨进程 COM，可能被目标程序拖住几百毫秒）绑在一个线程里，
    // 否则点击等焦点切换瞬间 COM 阻塞会把跟随一起冻住
    let style = style_of(&config::get(), false);
    let overlay = IndicatorOverlay::new("Mouse", style);
    let mut shown = false;
    let mut last_version = 0u64;
    while shared.running.load(Ordering::SeqCst) {
        // 配置换代：样式热更新（不重建窗口）
        let version = config_store::version();
        if version != last_version {
            last_version = version;
            overlay.set_style(style_of(&config::get(), false));
        }

        let active = shared.mouse_active.load(Ordering::SeqCst);
        if active != shown {
            shown = active;
            if active {
                overlay.show();
            } else {
                overlay.hide();
            }
        }
        if active {
            let ind = IndicatorState::from_u8(shared.mouse_indicator.load(Ordering::SeqCst));
            let mut pt = POINT::default();
            unsafe {
                if GetCursorPos(&mut pt).is_ok() {
                    if let Some(ind) = ind {
                        overlay.update(ind, pt.x, pt.y, 0);
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(
            config::mouse_track_poll_interval_ms(),
        ));
    }
}

fn run_detector_loop(shared: Arc<SharedState>) {
    // 初始化检测器
    let mut caret_detector = CaretDetector::new();
    let cursor_detector = {
        let cfg = config::get();
        CursorDetector::new(&cfg.mouse_target_cursors)
    };

    // caret 悬浮窗归检测线程所有（配置里 enable=false 时也建，便于运行时打开）
    let caret_style = style_of(&config::get(), true);
    let caret_overlay = IndicatorOverlay::new("Caret", caret_style);

    let mut last_state_check_time = Instant::now();
    let mut last_caret_track_time = Instant::now();
    let mut caret_active = false;
    let mut last_auto_hwnd: Option<usize> = None;
    // A 段刚检测完的光标位置，B 段直接复用，避免同一拍重跑检测管线
    let mut fresh_caret_pos: Option<CaretPos> = None;
    // 调试日志：有变化才打，不刷屏——切程序必打一条
    let mut last_log = (
        DetectionSource::None,
        None::<(i32, i32)>,
        false,
        false,
        InputState::Unknown,
        String::new(),
    );

    // 主线程负责消息循环，子线程负责检测
    while shared.running.load(Ordering::SeqCst) {
        let now = Instant::now();
        // 每拍取一次权威快照：所有判断用同一份配置，避免半新半旧
        let cfg = config::get();
        caret_overlay.set_style(style_of(&cfg, true));

        // A. 状态检测
        if now.duration_since(last_state_check_time) >= Duration::from_millis(cfg.poll_state_interval_ms) {
            // 三态合成：Caps 优先；读不到 IME 一律 Unknown（绝不当作英文）
            let ime = ime_state();
            shared.ime.store(ime.to_u8(), Ordering::SeqCst);
            let input = state::compose(ime, keyboard::caps_lock_on());
            shared.input.store(input.to_u8(), Ordering::SeqCst);

            let auto = ime_switcher::auto_enabled();
            // app 过滤 + ENG 纯键盘布局（无 IME 可切）都不动作，只静默复位。
            // 不能用 ime_open() 挡：微信等输入法英文态 open=0，会把自己切出的英文态挡死
            let app_ok = auto && ime_switcher::app_allows() && !ime_switcher::foreground_lang_en();
            let caret_pos = if cfg.caret_enable || auto {
                caret_detector.get_caret_pos()
            } else {
                None
            };
            // 只读文档判定（UIA COM）：只约束 UIA 推断类来源——它们会把浏览器
            // 只读网页正文报成有位置。gui_info/msaa_caret 报的是真实系统插入符，
            // 本身就是「可输入」的实据，不受此闸（conhost 的 Text Area 也是
            // 只读 Document，会被误杀）。两处判断共用
            let readonly_doc = caret_pos.is_some()
                && caret_detector.last_source.is_uia_inferred()
                && caret_detector.focus_is_readonly_document();

            // 有效显示上下文：有插入符位置，且焦点不在只读正文里
            let context_ok = caret_pos.is_some() && !readonly_doc;
            let in_text = app_ok && context_ok;

            // 自动切换：进入输入框按 enter_chinese 配置切换，离开切英文。
            // 追踪「是否在输入框 + 当前焦点窗口句柄」，只在进入、离开或跨窗口直接切入另一输入框时动作一次：
            // 同窗口内保持不强推，避免顶掉用户在输入框里的手动 Shift 切换；
            // 受限程序（match/exclude 拒绝）里不动作，只静默复位，完全不碰它的输入法
            let cur_hwnd = in_text.then(|| caret_detector.current_focus_hwnd());
            if let Some(target) = ime_switcher::step_autoswitch(
                &mut last_auto_hwnd,
                cur_hwnd,
                app_ok,
                cfg.autoswitch_enter == "cn",
            ) {
                ime_switcher::apply(target);
                shared.input.store(
                    if target {
                        InputState::Chinese
                    } else {
                        InputState::English
                    }
                    .to_u8(),
                    Ordering::SeqCst,
                );
            }

            // Caret 显隐：无有效上下文 / 无插入符 → 一律隐藏（不猜位置）
            let caret_ind = if cfg.caret_enable && context_ok {
                state::visible(input, cfg.caret_show_cn, cfg.caret_show_en, cfg.caret_show_caps)
            } else {
                None
            };
            let should_caret = caret_ind.is_some();
            if should_caret != caret_active {
                caret_active = should_caret;
                if caret_active {
                    caret_overlay.show();
                } else {
                    caret_overlay.hide();
                }
            }
            if let Some(ind) = caret_ind {
                if let Some((x, y, h)) = caret_pos {
                    caret_overlay.update(ind, x, y, h);
                }
            }

            // 决策日志（内容变化才打）：可编辑 vs 实际渲染分开记，避免把「有上下文」误读成「已显示」
            let exe = ime_switcher::foreground_exe().unwrap_or_default();
            let log_key = (
                caret_detector.last_source,
                caret_pos.map(|p| (p.0, p.1)),
                readonly_doc,
                caret_active,
                input,
                exe.clone(),
            );
            if log_key != last_log {
                last_log = log_key;
                debug!(
                    "[caret] 程序={exe} 来源={:?} 位置={:?} 只读={readonly_doc} 可编辑={in_text} 渲染={caret_active} 状态={} app_ok={app_ok}",
                    caret_detector.last_source,
                    caret_pos.map(|p| (p.0, p.1)),
                    input.name(),
                );
            }

            // Mouse 状态判断（显示与否由跟随线程按共享状态自行执行）
            let mouse_ind = if cfg.mouse_enable {
                let target_cursor = cursor_detector.should_show_indicator();
                if target_cursor {
                    state::visible(
                        input,
                        cfg.mouse_show_cn,
                        cfg.mouse_show_en,
                        cfg.mouse_show_caps,
                    )
                } else {
                    None
                }
            } else {
                None
            };
            shared
                .mouse_active
                .store(mouse_ind.is_some(), Ordering::SeqCst);
            shared
                .mouse_indicator
                .store(mouse_ind.map_or(0, |s| s.to_u8()), Ordering::SeqCst);

            last_state_check_time = now;
            fresh_caret_pos = caret_pos;
        }

        // B. 追踪文本光标（独立周期，优先复用 A 段同拍结果）
        if now.duration_since(last_caret_track_time)
            >= Duration::from_millis(cfg.poll_caret_track_interval_ms)
        {
            last_caret_track_time = now;
            if cfg.caret_enable && caret_active {
                let pos = fresh_caret_pos.take().or_else(|| caret_detector.get_caret_pos());
                if let Some((x, y, h)) = pos {
                    // 追帧时只重读 Caps（微秒级），IME 用 A 段结果，避免重复跨进程查询
                    let input = state::compose(
                        InputState::from_u8(shared.ime.load(Ordering::SeqCst)),
                        keyboard::caps_lock_on(),
                    );
                    shared.input.store(input.to_u8(), Ordering::SeqCst);
                    if let Some(ind) = state::visible(
                        input,
                        cfg.caret_show_cn,
                        cfg.caret_show_en,
                        cfg.caret_show_caps,
                    ) {
                        caret_overlay.update(ind, x, y, h);
                    } else {
                        // 状态在两拍之间变成「该隐藏」（如刚按了 Caps 且 show_caps=false）
                        caret_overlay.hide();
                        caret_active = false;
                    }
                }
            }
        }

        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 设置高 DPI 感知（Per-Monitor V2，Win10 1703+）
fn set_dpi_awareness() {
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }
}


