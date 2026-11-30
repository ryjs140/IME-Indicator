//! 开机自启（D8：只写 HKCU\...\Run，值名固定 `IME-Indicator`）
//!
//! 约定：
//! - 只动**当前用户**的 Run 键，不碰 HKLM、不请求提权；
//! - 值内容 = 带引号的 exe 绝对路径，路径变了算"未开启"，由设置界面重新写入；
//! - 查询与写入都即时生效，不需要重启程序，也不需要管理员。

use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE,
};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Run 键里的值名（D8 定名）
pub const VALUE_NAME: &str = "IME-Indicator";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn open_run_key(access: windows::Win32::System::Registry::REG_SAM_FLAGS) -> Option<HKEY> {
    let sub = wide(RUN_KEY);
    let mut key = HKEY::default();
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), 0, access, &mut key) };
    (rc == ERROR_SUCCESS).then_some(key)
}

/// 当前 exe 的启动命令行（带引号，兼容空格路径）
pub fn exe_command() -> Option<String> {
    let mut buf = [0u16; 1024];
    let n = unsafe { GetModuleFileNameW(None, &mut buf) };
    if n == 0 {
        return None;
    }
    let path = String::from_utf16_lossy(&buf[..n as usize]);
    Some(format!("\"{}\"", path))
}

/// Run 键里当前登记的命令行（去尾零）
fn registered_command() -> Option<String> {
    let key = open_run_key(KEY_QUERY_VALUE)?;
    let name = wide(VALUE_NAME);
    let mut ty = REG_VALUE_TYPE::default();
    let mut len: u32 = 0;
    let rc = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut ty),
            None,
            Some(&mut len),
        )
    };
    if rc != ERROR_SUCCESS || len == 0 || ty != REG_SZ {
        unsafe {
            let _ = RegCloseKey(key);
        }
        return None;
    }
    let mut data = vec![0u8; len as usize];
    let rc = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut ty),
            Some(data.as_mut_ptr()),
            Some(&mut len),
        )
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if rc != ERROR_SUCCESS {
        return None;
    }
    let units: Vec<u16> = data
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|u| *u != 0)
        .collect();
    Some(String::from_utf16_lossy(&units))
}

/// 是否已开启（值存在**且**指向当前这份 exe）
pub fn is_enabled() -> bool {
    let (Some(want), Some(have)) = (exe_command(), registered_command()) else {
        return false;
    };
    have.trim().eq_ignore_ascii_case(want.trim())
}

/// 开启 / 关闭。返回 `Err` 时带上系统错误码，界面直接提示，不静默失败。
pub fn set_enabled(on: bool) -> Result<(), String> {
    let key = open_run_key(KEY_SET_VALUE).ok_or_else(|| "打不开 HKCU Run 键".to_string())?;
    let name = wide(VALUE_NAME);
    let rc = unsafe {
        if on {
            let cmd = exe_command().ok_or_else(|| "取不到 exe 路径".to_string())?;
            let data: Vec<u8> = cmd
                .encode_utf16()
                .chain(std::iter::once(0))
                .flat_map(|u| u.to_le_bytes())
                .collect();
            RegSetValueExW(key, PCWSTR(name.as_ptr()), 0, REG_SZ, Some(&data))
        } else {
            RegDeleteValueW(key, PCWSTR(name.as_ptr()))
        }
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("写注册表失败（错误码 {}）", rc.0))
    }
}
