//! 时间线契约的**共享类型**：v2 元素模型仍在用的那些形状。
//!
//! v1 的 `Project` / `Track` / `Clip` 与它们的校验已经删除（见 `plan` 的 S3）。
//! 这里只剩 v2 也依赖的类型：关键帧与缓动、特效声明与注册表形状、`Transform`
//! （求值结果 `compose::Layer` 的形状）以及 `TimebaseDto` / `Issue` 等。
//!
//! # 铁律
//!
//! - 时间一律**整数帧号**（i64），不用浮点秒；
//! - 帧率是**有理数** num/den，不用浮点；
//! - 特效是**声明式**的「类型 + 参数」，不接受可上传的 shader。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::timebase::{Timebase, TimebaseError};
// 特效注册表的**类型**（以及唯一实例表）住在 `dhampir-effects`：`Window` 也随
// `WindowDefault::transient()` 一起搬过去了。这里只重导出，既有的
// `dhampir_timeline::schema::EffectSpec` 等路径继续可用。
pub use dhampir_effects::{
    EffectPipeline, EffectSlot, EffectSpace, EffectSpec, ParamSpec, ParamType, SlotCombine, Window,
    WindowDefault,
};

/// 帧号。**整数**，这是整个仓库的铁律。
pub type Frame = i64;

fn default_opacity() -> f32 {
    1.0
}

/// Timebase 的传输形态。用 num/den 而不是浮点 29.97。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimebaseDto {
    pub num: u32,
    pub den: u32,
}

/// **没有时间基**时的占位。刻意不是 0/0 —— 那是非法的，
/// 会让 `to_timebase()` 失败，从而在"忘了填"的时候**报错而不是悄悄按 0 帧率走**。
impl Default for TimebaseDto {
    fn default() -> Self {
        Self { num: 0, den: 0 }
    }
}

impl TimebaseDto {
    /// 转成真正的 Timebase，并做合法性检查。
    ///
    /// 用 try_new 而不是 new：后者是 const fn，遇到 0 会**断言**。
    /// 契约层的输入来自外部，绝不能让它把进程带走。
    pub fn to_timebase(self) -> Result<Timebase, TimebaseError> {
        Timebase::try_new(self.num, self.den)
    }
}

impl From<Timebase> for TimebaseDto {
    fn from(value: Timebase) -> Self {
        Self {
            num: value.num,
            den: value.den,
        }
    }
}

#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Video,
    Audio,
    /// 字幕轨：轨上的元素引用 .srt / .ass 素材，样式在**轨道级**。
    Subtitle,
    /// 弹幕轨：轨上带一个 DanmakuSpec，指向 .ass 弹幕素材。
    Danmaku,
}

/// 转场：把前一个相邻片段淡出的同时把自己淡入。
///
/// 用「挂在片段上」而不是「在轨道上单列一条」，是为了让**重叠规则保持简单**：
/// 轨道内片段仍然不许重叠——转场不破坏这条不变量，也就不需要为它开特例。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransitionSpec {
    /// 类型串，对应 core 的转场注册表。
    ///
    /// v3 及以前这里是一个 Rust enum（只有 CrossDissolve 一个变体）。
    /// v4 起改成字符串，与 Effect 同形 —— 加一个转场不再需要动契约版本。
    pub kind: String,
    /// 占多少帧。必须为正，且不超过本片段的时长。
    pub duration: Frame,
}

/// 已知的转场类型串。
///
/// 用常量而不是 enum：**加一个转场不该升契约版本**。
/// 这与 Effect 的处理保持一致 —— 两条路同形，读代码的人只需要理解一套。
pub mod transition_kind {
    /// 交叉溶解：把前一个相邻片段淡出的同时把自己淡入。
    pub const CROSS_DISSOLVE: &str = "cross_dissolve";
}

#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Transform {
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    /// 角度制。整数帧号之外的东西可以是浮点——**只有时间必须是整数**。
    pub rotation_deg: f32,
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            scale: 1.0,
            rotation_deg: 0.0,
        }
    }
}

// `ParamValue` 与 `ParamSpec` 同住注册表 crate（`default_value()` 要构造它），
// 这里重导出，既有的 `dhampir_timeline::schema::ParamValue` 路径继续可用。
pub use dhampir_effects::ParamValue;

