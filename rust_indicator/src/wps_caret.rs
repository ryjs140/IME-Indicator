//! WPS 文字（Writer）插入符位置 —— COM 对象模型通道
//!
//! 为什么必须走 COM：WPS 12 的正文控件 `_WwG` 对四条通用通道全部失明（2026-11-30 实测）：
//! `GetGUIThreadInfo.hwndCaret = 0x0`；`OBJID_CARET` 有壳无体（accLocation 返回 S_FALSE +
//! 零矩形）；`_WwB` 子树 45 个节点里支持 TextPattern 的为 0；`ImmGetContext(_WwG) = 0`（走 TSF）。
//! **严禁用鼠标坐标冒充插入符**（用户明确约束）。
//!
//! COM 链（与参考实现 dsqm/IMEIndicator 的关键差异，均在本机 WPS 12.1.0.29690 上验证）：
//! `CLSIDFromProgID("KWPS.Application") → GetActiveObject`
//! `→ Application.ActiveDocument → Document.ActiveWindow → Window.Selection → Selection.Range`
//! `→ Window.GetPoint(Left, Top, Width, Height, Range)`。
//! 注意：`Application.Selection` / `Application.ActiveWindow` 在 WPS 12 上都返回 `E_FAIL`，
//! **必须**从 `Document.ActiveWindow` 走；`GetPoint` 返回的是**屏幕物理像素**（窗口平移
//! +200/+120 时返回值同量平移，实测）；完整取位 4.9 ms。
//!
//! 线程模型（D5）：COM 调用全部放在一个**常驻 STA 线程**里，检测线程只做「发请求 + 等 120 ms」，
//! 超时即放弃并 `CoCancelCall` 取消挂起的调用，迟到结果按序号丢弃。连续 3 次超时就熔断 2 s，
//! 期间不再发请求——不会无限拉线程、不强杀线程、不无限重试。只有第一次真正需要时才建线程。

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use windows::core::{imp, Interface, GUID, IUnknown, PCWSTR, VARIANT};
use windows::Win32::System::Com::{
    CoCancelCall, CoEnableCallCancellation, CoInitializeEx, CoUninitialize, CLSIDFromProgID,
    DISPATCH_METHOD, DISPATCH_PROPERTYGET, DISPPARAMS, IDispatch, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Ole::GetActiveObject;
use windows::Win32::System::Threading::GetCurrentThreadId;

/// WPS Writer 的 ProgID
const PROGID: &str = "KWPS.Application";

/// 前台进程名（不区分大小写）
const WPS_EXE: &str = "wps.exe";

/// 单次等待上限：实测完整取位 4.9 ms，120 ms 已是宽容值
const QUERY_TIMEOUT_MS: u64 = 120;

/// 连续超时几次熔断
const TIMEOUT_LIMIT: u32 = 3;

/// 熔断时长
const BREAK_MS: u64 = 2_000;

/// 选区宽度超过它就不认作「折叠的插入符」（物理像素）
const MAX_CARET_WIDTH: i32 = 8;

/// 传输层故障（超时/断连）时允许沿用旧位置的时长：短于它就别让点闪没
const STICKY_MS: u64 = 300;

/// VT_DISPATCH（windows-core 的 imp 里没有这个常量）
const VT_DISPATCH: u16 = 9;

// ============================================================================
// 对外接口
// ============================================================================

/// 取 WPS 文字插入符位置 (left, top, height)，屏幕物理像素；不适用时返回 None
///
/// 只在**前台是 WPS 文字**时才尝试（这条名单是安全边界，与 `methods` 顺序相互独立）。
pub fn caret() -> Option<(i32, i32, i32)> {
    if !is_wps_foreground() {
        return None;
    }
    let client = client();
    if now_ms() < client.break_until.load(Ordering::Relaxed) {
        // 熔断期：能顶就顶一会儿，否则点会在 2 s 里整颗消失
        return client.sticky();
    }

    let seq = client.seq.fetch_add(1, Ordering::Relaxed) + 1;
    if client.tx.send(Req { seq }).is_err() {
        return None;
    }

    let deadline = Instant::now() + Duration::from_millis(QUERY_TIMEOUT_MS);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let guard = client.rx.lock().ok();
        let Some(rx) = guard.as_deref() else { return None };
        match rx.recv_timeout(left) {
            Ok(res) if res.seq == seq => {
                client.timeouts.store(0, Ordering::Relaxed);
                if let Some(pos) = res.pos {
                    client.set_good(pos);
                }
                return res.pos;
            }
            // 迟到/过期的响应：序号对不上，丢弃继续等
            Ok(_) => continue,
            Err(RecvTimeoutError::Timeout) => {
                let n = client.timeouts.fetch_add(1, Ordering::Relaxed) + 1;
                log::debug!("[wps_com] 单次超时 {} ms（第 {} 次）", QUERY_TIMEOUT_MS, n);
                if n >= TIMEOUT_LIMIT {
                    client
                        .break_until
                        .store(now_ms() + BREAK_MS, Ordering::Relaxed);
                    // 取消挂在 worker 线程上的调用（worker 侧已 CoEnableCallCancellation）
                    unsafe {
                        let _ = CoCancelCall(WORKER_TID.load(Ordering::Relaxed), 0);
                    }
                    log::warn!("[wps_com] 连续超时，熔断 2s");
                }
                return client.sticky();
            }
            Err(RecvTimeoutError::Disconnected) => return client.sticky(),
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 前台是不是 WPS 文字
fn is_wps_foreground() -> bool {
    crate::ime_switcher::foreground_exe()
        .map(|e| e.eq_ignore_ascii_case(WPS_EXE))
        .unwrap_or(false)
}

// ============================================================================
// 常驻 STA 线程
// ============================================================================

struct Req {
    seq: u64,
}

struct Res {
    seq: u64,
    pos: Option<(i32, i32, i32)>,
}

struct Client {
    tx: Sender<Req>,
    rx: Mutex<Receiver<Res>>,
    seq: AtomicU64,
    timeouts: AtomicU32,
    break_until: AtomicU64,
    /// 最近一次成功的位置 + 时间戳。只用于**超时/熔断**这种传输层故障时顶上，
    /// 避免 WPS 偶尔一次调用卡住就把整颗点闪没；语义性失败（无文档、选区）不顶。
    last_good: Mutex<Option<((i32, i32, i32), u64)>>,
}

impl Client {
    fn sticky(&self) -> Option<(i32, i32, i32)> {
        let g = self.last_good.lock().ok()?;
        match *g {
            Some((pos, t)) if now_ms().saturating_sub(t) <= STICKY_MS => Some(pos),
            _ => None,
        }
    }

    fn set_good(&self, pos: (i32, i32, i32)) {
        if let Ok(mut g) = self.last_good.lock() {
            *g = Some((pos, now_ms()));
        }
    }
}

static WORKER_TID: AtomicU32 = AtomicU32::new(0);

fn client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        let (req_tx, req_rx) = channel::<Req>();
        let (res_tx, res_rx) = channel::<Res>();
        let _ = thread::Builder::new()
            .name("wps-com".into())
            .spawn(move || worker(req_rx, res_tx));
        Client {
            tx: req_tx,
            rx: Mutex::new(res_rx),
            seq: AtomicU64::new(0),
            timeouts: AtomicU32::new(0),
            break_until: AtomicU64::new(0),
            last_good: Mutex::new(None),
        }
    })
}

