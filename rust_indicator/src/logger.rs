use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::sync::{Mutex, OnceLock};

use log::{LevelFilter, Log, Metadata, Record};
use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::config;

static LOGGER: OnceLock<&'static FileLogger> = OnceLock::new();

/// 初始化日志（级别取 [log] level，默认 off）：off 时不建文件直接返回；
/// 否则在数据目录写单文件 latest.log，追加写；启动时超过 1MB 轮转为 latest.prev.log
/// （保留上一次会话现场，供重启后排查，不能直接删）。
/// 运行中可被 `apply_level` 改级别，不需要重启。
pub fn init() {
    apply_level(&config::log_level());
}

/// 运行时改级别：首次从 off 打开时才创建文件；之后只改 `max_level`。
/// 打开失败不 panic（原实现 panic 会让「日志目录不可写」直接打死进程）。
pub fn apply_level(level_str: &str) {
    let level: LevelFilter = level_str.parse().unwrap_or(LevelFilter::Off);
    if level == LevelFilter::Off {
        log::set_max_level(LevelFilter::Off);
        return;
    }
    if LOGGER.get().is_none() {
        match open_logger() {
            Some(l) => {
                let _ = LOGGER.set(l);
                let _ = log::set_logger(l);
            }
            None => return,
        }
    }
    log::set_max_level(level);
}

fn open_logger() -> Option<&'static FileLogger> {
    let path = config::log_path();
    if fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > 1 << 20 {
        let prev = path.with_file_name("latest.prev.log");
        let _ = fs::remove_file(&prev);
        let _ = fs::rename(&path, &prev);
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()?;
    Some(Box::leak(Box::new(FileLogger {
        file: Mutex::new(file),
    })))
}

struct FileLogger {
    file: Mutex<File>,
}

impl Log for FileLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        // 本地时间（含日期）：跨天/重启后仍能判断日志属于哪次会话
        let st = unsafe { GetLocalTime() };
        if let Ok(mut f) = self.file.lock() {
            let _ = writeln!(
                f,
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {:<5} {}",
                st.wYear,
                st.wMonth,
                st.wDay,
                st.wHour,
                st.wMinute,
                st.wSecond,
                record.level(),
                record.args()
            );
        }
    }

    fn flush(&self) {
        if let Ok(mut f) = self.file.lock() {
            let _ = f.flush();
        }
    }
}