/// 特效：类型 + 参数。**不接受可上传的 shader**——那等于把两端一致性交给用户。
///
/// # 三个字段各管一件事
///
/// - `kind` / `params`：**算什么**（已有）
/// - `window`：**哪几帧生效、强度怎么起落**（新增）—— 让"第 30 帧闪一下白"
///   不必发明一个新的特效类型
/// - `opacity`：**整体混合多少**（新增）—— 与 `window` 相乘，且**可被关键帧驱动**
///
/// `window` 与 `opacity` 分开而不是把强度塞进 `params`：
/// 它们是**所有**特效共有的量，而 `params` 是每个特效私有的。混在一起的话
/// `params` 的键空间会被通用名污染（每个特效都得叫 `amount` 还是 `strength`？）。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Effect {
    /// 类型串，对应 core 的特效注册表。
    pub kind: String,
    /// 参数用 BTreeMap：同一份工程序列化出来必须**逐字节相同**，HashMap 做不到这点。
    #[serde(default)]
    pub params: BTreeMap<String, ParamValue>,
    /// 时间窗。缺省 `Always` = 老工程的行为（整个图层生命周期都生效）。
    #[serde(default, skip_serializing_if = "is_always_window")]
    pub window: Window,
    /// 整体混合强度，与 `window` 的包络**相乘**。缺省 1.0。
    #[serde(default = "default_opacity", skip_serializing_if = "is_one")]
    pub opacity: f32,
}

/// `window` 是 `Always` 时不必写进文件 —— 老工程重写时不产生噪音。
fn is_always_window(window: &Window) -> bool {
    matches!(window, Window::Always)
}

fn is_one(value: &f32) -> bool {
    (*value - 1.0).abs() < f32::EPSILON
}

impl Effect {
    /// 这一帧这条特效的**总强度** = 时间窗包络 × 自身不透明度 ×（关键帧驱动值）。
    ///
    /// `keyframe_opacity` 由调用方从 `Keyframe.target == "effect.<i>.opacity"`
    /// 求出来；没有那条曲线就传 `self.opacity`。
    pub fn strength(&self, local: Frame, duration: Frame, keyframe_opacity: Option<f32>) -> f32 {
        let base = keyframe_opacity.unwrap_or(self.opacity);
        (self.window.envelope(local, duration) * base).clamp(0.0, 1.0)
    }
}

/// 缺省：`Always` 窗口、满强度。**这是"老工程"的语义** ——
/// 在 `window`/`opacity` 存在之前，特效就是整个图层生命周期都满强度生效的。
///
/// 提供 `Default` 是为了让构造点（测试夹具、宿主拼装）能写
/// `Effect { kind, params, ..Default::default() }`，
/// 而不是每加一个通用字段就去改十几处字面量 —— 那些改动会淹掉真正的改动。
impl Default for Effect {
    fn default() -> Self {
        Self {
            kind: String::new(),
            params: BTreeMap::new(),
            window: Window::Always,
            opacity: 1.0,
        }
    }
}

/// 关键帧。frame 是**相对片段起点**的偏移，不是绝对帧号——
/// 这样片段一挪，关键帧跟着走，不会静默错位。
///
/// # `target`：这个键在驱动**哪个**量
///
/// 在它成为字段之前，求值函数叫 `opacity_from` —— **结构上只算一个标量**：
/// 既不问自己在驱动什么，也装不下第二条曲线。于是"运镜"（要同时驱动
/// `scale` 与 `x/y`）在这份契约里**根本表达不出来**。
///
/// 取值：
/// - `"opacity"`（缺省）/`"x"`/`"y"`/`"scale"`/`"rotation"` —— 驱动元素自身的量；
/// - `"effect.<下标>.<参数名>"` —— 驱动**某条特效的参数**。
///   例：`"effect.0.radius"` 让第 0 条特效的模糊半径随帧变化 ——
///   "模糊从小涨到大再回落"这类**瞬时特效**因此不需要新的特效类型。
///
/// **缺省是 `"opacity"`**：老工程里没有这个键，语义必须与从前逐字节一致。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Keyframe {
    pub frame: Frame,
    #[serde(default = "default_keyframe_target")]
    pub target: String,
    pub value: f32,
    /// **CSS 缓动语法的字符串**（口径见 plan/web-animation-criteria.md 的 D2）。
    ///
    /// 已知取值：既是历史拼写 `linear` / `ease_in` / `ease_out` / `ease_in_out` / `back_out`，
    /// 也接受 CSS 的 `ease` / `ease-in` / `ease-out` / `ease-in-out` / `step-start` / `step-end`
    /// 与函数式 `cubic-bezier(x1,y1,x2,y2)` / `steps(n[, position])`。
    /// **注意下划线与连字符是两条不同的曲线**（前者是二次曲线，后者等于 cubic-bezier）。
    /// 认不出来的取值会被校验层报成 `unknown_easing`。
    ///
    /// 形状是**字符串**，不是枚举名列表 —— 所以用 `schemars(with = "String")` 把生成出来的
    /// JSON Schema 钉成 string（否则派生形状会按 Rust 的 `Css` 变体长成一个对象）。
    //
    // 但值域里有五个**既有拼写**是已知的：只留一个裸 string，下游 TS 就会丢掉它们、编辑器
    // 不再补全。所以再用 `extend` 把已知取值带出去，生成器据此产出
    // `"linear" | … | (string & {})` —— **真值仍在 Rust 这边**，那边只负责翻译。
    #[cfg_attr(
        feature = "json-schema",
        schemars(
            with = "String",
            extend("x-known-values" = ["linear", "ease_in", "ease_out", "ease_in_out", "back_out"])
        )
    )]
    #[serde(default)]
    pub easing: Easing,
}