fn worker(rx: Receiver<Req>, tx: Sender<Res>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // 允许别的线程用 CoCancelCall 取消本线程的挂起调用
        let _ = CoEnableCallCancellation(None);
    }
    WORKER_TID.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);

    let mut app: Option<IDispatch> = None;
    while let Ok(req) = rx.recv() {
        let pos = query(&mut app);
        if tx.send(Res { seq: req.seq, pos }).is_err() {
            break;
        }
    }
    unsafe { CoUninitialize() };
}

// ============================================================================
// COM 调用
// ============================================================================

fn query(app: &mut Option<IDispatch>) -> Option<(i32, i32, i32)> {
    let root = match app.clone() {
        Some(a) => a,
        None => {
            let a = match acquire_app() {
                Some(a) => a,
                None => {
                    log::debug!("[wps_com] GetActiveObject 失败（WPS 可能正在退出/无实例）");
                    return None;
                }
            };
            *app = Some(a.clone());
            a
        }
    };

    // ActiveDocument 失败 = 没有打开的文档（或 WPS 已退出，缓存失效）
    let doc = match get_disp(&root, "ActiveDocument") {
        Some(d) => d,
        None => {
            *app = None;
            log::debug!("[wps_com] ActiveDocument 不可用（无文档或缓存失效）");
            return None;
        }
    };
    // WPS 12 上 Application.ActiveWindow / Application.Selection 都返回 E_FAIL，
    // 必须从 Document 往下走。文档窗口不是前台时 `ActiveWindow` 也可能失败，
    // 再退一步用 `Windows.Item(1)`（集合里的第一个窗口，就是文档窗口本身）
    let win = match get_disp(&doc, "ActiveWindow")
        .or_else(|| get_disp(&doc, "Windows").and_then(|ws| get_disp_index(&ws, "Item", 1)))
    {
        Some(w) => w,
        None => {
            log::debug!("[wps_com] ActiveWindow / Windows.Item(1) 都拿不到");
            return None;
        }
    };
    let sel = match get_disp(&win, "Selection") {
        Some(s) => s,
        None => {
            log::debug!("[wps_com] Window.Selection 拿不到");
            return None;
        }
    };
    let range = match get_disp(&sel, "Range") {
        Some(r) => r,
        None => {
            log::debug!("[wps_com] Selection.Range 拿不到");
            return None;
        }
    };

    let (left, top, width, height) = match get_point(&win, &range) {
        Some(v) => v,
        None => {
            log::debug!("[wps_com] GetPoint 调用失败");
            return None;
        }
    };
    // 折叠光标：WPS 实测 Width 可能为 0、Height 是行高（200% DPI 下约 65~106）；
    // 宽出一截说明是选区，不当作插入符
    if !(-1..=MAX_CARET_WIDTH).contains(&width) || height <= 0 || height > 400 {
        log::debug!("[wps_com] 判定失败 w={} h={}", width, height);
        return None;
    }
    Some((left, top, height))
}

