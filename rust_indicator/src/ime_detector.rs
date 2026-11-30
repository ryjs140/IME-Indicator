//! IME 状态检测模块 - 检测中英文输入模式

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::Ime::ImmGetDefaultIMEWnd;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId,
    SendMessageTimeoutW, GUITHREADINFO, SMTO_ABORTIFHUNG,
};

use crate::state::InputState;

/// IME 控制消息
const WM_IME_CONTROL: u32 = 0x283;
const IMC_GETOPENSTATUS: usize = 0x5;
const IMC_GETCONVERSIONMODE: usize = 0x1;
const IME_CMODE_NATIVE: u32 = 0x0001;

/// 获取当前焦点窗口
fn get_focused_window() -> HWND {
    unsafe {
        let fore_hwnd = GetForegroundWindow();
        if fore_hwnd.0.is_null() {
            return HWND::default();
        }

        let thread_id = GetWindowThreadProcessId(fore_hwnd, None);
        let mut gui_info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };

        if GetGUIThreadInfo(thread_id, &mut gui_info).is_ok() {
            if !gui_info.hwndFocus.0.is_null() {
                return gui_info.hwndFocus;
            }
            if !gui_info.hwndActive.0.is_null() {
                return gui_info.hwndActive;
            }
        }

        fore_hwnd
    }
}

/// 获取 IME 默认窗口句柄
fn get_ime_window(hwnd: HWND) -> HWND {
    unsafe { ImmGetDefaultIMEWnd(hwnd) }
}

/// 带超时的消息发送
fn send_message_timeout(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> Option<usize> {
    unsafe {
        let mut result: usize = 0;
        let ret = SendMessageTimeoutW(
            hwnd,
            msg,
            windows::Win32::Foundation::WPARAM(wparam),
            windows::Win32::Foundation::LPARAM(lparam),
            SMTO_ABORTIFHUNG,
            500,
            Some(&mut result),
        );
        if ret.0 != 0 {
            Some(result)
        } else {
            None
        }
    }
}

/// 检测当前输入状态：中文 / 英文 / 未知
///
/// **未知绝不等于英文**：拿不到焦点窗口、没有 IME 默认窗口、`WM_IME_CONTROL`
/// 超时或失败，全部返回 `Unknown`，由上层按「不显示」处理。
/// 只有「IME 明确处于关闭态」（open=0）和「打开但非 NATIVE」才算英文。
pub fn ime_state() -> InputState {
    let hwnd = get_focused_window();
    if hwnd.0.is_null() {
        return InputState::Unknown;
    }
    let ime_hwnd = get_ime_window(hwnd);
    if ime_hwnd.0.is_null() {
        return InputState::Unknown;
    }

    // 获取 IME 开启状态；超时/失败是「读不到」，不是英文
    let Some(open_status) = send_message_timeout(ime_hwnd, WM_IME_CONTROL, IMC_GETOPENSTATUS, 0)
    else {
        return InputState::Unknown;
    };
    if open_status == 0 {
        return InputState::English;
    }

    // 获取转换模式并检测是否包含 NATIVE 标志 (中文)
    match send_message_timeout(ime_hwnd, WM_IME_CONTROL, IMC_GETCONVERSIONMODE, 0) {
        Some(mode) if (mode as u32 & IME_CMODE_NATIVE) != 0 => InputState::Chinese,
        Some(_) => InputState::English,
        None => InputState::Unknown,
    }
}
