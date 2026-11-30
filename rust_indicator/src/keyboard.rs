//! Caps Lock 状态读取
//!
//! 实测（2026-11-30，本机 Windows 11 26200）：**后台无焦点进程**里
//! `GetKeyState(VK_CAPITAL)` 的 toggle 位跟随真实开关（0→1→0），
//! 而 `GetAsyncKeyState` 的低位是「自上次调用以来是否按过」，第二次读仍是 1，
//! 不能当开关状态用。因此这里只用 `GetKeyState`。
//!
//! Shift 临时大写不影响 toggle 位，所以按住 Shift 不会误触发 Caps 态。

use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CAPITAL};

pub fn caps_lock_on() -> bool {
    unsafe { (GetKeyState(VK_CAPITAL.0 as i32) & 1) != 0 }
}