/// 取正在运行的 WPS 实例（**不**做 CoCreateInstance：拉起一个新的空 WPS 没有意义）
fn acquire_app() -> Option<IDispatch> {
    let progid: Vec<u16> = PROGID.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let clsid = CLSIDFromProgID(PCWSTR(progid.as_ptr())).ok()?;
        let mut unk: Option<IUnknown> = None;
        GetActiveObject(&clsid, None, &mut unk).ok()?;
        unk?.cast::<IDispatch>().ok()
    }
}

/// 属性取值 → IDispatch
fn get_disp(obj: &IDispatch, name: &str) -> Option<IDispatch> {
    unsafe {
        let dispid = dispid_of(obj, name)?;
        let params = DISPPARAMS::default();
        let mut result = VARIANT::new();
        obj.Invoke(
            dispid,
            &GUID::zeroed(),
            0,
            DISPATCH_PROPERTYGET,
            &params,
            Some(&mut result),
            None,
            None,
        )
        .ok()?;
        variant_to_dispatch(&result)
    }
}

/// 从 VARIANT 里取出 IDispatch（VT_DISPATCH / VT_UNKNOWN 都适用）
unsafe fn variant_to_dispatch(v: &VARIANT) -> Option<IDispatch> {
    let raw = v.as_raw();
    let vt = raw.Anonymous.Anonymous.vt;
    if vt != VT_DISPATCH && vt != imp::VT_UNKNOWN {
        return None;
    }
    let p = raw.Anonymous.Anonymous.Anonymous.pdispVal;
    if p.is_null() {
        return None;
    }
    // from_raw 只是"接管"指针、不做 AddRef；VARIANT 析构时也会放一次引用。
    // 所以：接管 → clone（真正的 +1）→ forget（不要放掉 VARIANT 那份），
    // 最终只多出 clone 的那一份，不会和 VariantClear 撞车（撞了就是引用计数少一，
    // 表现为 0x800401FD「对象没有连接到服务器」甚至直接崩溃）
    let unknown = IUnknown::from_raw(p);
    let held = unknown.clone();
    std::mem::forget(unknown);
    held.cast::<IDispatch>().ok()
}

