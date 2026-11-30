//! 设置界面（原生 Win32 标准控件；零新增依赖，不用 eframe/egui——选型见 docs/audit/05）
//!
//! 设计约束（D2）：
//! - 只用系统标准控件（BUTTON / EDIT / STATIC / COMBOBOX）+ 一个自绘的色块字形，
//!   不引入第三方 UI 框架，不模仿旧工具那种小方块风；
//! - 尺寸全部按 96 DPI 逻辑像素写，创建时按光标所在屏的缩放换算成物理像素；
//! - 数据唯一来源是 `config_store`：打开时读快照填充，点「应用」写回 `update()` 并
//!   `flush()` 落盘，运行中的各线程下一拍自然生效（无需重启）；
//! - 本窗只做"编辑已有配置"，不做配置文件格式校验器的重复实现；颜色/数字的合法性
//!   在应用前就地检查，非法项弹提示且**不写盘**。

use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, GetStockObject, InvalidateRect, SetBkColor, SetTextColor,
    UpdateWindow, CLEARTYPE_QUALITY, DEFAULT_CHARSET, FW_NORMAL, HFONT, WHITE_BRUSH,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetMessageW, GetSystemMetrics, GetWindowTextW, IsWindow, MessageBoxW,
    PostQuitMessage, RegisterClassW, SendMessageW, SetWindowTextW, ShowWindow, SystemParametersInfoW,
    TranslateMessage, MB_ICONWARNING, MB_OK, MSG, SM_CXSCREEN, SM_CYSCREEN,
    SPI_GETWORKAREA, SW_SHOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_CLOSE, WM_COMMAND, WM_CTLCOLORSTATIC, WM_DESTROY, WM_SETFONT, WNDCLASSW, WS_CAPTION,
    WS_CHILD, WS_OVERLAPPED, WS_SYSMENU, WS_VISIBLE,
};
use windows::Win32::UI::WindowsAndMessaging::{HMENU, HICON};

use crate::config::color_to_hex;
use crate::config_store;

// ---------------------------------------------------------------------------
// 控件样式/消息常量
//
// 直接写数值而不是从 windows crate 里翻模块：这些是 winuser.h 里的稳定 ABI，
// 写死反而少一层 feature/module 变动；注释里给了名字，改的时候对得上。
// ---------------------------------------------------------------------------
const BS_PUSHBUTTON: u32 = 0x0000;
const BS_AUTOCHECKBOX: u32 = 0x0003;
const BS_GROUPBOX: u32 = 0x0007;
const ES_AUTOHSCROLL: u32 = 0x0080;
const ES_NUMBER: u32 = 0x2000;
const CBS_DROPDOWNLIST: u32 = 0x0003;
const SS_LEFT: u32 = 0x0000;
const WM_CTLCOLORBTN: u32 = 0x0135;
const SS_CENTERIMAGE: u32 = 0x0200;
const WS_BORDER: u32 = 0x0080_0000; // 输入框描边，否则白底 EDIT 看起来就是一段普通文字
const BM_SETCHECK: u32 = 0x00F1;
const BM_GETCHECK: u32 = 0x00F0;
const BST_CHECKED: usize = 1;
const CB_ADDSTRING: u32 = 0x0143;
const CB_SETCURSEL: u32 = 0x014E;
const CB_GETCURSEL: u32 = 0x0147;

// 控件 ID
const ID_CARET_ENABLE: i32 = 100;
const ID_CARET_CN: i32 = 101;
const ID_CARET_EN: i32 = 102;
const ID_CARET_CAPS: i32 = 103;
const ID_CARET_COLOR_CN: i32 = 104;
const ID_CARET_COLOR_EN: i32 = 105;
const ID_CARET_COLOR_CAPS: i32 = 106;
const ID_CARET_SIZE: i32 = 107;
const ID_CARET_OFF_X: i32 = 108;
const ID_CARET_OFF_Y: i32 = 109;

