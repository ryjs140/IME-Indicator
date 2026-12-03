//! 设置界面（Rust + Win32 原地 Fluent 化，单窗口、无导航）
//!
//! 设计约束：
//! - 保留原生标题栏与现有应用图标；DWM 圆角 + 深色标题栏，客户区纯色背景（Mica 与 GDI 不兼容，见 theme::apply_chrome）；
//! - 卡片式布局，GroupBox 全部移除；自绘控件在 `ui::widgets`，主题在 `ui::theme`；
//! - 数据唯一来源仍是 `config_store`：打开时读快照填充，点「应用」写回并 flush；
//! - 关闭不保存（dirty 只影响应用按钮可用性）；颜色走 `ui::color_picker`；
//! - 尺寸按 96 DPI 逻辑像素书写，`Theme::sc()` 按真实 DPI 换算。

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, GetStockObject, HBRUSH, HGDIOBJ,
    InvalidateRect, RedrawWindow, SetBkColor, SetBkMode, SetTextColor, UpdateWindow, HDC,
    NULL_BRUSH, PAINTSTRUCT, TRANSPARENT, RDW_ALLCHILDREN, RDW_INVALIDATE, RDW_UPDATENOW,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos,
    GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, IsWindow, LoadIconW,
    MessageBoxW, PostQuitMessage, RegisterClassW, SendMessageW, SetWindowLongPtrW, SetWindowPos,
    SetWindowTextW, ShowWindow, SystemParametersInfoW, TranslateMessage, CB_ADDSTRING, SetTimer,
    KillTimer,
    CB_GETCURSEL, CB_SETCURSEL, GWLP_USERDATA, HMENU, MB_ICONWARNING, MB_OK, MSG, SM_CXSCREEN,
    SM_CYSCREEN, SPI_GETWORKAREA, SW_HIDE, SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_CLOSE, WM_COMMAND, WM_CTLCOLORLISTBOX, WM_CTLCOLORSTATIC, WM_DESTROY,
    WM_DPICHANGED, WM_PAINT, WM_SETFONT, WM_SETICON, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSW, WS_CAPTION, WS_OVERLAPPED,
    WS_SYSMENU, ICON_BIG, ICON_SMALL,
};

use crate::ui::color_picker::{self, WM_COLOR_PICKED};
use crate::ui::theme::{self, Theme};
use crate::ui::widgets::{self, PreviewData};
use crate::config_store;

// 控件 ID（沿用改造前的编号）
const ID_CARET_ENABLE: i32 = 100;
const ID_CARET_CN: i32 = 101;
const ID_CARET_COLOR_CN: i32 = 104;
const ID_CARET_COLOR_EN: i32 = 105;
const ID_CARET_COLOR_CAPS: i32 = 106;
const ID_CARET_SIZE: i32 = 107;
const ID_CARET_OFF_X: i32 = 108;
const ID_CARET_OFF_Y: i32 = 109;

const ID_MOUSE_ENABLE: i32 = 200;
const ID_MOUSE_CN: i32 = 201;
const ID_MOUSE_COLOR_CN: i32 = 204;
const ID_MOUSE_COLOR_EN: i32 = 205;
const ID_MOUSE_COLOR_CAPS: i32 = 206;
const ID_MOUSE_SIZE: i32 = 207;
const ID_MOUSE_OFF_X: i32 = 208;
const ID_MOUSE_OFF_Y: i32 = 209;
const ID_MOUSE_EXPAND: i32 = 210;

const ID_AUTOSWITCH: i32 = 300;
const ID_AUTOSTART: i32 = 301;
const ID_LOG_LEVEL: i32 = 302;
const ID_APPLY: i32 = 303;
const ID_CLOSE: i32 = 304;
const ID_STATUS: i32 = 305;

const LOG_LEVELS: [&str; 6] = ["off", "error", "warn", "info", "debug", "trace"];

// 布局（逻辑像素，96 DPI）
const WIN_W: i32 = 520;
const MARGIN: i32 = 20;
const CARD_W: i32 = WIN_W - MARGIN * 2;
const CARD_PAD: i32 = 16;
const CARD_H: i32 = 260;
const CARD_GAP: i32 = 12;
const MOUSE_COLLAPSED_H: i32 = 52;
const GENERAL_H: i32 = 160;
const ROW_H: i32 = 34;
/// 主题轮询定时器（兜底 WM_SETTINGCHANGE）
const THEME_TIMER_ID: usize = 1;

static OPEN: AtomicBool = AtomicBool::new(false);

