//! 颜色选择弹窗：预设色板 + hex 输入 + alpha 滑条 + 预览 + 确定/取消。
//!
//! 非模态，挂在设置窗上；点「确定」把颜色写回色块并通知设置窗（WM_COLOR_PICKED）。
//! 颜色内部一律 ARGB（0xAARRGGBB），界面展示 #RRGGBBAA。

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, GetStockObject, SetBkMode, SetTextColor, HBRUSH, HDC, NULL_BRUSH,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetSystemMetrics, GetWindowRect,
    GetWindowTextW, RegisterClassW, SendMessageW, SetForegroundWindow, SetWindowTextW, ShowWindow,
    EN_CHANGE, HMENU, SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_PAINT, WM_SETFONT,
    WNDCLASSW, WS_POPUP, WS_VISIBLE,
};

use super::theme::colorref_to_argb;
use super::widgets;

/// 色块确定颜色后发给设置窗：wparam = 色块 HWND，lparam = 新 ARGB
pub const WM_COLOR_PICKED: u32 = 0x8000 + 10;

const ID_HEX: i32 = 500;
const ID_OK: i32 = 501;
const ID_CANCEL: i32 = 502;
const ID_PREVIEW: i32 = 503;
const ID_ALPHA: i32 = 504;
const SWATCH_BASE: i32 = 520;

/// 20 个预设色（ARGB，不透明）
const PRESETS: [u32; 20] = [
    0xFFFF_FFFF, 0xFFF2_F2F2, 0xFFC8_C8C8, 0xFF8A_8A8A, 0xFF4A_4A4A, 0xFF1A_1A1A, 0xFF00_0000,
    0xFFE8_1123, 0xFFEA_005E, 0xFFC3_0052, 0xFFE3_008C, 0xFFBF_0077, 0xFF00_63B1, 0xFF2D_7D9A,
    0xFF00_B7C3, 0xFF03_8387, 0xFF00_CC6A, 0xFF10_893E, 0xFFFF_8C00, 0xFF87_64B8,
];

static REGISTERED: AtomicBool = AtomicBool::new(false);
static PICKER: AtomicIsize = AtomicIsize::new(0);

