//! 输入状态模型：中文 / 英文 / Caps / 未知
//!
//! 关键约定（决策 D3 + 补充需求）：
//! - **Caps 优先**：`GetKeyState(VK_CAPITAL)` 的 toggle 位与 IME 中英无关。
//! - **未知就是未知**：IME 读不到（无 IME 上下文、`WM_IME_CONTROL` 超时）一律 `Unknown`，
//!   绝不回落成英文——「读不到」和「英文」是两件事。
//! - **隐藏是查表结果**，不是把颜色调透明：`visible()` 返回 `None` 时调用方必须 `ShowWindow(SW_HIDE)`。
//! - `show_caps = false` 时 Caps 整体隐藏，不回落中英色（D3）。

/// 内部四值：读到的原始状态
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InputState {
    Chinese,
    English,
    Caps,
    Unknown,
}

impl InputState {
    pub fn to_u8(self) -> u8 {
        match self {
            InputState::Chinese => 1,
            InputState::English => 2,
            InputState::Caps => 3,
            InputState::Unknown => 0,
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => InputState::Chinese,
            2 => InputState::English,
            3 => InputState::Caps,
            _ => InputState::Unknown,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            InputState::Chinese => "中文",
            InputState::English => "英文",
            InputState::Caps => "Caps",
            InputState::Unknown => "未知",
        }
    }
}

/// 渲染三值：真正会画出来的状态
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IndicatorState {
    Chinese,
    English,
    Caps,
}

impl IndicatorState {
    pub fn to_u8(self) -> u8 {
        match self {
            IndicatorState::Chinese => 1,
            IndicatorState::English => 2,
            IndicatorState::Caps => 3,
        }
    }
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(IndicatorState::Chinese),
            2 => Some(IndicatorState::English),
            3 => Some(IndicatorState::Caps),
            _ => None,
        }
    }
    #[allow(dead_code)] // 日志 / 后续 GUI 预览标注用
    pub fn name(self) -> &'static str {
        match self {
            IndicatorState::Chinese => "中文",
            IndicatorState::English => "英文",
            IndicatorState::Caps => "Caps",
        }
    }
}

/// 合成：Caps 优先；关闭 Caps 后自然回到真实中英态（不是机械切英文）
pub fn compose(ime: InputState, caps: bool) -> InputState {
    if caps {
        InputState::Caps
    } else {
        ime
    }
}

/// 显隐查表：`None` = 本次不渲染（调用方真隐藏窗口）
pub fn visible(
    state: InputState,
    show_cn: bool,
    show_en: bool,
    show_caps: bool,
) -> Option<IndicatorState> {
    match state {
        InputState::Chinese if show_cn => Some(IndicatorState::Chinese),
        InputState::English if show_en => Some(IndicatorState::English),
        InputState::Caps if show_caps => Some(IndicatorState::Caps),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_overrides_ime() {
        assert_eq!(compose(InputState::Chinese, true), InputState::Caps);
        assert_eq!(compose(InputState::English, true), InputState::Caps);
        assert_eq!(compose(InputState::Unknown, true), InputState::Caps);
    }

    #[test]
    fn caps_off_restores_real_ime_state() {
        // 关掉 Caps 后回到原来的中/英，而不是固定英文
        assert_eq!(compose(InputState::Chinese, false), InputState::Chinese);
        assert_eq!(compose(InputState::English, false), InputState::English);
        assert_eq!(compose(InputState::Unknown, false), InputState::Unknown);
    }

    #[test]
    fn default_policy_hides_chinese_and_unknown() {
        // 默认：show_cn=false show_en=true show_caps=true
        assert_eq!(visible(InputState::Chinese, false, true, true), None);
        assert_eq!(
            visible(InputState::English, false, true, true),
            Some(IndicatorState::English)
        );
        assert_eq!(
            visible(InputState::Caps, false, true, true),
            Some(IndicatorState::Caps)
        );
        assert_eq!(visible(InputState::Unknown, false, true, true), None);
    }

    #[test]
    fn caps_hidden_does_not_fall_back() {
        // D3：show_caps=false 时整体隐藏，不得回落成中/英色
        assert_eq!(visible(InputState::Caps, true, true, false), None);
        assert_eq!(visible(InputState::Caps, false, false, false), None);
    }

    #[test]
    fn each_state_switch_is_independent() {
        // 8 种开关组合 × 4 状态，只有对应开关打开才渲染
        for bits in 0..8u8 {
            let (cn, en, caps) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
            assert_eq!(
                visible(InputState::Chinese, cn, en, caps).is_some(),
                cn,
                "cn 开关独立"
            );
            assert_eq!(
                visible(InputState::English, cn, en, caps).is_some(),
                en,
                "en 开关独立"
            );
            assert_eq!(
                visible(InputState::Caps, cn, en, caps).is_some(),
                caps,
                "caps 开关独立"
            );
            assert!(visible(InputState::Unknown, cn, en, caps).is_none());
        }
    }

    #[test]
    fn u8_roundtrip() {
        for s in [
            InputState::Chinese,
            InputState::English,
            InputState::Caps,
            InputState::Unknown,
        ] {
            assert_eq!(InputState::from_u8(s.to_u8()), s);
        }
        for s in [
            IndicatorState::Chinese,
            IndicatorState::English,
            IndicatorState::Caps,
        ] {
            assert_eq!(IndicatorState::from_u8(s.to_u8()), Some(s));
        }
        assert_eq!(IndicatorState::from_u8(0), None);
    }
}