/// 缺省驱动不透明度 —— 这是 `Keyframe` 有 `target` 之前的唯一用途。
pub fn default_keyframe_target() -> String {
    "opacity".to_string()
}

/// 元素自身可被关键帧驱动的量。**只列这一组**：其余一律走 `effect.<i>.<param>`。
///
/// 为什么不做成枚举：`target` 还要能装 `effect.0.radius` 这种**带下标**的串，
/// 枚举装不下，而两套表示（枚举 + 字符串）迟早在某一处只认其中一种。
/// 所以这里只提供**判定与解析**，真值仍是字符串。
pub const TRANSFORM_TARGETS: [&str; 5] = ["opacity", "x", "y", "scale", "rotation"];

/// `effect.<下标>.<参数名>` 的解析结果。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectTarget {
    pub index: usize,
    pub param: String,
}

/// 解析 `effect.<下标>.<参数名>`。不是这个形状就返回 None。
///
/// **参数名允许含点**：`effect.0.color.r` 会解析成下标 0、参数名 `color.r`
/// （按**第一个**点切、末段整体当参数名），因为参数名本来就可能带点
/// （见 `Effect::params` 的键名约定）。
pub fn parse_effect_target(target: &str) -> Option<EffectTarget> {
    let rest = target.strip_prefix("effect.")?;
    let (index_text, param) = rest.split_once('.')?;
    if param.is_empty() {
        return None;
    }
    Some(EffectTarget {
        index: index_text.parse().ok()?,
        param: param.to_string(),
    })
}

/// 缓动曲线。公式**写死在这里**，两端调同一个函数——
/// 各写一遍迟早在某个控制点上差一个像素，而那种差异最难归因。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Easing {
    #[default]
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
    /// **回弹**：先冲过头再落回来（`back_out`）。
    ///
    /// # 与 `EaseOut` / `EaseIn` 的关系（值得写下来）
    ///
    /// 参照实现 的三条缓动里，两条**已经**能对本仓的现成变体：
    ///
    /// ```text
    /// 参照实现  pow2_out(t) = 1-(1-t)^2   ==  EaseOut
    /// 参照实现  pow2_in(t)  = t^2         ==  EaseIn
    /// ```
    ///
    /// 我先前在转译器里把运镜的过渡报成"用 `ease_out` 近似"——
    /// **那是错的，它们逐值相同**。所以这一条不是"补一个近似"，
    /// 是"第三条缓动（过冲）本仓确实没有"。
    ///
    /// 系数取经典的 `1.70158`（CSS 的 `easeOutBack` 同款）。参照实现 的贴纸
    /// 弹入用的是 `s = 3`（更猛的过冲），差别只有峰值那一下（约 1.10 vs 1.25），
    /// 而且只在 0.35 秒的窗口里 —— 转译器会把它报出来。
    BackOut,
    /// **任意 CSS 缓动串**（`cubic-bezier(...)` / `steps(...)` / CSS 关键字 / 别名）。
    ///
    /// 原样收下、原样写回 —— 认不认识由 [`crate::easing::parse`] 判定，
    /// 校验层据此报 `unknown_easing`。这是"加取值不该升契约版本"的第三处同形
    /// （另两处是 `Effect.kind` 与 `Keyframe.target`）。口径见
    /// `plan/web-animation-criteria.md` 的 D2。
    Css(String),
}

