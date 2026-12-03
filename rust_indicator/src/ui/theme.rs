//! 主题层：系统字体、浅/深色 token、DWM 圆角 / Mica / 深色标题栏。
//!
//! 只做「取值与外观」，不持有控件状态。设置窗主线程独占使用。

use std::ffi::c_void;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, WIN32_ERROR};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Gdi::{CreateFontIndirectW, HFONT};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, NONCLIENTMETRICSW, SPI_GETNONCLIENTMETRICS,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

// DWM 属性与取值（dwmapi.h 的稳定数值；枚举在旧 SDK 里没有名字）
const DWMWA_USE_IMMERSIVE_DARK_MODE: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(20);
const DWMWA_WINDOW_CORNER_PREFERENCE: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(33);
const DWMWCP_ROUND: u32 = 2;

const ERROR_SUCCESS: WIN32_ERROR = WIN32_ERROR(0);

#[derive(Clone, Copy)]
pub struct Theme {
    pub dpi: i32,
    pub dark: bool,
    /// Mica 是否生效；false 时窗口自己刷 bg
    pub mica: bool,
    pub bg: COLORREF,
    pub card: COLORREF,
    pub card_border: COLORREF,
    pub text: COLORREF,
    pub muted: COLORREF,
    pub accent: COLORREF,
    /// accent 的 ARGB 形式（自绘控件混合/透明用）
    pub accent_argb: u32,
    pub control_bg: COLORREF,
    pub control_border: COLORREF,
    pub hover: COLORREF,
    pub pressed: COLORREF,
    pub track_off: COLORREF,
    pub on_accent: COLORREF,
    pub font: HFONT,
    pub font_strong: HFONT,
    pub font_small: HFONT,
}

impl Theme {
    /// 逻辑像素 → 物理像素（按真实 DPI 四舍五入，150% 也精确）
    pub fn sc(&self, v: i32) -> i32 {
        (v as f32 * self.dpi as f32 / 96.0).round() as i32
    }

    pub unsafe fn new(dpi: i32) -> Self {
        let dark = system_dark();
        let accent_argb = accent_argb(dark);
        let mut t = Theme {
            dpi,
            dark: false,
            mica: false,
            bg: COLORREF(0),
            card: COLORREF(0),
            card_border: COLORREF(0),
            text: COLORREF(0),
            muted: COLORREF(0),
            accent: COLORREF(0),
            accent_argb,
            control_bg: COLORREF(0),
            control_border: COLORREF(0),
            hover: COLORREF(0),
            pressed: COLORREF(0),
            track_off: COLORREF(0),
            on_accent: COLORREF(0),
            font: ui_font(dpi, -14, 400),
            font_strong: ui_font(dpi, -16, 600),
            font_small: ui_font(dpi, -12, 400),
        };
        t.refresh_colors();
        t
    }

    /// 只刷新颜色（主题切换用；字体不动，避免控件持有旧句柄）
    pub fn refresh_colors(&mut self) {
        let dark = unsafe { system_dark() };
        self.dark = dark;
        self.accent_argb = unsafe { accent_argb(dark) };
        if dark {
            self.bg = COLORREF(0x0020_2020); // #202020
            self.card = COLORREF(0x002B_2B2B);
            self.card_border = COLORREF(0x003A_3A3A);
            self.text = COLORREF(0x00FF_FFFF);
            self.muted = COLORREF(0x00A0_A0A0);
            self.control_bg = COLORREF(0x0032_3232);
            self.control_border = COLORREF(0x004A_4A4A);
            self.hover = COLORREF(0x0038_3838);
            self.pressed = COLORREF(0x0040_4040);
            self.track_off = COLORREF(0x006A_6A6A);
        } else {
            self.bg = COLORREF(0x00F3_F3F3);
            self.card = COLORREF(0x00FF_FFFF);
            self.card_border = COLORREF(0x00E5_E5E5);
            self.text = COLORREF(0x001A_1A1A);
            self.muted = COLORREF(0x0066_6666);
            self.control_bg = COLORREF(0x00FB_FBFB);
            self.control_border = COLORREF(0x00D6_D6D6);
            self.hover = COLORREF(0x00F0_F0F0);
            self.pressed = COLORREF(0x00E8_E8E8);
            self.track_off = COLORREF(0x008A_8A8A);
        }
        self.accent = argb_to_colorref(self.accent_argb);
        self.on_accent = COLORREF(0x00FF_FFFF);
    }

