
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetMessageW, KillTimer, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow,
    SetTimer, TrackPopupMenu, TranslateMessage, CW_USEDEFAULT, HICON, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_ENDSESSION, WM_QUERYENDSESSION, WM_RBUTTONUP, WM_TIMER,
    WM_USER, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, NIF_ICON, NIF_MESSAGE, NIF_TIP,
};
use windows::Win32::Graphics::GdiPlus::{
    GdipCreateBitmapFromFile, GdipCreateHICONFromBitmap, GdipDisposeImage,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

const WM_TRAYICON: u32 = WM_USER + 1;
/// Shell_NotifyIcon(NIM_ADD) 失败后的重试定时器（自启动时常早于任务栏就绪）
const TRAY_RETRY_TIMER: usize = 2;
const TRAY_RETRY_MS: u32 = 2000;
static TRAY_ADD_FAIL_LOGGED: AtomicBool = AtomicBool::new(false);

/// 当前托盘图标句柄。窗口过程是自由函数拿不到 TrayManager，
/// explorer 重建任务栏后要拿原图标重新注册，只能存进程级静态。
/// HICON 是进程内句柄，随进程存活，不需要在这里释放
static TRAY_ICON: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());

/// TaskbarCreated 是运行时注册消息（explorer 重启后向所有顶层窗口广播），
/// ID 全系统唯一且每次开机可能不同，不能硬编码
fn taskbar_created_message() -> u32 {
    static ID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *ID.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) })
}

const IDM_RESTART: u32 = 1001;
const IDM_CONFIG: u32 = 1002;
const IDM_ABOUT: u32 = 1003;
const IDM_EXIT: u32 = 1004;
const IDM_TOGGLE_AUTO: u32 = 1007;
const IDM_SETTINGS: u32 = 1008;
const IDM_TOGGLE_AUTOSTART: u32 = 1009;

pub struct TrayManager {
    hwnd: HWND,
}

