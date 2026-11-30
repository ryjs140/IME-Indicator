# NOTICE / 署名与许可说明

本项目是 [IME Indicator](https://github.com/HaujetZhao/IME-Indicator) 的**非官方衍生版本**，用于增加 WPS 文字插入符适配与 Caps Lock 状态提示。

## 上游

- 项目：IME Indicator
- 作者：Haujet Zhao（README 署名：Antigravity & Haujet）
- 来源：https://github.com/HaujetZhao/IME-Indicator
- 基线版本：`v0.10.0`，提交 `c566b77c13cacd70a9f50b10028895151f90aa93`（2026-11-30）
- 许可状态：**上游仓库未提供 LICENSE 文件**，GitHub 元数据中 `license` 为空。本衍生版在取得作者书面许可前**不对外分发**（详见 `docs/audit/01-审计报告.md` 第 2 节）。
- 授权流程与操作边界：授权请求草稿见 `docs/legal/01-授权请求草稿.md`，可做/不可做清单见 `docs/legal/02-权限边界.md`。

## 参考项目（仅参考技术思路，未复制代码）

### dsqm/IMEIndicator

- 来源：https://github.com/dsqm/IMEIndicator
- 参考提交：`339eeb16c56f72e1f21556d6d245a84399ebb789`（2026-11-22）
- 许可：GPL-3.0-or-later
- 参考内容：WPS 文字/演示/表格的 COM 对象模型取位思路、ROT 附着方式、节流与选区处理。
- 声明：本项目未复制其 C 源码；Rust 实现为独立编写。实测发现其在 WPS 12.1 上使用的 `Application.Selection` 路径不可用，本项目改用 `Document.ActiveWindow.Selection`。

### abgox/InputTip

- 来源：https://gitee.com/abgox/InputTip （GitHub 原仓库与账号已不可访问）
- 参考提交：`b63939b974593c271ac4acb002555b814f1629e4`（2026-10-01）
- 许可：AGPL-3.0
- 参考内容：光标获取模式链（GUI/HOOK/UIA/MSAA）与 HOOK 注入取位的适用边界。
- 声明：未复制其 AutoHotkey 代码；本项目结论是 HOOK 路线不适用于 WPS（WPS 不建 Win32 插入符）。

## 第三方依赖

| 依赖 | 版本 | 许可 | 用途 |
|---|---|---|---|
| `windows` | 0.58 | MIT OR Apache-2.0 | Win32 / COM / GDI+ 绑定 |
| `log` | 0.4 | MIT OR Apache-2.0 | 日志门面 |
| `embed-resource` | 1.4 | MIT | 构建期嵌入图标资源 |

## 本项目的许可

在取得上游作者授权前，本仓库**不声明任何开源许可证**，仅限著作权人本地自用。取得授权后，将在此处补充最终许可证文本，并确保与上游、参考项目的许可兼容。
