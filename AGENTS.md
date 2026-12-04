# AGENTS.md

Windows 输入法中英状态指示工具：在光标/鼠标旁显示彩色小点（中文橙、英文蓝），支持按程序名单自动切换中英。仓库含两个实现：`rust_indicator/`（主力，推荐）与 `python_indicator/`（旧版参考，只读参考价值，新功能只进 Rust 版）。

## 常用命令

```powershell
# 开发调试（在 rust_indicator/ 目录下）。程序无控制台输出（windows 子系统），
# 日志写数据目录 latest.log（默认 off 不建文件），排查时把 config.toml 的 [log] level 开到 "debug"
cargo run

# 发布编译（单 exe 约 1MB，release profile 开了 lto + debuginfo）
cargo build --release

# 测试（纯逻辑：配置层 TOML 解析/校验/保注释写回，state 三态查表，overlay 圆点光栅化）
cargo test
# WPS COM 真机测试（默认 ignored；需 WPS 打开 .tmp\wps-caret-test.docx）
cargo test -- --ignored wps_com_reports_caret --nocapture
```

**工具链坑（必看）**：本机 `cargo` 不在 PATH，`link.exe` 也不在——必须先进 VS 环境：

```powershell
cmd /c '"C:\Program Files\Microsoft Visual Studio\2022\Professional\Common7\Tools\VsDevCmd.bat" -arch=x64 -no_logo && "%USERPROFILE%\.cargo\bin\cargo.exe" test'
```

Win32 相关代码（光标检测、IME 读写、overlay）**没有自动化测试**，验证靠手工 + `tools/` 探针：

- `tools/caret_probe_gui.py`：四路光标实时 GUI 探针，与 `caret_detector.rs` 四种方法一一对应，改检测逻辑必用。用法 `uv run --with uiautomation python -u tools/caret_probe_gui.py`
- `tools/ime_switch_test.py`：tkinter 两按钮，复刻 `ime_switcher.rs` 的 press 逻辑，测第三方输入法（如豆包）用
- `tools/probe_dot_pixel.ps1`：全屏物理像素抓图后按颜色找圆点，返回包围盒/质心（先在本进程升 PMv2，否则坐标被 DPI 虚拟化）
- `tools/probe_dot_align.ps1`：把 `latest.log` 里的插入符 X 与 `Indicator_Caret` 窗口中心 X 比对，查水平居中
- `tools/probe_mouse_dot.ps1`：定位光标 → 读 `Indicator_Mouse` 矩形/中心像素 → 切 Caps 再看 → 移开看隐藏
- 各探针的实测结论已沉淀进 src 行内注释和 git commit message，改动前先看对应注释

UI/动态画面的体验验收由用户本人来做，代理不做。

## 架构

### 线程模型（main.rs）

- **主线程**：托盘消息循环（`tray.rs`，Shell_NotifyIconW）
- **检测线程**（`run_detector_loop`，每 100ms 一拍，分两段）：A 段算状态（IME + Caps → 三态 → 显隐/换色）并做光标探测；B 段每 50ms 追帧，**只重读 Caps、IME 复用 A 段结果**（`SharedState.ime`），避免每 50ms 跨进程查一次 IME
- **跟随线程**（`run_mouse_follower`，每 10ms）：常驻（鼠标模式可运行时打开），按 `SharedState.mouse_indicator` 取色、每拍比 `config_store::version()` 热更新样式
- 线程间只通过 `SharedState`（`running`/`ime`/`input`/`mouse_active`/`mouse_indicator`，全原子）通信，两个 overlay 各归各线程所有——**不能合并成一个线程**：跨进程 COM（UIA 探测）会阻塞几百毫秒，合线程会冻住鼠标跟随

### 状态模型（state.rs + keyboard.rs + overlay.rs）

