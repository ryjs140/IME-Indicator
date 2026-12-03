//! 自绘控件库：开关、主/次按钮、色块、数字输入、预览、卡片与文字辅助。
//!
//! 约定：
//! - 所有坐标为物理像素，调用方用 `Theme::sc()` 换算；
//! - 控件状态存在 `GWLP_USERDATA`（位标志 / 颜色 / 数据指针）；
//! - 主题从 `crate::ui::theme()` 全局读取，设置窗主线程独占。

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, GetStockObject,
    InvalidateRect, ScreenToClient, SelectObject, SetBkColor, SetBkMode, SetTextColor, DT_CENTER,
    DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HBRUSH, HDC, PAINTSTRUCT, TRANSPARENT,
    WHITE_BRUSH,
};
use windows::Win32::Graphics::GdiPlus::{
    GdipAddPathArc, GdipClosePathFigure, GdipCreateFromHDC, GdipCreatePath, GdipCreatePen1,
    GdipCreateSolidFill, GdipDeleteBrush, GdipDeleteGraphics, GdipDeletePath, GdipDeletePen,
    GdipDrawLine, GdipDrawPath, GdipFillEllipse, GdipFillPath, GdipSetSmoothingMode, FillModeAlternate,
    SmoothingModeAntiAlias, UnitPixel,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, IsWindowEnabled, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent,
    TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN, VK_RETURN, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, GetClientRect, GetDlgCtrlID, GetParent,
    GetWindow, GetWindowLongPtrW, GetWindowTextW, RegisterClassW, SendMessageW, SetWindowLongPtrW,
    SetWindowTextW, BM_GETCHECK, BM_SETCHECK, BN_CLICKED, EN_CHANGE, GWL_STYLE, GWLP_USERDATA,
    GWLP_WNDPROC, GW_HWNDNEXT, GW_HWNDPREV, HMENU, WINDOW_EX_STYLE, WINDOW_STYLE, WM_COMMAND,
    WM_CTLCOLOREDIT, WM_DESTROY, WM_ENABLE, WM_ERASEBKGND, WM_GETDLGCODE, WM_KEYDOWN,
    WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SETFOCUS, WM_SETFONT,
    WM_SETTEXT, WNDCLASSW, WS_CHILD, WS_TABSTOP, WS_VISIBLE,
};

use super::theme::{colorref_to_argb, lighten};

const ST_CHECKED: usize = 1;
const ST_HOVER: usize = 2;
const ST_PRESSED: usize = 4;
const ST_PRIMARY: usize = 8;
const WM_MOUSELEAVE: u32 = 0x02A3;

static REGISTERED: AtomicBool = AtomicBool::new(false);

pub unsafe fn register_classes() {
    if REGISTERED.swap(true, Ordering::SeqCst) {
        return;
    }
    let inst = GetModuleHandleW(None).unwrap();
    let defs: [(PCWSTR, unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT); 6] = [
        (w!("FluentSwitch"), switch_proc),
        (w!("FluentButton"), button_proc),
        (w!("FluentSwatch"), swatch_proc),
        (w!("FluentNumber"), number_proc),
        (w!("FluentPreview"), preview_proc),
        (w!("FluentSlider"), slider_proc),
    ];
    for (name, proc_) in defs {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc_),
            hInstance: inst.into(),
            lpszClassName: name,
            ..Default::default()
        };
        RegisterClassW(&wc);
    }
}

unsafe fn create_child(
    class: PCWSTR,
    text: &str,
    parent: HWND,
    id: i32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    extra_style: u32,
) -> HWND {
    let t: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let inst = GetModuleHandleW(None).unwrap();
    CreateWindowExW(
        WINDOW_EX_STYLE(0),
        class,
        PCWSTR(t.as_ptr()),
        WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | extra_style),
        x,
        y,
        w,
        h,
        parent,
        HMENU(id as isize as *mut c_void),
        inst,
        None,
    )
    .unwrap_or_default()
}

pub unsafe fn create_switch(
    parent: HWND,
    id: i32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    checked: bool,
) -> HWND {
    let hwnd = create_child(w!("FluentSwitch"), "", parent, id, x, y, w, h, WS_TABSTOP.0);
    SetWindowLongPtrW(
        hwnd,
        GWLP_USERDATA,
        if checked { ST_CHECKED as isize } else { 0 },
    );
    hwnd
}

pub unsafe fn create_button(
    parent: HWND,
    id: i32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    primary: bool,
    text: &str,
) -> HWND {
    let hwnd = create_child(w!("FluentButton"), text, parent, id, x, y, w, h, WS_TABSTOP.0);
    SetWindowLongPtrW(
        hwnd,
        GWLP_USERDATA,
        if primary { ST_PRIMARY as isize } else { 0 },
    );
    hwnd
}