const ID_MOUSE_ENABLE: i32 = 200;
const ID_MOUSE_CN: i32 = 201;
const ID_MOUSE_EN: i32 = 202;
const ID_MOUSE_CAPS: i32 = 203;
const ID_MOUSE_COLOR_CN: i32 = 204;
const ID_MOUSE_COLOR_EN: i32 = 205;
const ID_MOUSE_COLOR_CAPS: i32 = 206;
const ID_MOUSE_SIZE: i32 = 207;
const ID_MOUSE_OFF_X: i32 = 208;
const ID_MOUSE_OFF_Y: i32 = 209;

const ID_AUTOSWITCH: i32 = 300;
const ID_AUTOSTART: i32 = 301;
const ID_LOG_LEVEL: i32 = 302;
const ID_APPLY: i32 = 303;
const ID_CLOSE: i32 = 304;
const ID_STATUS: i32 = 305;

/// 颜色预览色块（STATIC 里放一个 ●，用 WM_CTLCOLORSTATIC 染色）
const SW_CARET_CN: i32 = 400;
const SW_CARET_EN: i32 = 401;
const SW_CARET_CAPS: i32 = 402;
const SW_MOUSE_CN: i32 = 403;
const SW_MOUSE_EN: i32 = 404;
const SW_MOUSE_CAPS: i32 = 405;

const LOG_LEVELS: [&str; 6] = ["off", "error", "warn", "info", "debug", "trace"];

static OPEN: AtomicBool = AtomicBool::new(false);

struct Ui {
    font: HFONT,
    scale: i32,
    /// 6 个色块的当前颜色（ARGB），应用后刷新
    swatches: [u32; 6],
    /// 各输入控件句柄（避免每帧 GetDlgItem）
    h: Vec<HWND>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn outer_size(scale: i32) -> (i32, i32) {
    // 客户区 470×460 逻辑像素，加上标题栏/边框得到窗口外框
    unsafe {
        let mut r = RECT { left: 0, top: 0, right: 470 * scale, bottom: 444 * scale };
        let _ = windows::Win32::UI::WindowsAndMessaging::AdjustWindowRectEx(
            &mut r,
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
            false,
            WINDOW_EX_STYLE(0),
        );
        (r.right - r.left, r.bottom - r.top)
    }
}

fn px(v: i32, scale: i32) -> i32 {
    v * scale
}

unsafe fn make_font(scale: i32) -> HFONT {
    let face = wide("XHei"); // 本机已装 XHei（TrueType）；缺字体时 GDI 自动替换，不影响启动
    CreateFontW(
        -12 * scale,
        0,
        0,
        0,
        FW_NORMAL.0 as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        windows::Win32::Graphics::Gdi::OUT_DEFAULT_PRECIS.0 as u32,
        windows::Win32::Graphics::Gdi::CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_QUALITY.0 as u32,
        windows::Win32::Graphics::Gdi::DEFAULT_PITCH.0 as u32,
        PCWSTR(face.as_ptr()),
    )
}

unsafe fn ctl(
    parent: HWND,
    class: PCWSTR,
    text: &str,
    style: u32,
    rect: (i32, i32, i32, i32),
    id: i32,
    font: HFONT,
) -> HWND {
    let t = wide(text);
    let inst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
    let menu = HMENU(id as isize as *mut core::ffi::c_void);
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        class,
        PCWSTR(t.as_ptr()),
        WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | style),
        rect.0,
        rect.1,
        rect.2,
        rect.3,
        Some(&parent),
        Some(&menu),
        Some(&inst),
        None,
    )
    .unwrap_or_default();
    let _ = SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    hwnd
}

unsafe fn get_text(h: HWND) -> String {
    let mut buf = [0u16; 64];
    let n = GetWindowTextW(h, &mut buf);
    String::from_utf16_lossy(&buf[..n.max(0) as usize]).trim().to_string()
}

unsafe fn set_check(h: HWND, on: bool) {
    let _ = SendMessageW(
        h,
        BM_SETCHECK,
        WPARAM(if on { BST_CHECKED } else { 0 }),
        LPARAM(0),
    );
}