- `InputState`（未知/中文/英文/Caps 原始读值）与 `IndicatorState`（真正渲染的三态）分开；`compose(ime, caps)`：**Caps 优先**，关 Caps 自然回真实中英，绝不机械切英文
- `visible(state, show_cn, show_en, show_caps) -> Option<IndicatorState>`：**未知恒 None**；`show_caps=false` 时 Caps 态恒 None（**不回落中英色**，D3）
- `ime_state()` 的失败分支一律 `Unknown`（拿不到焦点窗口/IME 窗口/`WM_IME_CONTROL` 超时），**不得把读不到当成英文**
- Caps 只用 `GetKeyState(VK_CAPITAL)`：后台无焦点进程可用（实测 0→1→0 正确翻转）；`GetAsyncKeyState` 低字节是"自上次调用以来是否按过"，不能当开关
- overlay 圆点由 `render_dot_rgba()` 解析式光栅化（8×8 超采样、预乘 ARGB、直径强制偶数 → 圆心压在整像素、四向严格对称）。**不要改回 GDI+**：`FillEllipse` 在 HDC+DIB 上有系统性亚像素偏置（16px 圆对称度只有 169/256，换任何偏移都修不好）
- 窗口：`WS_EX_LAYERED` + `UpdateLayeredWindow(ULW_ALPHA)`，DIB 用负 `biHeight`（top-down）；`show()/hide()` 走 `SW_SHOW/SW_HIDE` 真显隐，`show()` 会清帧缓存强制重画；**`UpdateLayeredWindow` 失败不写缓存**，下一拍重试（否则静止插入符会长期停在透明窗口）

### 光标检测管线（caret_detector.rs）

按 `config.toml` `[caret] methods` 顺序（默认即优先级，不列入 = 不启用）：

0. `wps_com`：WPS 文字专路（`wps_caret.rs`，见下节）。**前置门控**：前台进程不是 `wps.exe` 直接返回 None，其他程序只多一次不区分大小写的比较
1. `gui_info`：`GetGUIThreadInfo.hwndCaret`——过滤 (0,0) 1x1 占位 caret（Tk/微信），覆盖记事本等原生控件
2. `msaa_caret`：`AccessibleObjectFromWindow(OBJID_CARET)` + INVISIBLE 位判定（Chromium 焦点离开后仍报旧位置），覆盖 VS Code/Edge
3. `uia_selection`：UIA TextPattern `GetSelection` 包围盒取右缘；无选区时退化区间扩一个字符格（NVDA 同款），用 `CompareEndpoints` 判插入点在格左缘还是右缘。覆盖 Listary 自绘控件、Windows Terminal（WT 无 TextPattern2）
4. `ime_comp`：注入读目标进程内 IME 组合窗（见下节），覆盖 Zed 等自绘应用
5. `uia_empty_edit`：可编辑 Edit/Document 其余全空时报控件左上角，覆盖微信空输入框

**只读文档门控**（`focus_is_readonly_document`）：只闸住 `uia_selection`/`uia_empty_edit` 两路（UIA 推断类），浏览器只读网页会误报；`gui_info`/`msaa_caret` 报的是真实系统插入符，不受闸（否则 conhost 被误杀）。设计演进见 `docs/superpowers/specs/2026-09-18-caret-editable-check-design.md`。

### 注入检测路（ime_comp.rs + payload_ime/）

**触发边界**：`methods` 里列入 `ime_comp` 才启用；轮到该路尝试且前台进程命中 `[ime_comp] match` 名单（默认 `zed.exe`）才注入——GPUI/Zed 自绘应用常规检测全灭，唯一可靠位置在目标进程内的 IME 组合窗（CFS_POINT，焦点窗口客户区坐标，y 含半行高）。名单是注入安全边界，与 methods 顺序两层独立。注入失败静默返回 None，杀软可能拦截。

**常驻模型**：payload_ime.dll（cdylib，经 build.rs 嵌套构建并 `include_bytes!` 内嵌）注入一次即常驻目标进程，每 50ms 按指示器写入的 hwnd 采样 `ImmGetContext` 直连读（跨线程直连可行性已验证：与挂 `WH_CALLWNDPROC` 钩子读到的坐标完全一致，实测结论沉淀在 `ime_comp.rs` 与 `payload_ime/src/lib.rs` 头注释；`WM_IME_CONTROL` 通道不携带位置，不可用）；指示器侧每拍 `WaitForSingleObject` 验活（缓存按目标 pid 存多条，多目标互不重注），目标死亡内核自动回收、句柄置有信号触发重注入，payload 靠同一句柄当退出哨兵，`FreeLibraryAndExitThread` 自卸载。共享段按目标进程命名 `Local\ime_indicator_comp_{pid}`，双侧经 `#[path]` 引同一布局文件（`payload_ime/src/shm.rs`，奇偶 seqlock 原子协议），改布局两侧同步重编。

