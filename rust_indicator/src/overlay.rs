//! 悬浮窗渲染模块
//!
//! 渲染分两部分：
//! - **圆点**由 `render_dot_rgba` 解析式光栅化（8×8 超采样），不用 GDI+。
//!   原因见 2026-11-30 的实测：GDI+ `FillEllipse` 在 HDC 后端上存在系统性
//!   亚像素偏移——16 px 圆在 (0,0,16,16) 的对称度只有 169/256，换任何偏移
//!   （0.5、1.0、15/16 直径）都仍有 60~127 个非对称像素，这就是"圆点轻微偏移、
//!   边缘不自然"的根源。解析式光栅化在偶数直径下天然四向对称（测试断言 0 个非对称）。
//! - **窗口**仍是 `WS_EX_LAYERED` + `UpdateLayeredWindow(ULW_ALPHA)`，像素必须预乘。
//!
//! 几何约定：圆点直径强制取偶数，圆形中心落在整像素边界上，窗口左上角
//! = 中心 - px/2，因此圆心精确压在插入符 x 上，不会出现 0.5 px 的左右偏移。

use std::cell::{Cell, RefCell};
use std::ptr::null_mut;
use windows::Win32::Foundation::{COLORREF, HMODULE, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, PeekMessageW,
    RegisterClassExW, SetWindowPos, ShowWindow, TranslateMessage, UpdateLayeredWindow,
    HWND_TOPMOST, MSG, PM_REMOVE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOW,
    ULW_ALPHA, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::PCWSTR;

use crate::dpi::monitor_dpi;
use crate::state::IndicatorState;

/// BLENDFUNCTION 结构体
#[repr(C)]
struct BLENDFUNCTION {
    blend_op: u8,
    blend_flags: u8,
    source_constant_alpha: u8,
    alpha_format: u8,
}

const AC_SRC_OVER: u8 = 0x00;
const AC_SRC_ALPHA: u8 = 0x01;

/// 一次绘制的全部可变参数。改任何一个都会触发重绘（缓存键包含它们算出的结果）
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Style {
    /// 96 DPI 逻辑像素直径
    pub size: i32,
    /// 0xAARRGGBB
    pub color_cn: u32,
    pub color_en: u32,
    pub color_caps: u32,
    /// 96 DPI 逻辑像素偏移
    pub offset_x: i32,
    pub offset_y: i32,
}

impl Style {
    fn color_for(&self, state: IndicatorState) -> u32 {
        match state {
            IndicatorState::Chinese => self.color_cn,
            IndicatorState::English => self.color_en,
            IndicatorState::Caps => self.color_caps,
        }
    }
}

/// 指示器悬浮窗
pub struct IndicatorOverlay {
    hwnd: HWND,
    style: Cell<Style>,
    /// 圆点像素缓存：(直径, 颜色, 预乘 ARGB, top-down)
    cache: RefCell<Option<(i32, u32, Vec<u32>)>>,
    /// 上一帧的完整几何键；相同则跳过重绘（静止时零开销）
    last_frame: Cell<Option<(i32, i32, i32, u32)>>,
    visible: Cell<bool>,
}

impl IndicatorOverlay {
    pub fn new(name: &str, style: Style) -> Self {
        let hwnd = Self::create_window(name, style.size);
        Self {
            hwnd,
            style: Cell::new(style),
            cache: RefCell::new(None),
            last_frame: Cell::new(None),
            visible: Cell::new(false),
        }
    }

    /// 运行时改样式（配置热更新调用）：只记参数，下一帧自然按新参数重算
    pub fn set_style(&self, style: Style) {
        if self.style.get() != style {
            self.style.set(style);
            // 尺寸/颜色/偏移都可能变了，强制下一帧重绘
            self.last_frame.set(None);
        }
    }

    /// 创建透明悬浮窗
    fn create_window(name: &str, size: i32) -> HWND {
        unsafe {
            let h_instance: HMODULE = GetModuleHandleW(None).unwrap_or_default();
            let class_name: Vec<u16> = format!("IMEIndicator_{}\0", name).encode_utf16().collect();
            let window_name: Vec<u16> = format!("Indicator_{}\0", name).encode_utf16().collect();

            extern "system" fn wnd_proc(
                hwnd: HWND,
                msg: u32,
                wparam: WPARAM,
                lparam: LPARAM,
            ) -> LRESULT {
                unsafe {
                    if msg == 0x0002 {
                        // WM_DESTROY
                        return LRESULT(0);
                    }
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
            }

            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wnd_proc),
                hInstance: std::mem::transmute(h_instance),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };

            RegisterClassExW(&wc);

            let ex_style = WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOPMOST
                | WS_EX_NOACTIVATE
                | WS_EX_TOOLWINDOW;

            CreateWindowExW(
                ex_style,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(window_name.as_ptr()),
                WS_POPUP,
                0,
                0,
                size.max(2),
                size.max(2),
                None,
                None,
                h_instance,
                None,
            )
            .unwrap_or_default()
        }
    }

    /// 更新渲染内容和屏幕位置。返回本帧是否已上屏（缓存命中或 `UpdateLayeredWindow` 成功）
    pub fn update(
        &self,
        state: IndicatorState,
        x: i32,
        y: i32,
        caret_h: i32,
    ) -> bool {
        let style = self.style.get();
        let dpi = monitor_dpi(x, y);
        let color = style.color_for(state);
        let (dest_x, dest_y, px) = dot_geometry(
            x,
            y,
            caret_h,
            dpi,
            style.size,
            style.offset_x,
            style.offset_y,
        );

        let key = (dest_x, dest_y, px, color);
        if self.last_frame.get() == Some(key) {
            return true;
        }

        // 像素缓存：只有直径或颜色变化才重新光栅化
        {
            let mut cache = self.cache.borrow_mut();
            let need = !matches!(cache.as_ref(), Some((c_px, c_color, _)) if *c_px == px && *c_color == color);
            if need {
                *cache = Some((px, color, render_dot_rgba(px, color)));
            }
        }
        let cache = self.cache.borrow();
        let (_, _, ref pixels) = cache.as_ref().unwrap();

        let mut ok = false;
        unsafe {
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(screen_dc);

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: px,
                    // 负高度 = top-down，缓冲行序与 render_dot_rgba 一致
                    biHeight: -px,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut std::ffi::c_void = null_mut();
            let h_bitmap = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                .unwrap_or_default();

            if !h_bitmap.is_invalid() && !bits.is_null() {
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u32, pixels.len());
                let old_bitmap = SelectObject(mem_dc, h_bitmap);

                let dest_point = POINT { x: dest_x, y: dest_y };
                let src_point = POINT { x: 0, y: 0 };
                let size = SIZE { cx: px, cy: px };
                let blend = BLENDFUNCTION {
                    blend_op: AC_SRC_OVER,
                    blend_flags: 0,
                    source_constant_alpha: 255,
                    alpha_format: AC_SRC_ALPHA,
                };

                let res = UpdateLayeredWindow(
                    self.hwnd,
                    screen_dc,
                    Some(&dest_point),
                    Some(&size),
                    mem_dc,
                    Some(&src_point),
                    COLORREF(0),
                    Some(&blend as *const BLENDFUNCTION as *const _),
                    ULW_ALPHA,
                );

                SelectObject(mem_dc, old_bitmap);
                let _ = DeleteObject(h_bitmap);
                // 只有真正上屏成功才记缓存：失败（窗口未就绪/桌面切换等）下一拍必须重试，
                // 否则「静止的插入符 + 固定状态」会一直停在透明窗口上（实测踩过）
                if res.is_ok() {
                    self.last_frame.set(Some(key));
                } else if cfg!(debug_assertions) {
                    eprintln!(
                        "[overlay] UpdateLayeredWindow 失败: {:?}",
                        windows::core::Error::from_win32()
                    );
                }
                ok = res.is_ok();
            }

            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);

            // 保持窗口在最顶层（只在真正重绘时做，静止时零调用）
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );

            // 处理消息
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, self.hwnd, 0, 0, PM_REMOVE).into() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        ok
    }

    /// 显示窗口（真显示，不靠透明度糊弄）
    pub fn show(&self) {
        if !self.visible.get() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
            }
            self.visible.set(true);
            // 每次从隐藏转显示都强制重画一帧：窗口可能刚被系统重建/切过桌面，
            // 上一层缓存键还「有效」，会把这一帧吞掉（表现为偶发不显示）
            self.last_frame.set(None);
        }
    }

    /// 隐藏窗口：`SW_HIDE` 真隐藏，窗口不参与命中测试、不占可见像素
    pub fn hide(&self) {
        if self.visible.get() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible.set(false);
        }
    }

    pub fn cleanup(&self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl Drop for IndicatorOverlay {
    fn drop(&mut self) {
        self.cleanup();
    }
}

// ============================================================================
// 定位几何（纯函数，可单测）
// ============================================================================

/// 参与垂直定位的插入符高度上限（96 DPI 逻辑像素）。
///
/// 很多程序（WPS 尤其）报的 `caret_h` 是**行高**：同一份 11pt 文档实测 65~106 px，
/// 行距一改数字就变，拿它算圆心会让圆点随行高上下漂。夹到典型字高上限后，
/// 行距再大也不再往下坠；而记事本这类 `h` 本来就是插入符条高度的程序不受影响。
pub const MAX_VISUAL_CARET_H: i32 = 24;

/// 由插入符位置算圆点窗口的左上角与物理直径。
///
/// - 直径按 96 DPI 逻辑值 × 所在屏缩放后**强制偶数**，圆心才能压在整像素边界上；
/// - 水平：圆心压在插入符 x（即插入符条左缘）；
/// - 垂直：圆心落在 `min(caret_h, 24 逻辑px)` 的中线，不随行高漂。
pub fn dot_geometry(
    x: i32,
    y: i32,
    caret_h: i32,
    dpi: u32,
    size: i32,
    offset_x: i32,
    offset_y: i32,
) -> (i32, i32, i32) {
    let scale = dpi as f32 / 96.0;
    let px = ((((size as f32 * scale).round() as i32).max(2) + 1) & !1).max(2);
    let off_x = (offset_x as f32 * scale).round() as i32;
    let off_y = (offset_y as f32 * scale).round() as i32;
    let vis_h = caret_h
        .min((MAX_VISUAL_CARET_H as f32 * scale).round() as i32)
        .max(2);
    let dest_x = x + off_x - px / 2;
    let dest_y = y + vis_h / 2 + off_y - px / 2;
    (dest_x, dest_y, px)
}

// ============================================================================
// 圆点光栅化（纯函数，可单测）
// ============================================================================

/// 每个像素边上取几个子采样点（S×S）
const SUBSAMPLES: i32 = 8;

/// 生成 `px`×`px` 的圆点像素，返回 **预乘 ARGB**（top-down 行序）。
///
/// - 圆心 = (px/2, px/2)，`px` 为偶数时正好落在像素边界，四向严格对称；
/// - 覆盖率用 S×S 超采样，预乘由 `a` 归一化（`c*a/255`），满足 `UpdateLayeredWindow`
///   的 `AC_SRC_ALPHA` 要求；
/// - `px <= 1` 时返回空。
pub fn render_dot_rgba(px: i32, color: u32) -> Vec<u32> {
    if px <= 1 {
        return Vec::new();
    }
    let a_src = ((color >> 24) & 0xFF) as f32;
    let r_src = ((color >> 16) & 0xFF) as f32;
    let g_src = ((color >> 8) & 0xFF) as f32;
    let b_src = (color & 0xFF) as f32;

    let c = px as f32 / 2.0;
    let r = px as f32 / 2.0;
    let half_diag = std::f32::consts::FRAC_1_SQRT_2; // 像素半对角线 ≈ 0.7071
    let step = 1.0 / SUBSAMPLES as f32;
    let total = (SUBSAMPLES * SUBSAMPLES) as f32;

    let mut out = vec![0u32; (px * px) as usize];
    for y in 0..px {
        for x in 0..px {
            let dx = x as f32 + 0.5 - c;
            let dy = y as f32 + 0.5 - c;
            let d = (dx * dx + dy * dy).sqrt();

            let coverage = if d + half_diag <= r {
                1.0
            } else if d - half_diag >= r {
                0.0
            } else {
                let mut inside = 0i32;
                for sy in 0..SUBSAMPLES {
                    for sx in 0..SUBSAMPLES {
                        let sub_x = x as f32 + (sx as f32 + 0.5) * step - c;
                        let sub_y = y as f32 + (sy as f32 + 0.5) * step - c;
                        if sub_x * sub_x + sub_y * sub_y <= r * r {
                            inside += 1;
                        }
                    }
                }
                inside as f32 / total
            };

            if coverage > 0.0 {
                let a = (a_src * coverage).round().clamp(0.0, 255.0);
                let to8 = |v: f32| ((v * a / 255.0).round().clamp(0.0, 255.0)) as u32;
                out[(y * px + x) as usize] =
                    ((a as u32) << 24) | (to8(r_src) << 16) | (to8(g_src) << 8) | to8(b_src);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha_map(px: i32, color: u32) -> String {
        let d = render_dot_rgba(px, color);
        (0..px)
            .map(|y| {
                (0..px)
                    .map(|x| match (d[(y * px + x) as usize] >> 24) & 0xFF {
                        0 => '.',
                        255 => '#',
                        v if v > 180 => '+',
                        v if v > 90 => '*',
                        _ => '-',
                    })
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn dot_is_four_way_symmetric() {
        for px in [2, 4, 8, 12, 16, 24] {
            let d = render_dot_rgba(px, 0xFFFF0000);
            let mut asym = 0;
            for y in 0..px {
                for x in 0..px {
                    let a = d[(y * px + x) as usize] >> 24;
                    let b = d[(y * px + (px - 1 - x)) as usize] >> 24;
                    let c = d[((px - 1 - y) * px + x) as usize] >> 24;
                    if a != b || a != c {
                        asym += 1;
                    }
                }
            }
            assert_eq!(asym, 0, "px={px} 应严格对称：\n{}", alpha_map(px, 0xFFFF0000));
        }
    }

    #[test]
    fn dot_is_premultiplied_and_opaque_center() {
        let px = 16;
        let d = render_dot_rgba(px, 0xFF0077FF);
        let center = d[((px / 2) * px + px / 2) as usize];
        assert_eq!(center >> 24, 0xFF, "中心必须全不透明");
        assert_eq!(center & 0xFF, 0xFF);
        for p in &d {
            let a = (p >> 24) & 0xFF;
            assert!((p >> 16) & 0xFF <= a, "R 必须 ≤ A（预乘）");
            assert!((p >> 8) & 0xFF <= a, "G 必须 ≤ A（预乘）");
            assert!((p & 0xFF) <= a, "B 必须 ≤ A（预乘）");
        }
    }

    #[test]
    fn alpha_scales_linearly() {
        // 半透明色的中心 alpha 应约等于 0x80
        let d = render_dot_rgba(16, 0x80FF0000);
        let a = (d[8 * 16 + 8] >> 24) & 0xFF;
        assert!((a as i32 - 0x80).abs() <= 1, "实际 {a:#x}");
        // 角落必须完全透明（不能出现方形底）
        assert_eq!(d[0] >> 24, 0);
        assert_eq!(d[15] >> 24, 0);
    }

    #[test]
    fn edge_has_antialias_gradient() {
        let px = 16;
        let d = render_dot_rgba(px, 0xFF00FF00);
        let partial = d
            .iter()
            .filter(|p| {
                let a = (*p >> 24) & 0xFF;
                a > 0 && a < 255
            })
            .count();
        assert!(partial >= 20, "边缘应有渐变像素，实际 {partial}");
    }

    #[test]
    fn degenerate_sizes() {
        assert!(render_dot_rgba(1, 0xFFFFFFFF).is_empty());
        assert!(render_dot_rgba(0, 0xFFFFFFFF).is_empty());
        assert_eq!(render_dot_rgba(2, 0xFFFFFFFF).len(), 4);
    }

    #[test]
    fn style_color_mapping() {
        let s = Style {
            size: 8,
            color_cn: 0xFF112233,
            color_en: 0xFF445566,
            color_caps: 0xFF778899,
            offset_x: 0,
            offset_y: 2,
        };
        assert_eq!(s.color_for(IndicatorState::Chinese), 0xFF112233);
        assert_eq!(s.color_for(IndicatorState::English), 0xFF445566);
        assert_eq!(s.color_for(IndicatorState::Caps), 0xFF778899);
    }

    #[test]
    fn line_height_does_not_shift_dot() {
        // 200% DPI：WPS 同一份 11pt 文档实测 h=65~106，夹到 24 逻辑 px(48) 后圆心相同
        let a = dot_geometry(1000, 500, 65, 192, 8, 0, 2);
        let b = dot_geometry(1000, 500, 106, 192, 8, 0, 2);
        assert_eq!(a, b, "行高变化不得移动圆点");
        // 直径 8 逻辑 → 16 物理；圆心 (1000, 500+24+4=528) → 左上 (992, 520)
        assert_eq!(a, (992, 520, 16));
    }

    #[test]
    fn normal_caret_height_still_centered() {
        // 100% DPI、h=16 的普通插入符：不夹，圆心 = y + 8
        let (dx, dy, px) = dot_geometry(100, 200, 16, 96, 8, 0, 0);
        assert_eq!((dx, dy, px), (96, 204, 8));
    }
}