unsafe fn get_check(h: HWND) -> bool {
    SendMessageW(h, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == BST_CHECKED as isize
}

fn parse_color_field(s: &str) -> Option<u32> {
    let clean = s.trim().trim_start_matches('#');
    if (clean.len() == 6 || clean.len() == 8) && clean.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(crate::config::parse_color(clean))
    } else {
        None
    }
}

fn parse_int_field(s: &str, lo: i32, hi: i32) -> Option<i32> {
    s.trim().parse::<i32>().ok().filter(|v| (lo..=hi).contains(v))
}

/// 打开设置窗口（模态于托盘主线程）；已在打开时只把窗口提到前面
pub fn open() {
    if OPEN.swap(true, Ordering::SeqCst) {
        return;
    }
    unsafe {
        let mut scale = {
            let mut p = windows::Win32::Foundation::POINT::default();
            let _ = GetCursorPos(&mut p);
            (crate::dpi::monitor_dpi(p.x, p.y) as i32 / 96).max(1)
        };
        let inst: HINSTANCE = match GetModuleHandleW(None) {
            Ok(i) => i.into(),
            Err(_) => {
                OPEN.store(false, Ordering::SeqCst);
                return;
            }
        };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: inst,
            lpszClassName: w!("IMEIndicator_Settings"),
            hIcon: HICON::default(),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let (w, h) = outer_size(scale);
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        let mut work = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let (ax, ay) = if work.right > work.left {
            (work.left, work.top)
        } else {
            (0, 0)
        };
        let (aw, ah) = if work.right > work.left {
            (work.right - work.left, work.bottom - work.top)
        } else {
            (sw, sh)
        };
        let x = ax + (aw - w).max(0) / 2;
        let y = ay + (ah - h).max(0) / 2;

        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("IMEIndicator_Settings"),
            w!("输入指示器 · 设置"),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(&inst),
            None,
        ) {
            Ok(h) => h,
            Err(_) => {
                OPEN.store(false, Ordering::SeqCst);
                return;
            }
        };

        // 用窗口实际所在屏的 DPI 校正尺寸：PMv2 进程下 GetDpiForWindow 才是权威值，
        // monitor_dpi 万一拿到 96 兜底，这里也能救回来，避免 200% 屏上出现一半大小的窗口
        let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) as i32;
        scale = (dpi / 96).max(1);
        let (w, h) = outer_size(scale);
        let x = ax + (aw - w).max(0) / 2;
        let y = ay + (ah - h).max(0) / 2;
        let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
            hwnd,
            None,
            x,
            y,
            w,
            h,
            windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
        );

        let font = make_font(scale);
        let mut ui = Box::new(Ui {
            font,
            scale,
            swatches: [0; 6],
            h: Vec::new(),
        });
        build_controls(hwnd, &mut ui);
        let ui_ptr = Box::into_raw(ui);
        windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            ui_ptr as isize,
        );
        fill_from_config(ui_ptr);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);

        // 嵌套消息循环：只跑本窗，WM_QUIT 交还给外层托盘循环
        let mut msg = MSG::default();
        while IsWindow(hwnd).as_bool() {
            let r = GetMessageW(&mut msg, None, 0, 0).0;
            if r <= 0 {
                PostQuitMessage(msg.wParam.0 as i32);
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    OPEN.store(false, Ordering::SeqCst);
}

/// 创建全部控件（坐标按 96 DPI 逻辑像素，`s` 为缩放倍数）
///
/// 布局按「客户区 470×460 逻辑像素」排；窗口实际大小由 AdjustWindowRectEx
/// 把标题栏/边框算进去，保证 200% 屏上也不会把底部按钮挤出屏幕。
unsafe fn build_controls(hwnd: HWND, ui: &mut Ui) {
    let s = ui.scale;
    let f = ui.font;
    let mut push = |h: HWND| ui.h.push(h);

    // 组 1：文本插入符
    push(ctl(hwnd, w!("BUTTON"), "文本插入符", BS_GROUPBOX, (px(10, s), px(6, s), px(450, s), px(150, s)), 0, f));
    push(ctl(hwnd, w!("BUTTON"), "启用", BS_AUTOCHECKBOX, (px(22, s), px(28, s), px(64, s), px(22, s)), ID_CARET_ENABLE, f));
    push(ctl(hwnd, w!("BUTTON"), "中文显示", BS_AUTOCHECKBOX, (px(96, s), px(28, s), px(90, s), px(22, s)), ID_CARET_CN, f));
    push(ctl(hwnd, w!("BUTTON"), "英文显示", BS_AUTOCHECKBOX, (px(196, s), px(28, s), px(90, s), px(22, s)), ID_CARET_EN, f));
    push(ctl(hwnd, w!("BUTTON"), "大写显示", BS_AUTOCHECKBOX, (px(296, s), px(28, s), px(90, s), px(22, s)), ID_CARET_CAPS, f));

    push(ctl(hwnd, w!("STATIC"), "颜色", SS_LEFT | SS_CENTERIMAGE, (px(22, s), px(56, s), px(40, s), px(23, s)), 0, f));
    push(ctl(hwnd, w!("STATIC"), "●", SS_LEFT | SS_CENTERIMAGE, (px(62, s), px(58, s), px(18, s), px(20, s)), SW_CARET_CN, f));
    push(ctl(hwnd, w!("EDIT"), "", ES_AUTOHSCROLL | WS_BORDER, (px(82, s), px(56, s), px(86, s), px(23, s)), ID_CARET_COLOR_CN, f));
    push(ctl(hwnd, w!("STATIC"), "●", SS_LEFT | SS_CENTERIMAGE, (px(178, s), px(58, s), px(18, s), px(20, s)), SW_CARET_EN, f));
    push(ctl(hwnd, w!("EDIT"), "", ES_AUTOHSCROLL | WS_BORDER, (px(198, s), px(56, s), px(86, s), px(23, s)), ID_CARET_COLOR_EN, f));
    push(ctl(hwnd, w!("STATIC"), "●", SS_LEFT | SS_CENTERIMAGE, (px(294, s), px(58, s), px(18, s), px(20, s)), SW_CARET_CAPS, f));
    push(ctl(hwnd, w!("EDIT"), "", ES_AUTOHSCROLL | WS_BORDER, (px(314, s), px(56, s), px(86, s), px(23, s)), ID_CARET_COLOR_CAPS, f));

    push(ctl(hwnd, w!("STATIC"), "大小", SS_LEFT | SS_CENTERIMAGE, (px(22, s), px(90, s), px(34, s), px(23, s)), 0, f));
    push(ctl(hwnd, w!("EDIT"), "", ES_AUTOHSCROLL | ES_NUMBER | WS_BORDER, (px(60, s), px(90, s), px(46, s), px(23, s)), ID_CARET_SIZE, f));
    push(ctl(hwnd, w!("STATIC"), "偏移X", SS_LEFT | SS_CENTERIMAGE, (px(114, s), px(90, s), px(44, s), px(23, s)), 0, f));
    push(ctl(hwnd, w!("EDIT"), "", ES_AUTOHSCROLL | WS_BORDER, (px(162, s), px(90, s), px(46, s), px(23, s)), ID_CARET_OFF_X, f));
    push(ctl(hwnd, w!("STATIC"), "偏移Y", SS_LEFT | SS_CENTERIMAGE, (px(216, s), px(90, s), px(44, s), px(23, s)), 0, f));
    push(ctl(hwnd, w!("EDIT"), "", ES_AUTOHSCROLL | WS_BORDER, (px(264, s), px(90, s), px(46, s), px(23, s)), ID_CARET_OFF_Y, f));
    push(ctl(hwnd, w!("STATIC"), "（96 DPI 逻辑像素，颜色格式 #RRGGBBAA）", SS_LEFT, (px(22, s), px(122, s), px(420, s), px(20, s)), 0, f));

    // 组 2：鼠标指示器
    let y0 = 166;
    push(ctl(hwnd, w!("BUTTON"), "鼠标指示器", BS_GROUPBOX, (px(10, s), px(y0, s), px(450, s), px(132, s)), 0, f));
    push(ctl(hwnd, w!("BUTTON"), "启用", BS_AUTOCHECKBOX, (px(22, s), px(y0 + 22, s), px(64, s), px(22, s)), ID_MOUSE_ENABLE, f));
    push(ctl(hwnd, w!("BUTTON"), "中文显示", BS_AUTOCHECKBOX, (px(96, s), px(y0 + 22, s), px(90, s), px(22, s)), ID_MOUSE_CN, f));
    push(ctl(hwnd, w!("BUTTON"), "英文显示", BS_AUTOCHECKBOX, (px(196, s), px(y0 + 22, s), px(90, s), px(22, s)), ID_MOUSE_EN, f));
    push(ctl(hwnd, w!("BUTTON"), "大写显示", BS_AUTOCHECKBOX, (px(296, s), px(y0 + 22, s), px(90, s), px(22, s)), ID_MOUSE_CAPS, f));

    push(ctl(hwnd, w!("STATIC"), "颜色", SS_LEFT | SS_CENTERIMAGE, (px(22, s), px(y0 + 50, s), px(40, s), px(23, s)), 0, f));
    push(ctl(hwnd, w!("STATIC"), "●", SS_LEFT | SS_CENTERIMAGE, (px(62, s), px(y0 + 52, s), px(18, s), px(20, s)), SW_MOUSE_CN, f));
    push(ctl(hwnd, w!("EDIT"), "", ES_AUTOHSCROLL | WS_BORDER, (px(82, s), px(y0 + 50, s), px(86, s), px(23, s)), ID_MOUSE_COLOR_CN, f));
    push(ctl(hwnd, w!("STATIC"), "●", SS_LEFT | SS_CENTERIMAGE, (px(178, s), px(y0 + 52, s), px(18, s), px(20, s)), SW_MOUSE_EN, f));
    push(ctl(hwnd, w!("EDIT"), "", ES_AUTOHSCROLL | WS_BORDER, (px(198, s), px(y0 + 50, s), px(86, s), px(23, s)), ID_MOUSE_COLOR_EN, f));
    push(ctl(hwnd, w!("STATIC"), "●", SS_LEFT | SS_CENTERIMAGE, (px(294, s), px(y0 + 52, s), px(18, s), px(20, s)), SW_MOUSE_CAPS, f));
    push(ctl(hwnd, w!("EDIT"), "", ES_AUTOHSCROLL | WS_BORDER, (px(314, s), px(y0 + 50, s), px(86, s), px(23, s)), ID_MOUSE_COLOR_CAPS, f));

    push(ctl(hwnd, w!("STATIC"), "大小", SS_LEFT | SS_CENTERIMAGE, (px(22, s), px(y0 + 84, s), px(34, s), px(23, s)), 0, f));
    push(ctl(hwnd, w!("EDIT"), "", ES_AUTOHSCROLL | ES_NUMBER | WS_BORDER, (px(60, s), px(y0 + 84, s), px(46, s), px(23, s)), ID_MOUSE_SIZE, f));
    push(ctl(hwnd, w!("STATIC"), "偏移X", SS_LEFT | SS_CENTERIMAGE, (px(114, s), px(y0 + 84, s), px(44, s), px(23, s)), 0, f));
    push(ctl(hwnd, w!("EDIT"), "", ES_AUTOHSCROLL | WS_BORDER, (px(162, s), px(y0 + 84, s), px(46, s), px(23, s)), ID_MOUSE_OFF_X, f));
    push(ctl(hwnd, w!("STATIC"), "偏移Y", SS_LEFT | SS_CENTERIMAGE, (px(216, s), px(y0 + 84, s), px(44, s), px(23, s)), 0, f));
    push(ctl(hwnd, w!("EDIT"), "", ES_AUTOHSCROLL | WS_BORDER, (px(264, s), px(y0 + 84, s), px(46, s), px(23, s)), ID_MOUSE_OFF_Y, f));

    // 组 3：其它
    push(ctl(hwnd, w!("BUTTON"), "其它", BS_GROUPBOX, (px(10, s), px(310, s), px(450, s), px(86, s)), 0, f));
    push(ctl(hwnd, w!("BUTTON"), "自动切换输入法", BS_AUTOCHECKBOX, (px(22, s), px(332, s), px(130, s), px(22, s)), ID_AUTOSWITCH, f));
    push(ctl(hwnd, w!("BUTTON"), "开机自启", BS_AUTOCHECKBOX, (px(170, s), px(332, s), px(100, s), px(22, s)), ID_AUTOSTART, f));
    push(ctl(hwnd, w!("STATIC"), "日志级别", SS_LEFT | SS_CENTERIMAGE, (px(22, s), px(363, s), px(60, s), px(23, s)), 0, f));
    push(ctl(hwnd, w!("COMBOBOX"), "", CBS_DROPDOWNLIST, (px(86, s), px(362, s), px(90, s), px(200, s)), ID_LOG_LEVEL, f));

    // 按钮与状态
    push(ctl(hwnd, w!("BUTTON"), "应用", BS_PUSHBUTTON, (px(256, s), px(408, s), px(92, s), px(28, s)), ID_APPLY, f));
    push(ctl(hwnd, w!("BUTTON"), "关闭", BS_PUSHBUTTON, (px(358, s), px(408, s), px(92, s), px(28, s)), ID_CLOSE, f));
    push(ctl(hwnd, w!("STATIC"), "", SS_LEFT, (px(22, s), px(414, s), px(220, s), px(20, s)), ID_STATUS, f));
}
/// 用当前配置填充控件
unsafe fn fill_from_config(ui: *mut Ui) {
    let cfg = config_store::snapshot();
    let u = &*ui;
    let c = |id: i32| find_control(u, id).unwrap_or_default();

    set_check(c(ID_CARET_ENABLE), cfg.caret_enable);
    set_check(c(ID_CARET_CN), cfg.caret_show_cn);
    set_check(c(ID_CARET_EN), cfg.caret_show_en);
    set_check(c(ID_CARET_CAPS), cfg.caret_show_caps);
    set_text(c(ID_CARET_COLOR_CN), &color_to_hex(cfg.caret_color_cn));
    set_text(c(ID_CARET_COLOR_EN), &color_to_hex(cfg.caret_color_en));
    set_text(c(ID_CARET_COLOR_CAPS), &color_to_hex(cfg.caret_color_caps));
    set_text(c(ID_CARET_SIZE), &cfg.caret_size.to_string());
    set_text(c(ID_CARET_OFF_X), &cfg.caret_offset_x.to_string());
    set_text(c(ID_CARET_OFF_Y), &cfg.caret_offset_y.to_string());

    set_check(c(ID_MOUSE_ENABLE), cfg.mouse_enable);
    set_check(c(ID_MOUSE_CN), cfg.mouse_show_cn);
    set_check(c(ID_MOUSE_EN), cfg.mouse_show_en);
    set_check(c(ID_MOUSE_CAPS), cfg.mouse_show_caps);
    set_text(c(ID_MOUSE_COLOR_CN), &color_to_hex(cfg.mouse_color_cn));
    set_text(c(ID_MOUSE_COLOR_EN), &color_to_hex(cfg.mouse_color_en));
    set_text(c(ID_MOUSE_COLOR_CAPS), &color_to_hex(cfg.mouse_color_caps));
    set_text(c(ID_MOUSE_SIZE), &cfg.mouse_size.to_string());
    set_text(c(ID_MOUSE_OFF_X), &cfg.mouse_offset_x.to_string());
    set_text(c(ID_MOUSE_OFF_Y), &cfg.mouse_offset_y.to_string());

    set_check(c(ID_AUTOSWITCH), cfg.autoswitch_enable);
    set_check(c(ID_AUTOSTART), crate::autostart::is_enabled());

    let combo = c(ID_LOG_LEVEL);
    for (i, lv) in LOG_LEVELS.iter().enumerate() {
        let s = wide(lv);
        SendMessageW(combo, CB_ADDSTRING, WPARAM(0), LPARAM(s.as_ptr() as isize));
        if *lv == cfg.log_level.as_str() {
            SendMessageW(combo, CB_SETCURSEL, WPARAM(i), LPARAM(0));
        }
    }

    (*ui).swatches = [
        cfg.caret_color_cn,
        cfg.caret_color_en,
        cfg.caret_color_caps,
        cfg.mouse_color_cn,
        cfg.mouse_color_en,
        cfg.mouse_color_caps,
    ];
    for id in [SW_CARET_CN, SW_CARET_EN, SW_CARET_CAPS, SW_MOUSE_CN, SW_MOUSE_EN, SW_MOUSE_CAPS] {
        if let Some(w) = find_control(u, id) {
            let _ = InvalidateRect(Some(&w), None, true);
        }
    }
}
unsafe fn set_text(h: HWND, s: &str) {
    let w = wide(s);
    let _ = SetWindowTextW(h, PCWSTR(w.as_ptr()));
}

fn find_control(ui: &Ui, id: i32) -> Option<HWND> {
    // 控件句柄顺序与 ID 无关，按创建顺序做一次线性扫：用 GetDlgCtrlID 反查
    use windows::Win32::UI::WindowsAndMessaging::GetDlgCtrlID;
    ui.h.iter().copied().find(|w| unsafe { GetDlgCtrlID(*w) == id })
}

/// 读取界面 → 校验 → 写回配置
unsafe fn apply_ui(ui: *mut Ui) -> Result<(), String> {
    let u = &*ui;
    let c = |id: i32| find_control(u, id).unwrap_or_default();
    let color = |id: i32| parse_color_field(&get_text(c(id)));
    let int = |id: i32, lo: i32, hi: i32| parse_int_field(&get_text(c(id)), lo, hi);
    let check = |id: i32| get_check(c(id));

    let c_cn = color(ID_CARET_COLOR_CN).ok_or("插入符·中文颜色格式不对（要 #RRGGBB 或 #RRGGBBAA）")?;
    let c_en = color(ID_CARET_COLOR_EN).ok_or("插入符·英文颜色格式不对")?;
    let c_caps = color(ID_CARET_COLOR_CAPS).ok_or("插入符·大写颜色格式不对")?;
    let m_cn = color(ID_MOUSE_COLOR_CN).ok_or("鼠标·中文颜色格式不对")?;
    let m_en = color(ID_MOUSE_COLOR_EN).ok_or("鼠标·英文颜色格式不对")?;
    let m_caps = color(ID_MOUSE_COLOR_CAPS).ok_or("鼠标·大写颜色格式不对")?;

    let caret_size = int(ID_CARET_SIZE, 2, 64).ok_or("插入符大小要在 2–64")?;
    let caret_ox = int(ID_CARET_OFF_X, -64, 64).ok_or("插入符偏移 X 要在 -64–64")?;
    let caret_oy = int(ID_CARET_OFF_Y, -64, 64).ok_or("插入符偏移 Y 要在 -64–64")?;
    let mouse_size = int(ID_MOUSE_SIZE, 2, 64).ok_or("鼠标大小要在 2–64")?;
    let mouse_ox = int(ID_MOUSE_OFF_X, -64, 64).ok_or("鼠标偏移 X 要在 -64–64")?;
    let mouse_oy = int(ID_MOUSE_OFF_Y, -64, 64).ok_or("鼠标偏移 Y 要在 -64–64")?;

    let (caret_enable, caret_cn, caret_en, caret_caps) = (
        check(ID_CARET_ENABLE),
        check(ID_CARET_CN),
        check(ID_CARET_EN),
        check(ID_CARET_CAPS),
    );
    let (mouse_enable, mouse_cn, mouse_en, mouse_caps) = (
        check(ID_MOUSE_ENABLE),
        check(ID_MOUSE_CN),
        check(ID_MOUSE_EN),
        check(ID_MOUSE_CAPS),
    );
    let auto_on = check(ID_AUTOSWITCH);
    let autostart_on = check(ID_AUTOSTART);

    let sel = SendMessageW(c(ID_LOG_LEVEL), CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
    let level = LOG_LEVELS
        .get(sel.max(0) as usize)
        .copied()
        .unwrap_or("off")
        .to_string();

    // 自启动先落（失败要立刻反馈，此时配置一个字都不写）
    if autostart_on != crate::autostart::is_enabled() {
        crate::autostart::set_enabled(autostart_on)?;
    }

    config_store::update(|cfg| {
        cfg.caret_enable = caret_enable;
        cfg.caret_show_cn = caret_cn;
        cfg.caret_show_en = caret_en;
        cfg.caret_show_caps = caret_caps;
        cfg.caret_color_cn = c_cn;
        cfg.caret_color_en = c_en;
        cfg.caret_color_caps = c_caps;
        cfg.caret_size = caret_size;
        cfg.caret_offset_x = caret_ox;
        cfg.caret_offset_y = caret_oy;

        cfg.mouse_enable = mouse_enable;
        cfg.mouse_show_cn = mouse_cn;
        cfg.mouse_show_en = mouse_en;
        cfg.mouse_show_caps = mouse_caps;
        cfg.mouse_color_cn = m_cn;
        cfg.mouse_color_en = m_en;
        cfg.mouse_color_caps = m_caps;
        cfg.mouse_size = mouse_size;
        cfg.mouse_offset_x = mouse_ox;
        cfg.mouse_offset_y = mouse_oy;

        cfg.autoswitch_enable = auto_on;
        cfg.log_level = level;
    });
    config_store::flush();

    // 更新色块 + 状态文字（改完立刻可见，不用重开窗口）
    (*ui).swatches = [c_cn, c_en, c_caps, m_cn, m_en, m_caps];
    for id in [SW_CARET_CN, SW_CARET_EN, SW_CARET_CAPS, SW_MOUSE_CN, SW_MOUSE_EN, SW_MOUSE_CAPS] {
        if let Some(w) = find_control(u, id) {
            let _ = InvalidateRect(Some(&w), None, true);
        }
    }
    if let Some(st) = find_control(u, ID_STATUS) {
        set_text(st, "已应用（无需重启）");
    }
    Ok(())
}
unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW;
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowLongPtrW, GWLP_USERDATA};

    let ui_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Ui;
    match msg {
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as i32;
            match id {
                ID_APPLY => {
                    if !ui_ptr.is_null() {
                        if let Err(e) = apply_ui(ui_ptr) {
                            let msg = wide(&e);
                            let title = w!("设置未应用");
                            MessageBoxW(
                                hwnd,
                                PCWSTR(msg.as_ptr()),
                                title,
                                MB_OK | MB_ICONWARNING,
                            );
                        }
                    }
                }
                ID_CLOSE => {
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        // 静态文字/复选框/按钮统一刷白底：窗口背景是白色，不刷就会露出一块
        // COLOR_BTNFACE 灰矩形（老式控件的默认底色），看着像贴了膏药
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut core::ffi::c_void);
            let _ = SetBkColor(hdc, COLORREF(0x00FF_FFFF));
            if !ui_ptr.is_null() {
                let ctrl = HWND(lparam.0 as *mut core::ffi::c_void);
                let id = windows::Win32::UI::WindowsAndMessaging::GetDlgCtrlID(ctrl);
                if let Some(idx) = [SW_CARET_CN, SW_CARET_EN, SW_CARET_CAPS, SW_MOUSE_CN, SW_MOUSE_EN, SW_MOUSE_CAPS]
                    .iter()
                    .position(|x| *x == id)
                {
                    let argb = (*ui_ptr).swatches[idx];
                    let r = (argb >> 16) & 0xFF;
                    let g = (argb >> 8) & 0xFF;
                    let b = argb & 0xFF;
                    let _ = SetTextColor(hdc, COLORREF(r | (g << 8) | (b << 16)));
                }
            }
            LRESULT(GetStockObject(WHITE_BRUSH).0 as isize)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            if !ui_ptr.is_null() {
                let _ = DeleteObject((*ui_ptr).font);
                // 释放 Box<Ui>
                drop(Box::from_raw(ui_ptr));
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