    /// 删除 GDI 字体；窗口销毁时调用
    pub unsafe fn dispose(&self) {
        for f in [self.font, self.font_strong, self.font_small] {
            if !f.is_invalid() {
                let _ = windows::Win32::Graphics::Gdi::DeleteObject(f);
            }
        }
    }
}

pub fn argb_to_colorref(argb: u32) -> COLORREF {
    let r = (argb >> 16) & 0xFF;
    let g = (argb >> 8) & 0xFF;
    let b = argb & 0xFF;
    COLORREF(r | (g << 8) | (b << 16))
}

pub fn colorref_to_argb(c: COLORREF) -> u32 {
    let v = c.0;
    let r = v & 0xFF;
    let g = (v >> 8) & 0xFF;
    let b = (v >> 16) & 0xFF;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

/// 把 ARGB 往白色方向混合 amount（0..1）
pub fn lighten(argb: u32, amount: f32) -> u32 {
    let a = (argb >> 24) & 0xFF;
    let r = (argb >> 16) & 0xFF;
    let g = (argb >> 8) & 0xFF;
    let b = argb & 0xFF;
    let mix = |c: u32| ((c as f32 * (1.0 - amount) + 255.0 * amount).round() as u32).min(255);
    (a << 24) | (mix(r) << 16) | (mix(g) << 8) | mix(b)
}

unsafe fn ui_font(dpi: i32, height_px: i32, weight: i32) -> HFONT {
    let mut ncm = NONCLIENTMETRICSW::default();
    ncm.cbSize = std::mem::size_of::<NONCLIENTMETRICSW>() as u32;
    let _ = SystemParametersInfoW(
        SPI_GETNONCLIENTMETRICS,
        ncm.cbSize,
        Some(&mut ncm as *mut _ as *mut c_void),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    );
    let mut lf = ncm.lfMessageFont;
    // 跟随系统 UI 字体族（含用户自定义字体），只覆盖大小/字重
    lf.lfHeight = (height_px as f32 * dpi as f32 / 96.0).round() as i32;
    lf.lfWeight = weight;
    CreateFontIndirectW(&lf)
}

pub unsafe fn system_dark() -> bool {
    let mut v: u32 = 1;
    let mut size = 4u32;
    let r = RegGetValueW(
        HKEY_CURRENT_USER,
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
        w!("AppsUseLightTheme"),
        RRF_RT_REG_DWORD,
        None,
        Some(&mut v as *mut _ as *mut c_void),
        Some(&mut size),
    );
    r == ERROR_SUCCESS && v == 0
}

unsafe fn accent_argb(dark: bool) -> u32 {
    let mut v: u32 = 0;
    let mut size = 4u32;
    let r = RegGetValueW(
        HKEY_CURRENT_USER,
        w!("Software\\Microsoft\\Windows\\DWM"),
        w!("AccentColor"),
        RRF_RT_REG_DWORD,
        None,
        Some(&mut v as *mut _ as *mut c_void),
        Some(&mut size),
    );
    let base = if r == ERROR_SUCCESS && v != 0 {
        // 注册表是 0xAABBGGRR
        let a = (v >> 24) & 0xFF;
        let r_ = v & 0xFF;
        let g = (v >> 8) & 0xFF;
        let b = (v >> 16) & 0xFF;
        (a.max(1) << 24) | (r_ << 16) | (g << 8) | b
    } else if dark {
        0xFF60_CDFF
    } else {
        0xFF00_67C0
    };
    if dark {
        lighten(base, 0.28)
    } else {
        base
    }
}

/// 圆角 + 深色标题栏；Mica 返回 false（见函数内注释，客户区走纯色回退）
pub unsafe fn apply_chrome(hwnd: HWND, dark: bool) -> bool {
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &DWMWCP_ROUND as *const _ as *const c_void,
        4,
    );
    let dark_flag: i32 = if dark { 1 } else { 0 };
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        &dark_flag as *const _ as *const c_void,
        4,
    );
    // Mica 不启用：本窗客户区完全由 GDI/GDI+ 绘制。开启 Mica 需要
    // DwmExtendFrameIntoClientArea 把客户区交给 DWM 逐像素合成，而 GDI 不写 alpha 通道，
    // 结果是整窗内容变透明（实测：文字/卡片全部消失，只剩 DWM 背景）。
    // 要真正上 Mica 得改用 DirectComposition/Direct2D，超出本次「原地 Fluent 化」范围。
    // 这里保持纯色背景（Win11 设置窗在 Mica 关闭时的观感），圆角与深色标题栏仍然生效。
    false
}