struct PickState {
    owner: HWND,
    swatch: HWND,
    argb: u32,
    hex_edit: HWND,
    slider: HWND,
    preview: HWND,
    swatches: [HWND; 20],
    updating: bool,
    edit_brush: HBRUSH,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn hex_text(argb: u32) -> String {
    format!(
        "#{:02X}{:02X}{:02X}{:02X}",
        (argb >> 16) & 0xFF,
        (argb >> 8) & 0xFF,
        argb & 0xFF,
        (argb >> 24) & 0xFF
    )
}

unsafe fn set_text(h: HWND, s: &str) {
    let w = wide(s);
    let _ = SetWindowTextW(h, PCWSTR(w.as_ptr()));
}

unsafe fn get_text(h: HWND) -> String {
    let mut buf = [0u16; 64];
    let n = GetWindowTextW(h, &mut buf);
    String::from_utf16_lossy(&buf[..n.max(0) as usize]).trim().to_string()
}

/// 打开颜色选择弹窗（已打开则不重复创建）
pub unsafe fn open(owner: HWND, swatch: HWND, initial: u32) {
    if PICKER.load(Ordering::SeqCst) != 0 {
        return;
    }
    let t = crate::ui::theme();
    let w = t.sc(320);
    let h = t.sc(300);

    let mut src = RECT::default();
    let _ = GetWindowRect(swatch, &mut src);
    let sw = GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CXSCREEN);
    let sh = GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CYSCREEN);
    let mut x = src.left;
    let mut y = src.bottom + t.sc(6);
    if y + h > sh - t.sc(8) {
        y = src.top - h - t.sc(6);
    }
    if x + w > sw - t.sc(8) {
        x = sw - w - t.sc(8);
    }
    let x = x.max(t.sc(8));
    let y = y.max(t.sc(8));

    if !REGISTERED.swap(true, Ordering::SeqCst) {
        let inst = GetModuleHandleW(None).unwrap();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(popup_proc),
            hInstance: inst.into(),
            lpszClassName: w!("FluentColorPopup"),
            ..Default::default()
        };
        RegisterClassW(&wc);
    }
    let inst = GetModuleHandleW(None).unwrap();
    let hwnd = match CreateWindowExW(
        WINDOW_EX_STYLE(0x0000_0080), // WS_EX_TOOLWINDOW
        w!("FluentColorPopup"),
        w!("选择颜色"),
        WINDOW_STYLE(WS_POPUP.0 | WS_VISIBLE.0),
        x,
        y,
        w,
        h,
        owner,
        HMENU::default(),
        inst,
        None,
    ) {
        Ok(h) => h,
        Err(_) => return,
    };

    let pad = t.sc(16);
    let mut st = Box::new(PickState {
        owner,
        swatch,
        argb: initial,
        hex_edit: HWND::default(),
        slider: HWND::default(),
        preview: HWND::default(),
        swatches: [HWND::default(); 20],
        updating: false,
        edit_brush: HBRUSH::default(),
    });

    // 标题画在 WM_PAINT 里（STATIC 统一走 muted 色，标题需要正文色）

    // 色板 10×2
    let cell = t.sc(24);
    let gap = t.sc(4);
    let step = cell + gap;
    for i in 0..20 {
        let col = (i % 10) as i32;
        let row = (i / 10) as i32;
        let sx = pad + col * step;
        let sy = t.sc(46) + row * step;
        let sw = widgets::create_swatch(hwnd, SWATCH_BASE + i as i32, sx, sy, cell, PRESETS[i]);
        st.swatches[i] = sw;
    }

    // Hex
    let l1 = widgets::create_label(hwnd, "Hex", pad, t.sc(110), t.sc(36), t.sc(30), true);
    let _ = l1;
    let edit = widgets::create_edit(hwnd, ID_HEX, pad + t.sc(40), t.sc(110), t.sc(180), t.sc(30));
    st.hex_edit = edit;
    SendMessageW(edit, WM_SETFONT, WPARAM(t.font.0 as usize), LPARAM(1));

    // 不透明度
    let l2 = widgets::create_label(hwnd, "不透明度", pad, t.sc(152), t.sc(56), t.sc(26), true);
    let _ = l2;
    let slider = widgets::create_slider(hwnd, ID_ALPHA, t.sc(76), t.sc(150), t.sc(228), t.sc(26), 0, 255, 255);
    st.slider = slider;

    // 预览
    let pv = widgets::create_swatch(hwnd, ID_PREVIEW, pad, t.sc(190), t.sc(44), initial);
    st.preview = pv;
    let l3 = widgets::create_label(
        hwnd,
        "当前颜色预览",
        t.sc(72),
        t.sc(190),
        w - t.sc(92),
        t.sc(44),
        true,
    );
    let _ = l3;

    // 按钮
    widgets::create_button(hwnd, ID_CANCEL, w - pad - t.sc(88) * 2 - t.sc(8), t.sc(248), t.sc(88), t.sc(32), false, "取消");
    widgets::create_button(hwnd, ID_OK, w - pad - t.sc(88), t.sc(248), t.sc(88), t.sc(32), true, "确定");

    let st_ptr = Box::into_raw(st);
    windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
        hwnd,
        windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        st_ptr as isize,
    );
    PICKER.store(hwnd.0 as isize, Ordering::SeqCst);
    sync(hwnd, &mut *st_ptr);
    let _ = SetForegroundWindow(hwnd);
    let _ = ShowWindow(hwnd, SW_SHOW);
}

unsafe fn sync(_hwnd: HWND, st: &mut PickState) {
    st.updating = true;
    set_text(st.hex_edit, &hex_text(st.argb));
    widgets::set_slider_value(st.slider, ((st.argb >> 24) & 0xFF) as i32);
    widgets::set_swatch_color(st.preview, st.argb);
    st.updating = false;
}

unsafe fn apply_and_close(hwnd: HWND, st: &PickState) {
    widgets::set_swatch_color(st.swatch, st.argb);
    SendMessageW(
        st.owner,
        WM_COLOR_PICKED,
        WPARAM(st.swatch.0 as usize),
        LPARAM(st.argb as isize),
    );
    let _ = DestroyWindow(hwnd);
}

