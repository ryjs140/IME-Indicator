//! 配置权威状态（唯一真源）
//!
//! - 读：`snapshot()` 一次 `Arc` 克隆，调用方全程无锁；持锁时间 < 10 µs。
//! - 写：`update()` 先在内存换代（version +1），磁盘写入防抖 500 ms 后由
//!   `config_watch` 线程落盘；`flush()` 为同步强制落盘（退出/重启前）。
//! - 锁纪律：**持锁期间不做任何 IO、COM、窗口操作**；写盘永远在锁外。
//! - 外部改动：`reload_if_changed()` 轮询 mtime+len，防抖 300 ms，校验失败保留旧值。
//! - 写盘：patch 回原文（保留注释/未知键）+ 临时文件 + `MoveFileExW` 原子替换。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime};

use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};

use crate::config::{self, Config};

/// 连续编辑（拖滑块）时的磁盘写入合并窗口
const WRITE_DEBOUNCE: Duration = Duration::from_millis(500);
/// 编辑器保存常是多步写，等静默后再读
const RELOAD_DEBOUNCE: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Stamp {
    mtime_ms: u128,
    len: u64,
}

fn stamp_of(path: &PathBuf) -> Option<Stamp> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_millis())
        .unwrap_or(0);
    Some(Stamp {
        mtime_ms: mtime,
        len: meta.len(),
    })
}

struct Store {
    lock: RwLock<Arc<Config>>,
    version: AtomicU64,
    /// 0 = 干净；否则为「最后一次修改」相对 START 的毫秒数
    dirty_at_ms: AtomicU64,
    last_seen: Mutex<Option<Stamp>>,
    last_error: Mutex<Option<String>>,
    path: PathBuf,
}

static STORE: OnceLock<Store> = OnceLock::new();
static START: OnceLock<Instant> = OnceLock::new();
static FIRST_RUN: AtomicBool = AtomicBool::new(false);

fn now_ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// 启动时调用一次（幂等）。返回是否首次运行（无配置文件）。
pub fn init() -> bool {
    STORE.get_or_init(|| {
        let path = config::config_path();
        let existed = path.exists();
        FIRST_RUN.store(!existed, Ordering::SeqCst);

        let (cfg, err): (Config, Option<String>) = if existed {
            match fs::read_to_string(&path) {
                Ok(text) => match config::validate_text(&text) {
                    Ok((cfg, _)) => (cfg, None),
                    Err(e) => (Config::default(), Some(format!("配置无效，暂用默认值：{e}"))),
                },
                Err(e) => (
                    Config::default(),
                    Some(format!("配置文件读取失败，暂用默认值：{e}")),
                ),
            }
        } else {
            if let Some(dir) = path.parent() {
                let _ = fs::create_dir_all(dir);
            }
            match fs::write(&path, config::generate_template()) {
                Ok(()) => (Config::default(), None),
                Err(e) => (Config::default(), Some(format!("配置文件创建失败：{e}"))),
            }
        };

        Store {
            lock: RwLock::new(Arc::new(cfg)),
            version: AtomicU64::new(1),
            dirty_at_ms: AtomicU64::new(0),
            last_seen: Mutex::new(stamp_of(&path)),
            last_error: Mutex::new(err),
            path,
        }
    });
    FIRST_RUN.load(Ordering::SeqCst)
}

#[allow(dead_code)] // M6：首启弹设置窗口
pub fn is_first_run() -> bool {
    FIRST_RUN.load(Ordering::SeqCst)
}

fn store() -> &'static Store {
    if STORE.get().is_none() {
        init();
    }
    STORE.get().unwrap()
}

