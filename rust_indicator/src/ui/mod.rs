//! 设置窗 UI 基础设施：主题、自绘控件、颜色选择。

pub mod color_picker;
pub mod theme;
pub mod widgets;

/// 全局主题：设置窗及其子控件都在托盘主线程，单线程独占
static mut THEME: Option<theme::Theme> = None;

#[allow(static_mut_refs)]
pub unsafe fn theme() -> &'static theme::Theme {
    THEME.as_ref().expect("theme not initialized")
}

pub unsafe fn set_theme(t: theme::Theme) {
    THEME = Some(t);
}

#[allow(static_mut_refs)]
pub unsafe fn theme_mut() -> &'static mut theme::Theme {
    THEME.as_mut().expect("theme not initialized")
}

pub unsafe fn clear_theme() {
    THEME = None;
}