// 序列化**手写**：单元变体仍写成它们从前的那些串（老工程一个字节都不变），
// `Css` 原样写出它承载的串。用 derive 的话 `Css` 会变成 {"css": "..."}，
// 那就与"JSON 里就是 CSS 缓动字符串"这条口径不符了。
impl Serialize for Easing {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_text())
    }
}

impl<'de> Deserialize<'de> for Easing {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Ok(Self::from_text(text))
    }
}

impl Easing {
    /// 写进文件的那个文本。**往返时逐字节保留**。
    pub fn as_text(&self) -> &str {
        match self {
            Self::Linear => "linear",
            Self::EaseIn => "ease_in",
            Self::EaseOut => "ease_out",
            Self::EaseInOut => "ease_in_out",
            Self::BackOut => "back_out",
            Self::Css(text) => text.as_str(),
        }
    }

    /// 从文件里的文本还原。**只认前五个既有拼写**，其余一律进 `Css`（原样保留）。
    pub fn from_text(text: String) -> Self {
        match text.as_str() {
            "linear" => Self::Linear,
            "ease_in" => Self::EaseIn,
            "ease_out" => Self::EaseOut,
            "ease_in_out" => Self::EaseInOut,
            "back_out" => Self::BackOut,
            _ => Self::Css(text),
        }
    }

    /// 解析成可求值的形式。**校验层用它报 `unknown_easing`。**
    pub fn form(&self) -> Result<crate::easing::EasingForm, crate::easing::EasingError> {
        crate::easing::parse(self.as_text())
    }

    /// 这个取值认不认识。
    pub fn is_known(&self) -> bool {
        self.form().is_ok()
    }

    /// `[0,1]` 上的映射。
    ///
    /// **输入夹到 `[0,1]`，输出不夹** —— 过冲是回弹的全部意义（`back_out` 会超过 1）。
    ///
    /// 未知串时退回线性：这是**防御性**兜底。载入路径上校验层先报 `unknown_easing`
    /// 把它拦住了，所以正常工程走不到这里；而求值路径**不许 panic**
    /// （逐帧路径里任何 panic 都是整块 chunk 失败）。
    pub fn apply(&self, t: f32) -> f32 {
        match self.form() {
            Ok(form) => form.apply(t),
            Err(_) => t.clamp(0.0, 1.0),
        }
    }
}

/// 校验问题。**结构化**，不是一句话——UI 要能直接渲染成人话，
/// 也要能按 code 分类（比如把警告和错误分开）。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Issue {
    /// 机器可读的错误码。
    pub code: String,
    /// 出错位置，如 tracks[0].clips[1].duration。
    pub path: String,
    /// 人话。
    pub message: String,
}