struct Ui {
    dirty: bool,
    loading: bool,
    mouse_expanded: bool,
    caret_enable: HWND,
    mouse_enable: HWND,
    caret_show: [HWND; 3],
    mouse_show: [HWND; 3],
    caret_sw: [HWND; 3],
    mouse_sw: [HWND; 3],
    caret_nums: [HWND; 3],
    mouse_nums: [HWND; 3],
    caret_preview: HWND,
    mouse_preview: HWND,
    mouse_expand: HWND,
    autoswitch: HWND,
    autostart: HWND,
    log_combo: HWND,
    apply: HWND,
    close: HWND,
    status: HWND,
    /// (hwnd, 逻辑 x, y, w, h)——展开态坐标，relayout 按 DPI/折叠重设
    pos: Vec<(HWND, i32, i32, i32, i32)>,
    /// (hwnd, 字体种类 0 常规 / 1 标题 / 2 小号)
    fonts: Vec<(HWND, u8)>,
    /// 鼠标卡片详情控件（折叠时隐藏）
    mouse_detail: Vec<HWND>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn set_text(h: HWND, s: &str) {
    let w = wide(s);
    let _ = SetWindowTextW(h, PCWSTR(w.as_ptr()));
}

fn client_height(expanded: bool) -> i32 {
    let mouse_h = if expanded { CARD_H } else { MOUSE_COLLAPSED_H };
    let general_top = 16 + CARD_H + CARD_GAP + mouse_h + CARD_GAP;
    let buttons_y = general_top + GENERAL_H + 16;
    buttons_y + 32 + 16
}

fn outer_size(dpi: i32, client_h: i32) -> (i32, i32) {
    let sc = |v: i32| (v as f32 * dpi as f32 / 96.0).round() as i32;
    let mut r = RECT {
        left: 0,
        top: 0,
        right: sc(WIN_W),
        bottom: sc(client_h),
    };
    unsafe {
        let _ = AdjustWindowRectExForDpi(
            &mut r,
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
            BOOL::from(false),
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
            dpi as u32,
        );
    }
    (r.right - r.left, r.bottom - r.top)
}

pub fn open() {
    if OPEN.swap(true, Ordering::SeqCst) {
        return;
    }
    unsafe {
        let inst = match GetModuleHandleW(None) {
            Ok(i) => i,
            Err(_) => {
                OPEN.store(false, Ordering::SeqCst);
                return;
            }
        };
        let icon = LoadIconW(inst, PCWSTR(1 as _)).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: inst.into(),
            lpszClassName: w!("IMEIndicator_Settings"),
            hIcon: icon,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let mut p = windows::Win32::Foundation::POINT::default();
        let _ = GetCursorPos(&mut p);
        let dpi0 = (crate::dpi::monitor_dpi(p.x, p.y) as i32).max(96);
        let (w0, h0) = outer_size(dpi0, client_height(true));
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        let mut work = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let (ax, ay, aw, ah) = if work.right > work.left {
            (work.left, work.top, work.right - work.left, work.bottom - work.top)
        } else {
            (0, 0, sw, sh)
        };

        let hwnd = match CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
            w!("IMEIndicator_Settings"),
            w!("输入指示器 · 设置"),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
            ax + (aw - w0).max(0) / 2,
            ay + (ah - h0).max(0) / 2,
            w0,
            h0,
            None,
            HMENU::default(),
            inst,
            None,
        ) {
            Ok(h) => h,
            Err(_) => {
                OPEN.store(false, Ordering::SeqCst);
                return;
            }
        };
        let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(icon.0 as isize));
        let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(icon.0 as isize));

        let dpi = (GetDpiForWindow(hwnd) as i32).max(96);
        let theme = Theme::new(dpi);
        let mica = theme::apply_chrome(hwnd, theme.dark);
        crate::ui::set_theme(theme);
        crate::ui::theme_mut().mica = mica;
        widgets::register_classes();

        let mut ui = Box::new(Ui {
            dirty: false,
            loading: true,
            mouse_expanded: true,
            caret_enable: HWND::default(),
            mouse_enable: HWND::default(),
            caret_show: [HWND::default(); 3],
            mouse_show: [HWND::default(); 3],
            caret_sw: [HWND::default(); 3],
            mouse_sw: [HWND::default(); 3],
            caret_nums: [HWND::default(); 3],
            mouse_nums: [HWND::default(); 3],
            caret_preview: HWND::default(),
            mouse_preview: HWND::default(),
            mouse_expand: HWND::default(),
            autoswitch: HWND::default(),
            autostart: HWND::default(),
            log_combo: HWND::default(),
            apply: HWND::default(),
            close: HWND::default(),
            status: HWND::default(),
            pos: Vec::new(),
            fonts: Vec::new(),
            mouse_detail: Vec::new(),
        });
        build_controls(hwnd, &mut ui);
        let ui_ptr = Box::into_raw(ui);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ui_ptr as isize);
        fill_from_config(ui_ptr);
        relayout(hwnd, &mut *ui_ptr);
        resize_window(hwnd, &*ui_ptr);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);
        // WM_SETTINGCHANGE 广播在不同宿主下不保证送达，用 2s 轮询兜底跟随系统深/浅色
        let timer = SetTimer(hwnd, THEME_TIMER_ID, 2000, None);
        log::debug!("[ui] theme timer id={timer}");

        let mut msg = MSG::default();
        while IsWindow(hwnd).as_bool() {
            let r = GetMessageW(&mut msg, None, 0, 0).0;
            if r == 0 {
                // 收到退出消息：交回主消息循环，由托盘窗口决定进程退出
                PostQuitMessage(msg.wParam.0 as i32);
                break;
            }
            if r < 0 {
                // 不能把获取消息失败当成退出：此前这里 PostQuitMessage 会让整个托盘进程消失
                log::error!("[ui] settings GetMessageW 失败，退出设置窗循环");
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    OPEN.store(false, Ordering::SeqCst);
}

unsafe fn track(ui: &mut Ui, h: HWND, x: i32, y: i32, w: i32, hh: i32, font_kind: u8) -> HWND {
    ui.pos.push((h, x, y, w, hh));
    ui.fonts.push((h, font_kind));
    h
}

unsafe fn label(
    ui: &mut Ui,
    parent: HWND,
    t: &Theme,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    small: bool,
) -> HWND {
    let hwnd = widgets::create_label(parent, text, t.sc(x), t.sc(y), t.sc(w), t.sc(h), small);
    track(ui, hwnd, x, y, w, h, if small { 2 } else { 0 })
}

unsafe fn switch(
    ui: &mut Ui,
    parent: HWND,
    t: &Theme,
    id: i32,
    x: i32,
    y: i32,
    checked: bool,
) -> HWND {
    let hwnd = widgets::create_switch(parent, id, t.sc(x), t.sc(y), t.sc(40), t.sc(20), checked);
    track(ui, hwnd, x, y, 40, 20, 0)
}

unsafe fn swatch(ui: &mut Ui, parent: HWND, t: &Theme, id: i32, x: i32, y: i32) -> HWND {
    let hwnd = widgets::create_swatch(parent, id, t.sc(x), t.sc(y), t.sc(24), 0xFF00_0000);
    track(ui, hwnd, x, y, 24, 24, 0)
}

unsafe fn button(
    ui: &mut Ui,
    parent: HWND,
    t: &Theme,
    id: i32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    primary: bool,
    text: &str,
) -> HWND {
    let hwnd = widgets::create_button(parent, id, t.sc(x), t.sc(y), t.sc(w), t.sc(h), primary, text);
    track(ui, hwnd, x, y, w, h, 0)
}

/// 数字组：三列「标签 + 输入框 + px」
unsafe fn number_group(
    ui: &mut Ui,
    hwnd: HWND,
    t: &Theme,
    ids: [i32; 3],
    titles: [&str; 3],
    card_x: i32,
    top: i32,
    size_range: [i32; 2],
) -> [HWND; 3] {
    let mut out = [HWND::default(); 3];
    for i in 0..3 {
        let x = card_x + CARD_PAD + i as i32 * 149;
        label(ui, hwnd, t, titles[i], x, top, 120, 18, true);
        let (lo, hi) = if i == 0 { (size_range[0], size_range[1]) } else { (-64, 64) };
        let num = widgets::create_number(
            hwnd,
            ids[i],
            t.sc(x),
            t.sc(top + 18),
            t.sc(84),
            t.sc(30),
            lo,
            hi,
            1,
            if i == 0 { 10 } else { 0 },
        );
        ui.pos.push((num, x, top + 18, 84, 30));
        out[i] = num;
        label(ui, hwnd, t, "px", x + 88, top + 22, 24, 18, true);
    }
    out
}

unsafe fn build_controls(hwnd: HWND, ui: &mut Ui) {
    let t = *crate::ui::theme();
    let card_x = MARGIN;
    let caret_top = 16;
    let mouse_top = caret_top + CARD_H + CARD_GAP;
    let general_top = mouse_top + CARD_H + CARD_GAP;
    let row_x = card_x + CARD_PAD;
    let switch_x = card_x + CARD_W - CARD_PAD - 40;

    // ---------------- 文本插入符 ----------------
    ui.caret_enable = switch(ui, hwnd, &t, ID_CARET_ENABLE, switch_x, caret_top + 10, false);
    for i in 0..3 {
        let y = caret_top + 42 + i as i32 * ROW_H;
        ui.caret_sw[i] = swatch(ui, hwnd, &t, ID_CARET_COLOR_CN + i as i32, row_x, y + 5);
        label(ui, hwnd, &t, ["中文", "英文", "大写"][i], row_x + 36, y + 7, 80, 20, false);
        ui.caret_show[i] = switch(ui, hwnd, &t, ID_CARET_CN + i as i32, switch_x, y + 7, false);
    }
    ui.caret_nums = number_group(
        ui,
        hwnd,
        &t,
        [ID_CARET_SIZE, ID_CARET_OFF_X, ID_CARET_OFF_Y],
        ["大小", "水平偏移", "垂直偏移"],
        card_x,
        caret_top + 150,
        [2, 64],
    );
    ui.caret_preview = widgets::create_preview(
        hwnd,
        t.sc(row_x),
        t.sc(caret_top + 204),
        t.sc(CARD_W - CARD_PAD * 2),
        t.sc(48),
    );
    ui.pos.push((ui.caret_preview, row_x, caret_top + 204, CARD_W - CARD_PAD * 2, 48));

    // ---------------- 鼠标指示器 ----------------
    ui.mouse_enable = switch(ui, hwnd, &t, ID_MOUSE_ENABLE, switch_x, mouse_top + 10, false);
    ui.mouse_expand = button(
        ui,
        hwnd,
        &t,
        ID_MOUSE_EXPAND,
        switch_x - 8 - 64,
        mouse_top + 8,
        64,
        24,
        false,
        "收起",
    );
    for i in 0..3 {
        let y = mouse_top + 42 + i as i32 * ROW_H;
        ui.mouse_sw[i] = swatch(ui, hwnd, &t, ID_MOUSE_COLOR_CN + i as i32, row_x, y + 5);
        let l = label(ui, hwnd, &t, ["中文", "英文", "大写"][i], row_x + 36, y + 7, 80, 20, false);
        ui.mouse_detail.push(l);
        let sw = switch(ui, hwnd, &t, ID_MOUSE_CN + i as i32, switch_x, y + 7, false);
        ui.mouse_detail.push(sw);
    }
    ui.mouse_nums = number_group(
        ui,
        hwnd,
        &t,
        [ID_MOUSE_SIZE, ID_MOUSE_OFF_X, ID_MOUSE_OFF_Y],
        ["大小", "水平偏移", "垂直偏移"],
        card_x,
        mouse_top + 150,
        [2, 64],
    );
    ui.mouse_preview = widgets::create_preview(
        hwnd,
        t.sc(row_x),
        t.sc(mouse_top + 204),
        t.sc(CARD_W - CARD_PAD * 2),
        t.sc(48),
    );
    ui.pos.push((ui.mouse_preview, row_x, mouse_top + 204, CARD_W - CARD_PAD * 2, 48));
    // 详情控件 = 鼠标卡片内除标题/折叠按钮/总开关以外的全部控件
    for (h, x, y, _, _) in ui.pos.clone() {
        if y >= mouse_top + 36 && y < mouse_top + CARD_H && x >= card_x {
            if h != ui.mouse_enable && h != ui.mouse_expand && !ui.mouse_detail.contains(&h) {
                ui.mouse_detail.push(h);
            }
        }
    }

    // ---------------- 常规设置 ----------------
    label(ui, hwnd, &t, "自动切换输入法", row_x, general_top + 48, 200, 20, false);
    ui.autoswitch = switch(ui, hwnd, &t, ID_AUTOSWITCH, switch_x, general_top + 48, false);
    label(ui, hwnd, &t, "开机自启", row_x, general_top + 82, 200, 20, false);
    ui.autostart = switch(ui, hwnd, &t, ID_AUTOSTART, switch_x, general_top + 82, false);
    label(ui, hwnd, &t, "日志级别", row_x, general_top + 116, 200, 20, false);
    ui.log_combo = widgets::create_combo(
        hwnd,
        ID_LOG_LEVEL,
        t.sc(card_x + CARD_W - CARD_PAD - 120),
        t.sc(general_top + 112),
        t.sc(120),
        t.sc(200),
    );
    ui.pos.push((
        ui.log_combo,
        card_x + CARD_W - CARD_PAD - 120,
        general_top + 112,
        120,
        200,
    ));
    SendMessageW(ui.log_combo, WM_SETFONT, WPARAM(t.font.0 as usize), LPARAM(1));
    set_combo_theme(ui.log_combo, t.dark);
    ui.fonts.push((ui.log_combo, 0));

    // ---------------- 底部 ----------------
    let buttons_y = general_top + GENERAL_H + 16;
    ui.status = label(ui, hwnd, &t, "", MARGIN, buttons_y + 6, 280, 20, true);
    ui.apply = button(ui, hwnd, &t, ID_APPLY, WIN_W - MARGIN - 88 - 8 - 88, buttons_y, 88, 32, true, "应用");
    ui.close = button(ui, hwnd, &t, ID_CLOSE, WIN_W - MARGIN - 88, buttons_y, 88, 32, false, "关闭");
}

/// 按当前 DPI 重设所有控件位置与尺寸；折叠时常规卡片及以下上移
unsafe fn relayout(hwnd: HWND, ui: &mut Ui) {
    let t = *crate::ui::theme();
    let delta = if ui.mouse_expanded { 0 } else { CARD_H - MOUSE_COLLAPSED_H };
    let general_top = 16 + CARD_H + CARD_GAP + CARD_H + CARD_GAP;
    for (h, x, y, w, hh) in ui.pos.clone() {
        let mut ny = y;
        if y >= general_top {
            ny -= delta;
        }
        let _ = SetWindowPos(
            h,
            None,
            t.sc(x),
            t.sc(ny),
            t.sc(w),
            t.sc(hh),
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    for h in ui.mouse_detail.clone() {
        let _ = ShowWindow(h, if ui.mouse_expanded { SW_SHOW } else { SW_HIDE });
    }
    set_text(ui.mouse_expand, if ui.mouse_expanded { "收起" } else { "展开" });
    // ALLCHILDREN：折叠/展开后子控件被移动，父窗口重绘会盖住它们，必须连带失效子窗口
    let _ = RedrawWindow(
        Some(&hwnd),
        None,
        None,
        RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
    );
}

/// combo 下拉列表背景刷（随主题重建）
static COMBO_BRUSH: AtomicIsize = AtomicIsize::new(0);

unsafe fn combo_brush() -> HBRUSH {
    let cur = COMBO_BRUSH.load(Ordering::SeqCst);
    if cur != 0 {
        return HBRUSH(cur as *mut core::ffi::c_void);
    }
    let b = CreateSolidBrush(crate::ui::theme().control_bg);
    COMBO_BRUSH.store(b.0 as isize, Ordering::SeqCst);
    b
}

unsafe fn reset_combo_brush() {
    let cur = COMBO_BRUSH.swap(0, Ordering::SeqCst);
    if cur != 0 {
        let _ = DeleteObject(HGDIOBJ(cur as *mut core::ffi::c_void));
    }
}

/// 让原生 combo 跟随深浅主题（DarkMode_CFD 是 uxtheme 的组合框深色主题名）
unsafe fn set_combo_theme(combo: HWND, dark: bool) {
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    if combo.0.is_null() {
        return;
    }
    if let Ok(lib) = GetModuleHandleW(w!("uxtheme.dll")) {
        if let Some(p) = GetProcAddress(lib, windows::core::s!("SetWindowTheme")) {
            let f: unsafe extern "system" fn(HWND, PCWSTR, PCWSTR) -> i32 =
                std::mem::transmute(p);
            let name: PCWSTR = if dark { w!("DarkMode_CFD") } else { w!("") };
            let _ = f(combo, name, PCWSTR::null());
        }
    }
}

unsafe fn resize_window(hwnd: HWND, ui: &Ui) {
    let t = *crate::ui::theme();
    let (ow, oh) = outer_size(t.dpi, client_height(ui.mouse_expanded));
    let mut r = RECT::default();
    let _ = GetWindowRect(hwnd, &mut r);
    let _ = SetWindowPos(hwnd, None, r.left, r.top, ow, oh, SWP_NOZORDER | SWP_NOACTIVATE);
}

unsafe fn fill_from_config(ui_ptr: *mut Ui) {
    let cfg = config_store::snapshot();
    let ui = &mut *ui_ptr;
    ui.loading = true;

    widgets::set_checked(ui.caret_enable, cfg.caret_enable);
    for (i, v) in [
        cfg.caret_show_cn,
        cfg.caret_show_en,
        cfg.caret_show_caps,
    ]
    .iter()
    .enumerate()
    {
        widgets::set_checked(ui.caret_show[i], *v);
    }
    widgets::set_checked(ui.mouse_enable, cfg.mouse_enable);
    for (i, v) in [
        cfg.mouse_show_cn,
        cfg.mouse_show_en,
        cfg.mouse_show_caps,
    ]
    .iter()
    .enumerate()
    {
        widgets::set_checked(ui.mouse_show[i], *v);
    }
    for (i, c) in [cfg.caret_color_cn, cfg.caret_color_en, cfg.caret_color_caps].iter().enumerate() {
        widgets::set_swatch_color(ui.caret_sw[i], *c);
    }
    for (i, c) in [cfg.mouse_color_cn, cfg.mouse_color_en, cfg.mouse_color_caps].iter().enumerate() {
        widgets::set_swatch_color(ui.mouse_sw[i], *c);
    }
    widgets::set_number_value(ui.caret_nums[0], cfg.caret_size);
    widgets::set_number_value(ui.caret_nums[1], cfg.caret_offset_x);
    widgets::set_number_value(ui.caret_nums[2], cfg.caret_offset_y);
    widgets::set_number_value(ui.mouse_nums[0], cfg.mouse_size);
    widgets::set_number_value(ui.mouse_nums[1], cfg.mouse_offset_x);
    widgets::set_number_value(ui.mouse_nums[2], cfg.mouse_offset_y);

    widgets::set_checked(ui.autoswitch, cfg.autoswitch_enable);
    widgets::set_checked(ui.autostart, crate::autostart::is_enabled());

    for (i, lv) in LOG_LEVELS.iter().enumerate() {
        let s = wide(lv);
        SendMessageW(ui.log_combo, CB_ADDSTRING, WPARAM(0), LPARAM(s.as_ptr() as isize));
        if *lv == cfg.log_level.as_str() {
            SendMessageW(ui.log_combo, CB_SETCURSEL, WPARAM(i), LPARAM(0));
        }
    }

    // 鼠标卡片：关闭时默认收起，但保留全部值
    ui.mouse_expanded = cfg.mouse_enable;
    ui.loading = false;
    refresh_previews(ui);
    update_dirty_ui(ui);
}

unsafe fn refresh_previews(ui: &Ui) {
    let mk = |sw: &[HWND; 3], nums: &[HWND; 3]| PreviewData {
        size: widgets::number_value(nums[0]).unwrap_or(10),
        ox: widgets::number_value(nums[1]).unwrap_or(0),
        oy: widgets::number_value(nums[2]).unwrap_or(0),
        colors: [
            widgets::swatch_color(sw[0]),
            widgets::swatch_color(sw[1]),
            widgets::swatch_color(sw[2]),
        ],
    };
    widgets::set_preview(ui.caret_preview, mk(&ui.caret_sw, &ui.caret_nums));
    widgets::set_preview(ui.mouse_preview, mk(&ui.mouse_sw, &ui.mouse_nums));
}

unsafe fn update_dirty_ui(ui: &Ui) {
    let _ = EnableWindow(ui.apply, BOOL::from(ui.dirty));
    set_text(ui.status, if ui.dirty { "有未应用的更改" } else { "" });
    let _ = InvalidateRect(Some(&ui.status), None, true);
}

unsafe fn mark_dirty(ui: &mut Ui) {
    if ui.loading {
        return;
    }
    ui.dirty = true;
    refresh_previews(ui);
    update_dirty_ui(ui);
}

unsafe fn apply_ui(ui: &mut Ui) -> Result<(), String> {
    let sw = |arr: &[HWND; 3], i: usize| widgets::swatch_color(arr[i]);
    let num = |arr: &[HWND; 3], i: usize, lo: i32, hi: i32, name: &str| -> Result<i32, String> {
        widgets::number_value(arr[i])
            .filter(|v| (lo..=hi).contains(v))
            .ok_or_else(|| format!("{name} 需在 {lo}–{hi} 之间"))
    };

    let caret_size = num(&ui.caret_nums, 0, 2, 64, "插入符大小")?;
    let caret_ox = num(&ui.caret_nums, 1, -64, 64, "插入符水平偏移")?;
    let caret_oy = num(&ui.caret_nums, 2, -64, 64, "插入符垂直偏移")?;
    let mouse_size = num(&ui.mouse_nums, 0, 2, 64, "鼠标大小")?;
    let mouse_ox = num(&ui.mouse_nums, 1, -64, 64, "鼠标水平偏移")?;
    let mouse_oy = num(&ui.mouse_nums, 2, -64, 64, "鼠标垂直偏移")?;

    let sel = SendMessageW(ui.log_combo, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
    let level = LOG_LEVELS
        .get(sel.max(0) as usize)
        .copied()
        .unwrap_or("off")
        .to_string();

    let autostart_on = widgets::get_checked(ui.autostart);
    if autostart_on != crate::autostart::is_enabled() {
        crate::autostart::set_enabled(autostart_on)?;
    }

    config_store::update(|cfg| {
        cfg.caret_enable = widgets::get_checked(ui.caret_enable);
        cfg.caret_show_cn = widgets::get_checked(ui.caret_show[0]);
        cfg.caret_show_en = widgets::get_checked(ui.caret_show[1]);
        cfg.caret_show_caps = widgets::get_checked(ui.caret_show[2]);
        cfg.caret_color_cn = sw(&ui.caret_sw, 0);
        cfg.caret_color_en = sw(&ui.caret_sw, 1);
        cfg.caret_color_caps = sw(&ui.caret_sw, 2);
        cfg.caret_size = caret_size;
        cfg.caret_offset_x = caret_ox;
        cfg.caret_offset_y = caret_oy;

        cfg.mouse_enable = widgets::get_checked(ui.mouse_enable);
        cfg.mouse_show_cn = widgets::get_checked(ui.mouse_show[0]);
        cfg.mouse_show_en = widgets::get_checked(ui.mouse_show[1]);
        cfg.mouse_show_caps = widgets::get_checked(ui.mouse_show[2]);
        cfg.mouse_color_cn = sw(&ui.mouse_sw, 0);
        cfg.mouse_color_en = sw(&ui.mouse_sw, 1);
        cfg.mouse_color_caps = sw(&ui.mouse_sw, 2);
        cfg.mouse_size = mouse_size;
        cfg.mouse_offset_x = mouse_ox;
        cfg.mouse_offset_y = mouse_oy;

        cfg.autoswitch_enable = widgets::get_checked(ui.autoswitch);
        cfg.log_level = level;
    });
    config_store::flush();

    ui.dirty = false;
    update_dirty_ui(ui);
    set_text(ui.status, "已应用（无需重启）");
    Ok(())
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // 诊断用：extern "system" 里的 panic 会直接终止进程，捕获后至少能记录是哪条消息
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wnd_proc_inner(hwnd, msg, wparam, lparam)
    })) {
        Ok(r) => r,
        Err(_) => {
            log::error!("[ui] panic while handling msg {msg:#06x}");
            LRESULT(0)
        }
    }
}

unsafe fn wnd_proc_inner(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ui_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    let ui = ui_ptr as *mut Ui;
    match msg {
        WM_COMMAND => {
            if ui.is_null() {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            let ui = &mut *ui;
            let id = (wparam.0 & 0xFFFF) as i32;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            match id {
                ID_APPLY => {
                    if let Err(e) = apply_ui(ui) {
                        let m = wide(&e);
                        MessageBoxW(hwnd, PCWSTR(m.as_ptr()), w!("设置未应用"), MB_OK | MB_ICONWARNING);
                    }
                }
                ID_CLOSE => {
                    let _ = DestroyWindow(hwnd);
                }
                ID_MOUSE_EXPAND => {
                    if ui.loading {
                        return LRESULT(0);
                    }
                    ui.mouse_expanded = !ui.mouse_expanded;
                    relayout(hwnd, ui);
                    resize_window(hwnd, ui);
                }
                ID_CARET_COLOR_CN | ID_CARET_COLOR_EN | ID_CARET_COLOR_CAPS
                | ID_MOUSE_COLOR_CN | ID_MOUSE_COLOR_EN | ID_MOUSE_COLOR_CAPS => {
                    if code == 0 {
                        let target = HWND(lparam.0 as *mut core::ffi::c_void);
                        let cur = widgets::swatch_color(target);
                        color_picker::open(hwnd, target, cur);
                    }
                }
                _ => {
                    if !ui.loading {
                        mark_dirty(ui);
                    }
                }
            }
            LRESULT(0)
        }
        WM_COLOR_PICKED => {
            if !ui.is_null() {
                mark_dirty(&mut *ui);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            paint(hwnd, hdc);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC => {
            let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
            let _ = SetBkMode(hdc, TRANSPARENT);
            if !ui.is_null() {
                let t = crate::ui::theme();
                let ctrl = HWND(lparam.0 as *mut core::ffi::c_void);
                let cid = windows::Win32::UI::WindowsAndMessaging::GetDlgCtrlID(ctrl);
                let _ = SetTextColor(hdc, if cid == ID_STATUS { t.muted } else { t.text });
            }
            LRESULT(GetStockObject(NULL_BRUSH).0 as isize)
        }
        WM_CTLCOLORLISTBOX => {
            // 深色主题下 combo 下拉列表：背景/文字跟随主题
            if ui.is_null() {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
            let t = crate::ui::theme();
            let _ = SetBkColor(hdc, t.control_bg);
            let _ = SetTextColor(hdc, t.text);
            LRESULT(combo_brush().0 as isize)
        }
        WM_SETTINGCHANGE => {
            if !ui.is_null() {
                let t = crate::ui::theme_mut();
                t.refresh_colors();
                let dark = t.dark;
                let mica = theme::apply_chrome(hwnd, dark);
                t.mica = mica;
                reset_combo_brush();
                set_combo_theme((*ui).log_combo, dark);
                let _ = InvalidateRect(Some(&hwnd), None, true);
                let _ = InvalidateRect(Some(&(*ui).log_combo), None, true);
                for (h, _) in (*ui).fonts.clone() {
                    let _ = InvalidateRect(Some(&h), None, true);
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            // 系统深浅色变化兜底：广播可能因 UIPI/宿主差异丢失，2s 轮询一次注册表
            if !ui.is_null() && wparam.0 == THEME_TIMER_ID {
                let dark = theme::system_dark();
                if dark != crate::ui::theme().dark {
                    let t = crate::ui::theme_mut();
                    t.refresh_colors();
                    let mica = theme::apply_chrome(hwnd, dark);
                    t.mica = mica;
                    reset_combo_brush();
                    set_combo_theme((*ui).log_combo, dark);
                    let _ = RedrawWindow(
                        Some(&hwnd),
                        None,
                        None,
                        RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                    );
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            if !ui.is_null() {
                let ui = &mut *ui;
                let new_dpi = (wparam.0 & 0xFFFF) as i32;
                let rc = &*(lparam.0 as *const RECT);
                let old = std::mem::replace(crate::ui::theme_mut(), Theme::new(new_dpi));
                let t = *crate::ui::theme();
                for (h, kind) in ui.fonts.clone() {
                    let f = match kind {
                        1 => t.font_strong,
                        2 => t.font_small,
                        _ => t.font,
                    };
                    SendMessageW(h, WM_SETFONT, WPARAM(f.0 as usize), LPARAM(1));
                }
                for n in ui.caret_nums.iter().chain(ui.mouse_nums.iter()) {
                    let e = widgets::number_edit(*n);
                    if !e.is_invalid() {
                        SendMessageW(e, WM_SETFONT, WPARAM(t.font.0 as usize), LPARAM(1));
                    }
                }
                let mica = theme::apply_chrome(hwnd, t.dark);
                crate::ui::theme_mut().mica = mica;
                let (ow, oh) = outer_size(new_dpi, client_height(ui.mouse_expanded));
                let _ = SetWindowPos(hwnd, None, rc.left, rc.top, ow, oh, SWP_NOZORDER | SWP_NOACTIVATE);
                relayout(hwnd, ui);
                old.dispose();
                let _ = InvalidateRect(Some(&hwnd), None, true);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            log::info!("[ui] 设置窗收到 WM_CLOSE，仅关闭窗口，不退出进程");
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            log::info!("[ui] 设置窗 WM_DESTROY，清理主题与控件资源");
            let _ = KillTimer(hwnd, THEME_TIMER_ID);
            if !ui.is_null() {
                crate::ui::theme().dispose();
                crate::ui::clear_theme();
                reset_combo_brush();
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ui));
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 卡片与标题自绘
unsafe fn paint(hwnd: HWND, hdc: HDC) {
    let t = *crate::ui::theme();
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    if !t.mica {
        widgets::fill_rect(hdc, rc, theme::colorref_to_argb(t.bg));
    }
    let ui = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Ui;
    let expanded = !ui.is_null() && (*ui).mouse_expanded;
    let card_x = MARGIN;
    let caret_top = 16;
    let mouse_top = caret_top + CARD_H + CARD_GAP;
    let mouse_h = if expanded { CARD_H } else { MOUSE_COLLAPSED_H };
    let general_top = mouse_top + mouse_h + CARD_GAP;

    for (top, h, title) in [
        (caret_top, CARD_H, "文本插入符"),
        (mouse_top, mouse_h, "鼠标指示器"),
        (general_top, GENERAL_H, "常规设置"),
    ] {
        let card = RECT {
            left: t.sc(card_x),
            top: t.sc(top),
            right: t.sc(card_x + CARD_W),
            bottom: t.sc(top + h),
        };
        widgets::fill_round_bordered(
            hdc,
            card,
            t.sc(8) as f32,
            theme::colorref_to_argb(t.card),
            theme::colorref_to_argb(t.card_border),
            t.sc(1),
        );
        let title_rc = RECT {
            left: t.sc(card_x + CARD_PAD),
            top: t.sc(top + 8),
            right: t.sc(card_x + CARD_W - CARD_PAD),
            bottom: t.sc(top + 36),
        };
        widgets::draw_text(
            hdc,
            title,
            title_rc,
            t.font_strong,
            t.text,
            windows::Win32::Graphics::Gdi::DT_LEFT
                | windows::Win32::Graphics::Gdi::DT_VCENTER
                | windows::Win32::Graphics::Gdi::DT_SINGLELINE,
        );
    }
}