/// 权威快照：一次 Arc 克隆，调用方无锁持有
pub fn snapshot() -> Arc<Config> {
    let s = store();
    s.lock.read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn version() -> u64 {
    store().version.load(Ordering::Relaxed)
}

/// 内存内更新 + 标记待写；返回新版本号。
/// `f` 里不得做 IO/COM/窗口操作（可能持锁），只改字段。
#[allow(dead_code)] // M4/M5：GUI 改配置走这里
pub fn update<F: FnOnce(&mut Config)>(f: F) -> u64 {
    let s = store();
    {
        let mut guard = s.lock.write().unwrap_or_else(|e| e.into_inner());
        let mut next = (**guard).clone();
        f(&mut next);
        clamp(&mut next);
        *guard = Arc::new(next);
    }
    let v = s.version.fetch_add(1, Ordering::SeqCst) + 1;
    s.dirty_at_ms.store(now_ms().max(1), Ordering::SeqCst);
    v
}

/// 把越界值夹到安全范围：防止 GUI 滑到 0 造成忙等、负偏移把点丢出屏幕
#[allow(dead_code)] // 由 update 调用（M4 起）
fn clamp(cfg: &mut Config) {
    cfg.poll_state_interval_ms = cfg.poll_state_interval_ms.clamp(20, 1000);
    cfg.poll_mouse_track_interval_ms = cfg.poll_mouse_track_interval_ms.clamp(5, 500);
    cfg.poll_caret_track_interval_ms = cfg.poll_caret_track_interval_ms.clamp(10, 2000);
    cfg.caret_size = cfg.caret_size.clamp(1, 64);
    cfg.mouse_size = cfg.mouse_size.clamp(1, 64);
    cfg.caret_offset_x = cfg.caret_offset_x.clamp(-200, 200);
    cfg.caret_offset_y = cfg.caret_offset_y.clamp(-200, 200);
    cfg.mouse_offset_x = cfg.mouse_offset_x.clamp(-200, 200);
    cfg.mouse_offset_y = cfg.mouse_offset_y.clamp(-200, 200);
    if cfg.caret_methods.is_empty() {
        cfg.caret_methods = Config::default().caret_methods;
    }
    if cfg.mouse_target_cursors.is_empty() {
        cfg.mouse_target_cursors = Config::default().mouse_target_cursors;
    }
}

#[allow(dead_code)] // M5：设置界面错误条
pub fn last_error() -> Option<String> {
    store()
        .last_error
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

#[allow(dead_code)] // M4：设置界面显示实际路径
pub fn config_path() -> PathBuf {
    store().path.clone()
}

/// 防抖写盘；由 `config_watch` 每 100 ms 调一次
pub fn flush_due() {
    let s = store();
    let at = s.dirty_at_ms.load(Ordering::SeqCst);
    if at == 0 {
        return;
    }
    if now_ms().saturating_sub(at) < WRITE_DEBOUNCE.as_millis() as u64 {
        return;
    }
    flush();
}

/// 同步强制落盘（退出前 / 重启前 / GUI 关窗）
pub fn flush() {
    let s = store();
    if s.dirty_at_ms.load(Ordering::SeqCst) == 0 {
        return;
    }
    let cfg = snapshot();
    let original = fs::read_to_string(&s.path).unwrap_or_else(|_| String::new());
    let base = if original.trim().is_empty() {
        config::generate_template()
    } else {
        original
    };
    let (text, changed) = config::patch_text(&base, &cfg);
    if changed == 0 {
        s.dirty_at_ms.store(0, Ordering::SeqCst);
        *s.last_seen.lock().unwrap_or_else(|e| e.into_inner()) = stamp_of(&s.path);
        return;
    }

    match write_atomic(&s.path, &text) {
        Ok(()) => {
            s.dirty_at_ms.store(0, Ordering::SeqCst);
            *s.last_seen.lock().unwrap_or_else(|e| e.into_inner()) = stamp_of(&s.path);
            *s.last_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
            log::debug!("[config] 已写盘（{changed} 个键）");
        }
        Err(e) => {
            // 失败不无限重试：清 dirty，保留内存配置，记错误等下次编辑
            s.dirty_at_ms.store(0, Ordering::SeqCst);
            let msg = format!("配置写盘失败：{e}");
            log::error!("[config] {msg}");
            *s.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg);
        }
    }
}

fn write_atomic(path: &PathBuf, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, text)?;
    let wide = |p: &PathBuf| -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        p.as_os_str().encode_wide().chain(Some(0)).collect()
    };
    let (src, dst) = (wide(&tmp), wide(path));
    let ok = unsafe {
        MoveFileExW(
            PCWSTR(src.as_ptr()),
            PCWSTR(dst.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    match ok {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(std::io::Error::other(format!("{e}")))
        }
    }
}

/// 磁盘 → 内存。返回是否发生了替换。校验失败时保留旧值并记录错误。
pub fn reload_if_changed() -> bool {
    let s = store();
    let Some(mut stamp) = stamp_of(&s.path) else {
        return false;
    };
    {
        let seen = s.last_seen.lock().unwrap_or_else(|e| e.into_inner());
        if *seen == Some(stamp) {
            return false;
        }
    }

    // 等文件稳定（编辑器保存可能多步写），最多 5 次
    for _ in 0..5 {
        std::thread::sleep(RELOAD_DEBOUNCE);
        match stamp_of(&s.path) {
            Some(next) if next == stamp => break,
            Some(next) => stamp = next,
            None => return false,
        }
    }

    let text = match fs::read_to_string(&s.path) {
        Ok(t) => t,
        Err(e) => {
            *s.last_error.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(format!("配置文件读取失败：{e}"));
            *s.last_seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(stamp);
            return false;
        }
    };

    match config::validate_text(&text) {
        Ok((cfg, _)) => {
            let same = {
                let cur = s.lock.read().unwrap_or_else(|e| e.into_inner());
                **cur == cfg
            };
            if !same {
                let mut guard = s.lock.write().unwrap_or_else(|e| e.into_inner());
                *guard = Arc::new(cfg);
                s.version.fetch_add(1, Ordering::SeqCst);
            }
            *s.last_seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(stamp);
            *s.last_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
            log::info!("[config] 已从磁盘重载（changed={})", !same);
            !same
        }
        Err(e) => {
            // 保留上一份有效配置，只记错误；last_seen 前移避免反复重试同一份坏文件
            log::error!("[config] 重载被拒：{e}");
            *s.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
            *s.last_seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(stamp);
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_keeps_values_sane() {
        let mut cfg = Config::default();
        cfg.poll_state_interval_ms = 0;
        cfg.caret_size = -5;
        cfg.caret_offset_y = 9999;
        cfg.caret_methods.clear();
        clamp(&mut cfg);
        assert_eq!(cfg.poll_state_interval_ms, 20);
        assert_eq!(cfg.caret_size, 1);
        assert_eq!(cfg.caret_offset_y, 200);
        assert!(!cfg.caret_methods.is_empty());
    }
}