impl Issue {
    /// 构造一条问题。**pub** 是因为别的模块（layer / project）也要造 Issue ——
    /// 复用同一套错误格式，而不是各造一份。
    pub fn new(code: &str, path: &str, message: String) -> Self {
        Self {
            code: code.to_string(),
            path: path.to_string(),
            message,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ===== T9 的时间窗：验收要求"纯函数（同 t 同结果，跳帧可复现）" =====

    #[test]
    fn 缺省窗口是满强度() {
        // 老工程每条特效都没有 window —— 必须恒为 1，否则"引入时间窗"
        // 会把所有既有工程改掉。
        assert_eq!(Window::default(), Window::Always);
        for local in [0, 1, 50, 10_000] {
            assert_eq!(Window::Always.envelope(local, 60), 1.0);
        }
    }

    #[test]
    fn 瞬时窗口是三段包络() {
        // attack 2 / hold 3 / release 4，共 9 帧。
        //
        // 段边界（左闭右开）：上升 [0,2)、满值 [2,5)、回落 [5,9)、之后 0。
        // 第 5 帧是**回落段的起点**，所以它仍是满值（`1 - 0/4`）。
        let window = Window::Transient {
            attack: 2,
            hold: 3,
            release: 4,
            fall_to_zero: true,
        };
        let at = |local| window.envelope(local, 60);
        // 上升段：从 0 线性涨到 1（第 0 帧是 0.0，第 1 帧是 0.5）。
        assert_eq!(at(0), 0.0);
        assert!((at(1) - 0.5).abs() < 1e-6, "实得 {}", at(1));
        // 满值段。
        assert_eq!(at(2), 1.0);
        assert_eq!(at(4), 1.0);
        // 回落段：第 5 帧是起点（满值），第 6 帧开始降。
        assert_eq!(at(5), 1.0, "回落段的起点仍是满值");
        assert!((at(6) - 0.75).abs() < 1e-6, "回落 1/4：实得 {}", at(6));
        assert!((at(8) - 0.25).abs() < 1e-6, "回落 3/4：实得 {}", at(8));
        // 结束之后归零（第 9 帧正好走完 2+3+4）。
        assert_eq!(at(9), 0.0);
        assert_eq!(at(100), 0.0, "窗口之后必须一直是 0，不然它就不是瞬时的");
    }

    #[test]
    fn 瞬时窗口能选择不回落() {
        // `fall_to_zero = false`：涨上去就保持。**它不等于 `Always`** ——
        // `Always` 从第 0 帧就是满值，这个从 0 开始爬。
        let window = Window::Transient {
            attack: 2,
            hold: 3,
            release: 4,
            fall_to_zero: false,
        };
        assert_eq!(window.envelope(0, 60), 0.0);
        assert_eq!(window.envelope(1, 60), 0.5);
        assert_eq!(window.envelope(4, 60), 1.0);
        assert_eq!(window.envelope(9, 60), 1.0, "回落段走完之后保持满值");
        assert_eq!(window.envelope(100, 60), 1.0, "永远不归零");
    }

    #[test]
    fn 零长的瞬时窗口是合法的() {
        // 全 0 会得到"瞬间满值再瞬间归零"。**合法输入**（不是错误）——
        // 拒绝它会把"最难的那一帧"变成不可表达。
        let window = Window::Transient {
            attack: 0,
            hold: 0,
            release: 0,
            fall_to_zero: true,
        };
        assert_eq!(window.envelope(0, 60), 0.0, "零窗口在第 0 帧就结束了");
        assert_eq!(window.envelope(5, 60), 0.0);
    }

    #[test]
    fn 淡入淡出窗口在中间是满值() {
        let window = Window::Fade {
            fade_in: 10,
            fade_out: 10,
        };
        let at = |local| window.envelope(local, 100);
        assert_eq!(at(0), 0.0);
        assert!((at(5) - 0.5).abs() < 1e-6, "淡入一半：实得 {}", at(5));
        assert_eq!(at(10), 1.0);
        assert_eq!(at(50), 1.0, "中段满值");
        assert!(at(95) < 1.0 && at(95) > 0.0, "淡出一半：实得 {}", at(95));
        assert_eq!(at(100), 0.0);
    }

    #[test]
    fn 负数帧被当成第零帧() {
        // 求值层不该给出负数，但真给了也不许出 NaN 或越界 ——
        // 那会在画面上变成一个难查的亮点。
        let window = Window::Fade {
            fade_in: 10,
            fade_out: 10,
        };
        assert_eq!(window.envelope(-5, 100), window.envelope(0, 100));
    }

    #[test]
    fn 包络永远落在零到一之间() {
        // **扫一遍各种窗口的整个取值域**：包络跑到 [0,1] 之外会让强度
        // 变成负的或超过满值，那在着色器里表现为"反相"或"过曝"。
        let windows = [
            Window::Always,
            Window::Transient {
                attack: 1,
                hold: 1,
                release: 4,
                fall_to_zero: true,
            },
            Window::Transient {
                attack: 0,
                hold: 0,
                release: 0,
                fall_to_zero: true,
            },
            Window::Transient {
                attack: 5,
                hold: 0,
                release: 0,
                fall_to_zero: false,
            },
            Window::Fade {
                fade_in: 3,
                fade_out: 7,
            },
            // 淡入淡出比时长还长：这是"图层太短"的常见情形，不许算出界。
            Window::Fade {
                fade_in: 200,
                fade_out: 200,
            },
        ];
        for window in windows {
            for local in -3..120 {
                let value = window.envelope(local, 60);
                assert!(
                    (0.0..=1.0).contains(&value),
                    "{window:?} 在第 {local} 帧给出 {value}，跑到 [0,1] 之外了"
                );
                assert!(value.is_finite(), "{window:?} 在第 {local} 帧给出非有限值");
            }
        }
    }

    #[test]
    fn 时间窗是纯函数_同样的输入永远同样的输出() {
        // **这是 T9 的验收判据**："同 t 同结果，跳帧可复现"。
        //
        // 反例是"用累积时间/随机数算包络"：那样顺序播放到第 N 帧
        // 与直接跳到第 N 帧会得到不同的强度 —— 而那正是最难归因的一类差异
        // （成片与预览不一致，但两边各自的逻辑都"看着对"）。
        let window = Window::Transient {
            attack: 3,
            hold: 5,
            release: 7,
            fall_to_zero: true,
        };
        for local in 0..20 {
            // 反复求、乱序求、掺入别的调用 —— 结果必须一模一样。
            let first = window.envelope(local, 60);
            let _ = window.envelope(999, 60);
            let second = window.envelope(local, 60);
            assert_eq!(first, second, "第 {local} 帧两次求值不一致");
        }
        // 正着走一遍与倒着走一遍，逐帧结果相同（回放/seek 的等价性）。
        let forward: Vec<f32> = (0..20).map(|f| window.envelope(f, 60)).collect();
        let backward: Vec<f32> = (0..20)
            .rev()
            .map(|f| window.envelope(f, 60))
            .rev()
            .collect();
        assert_eq!(forward, backward, "顺序求值与逆序求值结果不同");
    }

    #[test]
    fn 特效的总强度是包络乘自身不透明度() {
        let effect = Effect {
            kind: "flash".to_string(),
            params: BTreeMap::new(),
            window: Window::Transient {
                attack: 2,
                hold: 0,
                release: 2,
                fall_to_zero: true,
            },
            opacity: 0.5,
        };
        // 第 0 帧包络 0 -> 总强度 0。
        assert_eq!(effect.strength(0, 60, None), 0.0);
        // 第 1 帧包络 0.5、自身 0.5 -> 0.25。
        assert!((effect.strength(1, 60, None) - 0.25).abs() < 1e-6);
        // 第 2 帧包络 1 -> 0.5。
        assert!((effect.strength(2, 60, None) - 0.5).abs() < 1e-6);
        // 关键帧驱动值**取代**自身不透明度（不是再乘一遍）。
        assert!((effect.strength(2, 60, Some(0.8)) - 0.8).abs() < 1e-6);
    }

    #[test]
    fn 特效强度永远落在零到一之间() {
        // 关键帧给的值可以是任何数（用户在曲线上拖出来的），
        // 所以这一层必须兜住 —— 强度超过 1 会在着色器里变成过曝。
        let effect = Effect {
            kind: "flash".to_string(),
            params: BTreeMap::new(),
            window: Window::Always,
            opacity: 1.0,
        };
        for driven in [-5.0, -0.1, 0.0, 0.5, 1.0, 1.5, 100.0, f32::INFINITY] {
            let value = effect.strength(0, 60, Some(driven));
            assert!(
                (0.0..=1.0).contains(&value),
                "驱动值 {driven} 给出强度 {value}，跑到 [0,1] 之外"
            );
        }
    }

    #[test]
    fn 缓动的端点与中点() {
        for easing in [
            Easing::Linear,
            Easing::EaseIn,
            Easing::EaseOut,
            Easing::EaseInOut,
            Easing::BackOut,
        ] {
            assert!(
                (easing.apply(0.0) - 0.0).abs() < 1e-6,
                "{:?} 在 0 处应当是 0",
                easing
            );
            assert!(
                (easing.apply(1.0) - 1.0).abs() < 1e-6,
                "{:?} 在 1 处应当是 1",
                easing
            );
            // 越界输入要被夹住，而不是外推
            assert!((easing.apply(-5.0) - 0.0).abs() < 1e-6);
            assert!((easing.apply(5.0) - 1.0).abs() < 1e-6);
        }
        assert!((Easing::EaseInOut.apply(0.5) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn 回弹缓动真的会冲过头() {
        // **这条钉的是 `BackOut` 的定义性质**：它**不是**"更慢的 ease_out"，
        // 而是"冲过头再落回来"。少了这个不变量，把它实现成 EaseOut 也能过端点用例。
        let peak = (1..100)
            .map(|i| Easing::BackOut.apply(i as f32 / 100.0))
            .fold(f32::MIN, f32::max);
        assert!(peak > 1.02, "回弹必须冲过 1，实得峰值 {peak}");
        assert!(peak < 1.2, "但也不该冲得离谱，实得 {peak}");

        // 而 `EaseOut` **永不大于 1**（两者不是同一个东西）。
        let ease_out_peak = (1..100)
            .map(|i| Easing::EaseOut.apply(i as f32 / 100.0))
            .fold(f32::MIN, f32::max);
        assert!(
            ease_out_peak <= 1.0 + 1e-6,
            "EaseOut 不该过冲，实得 {ease_out_peak}"
        );
    }

    #[test]
    fn 缓动的取值原样往返_老工程一个字节都不变() {
        // D2 的核心承诺：**JSON 里就是 CSS 缓动字符串**，既有拼写原样写回。
        for (json, expected) in [
            (r#"{"frame":0,"value":1.0,"easing":"linear"}"#, "linear"),
            (r#"{"frame":0,"value":1.0,"easing":"ease_in"}"#, "ease_in"),
            (r#"{"frame":0,"value":1.0,"easing":"ease_out"}"#, "ease_out"),
            (
                r#"{"frame":0,"value":1.0,"easing":"ease_in_out"}"#,
                "ease_in_out",
            ),
            (r#"{"frame":0,"value":1.0,"easing":"back_out"}"#, "back_out"),
            (
                r#"{"frame":0,"value":1.0,"easing":"cubic-bezier(0.2,0.8,0.4,1)"}"#,
                "cubic-bezier(0.2,0.8,0.4,1)",
            ),
            (
                r#"{"frame":0,"value":1.0,"easing":"steps(4, jump-both)"}"#,
                "steps(4, jump-both)",
            ),
        ] {
            let key: Keyframe = serde_json::from_str(json).expect("能读回");
            assert_eq!(key.easing.as_text(), expected, "{json} 的缓动应当原样保留");
            let written = serde_json::to_string(&key).expect("能写出");
            // **缓动那一个值**逐字节不变：读进来写出去还是同一个串（不做归一化、不改拼写）。
            // 不断言整个对象一样 —— target 的缺省由 serde 补写，那是既有行为，与本次无关。
            let round: serde_json::Value = serde_json::from_str(&written).unwrap();
            assert_eq!(
                round.get("easing").and_then(|value| value.as_str()),
                Some(expected),
                "{json} 往返后缓动应当逐字节不变，写出的是 {written}"
            );
        }
    }

    #[test]
    fn 缺省缓动仍然是_linear_那一个词() {
        // 记录**既有行为**：缺省会被 serde 补写出来，写的就是 linear。
        // 这不是本次改的（target 的缺省也一样会写出来），但必须钉住 ——
        // 老工程重写一遍时缓动那一格不能凭空多一个别的词。
        let key: Keyframe = serde_json::from_str(r#"{"frame":3,"value":0.5}"#).expect("能读回");
        assert_eq!(key.easing, Easing::Linear);
        let written = serde_json::to_string(&key).unwrap();
        assert!(
            written.contains(r#""easing":"linear""#),
            "缺省应当写成 linear：{written}"
        );
    }

    #[test]
    fn 认不出来的缓动在契约层是可判定的() {
        let bad = Easing::Css("bounce".to_string());
        assert!(!bad.is_known());
        assert_eq!(bad.form().unwrap_err().code(), "unknown_easing");
        // 求值路径**不许 panic**：未知串退回线性（防御性兜底；正常工程在校验层就被拦住）。
        assert!((bad.apply(0.5) - 0.5).abs() < 1e-6);
        // 认得的串当然要是认得的。
        assert!(Easing::Css("steps(4, jump-both)".to_string()).is_known());
    }

    #[test]
    fn 逐值对上_参照实现的_pow2_两条() {
        // 参照实现 的 `pow2_out(t) = 1-(1-t)^2` 与 `pow2_in(t) = t^2`
        // **与本仓的 EaseOut / EaseIn 逐值相同** —— 所以转译器把那两条
        // 报成"近似"是错的（我先前就报错了）。
        for i in 0..=20 {
            let t = i as f32 / 20.0;
            let want_out = 1.0 - (1.0 - t) * (1.0 - t);
            let want_in = t * t;
            assert!(
                (Easing::EaseOut.apply(t) - want_out).abs() < 1e-6,
                "pow2_out 在 {t} 处"
            );
            assert!(
                (Easing::EaseIn.apply(t) - want_in).abs() < 1e-6,
                "pow2_in 在 {t} 处"
            );
        }
    }
}