### WPS COM 取位路（wps_caret.rs）

WPS 12.1 上四条通用通道全灭（`hwndCaret=0`、`OBJID_CARET` 有壳无体、`_WwB` 无 TextPattern、`ImmGetContext(_WwG)=0` 走 TSF），只能读 COM 对象模型：

- 链：`CLSIDFromProgID("KWPS.Application")` → **`GetActiveObject`**（不用 `CoCreateInstance`，会拉起新实例）→ `ActiveDocument` → `ActiveWindow`（失败再退 `Windows.Item(1)`）→ `Selection.Range.GetPoint`。**`Application.Selection`/`Application.ActiveWindow` 在 WPS 12 返回 `E_FAIL`，必须从 `Document` 进**
- `GetPoint` 5 参倒序 `DISPPARAMS`（`[0]=Range(VT_DISPATCH)`，后四为 `VT_BYREF|VT_I4`），返回**屏幕物理像素**；`width` 允许 0（折叠光标），`-1..=8`、`height` 1..=400 之外判无效
- **引用计数坑**：从 `VARIANT` 取 `IDispatch` 必须 `from_raw` → `clone()`(+1) → `mem::forget(原实例)`，让 `VariantClear` 收自己那份；直接 `drop()` 会少一，表现为 `0x800401FD CO_E_OBJNOTCONNECTED` 后跟访问冲突
- 线程：常驻 STA 线程 + `CoEnableCallCancellation`，"发请求 + 等 120ms"，超时 `CoCancelCall` 取消并按 seq 丢弃迟到结果；连续 3 次超时熔断 2s；只在首次真正需要时建线程（`OnceLock<Client>`），**不无限建线程/不强杀/不无限重试**（D5）
- 该路无自动化断言（`#[ignore]` 的真机测试 `wps_com_reports_caret` 例外，需 WPS 打开 `.tmp/wps-caret-test.docx`）

### 日志（log）

`[log] level`（默认 off，不建文件）控制写 exe 同目录 `latest.log` 的级别（off/error/warn/info/debug/trace，单文件追加，启动时超 1MB 轮转为 `latest.prev.log`）。`logger.rs` 内置极简 `FileLogger` 实现 `log::Log`，日志来源靠消息前缀定位（`[ime_comp]`、`[caret]`）。轮询型日志（`ime_comp` 的 dlog、main 的 `last_log`）按「内容变化才打」收口，debug 级别不刷盘。托盘 `NIM_ADD` 失败会每 2s 重试（自启动可能早于 Explorer 任务栏就绪），`TaskbarCreated` 广播也会重新注册。

### 设置界面与自启动（settings.rs + autostart.rs）

