//! 静默故障取证：生命周期日志 + 未处理异常崩溃日志/minidump。
//!
//! 背景：Windows Error Reporting 服务被关闭时，访问违例等原生崩溃不会在事件查看器
//! 留下 1000/1001 记录；本项目又常驻数小时，必须自己留下现场。
//!
//! - `lifecycle.log`：与 `[log] level` 无关，启动/每分钟心跳/退出/崩溃都写，
//!   用于判断"最后一次活着是什么时候"；超过 512KB 时轮转为 `lifecycle.prev.log`。
//! - `crash.log` + `crash-<epoch>.dmp`：未处理异常现场（栈溢出不会走这里）。

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{BOOL, CloseHandle, HANDLE};
use windows::Win32::System::Diagnostics::Debug::{
    MiniDumpWithDataSegs, MiniDumpWriteDump, SetUnhandledExceptionFilter, EXCEPTION_POINTERS,
    MINIDUMP_EXCEPTION_INFORMATION,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, GetExitCodeProcess, OpenProcess,
    WaitForSingleObject, PROCESS_ACCESS_RIGHTS, PROCESS_QUERY_LIMITED_INFORMATION,
};

static LIFE: OnceLock<Mutex<File>> = OnceLock::new();

fn data_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

fn now_string() -> String {
    let st = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

fn life_file() -> Option<&'static Mutex<File>> {
    if let Some(f) = LIFE.get() {
        return Some(f);
    }
    let path = data_dir().join("lifecycle.log");
    if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > 512 * 1024 {
        let prev = data_dir().join("lifecycle.prev.log");
        let _ = std::fs::remove_file(&prev);
        let _ = std::fs::rename(&path, &prev);
    }
    let file = OpenOptions::new().create(true).append(true).open(path).ok()?;
    let _ = LIFE.set(Mutex::new(file));
    LIFE.get()
}

/// 生命周期日志：不依赖 `[log] level`，始终写（失败静默）
pub fn lifecycle(msg: &str) {
    if let Some(f) = life_file() {
        if let Ok(mut f) = f.lock() {
            let _ = writeln!(f, "{} {}", now_string(), msg);
            let _ = f.flush();
        }
    }
}

unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
    // 0 = EXCEPTION_CONTINUE_SEARCH：写完现场仍交给系统默认处理
    if info.is_null() {
        return 0;
    }
    let record = (*info).ExceptionRecord;
    if record.is_null() {
        return 0;
    }
    let code = (*record).ExceptionCode.0;
    let addr = (*record).ExceptionAddress;
    let dir = data_dir();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let line = format!(
        "[crash] {} pid={} tid={} code={code:#010X} address={addr:p}\n",
        now_string(),
        GetCurrentProcessId(),
        GetCurrentThreadId()
    );
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("crash.log"))
    {
        let _ = f.write_all(line.as_bytes());
        let _ = f.flush();
    }
    lifecycle(&format!(
        "CRASH code={code:#010X} address={addr:p} dump=crash-{stamp}.dmp"
    ));

    // minidump：DataSegs，体积可控且足够看栈
    if let Ok(file) = File::create(dir.join(format!("crash-{stamp}.dmp"))) {
        let mei = MINIDUMP_EXCEPTION_INFORMATION {
            ThreadId: GetCurrentThreadId(),
            ExceptionPointers: info as *mut EXCEPTION_POINTERS,
            ClientPointers: BOOL(0),
        };
        let _ = MiniDumpWriteDump(
            GetCurrentProcess(),
            GetCurrentProcessId(),
            HANDLE(file.as_raw_handle() as _),
            MiniDumpWithDataSegs,
            Some(&mei),
            None,
            None,
        );
    }
    0
}

pub fn install() {
    unsafe {
        let _ = SetUnhandledExceptionFilter(Some(filter));
    }
}

/// 看门狗：主进程退出时记录退出码。
/// 崩溃（含 fail-fast/栈溢出，绕过 SetUnhandledExceptionFilter 的情况）退出码是 NTSTATUS
/// （如 0xC0000005/0xC0000409）；被外部 TerminateProcess 则是 1/0 等自定义码。
/// 用同一 exe 的 `--watchdog <pid>` 模式实现，不额外分发文件。
pub fn spawn_watchdog() {
    let Ok(exe) = std::env::current_exe() else { return };
    let pid = std::process::id();
    match Command::new(exe)
        .arg("--watchdog")
        .arg(pid.to_string())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn()
    {
        Ok(_) => lifecycle(&format!("WATCHDOG spawned target={pid}")),
        Err(e) => lifecycle(&format!("WATCHDOG spawn-failed target={pid} err={e}")),
    }
}

pub fn run_watchdog(target: u32) {
    lifecycle(&format!("WATCHDOG start target={target}"));
    let handle = unsafe {
        OpenProcess(
            PROCESS_ACCESS_RIGHTS(0x0010_0000) | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            target,
        )
    };
    let Ok(handle) = handle else {
        lifecycle(&format!("WATCHDOG open-failed target={target}"));
        return;
    };
    unsafe {
        let _ = WaitForSingleObject(handle, u32::MAX);
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code).is_ok();
        let _ = CloseHandle(handle);
        if !ok {
            lifecycle(&format!("WATCHDOG query-failed target={target}"));
            return;
        }
        let kind = if code == 0 {
            "normal"
        } else if code == 0xFFFF_FFFF || code == 1 {
            // PowerShell Stop-Process 用 TerminateProcess(handle, -1)，taskkill 用 1
            "terminated"
        } else if code & 0xC000_0000 == 0xC000_0000 {
            "crash-ntstatus"
        } else {
            "terminated"
        };
        lifecycle(&format!(
            "WATCHDOG target={target} exit_code={code:#010X} kind={kind}"
        ));
    }
}
