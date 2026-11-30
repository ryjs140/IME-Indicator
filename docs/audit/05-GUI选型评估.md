# 05 · GUI 选型评估（含 PoC 实测）

> **结论先行**：走 **原生 Win32**，控件策略为「标准控件为主 + 关键控件自绘」，**不新增任何 crate**。
> eframe/egui 已用可运行 PoC 否掉：266 个依赖、3.7 MB、87 MB 内存、主线程事件循环约束、默认字体无中文。数据见 §4。
> PoC 源码在 `.tmp/gui-poc/`（已 gitignore，可复跑，**保留至 GUI 验收通过**）。

> **决策（2026-11-30，D2）**：确认方案 A。附加约束：界面不得呈旧系统工具风（视觉规格见 `04` §7.1）；700 KB 只作体积参考，**不得为体积牺牲稳定性、可维护性与界面质量**。

---

## 1. 需求对 GUI 的硬约束

| # | 约束 | 来源 |
|---|---|---|
| G1 | 简体中文界面 | 补充需求 2.1 |
| G2 | 现代 Win11 风格，简洁清晰 | 2.1 |
| G3 | 跟随系统浅色/深色，运行中切换 | 2.1 |
| G4 | 高 DPI + 多显示器 | 2.1 |
| G5 | 不引入 Electron / WebView / 常驻 Web 运行时 | 2.1 |
| G6 | 关闭窗口释放资源，不明显增加后台占用 | 2.1 |
| G7 | 颜色选择器（可视化 + 十六进制 + 透明度） | 2.3 |
| G8 | 大小/偏移：滑块 + 精确数值 | 2.3 |
| G9 | 实时预览，必须反映真实渲染逻辑 | 2.6 |
| G10 | 参数变更即时生效 | 3.1 |
| G11 | 高频拖动不闪烁、不泄漏 | 3.1 |

G6 与 G9 是硬钉子：前者排除"常驻 GUI 运行时"，后者排除"用近似图形糊弄预览"。

---

## 2. 候选方案

| 代号 | 方案 | 说明 |
|---|---|---|
| **A** | Win32 标准控件 + 关键控件自绘 | BUTTON/EDIT/`msctls_trackbar32`/COMBOBOX/Tab 用系统控件；色块、预览、深色下的必要控件自绘 |
| **B** | Win32 全自绘 | 除 EDIT 外全部自绘，Win11 观感上限最高，成本也最高 |
| **C** | eframe / egui（glow） | 纯 Rust 立即模式，无 WebView |
| **D** | slint / iced | 未建 PoC，仅做资料评估 |

已排除：Tauri/Wails（WebView，违反 G5）、Qt/Flutter（体积与部署）、Electron（明确排除）。

---

## 3. PoC 方法

两个最小可执行程序，规模相当（一个设置页 + 一个指示器圆点 + 关闭后重开）：

- **A**：`win32-poc` —— `windows 0.58`，CHECKBOX、`msctls_trackbar32`、BUTTON、GDI+ 圆点预览、关闭后重建窗口。
- **C**：`eframe-poc` —— `eframe 0.33.3`（`default-features = false`，只开 `glow` + `default_fonts`，**不含 wgpu**），Slider、颜色按钮、圆点预览、关闭后重开。

两者都开 `opt-level="s" + lto + codegen-units=1 + strip`。

测量：release exe 体积、`Cargo.lock` 包数、`target` 体积、进程启动到首帧（程序内打点）、窗口打开时 Working Set、关闭后能否再开。

---

## 4. 实测结果

| 指标 | 现版本（无 GUI） | A · Win32 | C · eframe/egui |
|---|---|---|---|
| release exe | 426,496 B | **153,600 B**（PoC） | **约 3.7 MB**（3,742–3,817 KB） |
| Cargo.lock 包数 | 39 | **20** | **266** |
| target 目录 | — | **69 MB** | **462 MB** |
| 启动到首帧 | — | **111 ms** | **311–432 ms** |
| Working Set（窗口打开） | 27.4 MB（空闲） | **23.4 MB** | **75.1 / 87.1 / 134.7 MB**（三次采样） |
| 关闭后重开 | — | **OK** | 同线程 OK（重建约 1 s 出首帧）；**跨线程直接失败** |
| 中文界面 | 系统字体 | **原生，无问题** | **默认字体无 CJK，全屏豆腐块** |

### 4.1 三个决定性实测发现

**① winit 的 EventLoop 不能跨线程重建。**
eframe PoC：主线程用过事件循环后，再在子线程 `run_native` 直接返回
`EventLoopError: EventLoop can't be recreated`；同主线程重建则成功。
后果：选 eframe 就必须让 GUI **独占主线程**，而主线程现在是托盘消息泵。要么把托盘搬到子线程，要么让 GUI 常驻——后者直接违反 G6（关窗后仍常驻 GPU 上下文与 3.7 MB 代码段）。

**② 中文字体必须外挂。**
egui 默认字体不含 CJK。PoC 截图中"设置""中文颜色""显示英文"全部渲染为 `□`。要修只能内嵌字体（体积再涨）或运行时读 `msyh.ttc`（内存再涨 10–30 MB）。对一个中文工具，这是硬伤。