impl TrayManager {
    pub fn new(icon: HICON) -> Self {
        unsafe {
            let h_instance = GetModuleHandleW(None).unwrap();
            let class_name = w!("IMETrayWindowClass");

            let wnd_class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: h_instance.into(),
                lpszClassName: class_name,
                ..Default::default()
            };

            RegisterClassW(&wnd_class);

            let hwnd = CreateWindowExW(
                Default::default(),
                class_name,
                w!("IME Indicator Tray"),
                WS_OVERLAPPEDWINDOW,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                None,
                None,
                h_instance,
                None,
            ).unwrap();

            // 先把消息 ID 注册掉，保证 explorer 广播时 window_proc 认得出
            let _ = taskbar_created_message();

            let tray = TrayManager { hwnd };
            TRAY_ICON.store(icon.0, Ordering::Relaxed);
            add_tray_icon(hwnd, icon);

            tray
        }
    }

    pub fn load_icon_from_file(path: &Path) -> Option<HICON> {
        unsafe {
            let path_str = path.to_str()?.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
            let mut bitmap = std::ptr::null_mut();
            
            if GdipCreateBitmapFromFile(PCWSTR(path_str.as_ptr()), &mut bitmap).0 == 0 {
                let mut hicon = HICON::default();
                if GdipCreateHICONFromBitmap(bitmap, &mut hicon).0 == 0 {
                    let _ = GdipDisposeImage(bitmap as _);
                    return Some(hicon);
                }
                let _ = GdipDisposeImage(bitmap as _);
            }
            None
        }
    }

    pub fn run_message_loop(&self) {
        unsafe {
            let mut msg = MSG::default();
            loop {
                let r = GetMessageW(&mut msg, None, 0, 0).0;
                if r == 0 {
                    log::info!("[app] 收到 WM_QUIT，消息循环结束");
                    break;
                }
                if r < 0 {
                    log::error!("[app] GetMessageW 失败：{}", windows::Win32::Foundation::GetLastError().0);
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    pub fn destroy(&self) {
        unsafe {
            let _ = KillTimer(self.hwnd, TRAY_RETRY_TIMER);
            let nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: 1,
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            DestroyWindow(self.hwnd).unwrap();
        }
    }
}

/// 注册托盘图标：首次启动和 explorer 重启后的重建都走这里。
/// 自启动发生在 explorer 任务栏就绪之前时 NIM_ADD 会失败，必须定时重试，
/// 否则进程活着但一直没图标（用户会以为程序没启动/崩了）。
unsafe fn add_tray_icon(hwnd: HWND, icon: HICON) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAYICON,
        hIcon: icon,
        ..Default::default()
    };

    // 设置提示文字
    let tip = w!("输入指示器 (IME Indicator)");
    let tip_slice = tip.as_wide();
    let len = tip_slice.len().min(nid.szTip.len() - 1);
    nid.szTip[..len].copy_from_slice(&tip_slice[..len]);

    if !Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
        if !TRAY_ADD_FAIL_LOGGED.swap(true, Ordering::Relaxed) {
            log::warn!("[tray] Shell_NotifyIcon(NIM_ADD) 失败，2s 后重试");
        }
        SetTimer(hwnd, TRAY_RETRY_TIMER, TRAY_RETRY_MS, None);
    } else {
        if TRAY_ADD_FAIL_LOGGED.swap(false, Ordering::Relaxed) {
            log::info!("[tray] 托盘图标已恢复");
        }
        let _ = KillTimer(hwnd, TRAY_RETRY_TIMER);
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // explorer 重启/崩溃恢复后任务栏是新建的，旧图标全部失效；
    // 不回这条广播重新 NIM_ADD，图标就一直空着
    if msg == taskbar_created_message() {
        let icon = HICON(TRAY_ICON.load(Ordering::Relaxed));
        if !icon.0.is_null() {
            log::debug!("[tray] 收到 TaskbarCreated，重新注册托盘图标");
            add_tray_icon(hwnd, icon);
        }
        return LRESULT(0);
    }

    match msg {
        WM_TRAYICON => {
            match lparam.0 as u32 {
                WM_RBUTTONUP => {
                    show_context_menu(hwnd);
                    LRESULT(0)
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
        WM_COMMAND => {
            let id = wparam.0 as u32;
            match id {
                IDM_EXIT => {
                    PostQuitMessage(0);
                }
                IDM_RESTART => {
                    restart_app();
                    PostQuitMessage(0);
                }
                IDM_CONFIG => {
                    open_config();
                }
                IDM_TOGGLE_AUTO => {
                    crate::ime_switcher::toggle_auto();
                }
                IDM_SETTINGS => {
                    crate::settings::open();
                }
                IDM_TOGGLE_AUTOSTART => {
                    toggle_autostart();
                }
                IDM_ABOUT => {
                    show_about();
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TRAY_RETRY_TIMER => {
            let icon = HICON(TRAY_ICON.load(Ordering::Relaxed));
            if !icon.0.is_null() {
                add_tray_icon(hwnd, icon);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // 托盘隐藏窗口不应被外部 WM_CLOSE 意外销毁（销毁会 PostQuitMessage 退出进程）
            log::warn!("[app] 托盘窗口收到 WM_CLOSE，已忽略");
            LRESULT(0)
        }
        WM_QUERYENDSESSION => {
            log::info!("[app] 收到 WM_QUERYENDSESSION（系统注销/关机）");
            LRESULT(1)
        }
        WM_ENDSESSION => {
            log::info!("[app] 收到 WM_ENDSESSION（会话结束）");
            LRESULT(0)
        }
        WM_DESTROY => {
            log::info!("[app] 托盘窗口 WM_DESTROY，进程即将退出");
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn show_context_menu(hwnd: HWND) {
    let menu = CreatePopupMenu().unwrap();
    let auto_label = if crate::ime_switcher::auto_enabled() {
        w!("自动切换：已开启")
    } else {
        w!("自动切换：已关闭")
    };
    let autostart_label = if crate::autostart::is_enabled() {
        w!("开机自启：已开启")
    } else {
        w!("开机自启：已关闭")
    };
    let _ = windows::Win32::UI::WindowsAndMessaging::AppendMenuW(
        menu,
        windows::Win32::UI::WindowsAndMessaging::MF_STRING,
        IDM_SETTINGS as usize,
        w!("设置…"),
    );
    let _ = windows::Win32::UI::WindowsAndMessaging::AppendMenuW(
        menu,
        windows::Win32::UI::WindowsAndMessaging::MF_SEPARATOR,
        0,
        None,
    );
    let _ = windows::Win32::UI::WindowsAndMessaging::AppendMenuW(
        menu,
        windows::Win32::UI::WindowsAndMessaging::MF_STRING,
        IDM_TOGGLE_AUTO as usize,
        auto_label,
    );
    let _ = windows::Win32::UI::WindowsAndMessaging::AppendMenuW(
        menu,
        windows::Win32::UI::WindowsAndMessaging::MF_STRING,
        IDM_TOGGLE_AUTOSTART as usize,
        autostart_label,
    );
    let _ = windows::Win32::UI::WindowsAndMessaging::AppendMenuW(
        menu,
        windows::Win32::UI::WindowsAndMessaging::MF_SEPARATOR,
        0,
        None,
    );
    let _ = windows::Win32::UI::WindowsAndMessaging::AppendMenuW(
        menu,
        windows::Win32::UI::WindowsAndMessaging::MF_STRING,
        IDM_CONFIG as usize,
        w!("编辑配置 (Config)"),
    );
    let _ = windows::Win32::UI::WindowsAndMessaging::AppendMenuW(
        menu,
        windows::Win32::UI::WindowsAndMessaging::MF_STRING,
        IDM_RESTART as usize,
        w!("重启程序 (Restart)"),
    );
    let _ = windows::Win32::UI::WindowsAndMessaging::AppendMenuW(
        menu,
        windows::Win32::UI::WindowsAndMessaging::MF_STRING,
        IDM_ABOUT as usize,
        w!("关于 (About)"),
    );
    let _ = windows::Win32::UI::WindowsAndMessaging::AppendMenuW(
        menu,
        windows::Win32::UI::WindowsAndMessaging::MF_SEPARATOR,
        0,
        None,
    );
    let _ = windows::Win32::UI::WindowsAndMessaging::AppendMenuW(
        menu,
        windows::Win32::UI::WindowsAndMessaging::MF_STRING,
        IDM_EXIT as usize,
        w!("退出 (Exit)"),
    );

    let mut pos = windows::Win32::Foundation::POINT::default();
    GetCursorPos(&mut pos).unwrap();

    // 必须设置前台窗口，否则菜单点击外部不会消失
    let _ = SetForegroundWindow(hwnd);
    
    TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN,
        pos.x,
        pos.y,
        0,
        hwnd,
        None,
    ).unwrap();
    
    let _ = windows::Win32::UI::WindowsAndMessaging::DestroyMenu(menu);
}

/// 托盘里直接切自启动：只写 HKCU Run（D8），失败弹提示不静默
fn toggle_autostart() {
    let turn_on = !crate::autostart::is_enabled();
    if let Err(e) = crate::autostart::set_enabled(turn_on) {
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_OK};
            let text: Vec<u16> = format!("{}", e).encode_utf16().chain(std::iter::once(0)).collect();
            MessageBoxW(None, PCWSTR(text.as_ptr()), w!("开机自启设置失败"), MB_OK | MB_ICONWARNING);
        }
    }
}

fn open_config() {
    unsafe {
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOW;
        
        let path = crate::config::get_config_path();
        let path_w = path.to_str().unwrap().encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(path_w.as_ptr()),
            None,
            None,
            SW_SHOW,
        );
    }
}

fn show_about() {
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};
        // 版本行从 Cargo 版本号编译期取，避免 about.txt 里的版本过期
        let about_content = format!(
            "{}版本：v{}",
            include_str!("../assets/about.txt"),
            env!("CARGO_PKG_VERSION")
        );
        let about_w: Vec<u16> = about_content.encode_utf16().chain(std::iter::once(0)).collect();
        let title = w!("关于 输入指示器");
        MessageBoxW(None, PCWSTR(about_w.as_ptr()), title, MB_ICONINFORMATION | MB_OK);
    }
}

fn restart_app() {
    unsafe {
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOW;
        use windows::Win32::System::LibraryLoader::GetModuleFileNameW;

        let mut path = [0u16; 512];
        let len = GetModuleFileNameW(None, &mut path);
        if len > 0 {
            // 带 "restart" 参数：新实例的单实例检测会等本进程退出后再继续
            //（本函数返回后才 PostQuitMessage）
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(path.as_ptr()),
                w!("restart"),
                None,
                SW_SHOW,
            );
        }
    }
}