- 设置窗跑在**托盘主线程的嵌套消息循环**里（`settings::open()` 在 WM_COMMAND 中直接进入），检测/跟随线程照常跑；窗口类 `IMEIndicator_Settings`，`OPEN` 原子防重入
- 尺寸按 96 DPI 逻辑像素排（客户区 470×444），外框用 `AdjustWindowRectEx` 算，创建后再用 `GetDpiForWindow` 校正 `scale`——`monitor_dpi` 拿不到时靠这步兜底
- 数据只走 `config_store::update()` + `flush()`；颜色/数字先在界面侧校验，非法项弹框且**不写盘**。"值没变不写盘"是 `patch_text` 的预期行为，不是 bug
- **自启动不是配置键**：`HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 下值名 `IME-Indicator`，内容为带引号的 exe 绝对路径；`is_enabled()` 按路径比对，exe 挪目录即视为未开启
- 控件样式/消息（BS_*/ES_*/BM_*/CB_*/WM_CTLCOLOR*）在 `settings.rs` 顶部写成数值常量——稳定的 winuser.h ABI，别为几个常量去翻 feature
- ComCtl32 v6 主题由 `assets/app.manifest`（`1 24` 资源）提供；**改完 .rc/manifest 要 touch `build.rs`**，build.rs 没给 .rc 声明 rerun-if-changed，否则资源不重编
- 设置窗字体固定用本机 `XHei`（缺字体 GDI 自动替换）；静态文字/复选框/按钮在 `WM_CTLCOLORSTATIC|WM_CTLCOLORBTN` 统一刷白底，去掉灰膏药块
### IME 读写

- 读（`ime_detector.rs`）：`ImmGetDefaultIMEWnd` + `WM_IME_CONTROL` 问 `IMC_GETOPENSTATUS`/`IMC_GETCONVERSIONMODE`，NATIVE 位 = 中文；`ime_state()` 返回三态，读不到 = 未知
- 写（`ime_switcher.rs`）：切中文必须 open=1 和 conv=NATIVE **一起压**（新版微软拼音忽略单发）；切英文只压 open=0（微信英文态 conv 是 CUAS 假镜像）。ENG 纯英文键盘布局用 `GetKeyboardLayout` 主语言判定（`ImmIsIME` 实测不可用）

### 多屏 DPI（dpi.rs）

进程启动即升 `PER_MONITOR_AWARE_V2`。核心是 `rect_to_physical`：PM-Aware 窗口 `ClientToScreen` 直转；System/Unaware 窗口坐标被系统虚拟化，须按所在屏 DPI 自行缩放（物理 = 客户区原点 + 偏移 × 屏DPI/窗口基准DPI）。`font_height` 两条度量路径基准不同，统一换算物理像素。

## 配置

`config.toml` 默认在 **exe 同目录**（开发时即 `target/debug/config.toml`），不存在则生成带注释模板（33 键）。exe 目录不可写且此前没有配置文件时，回落到 `%APPDATA%\IME-Indicator\`（D9，路径进程内只判定一次，绝不让两套配置并存）。

v0.11 起配置是**单一权威状态**，不要绕开它直接读文件：

- `config_store.rs`：`RwLock<Arc<Config>>` + version 号。`snapshot()` 一次 Arc 克隆后全程无锁；`update(f)` 在锁内只改字段（**禁止**在里面做 IO/COM/窗口操作），磁盘写入防抖 500 ms 由监听线程做；`flush()` 同步落盘（退出前必须调）。
- `config_watch.rs`：单线程 100 ms 一拍，管「防抖写盘」+「外部改动重载」（mtime+len → 等 300 ms 稳定 → 校验）。
- `config.rs`：只做「文本 ↔ 结构体」+ 路径。解析器零依赖手写；**缺键只在内存补默认，启动不写盘**（旧版行为是整模板重写，会吃掉注释——已废弃）。写盘走 `patch_text`：只改值不同的键，保留注释/未知键/键序/CRLF，临时文件 + `MoveFileExW` 原子替换。
- 校验失败（空文件、无 section、值类型错）→ 保留上一份有效配置 + 记 `[config] 重载被拒`，不崩溃。
- `[caret] methods` 有一处**内存内迁移**：清单与 v0.10.0 旧默认逐字相同（= 没自定义过）时换成含 `wps_com` 的新默认；**不写盘**，用户改过顺序/增删就完全按他的来。
- 各线程每拍比较 `config_store::version()`，变了重新 `snapshot()`；**不要新增第二份配置缓存**。

注意 `rust_indicator/config.toml`、`latest.log` 已被 gitignore。

## 发布（手动流程）

无 CI。发版同步改 `Cargo.toml` `version` + git commit「版本 vX.Y.Z」，GitHub Releases 手动传 exe（README 指向 latest 直链）。托盘「关于」对话框版本号动态取自 Cargo 版本。

**长期运行实例的启动方式**：调试/部署后要让程序留在后台，必须用 `tools/start_detached.ps1`（内部 `CREATE_BREAKAWAY_FROM_JOB`）。不要直接 `Start-Process`——从 Agent/豆包工作区 shell 启动的进程会落在该会话的 Job 里，会话结束/Job 终止时主进程和看门狗会被一起杀掉，表现为无 `crash.log`、无 `WATCHDOG exit_code`、无 `EXIT` 的“自杀”。

## 文档与坑

- `docs/HOOK注入取位方案.md`：微信 4.x 空输入框四条检测链全失效的调研，HOOK 注入路线（InputTip/GetCaretPosEx 的 shellcode 远线程注入）已验证可行、暂缓产品化
- 本项目注释密度高，多为「实测结论」体（微信 CUAS 假镜像、GDI 对象泄漏教训、DPI 换算等）——**改代码前先读对应模块的注释**，别推翻实测结论
