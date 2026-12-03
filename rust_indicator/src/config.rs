//! 配置：数据结构、默认值、TOML 解析、保注释写回、路径解析
//!
//! 设计要点（v0.11 起）：
//! - **不做「整模板重写」**。启动时缺键只在内存补默认，不落盘；用户手写的注释、
//!   未知键、键序全部保留。只有 GUI 保存 / 恢复默认 / 显式 `flush()` 才写盘，
//!   且走 `patch_text` 的「只改值、保留注释」路径 + 原子替换。
//! - 解析器仍是零依赖手写（追求体积），但对**类型错误**是严格的：
//!   `size = "abc"` 这类会让整份配置被判为非法，调用方（config_store）据此保留
//!   上一份有效配置，而不是悄悄回落到默认值。
//! - 本模块只负责「文本 ↔ 结构体」，不含全局状态；全局状态在 `config_store`。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

// ============================================================================
// 数据结构
// ============================================================================

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub poll_state_interval_ms: u64,
    pub poll_mouse_track_interval_ms: u64,
    /// caret 位置追踪间隔；VS Code 等走 MSAA COM，是检测线程的开销大头，可放宽
    pub poll_caret_track_interval_ms: u64,

    pub tray_enable: bool,

    pub caret_enable: bool,
    /// 三态显隐：中文默认隐藏（用户实际用法以英文为主）、英文与 Caps 默认显示
    pub caret_show_cn: bool,
    pub caret_show_en: bool,
    pub caret_show_caps: bool,
    pub caret_color_cn: u32,
    pub caret_color_en: u32,
    pub caret_color_caps: u32,
    pub caret_size: i32,
    pub caret_offset_x: i32,
    pub caret_offset_y: i32,
    pub caret_methods: Vec<String>,

    pub mouse_enable: bool,
    pub mouse_show_cn: bool,
    pub mouse_show_en: bool,
    pub mouse_show_caps: bool,
    pub mouse_color_cn: u32,
    pub mouse_color_en: u32,
    pub mouse_color_caps: u32,
    pub mouse_size: i32,
    pub mouse_offset_x: i32,
    pub mouse_offset_y: i32,
    pub mouse_target_cursors: Vec<u32>,

    /// 自动切换：启动时开关（运行时由托盘菜单切换）
    pub autoswitch_enable: bool,
    /// 进入输入框时切换的目标："cn" 中文 / "en" 英文（离开时恒切英文）
    pub autoswitch_enter: String,
    /// 匹配列表（通配符），空 = 不匹配任何程序
    pub autoswitch_match: Vec<String>,
    /// 排除列表（通配符），命中则该程序不自动切换
    pub autoswitch_exclude: Vec<String>,

    /// ime_comp 注入通道：匹配列表（通配符），空 = 不注入任何程序
    pub ime_comp_match: Vec<String>,
    /// ime_comp 注入通道：排除列表（通配符），命中则不注入
    pub ime_comp_exclude: Vec<String>,

    /// 日志级别：off/error/warn/info/debug/trace，写数据目录 latest.log（off 时不建文件）
    pub log_level: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            poll_state_interval_ms: 100,
            poll_mouse_track_interval_ms: 10,
            poll_caret_track_interval_ms: 50,

            tray_enable: true,

            caret_enable: true,
            caret_show_cn: false,
            caret_show_en: true,
            caret_show_caps: true,
            caret_color_cn: parse_color("#FF7800dd"),
            caret_color_en: parse_color("#0077ffdd"),
            caret_color_caps: parse_color("#FF3030dd"),
            caret_size: 8,
            caret_offset_x: 0,
            caret_offset_y: 2,
            // 实测（2026-09）：gui_info 覆盖记事本，msaa_caret 覆盖 VS Code/Edge；
            // ime_comp（2026-11）纳入 methods 调序，Zed 等自绘应用在 uia_empty_edit 之前注入；
            // uia_empty_edit 空文档兜底（2026-11）：微信空输入框全路死，补控件左上角。
            // wps_com（2026-11-30）排第一：WPS 前台时命中即短路，其他程序只多一次类名比较。
            caret_methods: default_caret_methods(),

            mouse_enable: false,
            mouse_show_cn: false,
            mouse_show_en: true,
            mouse_show_caps: true,
            mouse_color_cn: parse_color("#FF7800dd"),
            mouse_color_en: parse_color("#0077ffdd"),
            mouse_color_caps: parse_color("#FF3030dd"),
            mouse_size: 5,
            mouse_offset_x: 1,
            mouse_offset_y: 11,
            mouse_target_cursors: vec![32513, 32512],

            autoswitch_enable: false,
            autoswitch_enter: "cn".to_string(),
            autoswitch_match: vec!["*".to_string()],
            autoswitch_exclude: Vec::new(),

            // 注入只对已知受益的程序开（GPUI/Zed 类自绘应用常规检测全灭）
            ime_comp_match: vec!["zed.exe".to_string()],
            ime_comp_exclude: Vec::new(),

            log_level: "off".to_string(),
        }
    }
}