/// 带一个整型下标的取值（集合的 `Item(n)`）
fn get_disp_index(obj: &IDispatch, name: &str, index: i32) -> Option<IDispatch> {
    unsafe {
        let dispid = dispid_of(obj, name)?;
        let mut arg = VARIANT::from(index);
        let params = DISPPARAMS {
            rgvarg: &mut arg,
            rgdispidNamedArgs: std::ptr::null_mut(),
            cArgs: 1,
            cNamedArgs: 0,
        };
        let mut result = VARIANT::new();
        obj.Invoke(
            dispid,
            &GUID::zeroed(),
            0,
            DISPATCH_METHOD,
            &params,
            Some(&mut result),
            None,
            None,
        )
        .ok()?;
        variant_to_dispatch(&result)
    }
}

fn dispid_of(obj: &IDispatch, name: &str) -> Option<i32> {    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut dispid = 0i32;
    unsafe {
        obj.GetIDsOfNames(&GUID::zeroed(), &PCWSTR(wide.as_ptr()), 1, 0, &mut dispid)
            .ok()?;
    }
    Some(dispid)
}

/// `Window.GetPoint(Left, Top, Width, Height, Range)` —— DISPPARAMS 是倒序的
fn get_point(window: &IDispatch, range: &IDispatch) -> Option<(i32, i32, i32, i32)> {
    unsafe {
        let dispid = dispid_of(window, "GetPoint")?;
        let (mut left, mut top, mut width, mut height) = (0i32, 0i32, 0i32, 0i32);
        // [0]=Range, [1]=Height, [2]=Width, [3]=Top, [4]=Left，后四个 VT_BYREF|VT_I4
        let range_unk: IUnknown = range.cast::<IUnknown>().ok()?;
        let mut args: [VARIANT; 5] = [
            VARIANT::from(range_unk),
            byref_i4(&mut height),
            byref_i4(&mut width),
            byref_i4(&mut top),
            byref_i4(&mut left),
        ];
        let params = DISPPARAMS {
            rgvarg: args.as_mut_ptr(),
            rgdispidNamedArgs: std::ptr::null_mut(),
            cArgs: args.len() as u32,
            cNamedArgs: 0,
        };
        window
            .Invoke(
                dispid,
                &GUID::zeroed(),
                0,
                DISPATCH_METHOD,
                &params,
                None,
                None,
                None,
            )
            .ok()?;
        Some((left, top, width, height))
    }
}

/// 构造 VT_BYREF|VT_I4 的 VARIANT，指向调用方的栈变量
fn byref_i4(p: &mut i32) -> VARIANT {
    let raw = imp::VARIANT {
        Anonymous: imp::VARIANT_0 {
            Anonymous: imp::VARIANT_0_0 {
                vt: imp::VT_I4 | 0x4000, // VT_BYREF
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: imp::VARIANT_0_0_0 { pintVal: p },
            },
        },
    };
    unsafe { VARIANT::from_raw(raw) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真机集成测试：要求本机 WPS 文字**已打开一个文档**（前台与否无所谓，
    /// 这条只验 COM 链本身；前台门控是另一层）。
    ///
    /// ```text
    /// cargo test -- --ignored wps_com_reports_caret
    /// ```
    #[test]
    #[ignore = "需要本机 WPS 文字已打开文档"]
    fn wps_com_reports_caret() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let mut app: Option<IDispatch> = None;
        let pos = query(&mut app);
        assert!(pos.is_some(), "取不到插入符：WPS 是否已打开文档？");
        let (x, y, h) = pos.unwrap();
        assert!(h > 4 && h < 200, "行高异常：{h}");
        assert!(x > -20000 && x < 20000, "X 越界：{x}");
        assert!(y > -20000 && y < 20000, "Y 越界：{y}");
        println!("WPS 插入符 = ({x}, {y}, h={h})");
    }
}