**③ 两边都能"关窗再开"，代价不同。**
Win32 是 `CreateWindow/DestroyWindow`，毫秒级；eframe 要重建 GL 上下文，约 1 s 才出首帧，且每次都要重新走一遍 winit 初始化。

---

## 5. 维度评估

| 维度 | A · Win32 混合 | B · Win32 全自绘 | C · eframe | D · slint/iced |
|---|---|---|---|---|
| 开发成本（估） | ★★★★（~1,300 行） | ★★（~2,800 行） | ★★★★★（~800 行） | ★★★☆ |
| 界面效果（Win11 感） | ★★★★（标准控件 + 自绘点缀） | ★★★★★ | ★★★（自成一套风格，非 Win11） | ★★★☆ |
| 依赖体积 | ★★★★★（0 新 crate） | ★★★★★ | ★★（266 包 / +3.3 MB） | ★★★ |
| DPI / 多屏 | ★★★★★（已有 Per-Monitor V2） | ★★★★★ | ★★★★ | ★★★★ |
| 运行时资源 | ★★★★★ | ★★★★★ | ★★（+50–110 MB） | ★★★ |
| 关窗释放 | ★★★★★ | ★★★★★ | ★★（主线程约束） | ★★★ |
| 中文界面 | ★★★★★ | ★★★★★ | ★★（需外挂字体） | ★★★★ |
| 预览保真 | ★★★★★（复用 GDI+ `draw_dot`） | ★★★★★ | ★★★（另一套光栅器） | ★★★ |
| 许可风险 | 无 | 无 | 无 | **有**（slint 默认 GPL/商业授权） |

---

## 6. 为什么淘汰 C / D

- **C（eframe）**：技术上能做出好看的界面，但 266 个依赖、3.7 MB、87 MB 内存、占主线程、中文要外挂字体——对一个常驻托盘、本体 426 KB 的工具，性价比不成立。已用 PoC 实测，不是纸面判断。
- **D（slint/iced）**：slint 的桌面授权要求署名或商业授权，叠加在本项目"上游无许可证"的现状上，法务链路更复杂；iced 无压倒性优势。两者都不建 PoC。

---

## 7. 推荐方案 A 的实施要点

1. **窗口**：`WS_OVERLAPPEDWINDOW`（保留系统标题栏），`DwmSetWindowAttribute(DWMWA_USE_IMMERSIVE_DARK_MODE=20)` 切深色标题栏；客户区自绘背景。
2. **控件策略**（这是 A 与 B 的分界）：
   - 用系统控件：`BUTTON`(BS_AUTOCHECKBOX / BS_PUSHBUTTON)、`EDIT`（数值、hex、多行名单）、`msctls_trackbar32`（滑块）、`COMBOBOX`(CBS_DROPDOWNLIST)、`SysTabControl32`（页签）、`STATIC`；
   - 自绘：颜色色块按钮、颜色选择器弹层、实时预览区、分组卡片背景、分隔线；
   - 深色兜底：`SetWindowTheme(hwnd, L"DarkMode_Explorer", None)` 覆盖 EDIT/滚动条；若 checkbox/trackbar 在深色下仍发白（依赖未公开的 `AllowDarkModeForWindow`），**只对这几个控件改成自绘**，不推翻整体架构。
3. **颜色选择器**：`ChooseColorW` 只能选 RGB、没有 alpha，体验也老。因此自绘弹出层：HSV 方形 + 色相条 + Alpha 条 + Hex 输入（原生 EDIT）+ 预设色板；内部统一 `0xAARRGGBB`，与 `parse_color` 完全一致。
4. **预览**：与 overlay 共用 `draw_dot(hdc, px, color)` 与同一套 `dpi/96` 换算——**同一份代码，不是近似效果**。
5. **DPI**：`WM_DPICHANGED` 按建议矩形 `SetWindowPos`，重建字体（`CreateFontW` 按 `dpi/96`），全部布局走逻辑像素 × scale。
6. **关闭释放**：`DestroyWindow`；GDI 对象全部 RAII 包装，debug 构建下用 `GetGuiResources` 做前后断言。

**新增 windows feature（不是新 crate）**：`Win32_UI_Controls`、`Win32_Graphics_Dwm`、`Win32_System_Registry`、`Win32_Storage_FileSystem`。

---

## 8. 止损线（什么情况下改主意）

| 触发条件 | 应对 |
|---|---|
| 深色模式下 checkbox/trackbar 两轮改动仍发白 | 只把这两类控件改自绘（约 +250 行），架构不动 |
| 整体观感仍不达"Win11 风格" | 升级为 B（全自绘），成本 +1,500 行 |
| 用户明确表示不要求原生观感、只要好用 | 才考虑 C；但必须先解决主线程归属与中文字体两个前置问题 |

---

## 9. 未验证项（不得写成已通过）

- 混合 DPI（125%/150%/200% 跨屏）：本机三屏均 192 DPI，改系统缩放属于"修改 Windows 设置"，不做。
- Win10 1809–21H2 的 `DwmSetWindowAttribute(20)` 与 `DarkMode_Explorer` 行为：本机 Win11，**未验证**。
- eframe 在 wgpu 后端、以及长时驻留的内存曲线：C 方案已否，不再投入。
- 自绘控件在 200% 缩放下的像素对齐：与 DPI 混合项一并留待真机验收。