// ============================================================================
// 颜色
// ============================================================================

pub trait ConfigParseExt {
    fn parse_color(&self) -> u32;
}

impl ConfigParseExt for str {
    fn parse_color(&self) -> u32 {
        let clean = self.trim().trim_matches('"').trim_start_matches('#');
        if clean.len() >= 6 {
            let r = u32::from_str_radix(&clean[0..2], 16).unwrap_or(0);
            let g = u32::from_str_radix(&clean[2..4], 16).unwrap_or(0);
            let b = u32::from_str_radix(&clean[4..6], 16).unwrap_or(0);
            let a = if clean.len() == 8 {
                u32::from_str_radix(&clean[6..8], 16).unwrap_or(0xA0)
            } else {
                0xA0
            };
            (a << 24) | (r << 16) | (g << 8) | b
        } else {
            0xA0FF7800
        }
    }
}

pub fn parse_color(s: &str) -> u32 {
    s.parse_color()
}

/// 颜色是否可解析（6 位或 8 位十六进制）；用于校验与告警
fn color_is_valid(s: &str) -> bool {
    let clean = s.trim().trim_matches('"').trim_start_matches('#');
    (clean.len() == 6 || clean.len() == 8) && clean.chars().all(|c| c.is_ascii_hexdigit())
}

/// `#AARRGGBB` → `#RRGGBBAA`（配置与界面统一用后者，alpha 在末尾）
pub fn color_to_hex(argb: u32) -> String {
    let a = (argb >> 24) & 0xFF;
    let r = (argb >> 16) & 0xFF;
    let g = (argb >> 8) & 0xFF;
    let b = argb & 0xFF;
    format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
}

// ============================================================================
// 路径（D9：便携优先，不可写才回落用户配置目录）
// ============================================================================

/// exe 同目录（注入 payload 仍落在这里）
pub(crate) fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn probe_writable(dir: &Path) -> bool {
    let probe = dir.join(".ime_indicator_write_probe");
    match fs::write(&probe, b"1") {
        Ok(()) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// 数据目录（config.toml 与 latest.log 所在处），进程生命周期内只判定一次：
/// 1. `exe_dir()/config.toml` 已存在 → 用它（便携/老用户，绝不搬家，避免两套配置）；
/// 2. 否则 exe 目录可写 → 用它（新装便携）；
/// 3. 否则 `%APPDATA%\IME-Indicator`（装机到 Program Files 等只读位置）。
pub fn data_dir() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let portable = exe_dir();
        if portable.join("config.toml").exists() || probe_writable(&portable) {
            return portable;
        }
        let fallback = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .map(|p| p.join("IME-Indicator"))
            .unwrap_or_else(|| portable.clone());
        let _ = fs::create_dir_all(&fallback);
        fallback
    })
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.toml")
}

pub fn log_path() -> PathBuf {
    data_dir().join("latest.log")
}

/// 兼容旧调用名
pub(crate) fn get_config_path() -> PathBuf {
    config_path()
}

// ============================================================================
// 解析
// ============================================================================

/// 一行 `key = value` 的原始值（已去行内注释、未去引号）
/// 找行内注释的 `#`：引号内的 `#`（如颜色 `"#FF7800DD"`）不算注释。
fn find_inline_comment(rhs: &str) -> Option<usize> {
    let mut quote = false;
    for (i, ch) in rhs.char_indices() {
        match ch {
            '"' => quote = !quote,
            '#' if !quote => return Some(i),
            _ => {}
        }
    }
    None
}

fn strip_inline_comment(v: &str) -> &str {
    match find_inline_comment(v) {
        Some(h) => v[..h].trim(),
        None => v.trim(),
    }
}