unsafe extern "system" fn popup_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
        hwnd,
        windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
    ) as *mut PickState;
    match msg {
        WM_PAINT => {
            let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
            let hdc = windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let t = crate::ui::theme();
            widgets::fill_rect(hdc, rc, colorref_to_argb(t.card));
            // 1px 边框
            let border = RECT {
                left: rc.left,
                top: rc.top,
                right: rc.right,
                bottom: rc.bottom,
            };
            widgets::stroke_round(
                hdc,
                border,
                0.0,
                colorref_to_argb(t.control_border),
                t.sc(1) as f32,
            );
            let sep = RECT {
                left: rc.left,
                top: t.sc(104),
                right: rc.right,
                bottom: t.sc(104) + 1,
            };
            widgets::fill_rect(hdc, sep, colorref_to_argb(t.card_border));
            let title_rc = RECT {
                left: t.sc(16),
                top: t.sc(12),
                right: rc.right - t.sc(16),
                bottom: t.sc(40),
            };
            widgets::draw_text(
                hdc,
                "选择颜色",
                title_rc,
                t.font_strong,
                t.text,
                windows::Win32::Graphics::Gdi::DT_LEFT
                    | windows::Win32::Graphics::Gdi::DT_VCENTER
                    | windows::Win32::Graphics::Gdi::DT_SINGLELINE,
            );
            let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_COMMAND => {
            if ptr.is_null() {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            let st = &mut *ptr;
            let id = (wparam.0 & 0xFFFF) as i32;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            match id {
                ID_OK => apply_and_close(hwnd, st),
                ID_CANCEL => {
                    let _ = DestroyWindow(hwnd);
                }
                ID_HEX if code == EN_CHANGE as u32 => {
                    if !st.updating {
                        let txt = get_text(st.hex_edit);
                        let clean = txt.trim().trim_start_matches('#');
                        if (clean.len() == 6 || clean.len() == 8)
                            && clean.chars().all(|c| c.is_ascii_hexdigit())
                        {
                            let parsed = crate::config::parse_color(clean);
                            // 6 位输入保留当前 alpha
                            st.argb = if clean.len() == 6 {
                                (st.argb & 0xFF00_0000) | (parsed & 0x00FF_FFFF)
                            } else {
                                parsed
                            };
                            st.updating = true;
                            widgets::set_slider_value(st.slider, ((st.argb >> 24) & 0xFF) as i32);
                            widgets::set_swatch_color(st.preview, st.argb);
                            st.updating = false;
                        }
                    }
                }
                ID_PREVIEW => {}
                _ if (SWATCH_BASE..SWATCH_BASE + 20).contains(&id) => {
                    let idx = (id - SWATCH_BASE) as usize;
                    let a = st.argb & 0xFF00_0000;
                    st.argb = a | (PRESETS[idx] & 0x00FF_FFFF);
                    sync(hwnd, st);
                }
                _ => {}
            }
            LRESULT(0)
        }
        widgets::WM_SLIDER_CHANGED => {
            if !ptr.is_null() && (wparam.0 as i32) == ID_ALPHA {
                let st = &mut *ptr;
                let a = (lparam.0 as u32) & 0xFF;
                st.argb = (st.argb & 0x00FF_FFFF) | (a << 24);
                st.updating = true;
                let txt = hex_text(st.argb);
                set_text(st.hex_edit, &txt);
                widgets::set_swatch_color(st.preview, st.argb);
                st.updating = false;
            }
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC => {
            let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
            let _ = SetBkMode(hdc, TRANSPARENT);
            if !ptr.is_null() {
                let t = crate::ui::theme();
                let _ = SetTextColor(hdc, t.muted);
                LRESULT(GetStockObject(NULL_BRUSH).0 as isize)
            } else {
                LRESULT(0)
            }
        }
        WM_CTLCOLOREDIT => {
            if !ptr.is_null() {
                let st = &mut *ptr;
                let t = crate::ui::theme();
                let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
                let _ = SetTextColor(hdc, t.text);
                if !st.edit_brush.is_invalid() {
                    let _ = DeleteObject(st.edit_brush);
                }
                let brush = CreateSolidBrush(t.control_bg);
                st.edit_brush = brush;
                LRESULT(brush.0 as isize)
            } else {
                LRESULT(0)
            }
        }
        WM_KEYDOWN => {
            if wparam.0 as u32
                == (windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE.0 as u32)
            {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            if !ptr.is_null() {
                if !(*ptr).edit_brush.is_invalid() {
                    let _ = DeleteObject((*ptr).edit_brush);
                }
                windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                    0,
                );
                drop(Box::from_raw(ptr));
            }
            PICKER.store(0, Ordering::SeqCst);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