pub unsafe fn create_swatch(
    parent: HWND,
    id: i32,
    x: i32,
    y: i32,
    size: i32,
    argb: u32,
) -> HWND {
    let hwnd = create_child(
        w!("FluentSwatch"),
        "",
        parent,
        id,
        x,
        y,
        size,
        size,
        WS_TABSTOP.0,
    );
    let data = Box::into_raw(Box::new(SwatchData { argb, hover: false }));
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, data as isize);
    hwnd
}

pub unsafe fn create_label(
    parent: HWND,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    small: bool,
) -> HWND {
    let t: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let inst = GetModuleHandleW(None).unwrap();
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("STATIC"),
        PCWSTR(t.as_ptr()),
        WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0),
        x,
        y,
        w,
        h,
        parent,
        HMENU::default(),
        inst,
        None,
    )
    .unwrap_or_default();
    let font = if small {
        crate::ui::theme().font_small
    } else {
        crate::ui::theme().font
    };
    SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    hwnd
}

/// 原生 EDIT（单行、自动横向滚动），字体由调用方设
pub unsafe fn create_edit(
    parent: HWND,
    id: i32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> HWND {
    create_child(w!("EDIT"), "", parent, id, x, y, w, h, 0x0080)
}

/// 原生下拉框（CBS_DROPDOWNLIST），字体由调用方设
pub unsafe fn create_combo(
    parent: HWND,
    id: i32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> HWND {
    create_child(w!("COMBOBOX"), "", parent, id, x, y, w, h, 0x0003)
}

// ============================================================================
// 绘制辅助
// ============================================================================

pub unsafe fn fill_rect(hdc: HDC, rc: RECT, argb: u32) {
    let brush = CreateSolidBrush(super::theme::argb_to_colorref(argb));
    FillRect(hdc, &rc, brush);
    let _ = DeleteObject(brush);
}

unsafe fn round_path(rc: RECT, radius: f32) -> *mut windows::Win32::Graphics::GdiPlus::GpPath {
    let mut path = std::ptr::null_mut();
    let _ = GdipCreatePath(FillModeAlternate, &mut path);
    let d = (radius * 2.0)
        .min((rc.right - rc.left) as f32)
        .min((rc.bottom - rc.top) as f32);
    let (x, y) = (rc.left as f32, rc.top as f32);
    let (w, h) = ((rc.right - rc.left) as f32, (rc.bottom - rc.top) as f32);
    let _ = GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
    let _ = GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
    let _ = GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
    let _ = GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
    let _ = GdipClosePathFigure(path);
    path
}

pub unsafe fn fill_round(hdc: HDC, rc: RECT, radius: f32, argb: u32) {
    let mut g = std::ptr::null_mut();
    if GdipCreateFromHDC(hdc, &mut g).0 != 0 || g.is_null() {
        return;
    }
    let _ = GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let path = round_path(rc, radius);
    let mut brush = std::ptr::null_mut();
    let _ = GdipCreateSolidFill(argb, &mut brush);
    let _ = GdipFillPath(g, brush as *mut _, path);
    let _ = GdipDeleteBrush(brush as *mut _);
    let _ = GdipDeletePath(path);
    let _ = GdipDeleteGraphics(g);
}

/// 1px 抗锯齿描边：先填边框色，再内缩填底色
pub unsafe fn fill_round_bordered(
    hdc: HDC,
    rc: RECT,
    radius: f32,
    fill: u32,
    border: u32,
    border_px: i32,
) {
    fill_round(hdc, rc, radius, border);
    let mut inner = rc;
    inner.left += border_px;
    inner.top += border_px;
    inner.right -= border_px;
    inner.bottom -= border_px;
    fill_round(hdc, inner, (radius - border_px as f32).max(0.0), fill);
}

/// 圆角矩形描边（只画边框，不改内部像素）
pub unsafe fn stroke_round(hdc: HDC, rc: RECT, radius: f32, argb: u32, width: f32) {
    let mut g = std::ptr::null_mut();
    if GdipCreateFromHDC(hdc, &mut g).0 != 0 || g.is_null() {
        return;
    }
    let _ = GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let inset = (width / 2.0).round() as i32;
    let inner = RECT {
        left: rc.left + inset,
        top: rc.top + inset,
        right: rc.right - inset,
        bottom: rc.bottom - inset,
    };
    let path = round_path(inner, (radius - inset as f32).max(0.0));
    let mut pen = std::ptr::null_mut();
    let _ = GdipCreatePen1(argb, width, UnitPixel, &mut pen);
    let _ = GdipDrawPath(g, pen, path);
    let _ = GdipDeletePen(pen);
    let _ = GdipDeletePath(path);
    let _ = GdipDeleteGraphics(g);
}

pub unsafe fn fill_ellipse(hdc: HDC, rc: RECT, argb: u32) {
    let mut g = std::ptr::null_mut();
    if GdipCreateFromHDC(hdc, &mut g).0 != 0 || g.is_null() {
        return;
    }
    let _ = GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let mut brush = std::ptr::null_mut();
    let _ = GdipCreateSolidFill(argb, &mut brush);
    let _ = GdipFillEllipse(
        g,
        brush as *mut _,
        rc.left as f32,
        rc.top as f32,
        (rc.right - rc.left) as f32,
        (rc.bottom - rc.top) as f32,
    );
    let _ = GdipDeleteBrush(brush as *mut _);
    let _ = GdipDeleteGraphics(g);
}

pub unsafe fn draw_text(
    hdc: HDC,
    text: &str,
    rc: RECT,
    font: windows::Win32::Graphics::Gdi::HFONT,
    color: COLORREF,
    flags: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
) {
    let old = SelectObject(hdc, font);
    let _ = SetBkMode(hdc, TRANSPARENT);
    let _ = SetTextColor(hdc, color);
    let mut r = rc;
    let mut buf: Vec<u16> = text.encode_utf16().collect();
    let _ = DrawTextW(hdc, &mut buf, &mut r, flags);
    SelectObject(hdc, old);
}

pub unsafe fn draw_chevron(hdc: HDC, cx: i32, cy: i32, size: i32, up: bool, argb: u32) {
    let mut g = std::ptr::null_mut();
    if GdipCreateFromHDC(hdc, &mut g).0 != 0 || g.is_null() {
        return;
    }
    let _ = GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let mut pen = std::ptr::null_mut();
    let _ = GdipCreatePen1(argb, 1.6, UnitPixel, &mut pen);
    let h = size / 2;
    let dy = if up { h } else { -h };
    let _ = GdipDrawLine(
        g,
        pen,
        (cx - size) as f32,
        (cy + dy) as f32,
        cx as f32,
        (cy - dy) as f32,
    );
    let _ = GdipDrawLine(
        g,
        pen,
        cx as f32,
        (cy - dy) as f32,
        (cx + size) as f32,
        (cy + dy) as f32,
    );
    let _ = GdipDeletePen(pen);
    let _ = GdipDeleteGraphics(g);
}

// ============================================================================
// 开关
// ============================================================================

unsafe extern "system" fn switch_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as usize;
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let t = crate::ui::theme();
            let checked = st & ST_CHECKED != 0;
            let hover = st & ST_HOVER != 0;
            let pressed = st & ST_PRESSED != 0;
            let enabled = IsWindowEnabled(hwnd).as_bool();
            let h = (rc.bottom - rc.top) as f32;
            let pad = t.sc(2) as f32;
            let mut track = if checked {
                t.accent_argb
            } else {
                colorref_to_argb(t.track_off)
            };
            if !enabled {
                track = lighten(track, 0.45);
            } else if hover {
                track = lighten(track, 0.10);
            }
            fill_round(hdc, rc, h / 2.0, track);
            let d = h - pad * 2.0 - if pressed { 1.0 } else { 0.0 };
            let x = if checked {
                rc.right as f32 - pad - d
            } else {
                rc.left as f32 + pad
            };
            let knob = RECT {
                left: x as i32,
                top: (rc.top as f32 + pad) as i32,
                right: (x + d) as i32,
                bottom: (rc.top as f32 + pad + d) as i32,
            };
            fill_ellipse(hdc, knob, 0xFFFF_FFFF);
            if GetFocus() == hwnd {
                stroke_round(hdc, rc, h / 2.0, t.accent_argb & 0x66FF_FFFF, t.sc(2) as f32);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDOWN => {
            SetCapture(hwnd);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (st | ST_PRESSED) as isize);
            let _ = InvalidateRect(Some(&hwnd), None, false);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            let cur = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as usize;
            if cur & ST_PRESSED != 0 {
                let next = (cur & !ST_PRESSED) ^ ST_CHECKED;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, next as isize);
                notify_parent(hwnd, BN_CLICKED as u32);
                let _ = InvalidateRect(Some(&hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if st & ST_HOVER == 0 {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, (st | ST_HOVER) as isize);
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                let _ = InvalidateRect(Some(&hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                (st & !(ST_HOVER | ST_PRESSED)) as isize,
            );
            let _ = InvalidateRect(Some(&hwnd), None, false);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let key = wparam.0 as u32;
            if key == (VK_SPACE.0 as u32) || key == (VK_RETURN.0 as u32) {
                let next = st ^ ST_CHECKED;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, next as isize);
                notify_parent(hwnd, BN_CLICKED as u32);
                let _ = InvalidateRect(Some(&hwnd), None, false);
            } else if key == (VK_TAB.0 as u32) {
                focus_next(hwnd, false);
            }
            LRESULT(0)
        }
        WM_SETFOCUS | WM_KILLFOCUS | WM_ENABLE => {
            let _ = InvalidateRect(Some(&hwnd), None, false);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_GETDLGCODE => LRESULT(0x0004), // DLGC_WANTALLKEYS
        BM_SETCHECK => {
            let on = wparam.0 != 0;
            let cur = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as usize;
            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                if on {
                    cur | ST_CHECKED
                } else {
                    cur & !ST_CHECKED
                } as isize,
            );
            let _ = InvalidateRect(Some(&hwnd), None, false);
            LRESULT(0)
        }
        BM_GETCHECK => LRESULT(if st & ST_CHECKED != 0 { 1 } else { 0 }),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ============================================================================
// 按钮
// ============================================================================

unsafe extern "system" fn button_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as usize;
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let t = crate::ui::theme();
            let label = get_text(hwnd);
            if label.is_empty() {
                log::warn!("[ui] button id={} text empty", GetDlgCtrlID(hwnd));
            }
            let primary = st & ST_PRIMARY != 0;
            let hover = st & ST_HOVER != 0;
            let pressed = st & ST_PRESSED != 0;
            let enabled = IsWindowEnabled(hwnd).as_bool();
            let radius = t.sc(4) as f32;
            if primary {
                let mut bg = t.accent_argb;
                if !enabled {
                    bg = lighten(bg, 0.55);
                } else if pressed {
                    bg = darken(bg, 0.12);
                } else if hover {
                    bg = lighten(bg, 0.10);
                }
                fill_round(hdc, rc, radius, bg);
                let fg = if enabled {
                    t.on_accent
                } else {
                    COLORREF(0x00AA_AAAA)
                };
                draw_text(
                    hdc,
                    &label,
                    rc,
                    t.font,
                    fg,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            } else {
                let mut bg = colorref_to_argb(if pressed {
                    t.pressed
                } else if hover {
                    t.hover
                } else {
                    t.card
                });
                if !enabled {
                    bg = lighten(bg, 0.4);
                }
                fill_round_bordered(
                    hdc,
                    rc,
                    radius,
                    bg,
                    colorref_to_argb(t.control_border),
                    t.sc(1),
                );
                draw_text(
                    hdc,
                    &label,
                    rc,
                    t.font,
                    if enabled { t.text } else { t.muted },
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
            if GetFocus() == hwnd {
                stroke_round(hdc, rc, radius, t.accent_argb & 0x66FF_FFFF, t.sc(2) as f32);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDOWN => {
            SetCapture(hwnd);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (st | ST_PRESSED) as isize);
            let _ = InvalidateRect(Some(&hwnd), None, false);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            let cur = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as usize;
            if cur & ST_PRESSED != 0 {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, (cur & !ST_PRESSED) as isize);
                notify_parent(hwnd, BN_CLICKED as u32);
                let _ = InvalidateRect(Some(&hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if st & ST_HOVER == 0 {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, (st | ST_HOVER) as isize);
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                let _ = InvalidateRect(Some(&hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                (st & !(ST_HOVER | ST_PRESSED)) as isize,
            );
            let _ = InvalidateRect(Some(&hwnd), None, false);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let key = wparam.0 as u32;
            if key == (VK_SPACE.0 as u32) || key == (VK_RETURN.0 as u32) {
                notify_parent(hwnd, BN_CLICKED as u32);
            } else if key == (VK_TAB.0 as u32) {
                focus_next(hwnd, false);
            }
            LRESULT(0)
        }
        WM_SETFOCUS | WM_KILLFOCUS | WM_ENABLE | WM_SETTEXT => {
            let _ = InvalidateRect(Some(&hwnd), None, false);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ============================================================================
// 色块
// ============================================================================

struct SwatchData {
    argb: u32,
    hover: bool,
}

unsafe extern "system" fn swatch_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SwatchData;
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let t = crate::ui::theme();
            let hover = !ptr.is_null() && (*ptr).hover;
            if !ptr.is_null() {
                // 棋盘格表示透明度
                let cell = t.sc(4).max(2);
                let mut y = rc.top;
                let mut row = 0;
                while y < rc.bottom {
                    let mut x = rc.left;
                    let mut col = 0;
                    while x < rc.right {
                        let c = if (row + col) % 2 == 0 {
                            0xFFFF_FFFF
                        } else {
                            0xFFE0_E0E0
                        };
                        let r = RECT {
                            left: x,
                            top: y,
                            right: (x + cell).min(rc.right),
                            bottom: (y + cell).min(rc.bottom),
                        };
                        fill_rect(hdc, r, c);
                        x += cell;
                        col += 1;
                    }
                    y += cell;
                    row += 1;
                }
                let radius = t.sc(6) as f32;
                fill_round(hdc, rc, radius, (*ptr).argb);
                stroke_round(hdc, rc, radius, colorref_to_argb(t.control_border), t.sc(1) as f32);
            }
            if hover || GetFocus() == hwnd {
                stroke_round(hdc, rc, t.sc(6) as f32, t.accent_argb, t.sc(2) as f32);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONUP => {
            notify_parent(hwnd, BN_CLICKED as u32);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let key = wparam.0 as u32;
            if key == (VK_SPACE.0 as u32) || key == (VK_RETURN.0 as u32) {
                notify_parent(hwnd, BN_CLICKED as u32);
            } else if key == (VK_TAB.0 as u32) {
                focus_next(hwnd, false);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if !ptr.is_null() && !(*ptr).hover {
                (*ptr).hover = true;
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                let _ = InvalidateRect(Some(&hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if !ptr.is_null() {
                (*ptr).hover = false;
                let _ = InvalidateRect(Some(&hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            let _ = InvalidateRect(Some(&hwnd), None, false);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DESTROY => {
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub unsafe fn set_swatch_color(hwnd: HWND, argb: u32) {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SwatchData;
    if !ptr.is_null() {
        (*ptr).argb = argb;
        let _ = InvalidateRect(Some(&hwnd), None, false);
    }
}

pub unsafe fn swatch_color(hwnd: HWND) -> u32 {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SwatchData;
    if ptr.is_null() {
        0
    } else {
        (*ptr).argb
    }
}

// ============================================================================
// 数字输入（容器 + EDIT + 步进箭头）
// ============================================================================

struct NumberData {
    edit: HWND,
    min: i32,
    max: i32,
    step: i32,
    hover: u8,
    old_proc: isize,
    brush: HBRUSH,
}

pub unsafe fn create_number(
    parent: HWND,
    id: i32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    min: i32,
    max: i32,
    step: i32,
    value: i32,
) -> HWND {
    let container = create_child(w!("FluentNumber"), "", parent, 0, x, y, w, h, 0);
    let t = crate::ui::theme();
    let pad = t.sc(8);
    let arrow_w = t.sc(18);
    let edit = create_child(
        w!("EDIT"),
        &value.to_string(),
        container,
        id,
        pad,
        t.sc(4),
        w - pad - arrow_w,
        h - t.sc(8),
        0x0080, // ES_AUTOHSCROLL
    );
    SendMessageW(edit, WM_SETFONT, WPARAM(t.font.0 as usize), LPARAM(1));
    let data = Box::into_raw(Box::new(NumberData {
        edit,
        min,
        max,
        step,
        hover: 0,
        old_proc: 0,
        brush: HBRUSH::default(),
    }));
    SetWindowLongPtrW(container, GWLP_USERDATA, data as isize);
    let old = SetWindowLongPtrW(
        edit,
        GWLP_WNDPROC,
        edit_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT as isize,
    );
    (*data).old_proc = old;
    container
}

unsafe extern "system" fn edit_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let container = GetParent(hwnd).unwrap_or_default();
    let ptr = GetWindowLongPtrW(container, GWLP_USERDATA) as *mut NumberData;
    if !ptr.is_null() {
        let data = &*ptr;
        if msg == WM_KEYDOWN {
            let key = wparam.0 as u32;
            if key == (VK_UP.0 as u32) {
                number_step(container, 1);
                return LRESULT(0);
            }
            if key == (VK_DOWN.0 as u32) {
                number_step(container, -1);
                return LRESULT(0);
            }
            if key == (VK_TAB.0 as u32) {
                focus_next(hwnd, false);
                return LRESULT(0);
            }
        }
        if msg == 0x0102 && wparam.0 == 13 {
            // WM_CHAR Enter
            return LRESULT(0);
        }
        if data.old_proc != 0 {
            let f: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
                std::mem::transmute(data.old_proc);
            return CallWindowProcW(Some(f), hwnd, msg, wparam, lparam);
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn number_step(container: HWND, dir: i32) {
    let ptr = GetWindowLongPtrW(container, GWLP_USERDATA) as *mut NumberData;
    if ptr.is_null() {
        return;
    }
    let d = &*ptr;
    let cur = get_text(d.edit).trim().parse::<i32>().unwrap_or(0);
    let v = (cur + dir * d.step).clamp(d.min, d.max);
    let s: Vec<u16> = v
        .to_string()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let _ = SetWindowTextW(d.edit, PCWSTR(s.as_ptr()));
    notify_parent(d.edit, EN_CHANGE as u32);
}

pub unsafe fn number_edit(container: HWND) -> HWND {
    let ptr = GetWindowLongPtrW(container, GWLP_USERDATA) as *mut NumberData;
    if ptr.is_null() {
        HWND::default()
    } else {
        (*ptr).edit
    }
}

pub unsafe fn number_value(container: HWND) -> Option<i32> {
    let edit = number_edit(container);
    if edit.is_invalid() {
        return None;
    }
    get_text(edit).trim().parse::<i32>().ok()
}

pub unsafe fn set_number_value(container: HWND, v: i32) {
    let edit = number_edit(container);
    if !edit.is_invalid() {
        let s: Vec<u16> = v
            .to_string()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let _ = SetWindowTextW(edit, PCWSTR(s.as_ptr()));
    }
}

unsafe extern "system" fn number_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut NumberData;
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let t = crate::ui::theme();
            let radius = t.sc(4) as f32;
            fill_round_bordered(
                hdc,
                rc,
                radius,
                colorref_to_argb(t.control_bg),
                colorref_to_argb(t.control_border),
                t.sc(1),
            );
            if !ptr.is_null() {
                let d = &*ptr;
                let arrow_x = rc.right - t.sc(9);
                let mid = (rc.top + rc.bottom) / 2;
                let col = if IsWindowEnabled(hwnd).as_bool() {
                    colorref_to_argb(t.muted)
                } else {
                    colorref_to_argb(t.control_border)
                };
                let up_col = if d.hover == 1 { t.accent_argb } else { col };
                let down_col = if d.hover == 2 { t.accent_argb } else { col };
                draw_chevron(hdc, arrow_x, mid - t.sc(6), t.sc(4), true, up_col);
                draw_chevron(hdc, arrow_x, mid + t.sc(6), t.sc(4), false, down_col);
                let sep = RECT {
                    left: rc.right - t.sc(18),
                    top: rc.top + t.sc(6),
                    right: rc.right - t.sc(18) + 1,
                    bottom: rc.bottom - t.sc(6),
                };
                fill_rect(hdc, sep, colorref_to_argb(t.control_border));
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDOWN => {
            if !ptr.is_null() {
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let t = crate::ui::theme();
                let mut p = POINT::default();
                let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p);
                let _ = ScreenToClient(hwnd, &mut p);
                if p.x >= rc.right - t.sc(18) {
                    let mid = (rc.top + rc.bottom) / 2;
                    if p.y < mid {
                        number_step(hwnd, 1);
                    } else {
                        number_step(hwnd, -1);
                    }
                    return LRESULT(0);
                }
                if !(*ptr).edit.is_invalid() {
                    let _ = SetFocus((*ptr).edit);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if !ptr.is_null() {
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let t = crate::ui::theme();
                let mut p = POINT::default();
                let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p);
                let _ = ScreenToClient(hwnd, &mut p);
                let zone = if p.x >= rc.right - t.sc(18) {
                    if p.y < (rc.top + rc.bottom) / 2 {
                        1
                    } else {
                        2
                    }
                } else {
                    0
                };
                if (*ptr).hover != zone {
                    (*ptr).hover = zone;
                    let _ = InvalidateRect(Some(&hwnd), None, false);
                }
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if !ptr.is_null() && (*ptr).hover != 0 {
                (*ptr).hover = 0;
                let _ = InvalidateRect(Some(&hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let t = crate::ui::theme();
            let hdc = HDC(wparam.0 as *mut c_void);
            let _ = SetBkColor(hdc, t.control_bg);
            let _ = SetTextColor(hdc, t.text);
            if !ptr.is_null() {
                if !(*ptr).brush.is_invalid() {
                    let _ = DeleteObject((*ptr).brush);
                }
                let brush = CreateSolidBrush(t.control_bg);
                (*ptr).brush = brush;
                LRESULT(brush.0 as isize)
            } else {
                LRESULT(GetStockObject(WHITE_BRUSH).0 as isize)
            }
        }
        WM_COMMAND => {
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if code == EN_CHANGE as u32 {
                if let Ok(parent) = GetParent(hwnd) {
                    SendMessageW(parent, WM_COMMAND, wparam, lparam);
                }
            }
            LRESULT(0)
        }
        WM_SETFOCUS => {
            if !ptr.is_null() && !(*ptr).edit.is_invalid() {
                let _ = SetFocus((*ptr).edit);
            }
            LRESULT(0)
        }
        WM_ENABLE => {
            if !ptr.is_null() && !(*ptr).edit.is_invalid() {
                let _ = EnableWindow((*ptr).edit, BOOL::from(wparam.0 != 0));
            }
            let _ = InvalidateRect(Some(&hwnd), None, false);
            LRESULT(0)
        }
        WM_DESTROY => {
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                if !(*ptr).brush.is_invalid() {
                    let _ = DeleteObject((*ptr).brush);
                }
                drop(Box::from_raw(ptr));
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ============================================================================
// 预览
// ============================================================================

#[derive(Clone, Copy)]
pub struct PreviewData {
    pub size: i32,
    pub ox: i32,
    pub oy: i32,
    pub colors: [u32; 3],
}

pub unsafe fn create_preview(parent: HWND, x: i32, y: i32, w: i32, h: i32) -> HWND {
    create_child(w!("FluentPreview"), "", parent, 0, x, y, w, h, 0)
}

pub unsafe fn set_preview(hwnd: HWND, data: PreviewData) {
    let old = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PreviewData;
    if !old.is_null() {
        drop(Box::from_raw(old));
    }
    SetWindowLongPtrW(
        hwnd,
        GWLP_USERDATA,
        Box::into_raw(Box::new(data)) as isize,
    );
    let _ = InvalidateRect(Some(&hwnd), None, false);
}

unsafe extern "system" fn preview_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PreviewData;
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let t = crate::ui::theme();
            let radius = t.sc(6) as f32;
            fill_round_bordered(
                hdc,
                rc,
                radius,
                colorref_to_argb(t.control_bg),
                colorref_to_argb(t.card_border),
                t.sc(1),
            );
            let text_rc = RECT {
                left: rc.left + t.sc(16),
                top: rc.top + t.sc(10),
                right: rc.right - t.sc(16),
                bottom: rc.bottom - t.sc(10),
            };
            draw_text(
                hdc,
                "示例文本 Aa",
                text_rc,
                t.font_small,
                t.muted,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            if !ptr.is_null() {
                let d = &*ptr;
                let caret_x = rc.left + t.sc(16) + t.sc(88);
                let caret = RECT {
                    left: caret_x,
                    top: text_rc.top + t.sc(8),
                    right: caret_x + 1.max(t.sc(1)),
                    bottom: rc.bottom - t.sc(12),
                };
                fill_rect(hdc, caret, colorref_to_argb(t.text));
                let size = d.size.clamp(2, 26) * t.dpi / 96;
                let mut x = caret_x + t.sc(14) + d.ox * t.dpi / 96;
                let base_y = (rc.top + rc.bottom) / 2 + d.oy * t.dpi / 96;
                for c in d.colors.iter() {
                    let dot = RECT {
                        left: x - size / 2,
                        top: base_y - size / 2,
                        right: x + size / 2,
                        bottom: base_y + size / 2,
                    };
                    fill_ellipse(hdc, dot, *c);
                    x += t.sc(30) + size;
                }
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_DESTROY => {
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ============================================================================
// 滑条（alpha 等整数值）
// ============================================================================

/// 滑条值变化：wparam = 控件 ID，lparam = 新值
pub const WM_SLIDER_CHANGED: u32 = 0x8000 + 11;

struct SliderData {
    min: i32,
    max: i32,
    value: i32,
    hover: bool,
    drag: bool,
}

pub unsafe fn create_slider(
    parent: HWND,
    id: i32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    min: i32,
    max: i32,
    value: i32,
) -> HWND {
    let hwnd = create_child(w!("FluentSlider"), "", parent, id, x, y, w, h, WS_TABSTOP.0);
    let data = Box::into_raw(Box::new(SliderData {
        min,
        max,
        value,
        hover: false,
        drag: false,
    }));
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, data as isize);
    hwnd
}

pub unsafe fn set_slider_value(hwnd: HWND, v: i32) {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SliderData;
    if !ptr.is_null() {
        (*ptr).value = v.clamp((*ptr).min, (*ptr).max);
        let _ = InvalidateRect(Some(&hwnd), None, false);
    }
}

unsafe fn slider_track_rect(rc: RECT, t: &super::theme::Theme) -> RECT {
    let pad = t.sc(10);
    RECT {
        left: rc.left + pad,
        top: rc.top,
        right: rc.right - pad,
        bottom: rc.bottom,
    }
}

unsafe fn slider_set_from_x(hwnd: HWND, x: i32) {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SliderData;
    if ptr.is_null() {
        return;
    }
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let t = crate::ui::theme();
    let track = slider_track_rect(rc, t);
    let w = (track.right - track.left).max(1);
    let ratio = ((x - track.left) as f32 / w as f32).clamp(0.0, 1.0);
    let v = (*ptr).min + (ratio * ((*ptr).max - (*ptr).min) as f32).round() as i32;
    if v != (*ptr).value {
        (*ptr).value = v;
        let _ = InvalidateRect(Some(&hwnd), None, false);
        if let Ok(parent) = GetParent(hwnd) {
            SendMessageW(
                parent,
                WM_SLIDER_CHANGED,
                WPARAM(GetDlgCtrlID(hwnd) as usize),
                LPARAM(v as isize),
            );
        }
    }
}

unsafe extern "system" fn slider_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SliderData;
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let t = crate::ui::theme();
            let track = slider_track_rect(rc, t);
            let mid = (rc.top + rc.bottom) / 2;
            let th = t.sc(4).max(2);
            let bar = RECT {
                left: track.left,
                top: mid - th / 2,
                right: track.right,
                bottom: mid - th / 2 + th,
            };
            fill_round(hdc, bar, th as f32 / 2.0, colorref_to_argb(t.track_off));
            if !ptr.is_null() {
                let span = ((*ptr).max - (*ptr).min).max(1);
                let ratio = ((*ptr).value - (*ptr).min) as f32 / span as f32;
                let knob_x = track.left + (ratio * (track.right - track.left) as f32) as i32;
                let filled = RECT {
                    left: bar.left,
                    top: bar.top,
                    right: knob_x.max(bar.left),
                    bottom: bar.bottom,
                };
                fill_round(hdc, filled, th as f32 / 2.0, t.accent_argb);
                let r = t.sc(8);
                let knob = RECT {
                    left: knob_x - r,
                    top: mid - r,
                    right: knob_x + r,
                    bottom: mid + r,
                };
                fill_ellipse(hdc, knob, 0xFFFF_FFFF);
                stroke_round(hdc, knob, r as f32, colorref_to_argb(t.control_border), t.sc(1) as f32);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDOWN => {
            SetCapture(hwnd);
            if !ptr.is_null() {
                (*ptr).drag = true;
            }
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            slider_set_from_x(hwnd, x);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            if !ptr.is_null() && (*ptr).drag {
                slider_set_from_x(hwnd, x);
            } else if !ptr.is_null() && !(*ptr).hover {
                (*ptr).hover = true;
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                let _ = InvalidateRect(Some(&hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            if !ptr.is_null() {
                (*ptr).drag = false;
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if !ptr.is_null() {
                (*ptr).hover = false;
                let _ = InvalidateRect(Some(&hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let key = wparam.0 as u32;
            if !ptr.is_null() && (key == (windows::Win32::UI::Input::KeyboardAndMouse::VK_LEFT.0 as u32)
                || key == (windows::Win32::UI::Input::KeyboardAndMouse::VK_RIGHT.0 as u32))
            {
                let step = if key == (windows::Win32::UI::Input::KeyboardAndMouse::VK_LEFT.0 as u32) {
                    -1
                } else {
                    1
                };
                let v = ((*ptr).value + step).clamp((*ptr).min, (*ptr).max);
                if v != (*ptr).value {
                    (*ptr).value = v;
                    let _ = InvalidateRect(Some(&hwnd), None, false);
                    if let Ok(parent) = GetParent(hwnd) {
                        SendMessageW(
                            parent,
                            WM_SLIDER_CHANGED,
                            WPARAM(GetDlgCtrlID(hwnd) as usize),
                            LPARAM(v as isize),
                        );
                    }
                }
            } else if key == (VK_TAB.0 as u32) {
                focus_next(hwnd, false);
            }
            LRESULT(0)
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            let _ = InvalidateRect(Some(&hwnd), None, false);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DESTROY => {
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ============================================================================
// 公共小工具
// ============================================================================

unsafe fn notify_parent(hwnd: HWND, code: u32) {
    if let Ok(parent) = GetParent(hwnd) {
        let id = GetDlgCtrlID(hwnd);
        SendMessageW(
            parent,
            WM_COMMAND,
            WPARAM(((code as usize) << 16) | (id as usize & 0xFFFF)),
            LPARAM(hwnd.0 as isize),
        );
    }
}

unsafe fn get_text(h: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = GetWindowTextW(h, &mut buf);
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
        .trim()
        .to_string()
}

pub unsafe fn get_checked(h: HWND) -> bool {
    SendMessageW(h, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 != 0
}

pub unsafe fn set_checked(h: HWND, on: bool) {
    SendMessageW(h, BM_SETCHECK, WPARAM(if on { 1 } else { 0 }), LPARAM(0));
}

fn darken(argb: u32, amount: f32) -> u32 {
    let a = (argb >> 24) & 0xFF;
    let r = ((argb >> 16) & 0xFF) as f32 * (1.0 - amount);
    let g = ((argb >> 8) & 0xFF) as f32 * (1.0 - amount);
    let b = (argb & 0xFF) as f32 * (1.0 - amount);
    (a << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

/// Tab 焦点切换：在同一父窗口的兄弟控件里找下一个 WS_TABSTOP
pub unsafe fn focus_next(from: HWND, shift: bool) {
    let parent = GetParent(from).unwrap_or_default();
    if parent.is_invalid() {
        return;
    }
    let mut cur = from;
    for _ in 0..64 {
        let next = GetWindow(
            cur,
            if shift { GW_HWNDPREV } else { GW_HWNDNEXT },
        )
        .unwrap_or_default();
        if next.is_invalid() || next == from {
            break;
        }
        let style = GetWindowLongPtrW(next, GWL_STYLE) as u32;
        if style & WS_TABSTOP.0 != 0 && IsWindowEnabled(next).as_bool() {
            let _ = SetFocus(next);
            return;
        }
        cur = next;
    }
}
