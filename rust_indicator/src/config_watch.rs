//! 配置文件监听线程：一个线程同时管「防抖落盘」与「外部改动重载」
//!
//! 100 ms 一拍：
//! 1. 有脏配置且静默超过 500 ms → 写盘（写盘本身在 config_store 内、锁外）；
//! 2. 磁盘 mtime/len 变了 → 等 300 ms 稳定 → 校验 → 换代（失败保留旧值）。
//!
//! 只有这一个线程碰「磁盘 → 内存」的方向，GUI 只碰「内存 → 磁盘」，不存在竞态。

use std::thread;
use std::time::Duration;

use crate::{config, config_store, logger};

pub fn spawn() {
    let _ = thread::Builder::new()
        .name("config-watch".to_string())
        .spawn(|| loop {
            config_store::flush_due();
            if config_store::reload_if_changed() {
                // 日志级别可能被外部改掉
                logger::apply_level(&config::log_level());
                log::info!("[config] 已换代到 version={}", config_store::version());
            }
            thread::sleep(Duration::from_millis(100));
        });
}