fn parse_str_list(v: &str) -> Vec<String> {
    v.trim_matches(|c| c == '[' || c == ']')
        .split(',')
        .map(|s| s.trim().trim_matches('"').to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn unquote(v: &str) -> &str {
    v.trim().trim_matches('"')
}

/// 从文本解析配置：返回（配置，错误列表）。
/// 错误 = 值类型不合法（`size = abc`、颜色不是 6/8 位十六进制、布尔不是 true/false）。
/// 缺键不算错误，按默认值补齐（升级路径）。
pub fn parse_text(text: &str) -> (Config, Vec<String>) {
    let mut config = Config::default();
    let mut errors = Vec::new();
    let mut sections: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut cur_sec = String::new();

    for (lineno, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            cur_sec = line[1..line.len() - 1].trim().to_lowercase();
        } else if let Some((k, v)) = line.split_once('=') {
            let key = k.trim().to_lowercase();
            sections
                .entry(cur_sec.clone())
                .or_default()
                .insert(key, strip_inline_comment(v).to_string());
        } else {
            errors.push(format!("第 {} 行无法解析：{line}", lineno + 1));
        }
    }

    macro_rules! get {
        ($sec:expr, $key:expr) => {
            sections.get($sec).and_then(|m| m.get($key))
        };
    }

    macro_rules! int {
        ($sec:expr, $key:expr, $dst:expr, $ty:ty) => {
            if let Some(v) = get!($sec, $key) {
                match v.parse::<$ty>() {
                    Ok(n) => $dst = n,
                    Err(_) => errors.push(format!("[{}.{}] 不是合法整数：{v}", $sec, $key)),
                }
            }
        };
    }

    macro_rules! boolean {
        ($sec:expr, $key:expr, $dst:expr) => {
            if let Some(v) = get!($sec, $key) {
                match v.as_str() {
                    "true" => $dst = true,
                    "false" => $dst = false,
                    _ => errors.push(format!("[{}.{}] 不是 true/false：{v}", $sec, $key)),
                }
            }
        };
    }

    macro_rules! color {
        ($sec:expr, $key:expr, $dst:expr) => {
            if let Some(v) = get!($sec, $key) {
                if color_is_valid(v) {
                    $dst = v.parse_color();
                } else {
                    errors.push(format!("[{}.{}] 不是合法颜色（#RRGGBB 或 #RRGGBBAA）：{v}", $sec, $key));
                }
            }
        };
    }

    int!("poll", "state_interval_ms", config.poll_state_interval_ms, u64);
    int!("mouse", "track_interval_ms", config.poll_mouse_track_interval_ms, u64);
    int!("caret", "track_interval_ms", config.poll_caret_track_interval_ms, u64);

    boolean!("tray", "enable", config.tray_enable);

    boolean!("caret", "enable", config.caret_enable);
    boolean!("caret", "show_cn", config.caret_show_cn);
    boolean!("caret", "show_en", config.caret_show_en);
    boolean!("caret", "show_caps", config.caret_show_caps);
    color!("caret", "color_cn", config.caret_color_cn);
    color!("caret", "color_en", config.caret_color_en);
    color!("caret", "color_caps", config.caret_color_caps);
    int!("caret", "size", config.caret_size, i32);
    int!("caret", "offset_x", config.caret_offset_x, i32);
    int!("caret", "offset_y", config.caret_offset_y, i32);
    if let Some(v) = get!("caret", "methods") {
        let list = parse_str_list(v);
        if list.is_empty() {
            errors.push("[caret.methods] 不能为空（空 = 关闭全部检测通道）".into());
        } else if list == LEGACY_DEFAULT_METHODS {
            // 旧版默认清单（v0.10.0，没有 wps_com）原样保留在文件里，但内存改用新默认：
            // 与旧默认逐字相同 = 没有自定义过，只是文件生成得早。**不写盘**，
            // 用户一旦自己改过顺序/增删通道，就完全按他的来
            config.caret_methods = default_caret_methods();
        } else {
            config.caret_methods = list;
        }
    }

    boolean!("mouse", "enable", config.mouse_enable);
    boolean!("mouse", "show_cn", config.mouse_show_cn);
    boolean!("mouse", "show_en", config.mouse_show_en);
    boolean!("mouse", "show_caps", config.mouse_show_caps);
    color!("mouse", "color_cn", config.mouse_color_cn);
    color!("mouse", "color_en", config.mouse_color_en);
    color!("mouse", "color_caps", config.mouse_color_caps);
    int!("mouse", "size", config.mouse_size, i32);
    int!("mouse", "offset_x", config.mouse_offset_x, i32);
    int!("mouse", "offset_y", config.mouse_offset_y, i32);
    if let Some(v) = get!("mouse", "target_cursors") {
        let ids: Vec<u32> = v
            .trim_matches(|c| c == '[' || c == ']')
            .split(',')
            .filter_map(|s| s.trim().parse().ok())
            .collect();
        if ids.is_empty() {
            errors.push("[mouse.target_cursors] 解析为空".into());
        } else {
            config.mouse_target_cursors = ids;
        }
    }

    boolean!("autoswitch", "enable", config.autoswitch_enable);
    if let Some(v) = get!("autoswitch", "enter") {
        let s = unquote(v).to_lowercase();
        if s == "cn" || s == "en" {
            config.autoswitch_enter = s;
        } else {
            errors.push(format!("[autoswitch.enter] 只能是 cn / en：{v}"));
        }
    }
    for (key, dest) in [
        ("match", &mut config.autoswitch_match),
        ("exclude", &mut config.autoswitch_exclude),
    ] {
        if let Some(v) = get!("autoswitch", key) {
            *dest = parse_str_list(v);
        }
    }

    for (key, dest) in [
        ("match", &mut config.ime_comp_match),
        ("exclude", &mut config.ime_comp_exclude),
    ] {
        if let Some(v) = get!("ime_comp", key) {
            *dest = parse_str_list(v);
        }
    }

    if let Some(v) = get!("log", "level") {
        let s = unquote(v).to_lowercase();
        if matches!(
            s.as_str(),
            "off" | "error" | "warn" | "info" | "debug" | "trace"
        ) {
            config.log_level = s;
        } else {
            errors.push(format!("[log.level] 非法级别：{v}"));
        }
    }

    (config, errors)
}

/// 校验磁盘文本是否可作为新配置：空文件、无任何 section、值类型错误都拒绝。
/// 目的：编辑器「截断后重写」的中间态不会把配置打回默认值。
pub fn validate_text(text: &str) -> Result<(Config, Vec<String>), String> {
    if text.trim().is_empty() {
        return Err("文件为空".into());
    }
    if !text.lines().any(|l| l.trim().starts_with('[')) {
        return Err("没有任何 [section] 头，疑似文件被截断".into());
    }
    let (cfg, errors) = parse_text(text);
    if !errors.is_empty() {
        return Err(errors.join("；"));
    }
    Ok((cfg, Vec::new()))
}

// ============================================================================
// 模板与写回
// ============================================================================

pub fn generate_template() -> String {
    r##"# 输入指示器 (IME Indicator) 配置文件
# 本文件可手工编辑；改动保存后程序会自动重载，无需重启。
# 颜色格式 #RRGGBBAA（alpha 在末尾）；size/offset 为 96 DPI 逻辑像素。

[poll]
state_interval_ms = 100

[tray]
enable = true

[caret]
enable = true
show_cn = false
show_en = true
show_caps = true
color_cn = "#FF7800dd"
color_en = "#0077ffdd"
color_caps = "#FF3030dd"
size = 8
offset_x = 0
offset_y = 2
track_interval_ms = 50
# 光标检测方法及尝试顺序（可删减、可调序；不列入即不启用）
# 可选: wps_com(WPS 文字, COM 对象模型; 仅 WPS 前台生效)
#       gui_info(记事本等原生) msaa_caret(caret 对象, VS Code/Edge)
#       uia_selection(选区矩形右缘, Listary 等自绘控件)
#       ime_comp(注入读 IME 组合窗, Zed 等自绘应用; 需同时命中 [ime_comp] match)
#       uia_empty_edit(可编辑控件空文档时报控件左上角, 微信空输入框)
methods = ["wps_com", "gui_info", "msaa_caret", "uia_selection", "ime_comp", "uia_empty_edit"]

[mouse]
enable = false
show_cn = false
show_en = true
show_caps = true
color_cn = "#FF7800dd"
color_en = "#0077ffdd"
color_caps = "#FF3030dd"
size = 5
offset_x = 1
offset_y = 11
track_interval_ms = 10
target_cursors = [32513, 32512]

[autoswitch]
enable = false         # 自动切换初始开关（运行时可用托盘菜单切换）
enter = "cn"           # 进入输入框时切 "cn" 中文 / "en" 英文（离开时恒切英文）
match = ["*"]          # 匹配列表，支持通配符（* 任意段，? 单字符）
exclude = []           # 排除列表，同样支持通配符；命中则该程序不做自动切换

[ime_comp]
# 注入通道：向名单内程序注入 payload dll，在目标进程内读 IME 组合窗位置。
# 只对 GPUI/Zed 这类自绘应用有意义。需在 [caret] methods 里列入 ime_comp 才启用。
match = ["zed.exe"]    # 匹配列表，支持通配符；空列表 = 不注入任何程序
exclude = []           # 排除列表，命中则不注入

[log]
# 日志级别: off/error/warn/info/debug/trace。非 off 时写入数据目录 latest.log
level = "off"
"##
    .to_string()
}

/// 模板里的键总数（测试与「恢复默认」用）
#[allow(dead_code)] // M5：设置界面「恢复默认」校验用
pub fn template_key_count() -> usize {
    generate_template()
        .lines()
        .filter(|l| {
            let t = l.trim();
            !t.starts_with('#') && !t.starts_with('[') && t.contains('=')
        })
        .count()
}

enum Val<'a> {
    Bool(bool),
    Int(i64),
    Color(u32),
    Text(&'a str),
    List(&'a [String]),
    /// 纯数字列表（target_cursors）：`[32513, 32512]`，不能带引号
    IntList(&'a [u32]),
}

impl Val<'_> {
    fn render(&self) -> String {
        match self {
            Val::Bool(b) => if *b { "true" } else { "false" }.to_string(),
            Val::Int(n) => n.to_string(),
            Val::Color(c) => format!("\"{}\"", color_to_hex(*c)),
            Val::Text(s) => format!("\"{s}\""),
            Val::List(l) => format!(
                "[{}]",
                l.iter()
                    .map(|s| format!("\"{s}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Val::IntList(l) => format!(
                "[{}]",
                l.iter()
                    .map(|v| v.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    fn matches(&self, raw: &str) -> bool {
        match self {
            Val::Bool(b) => raw == if *b { "true" } else { "false" },
            Val::Int(n) => raw.parse::<i64>().ok() == Some(*n),
            Val::Color(c) => color_is_valid(raw) && raw.parse_color() == *c,
            Val::Text(s) => unquote(raw) == *s,
            Val::List(l) => parse_str_list(raw) == *l,
            Val::IntList(l) => {
                let ids: Vec<u32> = raw
                    .trim_matches(|c| c == '[' || c == ']')
                    .split(',')
                    .filter_map(|s| s.trim().parse().ok())
                    .collect();
                ids == *l
            }
        }
    }
}

/// 模板顺序的 (section, key, value)；写回时按此顺序补缺键
fn entries<'a>(cfg: &'a Config, _cursor_strs: &'a [String]) -> Vec<(&'static str, &'static str, Val<'a>)> {
    vec![
        ("poll", "state_interval_ms", Val::Int(cfg.poll_state_interval_ms as i64)),
        ("tray", "enable", Val::Bool(cfg.tray_enable)),
        ("caret", "enable", Val::Bool(cfg.caret_enable)),
        ("caret", "show_cn", Val::Bool(cfg.caret_show_cn)),
        ("caret", "show_en", Val::Bool(cfg.caret_show_en)),
        ("caret", "show_caps", Val::Bool(cfg.caret_show_caps)),
        ("caret", "color_cn", Val::Color(cfg.caret_color_cn)),
        ("caret", "color_en", Val::Color(cfg.caret_color_en)),
        ("caret", "color_caps", Val::Color(cfg.caret_color_caps)),
        ("caret", "size", Val::Int(cfg.caret_size as i64)),
        ("caret", "offset_x", Val::Int(cfg.caret_offset_x as i64)),
        ("caret", "offset_y", Val::Int(cfg.caret_offset_y as i64)),
        ("caret", "track_interval_ms", Val::Int(cfg.poll_caret_track_interval_ms as i64)),
        ("caret", "methods", Val::List(&cfg.caret_methods)),
        ("mouse", "enable", Val::Bool(cfg.mouse_enable)),
        ("mouse", "show_cn", Val::Bool(cfg.mouse_show_cn)),
        ("mouse", "show_en", Val::Bool(cfg.mouse_show_en)),
        ("mouse", "show_caps", Val::Bool(cfg.mouse_show_caps)),
        ("mouse", "color_cn", Val::Color(cfg.mouse_color_cn)),
        ("mouse", "color_en", Val::Color(cfg.mouse_color_en)),
        ("mouse", "color_caps", Val::Color(cfg.mouse_color_caps)),
        ("mouse", "size", Val::Int(cfg.mouse_size as i64)),
        ("mouse", "offset_x", Val::Int(cfg.mouse_offset_x as i64)),
        ("mouse", "offset_y", Val::Int(cfg.mouse_offset_y as i64)),
        ("mouse", "target_cursors", Val::IntList(&cfg.mouse_target_cursors)),
        ("mouse", "track_interval_ms", Val::Int(cfg.poll_mouse_track_interval_ms as i64)),
        ("autoswitch", "enable", Val::Bool(cfg.autoswitch_enable)),
        ("autoswitch", "enter", Val::Text(&cfg.autoswitch_enter)),
        ("autoswitch", "match", Val::List(&cfg.autoswitch_match)),
        ("autoswitch", "exclude", Val::List(&cfg.autoswitch_exclude)),
        ("ime_comp", "match", Val::List(&cfg.ime_comp_match)),
        ("ime_comp", "exclude", Val::List(&cfg.ime_comp_exclude)),
        ("log", "level", Val::Text(&cfg.log_level)),
    ]
}

/// 把配置 patch 回原始文本：只改「值不同」的键，缺键插到所属 section 末尾，
/// section 不存在则追加；注释、未知键、键序、行尾风格全部保留。
/// 返回（新文本，实际改动行数）。
pub fn patch_text(original: &str, cfg: &Config) -> (String, usize) {
    let eol = if original.contains("\r\n") { "\r\n" } else { "\n" };
    let ended_with_eol = original.ends_with('\n');
    let mut lines: Vec<String> = original
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect();
    if ended_with_eol && lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }

    // 扫描：键位置 + section 范围（header 行号，最后一行内容行号）
    let mut key_at: HashMap<(String, String), usize> = HashMap::new();
    let mut sec_range: HashMap<String, (usize, usize)> = HashMap::new();
    let mut cur = String::new();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            cur = t[1..t.len() - 1].trim().to_lowercase();
            sec_range.insert(cur.clone(), (i, i));
            continue;
        }
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some((k, _)) = t.split_once('=') {
            key_at
                .entry((cur.clone(), k.trim().to_lowercase()))
                .or_insert(i);
            if let Some(r) = sec_range.get_mut(&cur) {
                r.1 = i;
            }
        }
    }

    let mut replaced: HashMap<usize, String> = HashMap::new();
    let mut inserted: HashMap<usize, Vec<String>> = HashMap::new();
    let mut appended: Vec<(String, Vec<String>)> = Vec::new();
    let mut changed = 0usize;

    for (sec, key, val) in entries(cfg, &[]) {
        let rendered = val.render();
        match key_at.get(&(sec.to_string(), key.to_string())) {
            Some(&idx) => {
                let line = &lines[idx];
                let (lhs, rhs) = line.split_once('=').unwrap();
                let raw = strip_inline_comment(rhs);
                if val.matches(raw) {
                    continue;
                }
                // 保留行尾注释（连同值与原注释之间的空白一起保留）
                let comment = match find_inline_comment(rhs) {
                    Some(h) => {
                        let before = &rhs[..h];
                        let gap = &before[before.trim_end().len()..];
                        let gap = if gap.is_empty() { " " } else { gap };
                        format!("{gap}{}", &rhs[h..])
                    }
                    None => String::new(),
                };
                replaced.insert(idx, format!("{}= {}{}", lhs, rendered, comment));
                changed += 1;
            }
            None => {
                let new_line = format!("{key} = {rendered}");
                match sec_range.get(sec) {
                    Some(&(_, end)) => inserted.entry(end).or_default().push(new_line),
                    None => {
                        if let Some(entry) = appended.iter_mut().find(|(s, _)| s == sec) {
                            entry.1.push(new_line);
                        } else {
                            appended.push((sec.to_string(), vec![new_line]));
                        }
                    }
                }
                changed += 1;
            }
        }
    }

    let mut out: Vec<String> = Vec::with_capacity(lines.len() + 8);
    for (i, line) in lines.iter().enumerate() {
        out.push(replaced.get(&i).cloned().unwrap_or_else(|| line.clone()));
        if let Some(add) = inserted.get(&i) {
            out.extend(add.iter().cloned());
        }
    }
    for (sec, keys) in appended {
        if !out.last().is_some_and(|l| l.trim().is_empty()) {
            out.push(String::new());
        }
        out.push(format!("[{sec}]"));
        out.extend(keys);
    }

    let mut text = out.join(eol);
    if ended_with_eol || !original.is_empty() {
        text.push_str(eol);
    }
    (text, changed)
}

// ============================================================================
// 全局访问（权威状态在 config_store）
// ============================================================================

/// 旧版（v0.10.0）的默认 methods 清单：逐字相同视为"没自定义过"，内存升级为新默认
const LEGACY_DEFAULT_METHODS: [&str; 5] = [
    "gui_info",
    "msaa_caret",
    "uia_selection",
    "ime_comp",
    "uia_empty_edit",
];

/// 当前默认检测链（wps_com 置首）
fn default_caret_methods() -> Vec<String> {
    [
        "wps_com",
        "gui_info",
        "msaa_caret",
        "uia_selection",
        "ime_comp",
        "uia_empty_edit",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

pub fn get() -> Arc<Config> {
    crate::config_store::snapshot()
}

/// 鼠标跟随线程的轮询间隔（每拍都要读，独立保留）
pub fn mouse_track_poll_interval_ms() -> u64 {
    get().poll_mouse_track_interval_ms
}
pub fn tray_enable() -> bool {
    get().tray_enable
}
pub fn autoswitch_enable() -> bool {
    get().autoswitch_enable
}
pub fn log_level() -> String {
    get().log_level.clone()
}

/// 通配符匹配：* 任意段，? 单字符，大小写不敏感
pub fn glob_match(pattern: &str, text: &str) -> bool {
    fn rec(p: &[u8], t: &[u8]) -> bool {
        match p.first() {
            None => t.is_empty(),
            Some(b'*') => (0..=t.len()).any(|i| rec(&p[1..], &t[i..])),
            Some(b'?') => !t.is_empty() && rec(&p[1..], &t[1..]),
            Some(&c) => t.first() == Some(&c) && rec(&p[1..], &t[1..]),
        }
    }
    rec(pattern.to_lowercase().as_bytes(), text.to_lowercase().as_bytes())
}

/// 自动切换的按程序过滤（纯逻辑）：进程名需命中 match（空列表 = 不匹配任何程序）且不命中 exclude
pub fn list_allows(exe: &str, match_list: &[String], exclude_list: &[String]) -> bool {
    !exclude_list.iter().any(|p| glob_match(p, exe))
        && match_list.iter().any(|p| glob_match(p, exe))
}

/// 按当前配置过滤前台程序
pub fn autoswitch_allows(exe: &str) -> bool {
    let cfg = get();
    list_allows(exe, &cfg.autoswitch_match, &cfg.autoswitch_exclude)
}

/// ime_comp 注入通道的按程序过滤
pub fn ime_comp_allows(exe: &str) -> bool {
    let cfg = get();
    list_allows(exe, &cfg.ime_comp_match, &cfg.ime_comp_exclude)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_has_33_keys() {
        assert_eq!(template_key_count(), 33);
        let (cfg, errors) = parse_text(&generate_template());
        assert!(errors.is_empty(), "模板必须自洽：{errors:?}");
        assert_eq!(cfg.caret_size, 8);
        assert_eq!(cfg.caret_offset_y, 2);
        assert!(!cfg.caret_show_cn);
        assert!(cfg.caret_show_en);
        assert!(cfg.caret_show_caps);
        assert!(!cfg.mouse_enable);
        assert!(!cfg.autoswitch_enable);
        assert_eq!(cfg.caret_methods.first().unwrap(), "wps_com");
    }

    #[test]
    fn patch_preserves_comments_and_unknown_keys() {
        // 从模板出发：插入一行自定义注释与一个未知键，再改一个值
        let original = generate_template()
            .replace(
                "size = 8\n",
                "size = 8    # 我觉得 8 好看\nmy_custom = \"keep me\"\n",
            );
        let original = format!("# 顶部注释\n{original}");
        let (mut cfg, _) = parse_text(&original);
        cfg.caret_size = 10;

        let (patched, changed) = patch_text(&original, &cfg);
        assert_eq!(changed, 1, "只应改 size 一行：\n{patched}");
        assert!(patched.starts_with("# 顶部注释"));
        assert!(patched.contains("size = 10    # 我觉得 8 好看"));
        assert!(patched.contains("my_custom = \"keep me\""));
        // 其余键必须原样，不得被格式化重写
        assert!(patched.contains("[log]\n# 日志级别: off/error/warn/info/debug/trace。非 off 时写入数据目录 latest.log\nlevel = \"off\""));
    }

    #[test]
    fn patch_color_keeps_quoted_hash_intact() {
        // 颜色值内含 `#`，不能被误判为行内注释（历史 bug：改色会把旧值拼在行尾）
        let original = generate_template().replacen(
            "color_cn = \"#FF7800dd\"\n",
            "color_cn = \"#FF7800dd\"  # 中文色\n",
            1,
        );
        let (mut cfg, errors) = parse_text(&original);
        assert!(errors.is_empty());
        cfg.caret_color_cn = 0xFFFF0000;
        let (patched, changed) = patch_text(&original, &cfg);
        assert_eq!(changed, 1, "{patched}");
        assert!(patched.contains("color_cn = \"#FF0000FF\"  # 中文色"), "{patched}");
        // 再 patch 一次必须幂等
        let (cfg2, _) = parse_text(&patched);
        let (again, changed2) = patch_text(&patched, &cfg2);
        assert_eq!(changed2, 0);
        assert_eq!(again, patched);
    }

    #[test]
    fn patch_is_idempotent_when_nothing_changed() {
        let original = generate_template();
        let (cfg, _) = parse_text(&original);
        let (patched, changed) = patch_text(&original, &cfg);
        assert_eq!(changed, 0);
        assert_eq!(patched, original);
    }

    #[test]
    fn patch_inserts_missing_keys_into_section() {
        let original = "[caret]\nenable = true\n\n[log]\nlevel = \"off\"\n";
        let (mut cfg, _) = parse_text(original);
        cfg.caret_size = 9;
        let (patched, changed) = patch_text(original, &cfg);
        assert!(changed > 1);
        let caret_block: Vec<&str> = patched
            .split("[log]")
            .next()
            .unwrap()
            .lines()
            .collect();
        assert!(caret_block.iter().any(|l| l.starts_with("size = 9")));
    }

    #[test]
    fn patch_preserves_crlf() {
        let original = "[caret]\r\nsize = 5\r\n";
        let (mut cfg, _) = parse_text(original);
        cfg.caret_size = 7;
        let (patched, _) = patch_text(original, &cfg);
        assert!(patched.contains("size = 7\r\n"));
        assert!(!patched.contains("\n\n"), "不得混入裸 LF：{patched:?}");
    }

    #[test]
    fn invalid_values_are_rejected_not_defaulted() {
        assert!(validate_text("").is_err());
        assert!(validate_text("# 只有注释\n").is_err());
        assert!(validate_text("[caret]\nsize = abc\n").is_err());
        assert!(validate_text("[caret]\ncolor_cn = \"red\"\n").is_err());
        assert!(validate_text("[caret]\nenable = yes\n").is_err());
        // 合法：缺键不算错
        assert!(validate_text("[caret]\nenable = true\n").is_ok());
    }

    #[test]
    fn colors_parse_both_forms() {
        assert_eq!(color_to_hex(parse_color("#FF7800DD")), "#FF7800DD");
        // 6 位默认 alpha = A0
        assert_eq!(color_to_hex(parse_color("#0077ff")), "#0077FFA0");
        assert!(color_is_valid("#0077ffdd"));
        assert!(!color_is_valid("#0077f"));
        assert!(!color_is_valid("blue"));
    }

    #[test]
    fn upgrade_keeps_all_existing_values() {
        // 旧版 27 键配置（没有三态新键）
        let old = r##"[caret]
enable = true
color_cn = "#FF7800dd"
color_en = "#0077ffdd"
size = 5
offset_x = 0
offset_y = 0
show_en = true
methods = ["gui_info"]

[mouse]
enable = true
size = 4
"##;
        let (cfg, errors) = parse_text(old);
        assert!(errors.is_empty());
        assert_eq!(cfg.caret_size, 5, "升级不得覆盖用户已有值");
        assert_eq!(cfg.mouse_size, 4);
        assert!(cfg.mouse_enable);
        // 缺失的新键走内存默认
        assert!(!cfg.caret_show_cn);
        assert!(cfg.caret_show_caps);
        assert_eq!(cfg.caret_methods, vec!["gui_info".to_string()]);
    }

    #[test]
    fn legacy_default_methods_migrate_in_memory_only() {
        // 旧默认清单逐字相同 → 视为"没自定义过"，内存升级为含 wps_com 的新默认
        let text = generate_template().replace(
            r#"methods = ["wps_com", "gui_info", "msaa_caret", "uia_selection", "ime_comp", "uia_empty_edit"]"#,
            r#"methods = ["gui_info", "msaa_caret", "uia_selection", "ime_comp", "uia_empty_edit"]"#,
        );
        let (cfg, errors) = parse_text(&text);
        assert!(errors.is_empty());
        assert_eq!(cfg.caret_methods.first().unwrap(), "wps_com");

        // 只把 wps_com 删掉（顺序有别）属于自定义，原样保留
        let custom = generate_template().replace(
            r#"["wps_com", "gui_info", "msaa_caret", "uia_selection", "ime_comp", "uia_empty_edit"]"#,
            r#"["msaa_caret", "gui_info", "uia_selection", "ime_comp", "uia_empty_edit"]"#,
        );
        let (cfg2, _) = parse_text(&custom);
        assert_eq!(cfg2.caret_methods.first().unwrap(), "msaa_caret");
        assert!(!cfg2.caret_methods.iter().any(|m| m == "wps_com"));
    }

    #[test]
    fn glob_and_list_allows() {
        assert!(glob_match("*.exe", "photoshop.exe"));
        assert!(glob_match("windows*.exe", "WindowsTerminal.exe"));
        assert!(!glob_match("*.exe", "photoshop"));
        assert!(glob_match("notepad.ex?", "notepad.exe"));

        let m = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(!list_allows("anything.exe", &[], &[]));
        assert!(list_allows("anything.exe", &m(&["*"]), &[]));
        assert!(list_allows("notepad.exe", &m(&["*.exe"]), &[]));
        assert!(!list_allows("chrome.exe", &m(&["notepad.exe"]), &[]));
        assert!(!list_allows("photoshop.exe", &m(&["*.exe"]), &m(&["photo*"])));
    }
}
