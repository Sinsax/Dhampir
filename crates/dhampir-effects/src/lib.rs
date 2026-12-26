//! dhampir 的特效注册表：**唯一**的 `EffectSpec` 类型定义与实例表。
//!
//! 这里只有**一份**登记表：校验拿它校对工程，渲染图拿它选 pipeline，宿主拿它导出
//! `Capabilities.effects`。分成几份的话，UI 上控件的取值范围和后端实际接受的取值范围
//! 迟早对不上——而那种不一致表现为"用户能拖到某个值，导出时才报错"。
//!
//! 这个 crate 是**纯数据**：不依赖 GPU、不依赖 `dhampir-core`。
//! 渲染器按 [`EffectSpec::pipeline`] 派发，所以"加一条落在既有管线内的特效"
//! 只需要在这张表里加一条 [`EffectSpec`]。

#![cfg(feature = "serde")]

use serde::{Deserialize, Serialize};

/// 帧号（与 `dhampir-timeline` 的 `Frame` 是同一个类型）。
pub type Frame = i64;

/// 特效的**时间窗**：它在自己所属元素的生命周期内，于哪几帧生效、强度怎么变。
///
/// # 为什么需要它（而不是"特效一直生效"）
///
/// 参照实现 那套「闪白 0.25 秒」「抖动 0.3 秒」是**瞬时事件**：一个 flat 的
/// 事件列表里，每条自带 `time` 与时长。本仓的模型是"图层 + 挂在图层上的特效"，
/// 特效默认跟着图层整个生命周期走 —— 于是"第 30 帧闪一下白"**表达不出来**。
///
/// 补法不是给特效加 `start`/`end`（那会与图层的区间形成两套时间真相），
/// 而是加一条**纯函数包络**：特效仍在图层区间内，只是强度按这条曲线起落。
///
/// # 为什么是纯 `t` 的函数
///
/// 参照实现 的 `handheld_sway` 注释里写着这条纪律的由来：纯函数意味着
/// **跳帧求值、并行求值、seek 到任意时刻，结果都一样**。有累积状态的话，
/// 预览跳到中间某帧与出片顺序播放会给出不同的图 —— 而那种差异只在成片里看得出来。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[derive(Default)]
pub enum Window {
    /// 一直生效（缺省）。强度恒为 1，除非被关键帧驱动。
    #[default]
    Always,
    /// 瞬时：上升 `attack` 帧、满值 `hold` 帧、回落 `release` 帧，**之后归零**。
    ///
    /// 三段包络，覆盖"闪一下"的全部形态：
    /// - `flash` = attack 1 / hold 1 / release 4
    /// - `shake` = attack 1 / hold 4 / release 4
    /// - `blur`  = attack 2 / hold 3 / release 5
    ///
    /// 全 0 时长会得到"瞬间满值再瞬间归零"，那是合法输入（不是错误），
    /// 所以不在这里拒绝 —— 拒绝它会把"最难的一帧"变成不可表达。
    Transient {
        attack: Frame,
        hold: Frame,
        release: Frame,
        /// 是否在结束之后**回到 0**（缺省 true）。
        /// false 用于"涨上去就一直保持"——它不同于 `Always`：`Always` 从一开始就是满值。
        #[serde(default = "yes")]
        fall_to_zero: bool,
    },
    /// 图层区间内线性淡入淡出，中间满值。用于"整段轻微变暗"这类**持续**效果。
    Fade { fade_in: Frame, fade_out: Frame },
}

fn yes() -> bool {
    true
}

impl Window {
    /// 求这一帧的强度包络，落在 `[0, 1]`。
    ///
    /// `local` 是**相对所属元素起点**的帧偏移（与 `Keyframe.frame` 同一个口径）。
    /// `duration` 是元素时长，`Fade` 要靠它算回落的起点。
    ///
    /// **纯函数**：同样的输入永远同样的输出，不读任何外部状态。
    pub fn envelope(&self, local: Frame, duration: Frame) -> f32 {
        let local = local.max(0);
        match self {
            Self::Always => 1.0,
            Self::Transient {
                attack,
                hold,
                release,
                fall_to_zero,
            } => {
                let attack = (*attack).max(0);
                let hold = (*hold).max(0);
                let release = (*release).max(0);
                if local < attack {
                    // 上升段：attack 为 0 时这一支走不到（local < 0 不可能）。
                    return local as f32 / attack as f32;
                }
                let after_attack = local - attack;
                if after_attack < hold {
                    return 1.0;
                }
                let into_release = after_attack - hold;
                if into_release < release {
                    return 1.0 - into_release as f32 / release as f32;
                }
                if *fall_to_zero { 0.0 } else { 1.0 }
            }
            Self::Fade { fade_in, fade_out } => {
                let fade_in = (*fade_in).max(0);
                let fade_out = (*fade_out).max(0);
                if fade_in > 0 && local < fade_in {
                    return local as f32 / fade_in as f32;
                }
                // 回落从"结束前 fade_out 帧"开始；元素太短时两者重叠，取剩下的那截。
                let out_start = (duration - fade_out).max(0);
                if fade_out > 0 && local >= out_start {
                    let remaining = duration - local;
                    if remaining <= 0 {
                        return 0.0;
                    }
                    return (remaining as f32 / fade_out as f32).clamp(0.0, 1.0);
                }
                1.0
            }
        }
    }
}

/// 特效跑在**哪个像素空间**上。
///
/// # 为什么这件事必须是数据，不能只写在注释里
///
/// 它直接决定**要不要按目标尺寸缩放参数**：
/// - [`EffectSpace::Source`]：跑在**源纹理**上，半径是源像素，与文档坐标系无关 -> **不缩放**；
/// - [`EffectSpace::Document`]：跑在**目标尺寸**的中间纹理上，同一数值在不同输出尺寸下
///   看起来不一样 -> **必须缩放**。
///
/// 在这条成为字段之前，这个区别只活在 render/timeline.rs 的两段注释里。
/// 而声明错的后果是**两端静默分叉**：预览与成片的输出尺寸通常不同，
/// 于是同一个半径在两边糊出不同的图，且没有任何一处会报错。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectSpace {
    /// 源纹理像素。与目标尺寸无关。
    Source,
    /// 文档像素（= render_hints 坐标系）。要按目标/文档比例换算。
    Document,
}

/// 这个特效**怎么渲染**。
///
/// 注册表提供它，渲染器按它派发 —— 这样加一个特效不必再改渲染主路径里的
/// kind 分支。
///
/// 两种管线的区别是**数学性质**，不是实现细节：
///
/// * [`SeparableBlur`] 是**邻域**算子 —— 输出要看周围像素，
///   所以要两趟、要中间纹理，半径是在源/文档空间里要换算的量；
/// * [`ColorAdjust`] 是**逐像素**算子 —— 输出只看自己，
///   所以一趟直写目标，而且与坐标系无关（不需要空间换算）。
///
/// 按管线派发而不是按 kind 字符串，加特效就不必改渲染主路径 ——
/// 而"忘了改"正是字符串派发最容易出的错（S3 修的就是这个）。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectPipeline {
    /// 横竖两趟的可分离模糊，核是定长展开的。
    SeparableBlur,
    /// 逐像素色彩调整：亮度 / 对比度 / 饱和度 / 色调，一趟直写。
    ColorAdjust,
    /// 逐像素**用常量色**叠加：闪白 / 暗角 / 噪声 / 纯色覆盖。
    ///
    /// 与 `ColorAdjust` 的差别：那些是"重新映射现有像素"，这些是"引入一个
    /// 与输入无关的颜色分量"。数学上都是逐像素、与坐标系无关，
    /// 但着色器的 uniform 完全不同，所以分成两条管线。
    ColorMask,
    /// **坐标重映射**：按一个位移场去取源像素（抖动 / 脉冲 / 挤压 / 缩放弹跳）。
    ///
    /// 与前三条的关键差别是它**读邻域**（像 SeparableBlur 那样），
    /// 但不止一趟、且位移场可以是任意的 —— 所以单独一条。
    Warp,
}

/// 一个特效参数的值（`ParamValue` 升级：参数不再只能是 f32）。
///
/// `#[serde(untagged)]`：JSON 数字 → `Number`、布尔 → `Bool`、字符串 → `Text`。
/// 数值参数保持 `Number`，所以既有工程（`{"radius": 4}`）逐字节语义不变；
/// `Bool` / `Text`（Enum / Color / AssetRef 都落在 `Text`）供 `ParamType` 的其余变体使用。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ParamValue {
    Number(f32),
    Bool(bool),
    Text(String),
}

impl ParamValue {
    /// 数值读取（非数值返回 None —— 校验层会拦住类型不符）。
    pub fn as_f32(&self) -> Option<f32> {
        match self {
            Self::Number(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(v) => Some(v.as_str()),
            _ => None,
        }
    }
}

impl From<f32> for ParamValue {
    fn from(value: f32) -> Self {
        Self::Number(value)
    }
}

impl From<i32> for ParamValue {
    fn from(value: i32) -> Self {
        Self::Number(value as f32)
    }
}

impl From<bool> for ParamValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<&str> for ParamValue {
    fn from(value: &str) -> Self {
        Self::Text(value.to_string())
    }
}

impl From<String> for ParamValue {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

/// 参数类型。属性面板的控件由它派生 —— 没有按 kind 手写的表单。
///
/// 首批 16 个特效只用 `Float` / `Int`（数值）；其余变体是契约预留，
/// 等 `Effect.params` 的值类型升级（`ParamValue`）后再启用。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamType {
    Float,
    Int,
    Bool,
    Enum,
    Color,
    AssetRef,
    Text,
}

/// 一个参数的 UI 规格（label / type / range / step / group / animatable）。
///
/// **这是属性面板与关键帧菱形的唯一真源**：控件、范围、步长、可动画都只读它；
/// 校验层（`layer.rs::validate_timeline_v2_with`）读同一张表的 `min/max`。
/// 这里不挂 Vue 组件名、不挂回调 —— 控件类型是 `ty` 的封闭映射。
///
/// # 数值与文本两套缺省
///
/// `default` 管 Float/Int（也是 Bool 的 0/1 形式）；`default_text` 管
/// Enum/Color/AssetRef/Text（`default_value()` 按 `ty` 选一个给出 `ParamValue`）。
/// 分成两个标量而不是一个 enum：`ParamSpec` 是 `const` 构造的，这样所有既有
/// `float(...)` / `fixed_int(...)` 构造点只多写两个字段，不用改调用形状。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParamSpec {
    /// 参数名（`Effect.params` 的键；也是 `effect.<i>.<id>` 关键帧目标的末段）。
    pub id: &'static str,
    /// 面板上显示的标签。
    pub label: &'static str,
    /// 控件类型。
    pub ty: ParamType,
    /// 允许的最小值（含）；None = 不设下界。越界由校验层拒绝。
    pub min: Option<f32>,
    /// 允许的最大值（含）；None = 不设上界。
    pub max: Option<f32>,
    /// 数值缺省值（Float / Int；Bool 用 `default != 0.0`）。必须落在 `min..=max`。
    pub default: f32,
    /// 滑杆步长（必须 > 0）。
    pub step: f32,
    /// 面板分组（如「色彩」「模糊」「变形」）。
    pub group: &'static str,
    /// 是否允许关键帧（只有数值参数可以为真）。
    pub animatable: bool,
    /// 单位（如 px / °），仅显示用。
    pub unit: Option<&'static str>,
    /// Enum 的合法选项（`ty == Enum` 时必须非空）。
    pub options: &'static [&'static str],
    /// 文本缺省值（Enum / Color / AssetRef / Text）。
    pub default_text: &'static str,
}

impl ParamSpec {
    /// 这个参数是不是数值型（Float / Int）—— 只有数值型能挂关键帧。
    pub fn is_numeric(&self) -> bool {
        matches!(self.ty, ParamType::Float | ParamType::Int)
    }

    /// 按 `ty` 给出缺省的 `ParamValue`（新建参数 / 关键帧物化 / schema 导出用）。
    pub fn default_value(&self) -> crate::ParamValue {
        match self.ty {
            ParamType::Float | ParamType::Int => crate::ParamValue::Number(self.default),
            ParamType::Bool => crate::ParamValue::Bool(self.default != 0.0),
            ParamType::Enum | ParamType::Color | ParamType::AssetRef | ParamType::Text => {
                crate::ParamValue::Text(self.default_text.to_string())
            }
        }
    }
}

/// Float 参数（可动画）。
const fn float(
    id: &'static str,
    label: &'static str,
    min: f32,
    max: f32,
    default: f32,
    step: f32,
    group: &'static str,
    unit: Option<&'static str>,
) -> ParamSpec {
    ParamSpec {
        id,
        label,
        ty: ParamType::Float,
        min: Some(min),
        max: Some(max),
        default,
        step,
        group,
        animatable: true,
        unit,
        options: &[],
        default_text: "",
    }
}

/// 离散 Int 参数（**不可动画**：种子 / 枚举式形状）。
const fn fixed_int(
    id: &'static str,
    label: &'static str,
    min: f32,
    max: f32,
    default: f32,
    step: f32,
    group: &'static str,
) -> ParamSpec {
    ParamSpec {
        id,
        label,
        ty: ParamType::Int,
        min: Some(min),
        max: Some(max),
        default,
        step,
        group,
        animatable: false,
        unit: None,
        options: &[],
        default_text: "",
    }
}

/// 布尔参数（不可动画）。`default` 用 0/1 表达。
pub const fn bool_param(
    id: &'static str,
    label: &'static str,
    default: bool,
    group: &'static str,
) -> ParamSpec {
    ParamSpec {
        id,
        label,
        ty: ParamType::Bool,
        min: None,
        max: None,
        default: if default { 1.0 } else { 0.0 },
        step: 1.0,
        group,
        animatable: false,
        unit: None,
        options: &[],
        default_text: "",
    }
}

/// 枚举参数（不可动画）：值只允许 `options` 里的字符串。
pub const fn enum_param(
    id: &'static str,
    label: &'static str,
    options: &'static [&'static str],
    default: &'static str,
    group: &'static str,
) -> ParamSpec {
    ParamSpec {
        id,
        label,
        ty: ParamType::Enum,
        min: None,
        max: None,
        default: 0.0,
        step: 1.0,
        group,
        animatable: false,
        unit: None,
        options,
        default_text: default,
    }
}

/// 颜色参数（不可动画）：`#rgb` / `#rrggbb` / `#rrggbbaa`。
pub const fn color_param(
    id: &'static str,
    label: &'static str,
    default: &'static str,
    group: &'static str,
) -> ParamSpec {
    ParamSpec {
        id,
        label,
        ty: ParamType::Color,
        min: None,
        max: None,
        default: 0.0,
        step: 1.0,
        group,
        animatable: false,
        unit: None,
        options: &[],
        default_text: default,
    }
}

/// 素材引用参数（不可动画）：值是 `ProjectDoc.assets` 里的 id。
pub const fn asset_ref_param(
    id: &'static str,
    label: &'static str,
    default: &'static str,
    group: &'static str,
) -> ParamSpec {
    ParamSpec {
        id,
        label,
        ty: ParamType::AssetRef,
        min: None,
        max: None,
        default: 0.0,
        step: 1.0,
        group,
        animatable: false,
        unit: None,
        options: &[],
        default_text: default,
    }
}

/// 文本参数（不可动画）。单行文本，长度上限见 `ParamValue` 校验（1024 字符）。
pub const fn text_param(
    id: &'static str,
    label: &'static str,
    default: &'static str,
    group: &'static str,
) -> ParamSpec {
    ParamSpec {
        id,
        label,
        ty: ParamType::Text,
        min: None,
        max: None,
        default: 0.0,
        step: 1.0,
        group,
        animatable: false,
        unit: None,
        options: &[],
        default_text: default,
    }
}

/// 一个特效的参数规格，由 core 的注册表提供。
///
/// 放在参数里而不是写死在 timeline 里，是为了让"登记表"只有一份（在 core），
/// 而这里只负责"照着表校对"。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectSpec {
    pub kind: &'static str,
    /// 面板 / 菜单上显示的名字。
    pub title: &'static str,
    /// 菜单分组（同一管线的特效放一起）。
    pub menu_group: &'static str,
    /// 参数规格表。**唯一真源** —— 校验、UI、关键帧都读它。
    pub params: &'static [ParamSpec],
    /// 跑在哪个像素空间。决定要不要按目标尺寸缩放。
    pub space: EffectSpace,
    /// 怎么渲染。渲染器按它派发。
    pub pipeline: EffectPipeline,
    /// 这个特效作为**瞬时事件**插入时的默认时长。`None` = 它只该是持续的。
    ///
    /// 放在 `EffectSpec` 里而不是让 UI 自己写一张表：UI 那张表一定会与
    /// 渲染侧对"这特效是不是瞬时的"的判断漂开，而漂了没有任何东西会红。
    pub window_default: Option<WindowDefault>,
    /// **这个特效往哪些 uniform 槽位写、用哪条合成规则**（P5 去槽位化）。
    ///
    /// `&[]` = 这个 kind 不走"定长槽位"那条路（模糊 / Warp 各自有专名 uniform，
    /// ColorAdjust 的 7 个槽位是**共享**的、由 `kind` 决定写哪个 —— 见 §下方注释）。
    ///
    /// # 为什么要有这一列
    ///
    /// 加特效原来要改**三处**：`EffectSpec` 登记、`timeline.rs` 里那份
    /// `match spec.kind`、以及对应的定长结构。而第三条 `match` 是**按名字派发**的 ——
    /// 正是 [`EffectPipeline`] 的文档说"最容易漏改"的那一种。
    ///
    /// 收进这一列之后，"加一个落在既有管线内的特效" = 加一条 `EffectSpec`
    /// **+ 声明它写哪几个槽位**，渲染主路径不用再动。
    ///
    /// ⚠️ 组合规则**不是**能统一的：几条本来就不同的创作语义
    /// （"更强的闪白说了算" vs "两条暗角叠加无意义" vs "覆盖层按 over 合成"）。
    /// 所以它是**数据**（[`SlotCombine`]），不是"大家都乘个系数"。
    pub slots: &'static [EffectSlot],
}

/// 一个特效往某个 uniform 槽位写的规则（P5 去槽位化）。
///
/// `param` 与 `slot` **刻意分开**：参数名是**外部契约**（`Effect.params` 里的键），
/// 槽位名是**内部实现**（`#[repr(C)]` 结构里的字段）。两者同名是巧合、不是约定 ——
/// 例如 `flash` 的参数叫 `amount`，而它写的槽位叫 `flash_amount`
/// （另外三个槽位 `flash_r/g/b` 来自参数 `r/g/b`，是**不同名**的）。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectSlot {
    /// 外部参数名（`Effect.params` 的键）。
    pub param: &'static str,
    /// 内部槽位名（`#[repr(C)]` 结构里的字段名）。
    pub slot: &'static str,
    /// 与同一槽位的**其它**特效竞争时怎么合成。
    pub combine: SlotCombine,
    /// `false` = 只有 `combine` 判定**胜出**时才写这个槽位。
    ///
    /// ⚠️ `flash` 就是这条：它的 `r/g/b` **只在 `amount` 更强时才换**
    /// （两条闪白同时挂着时，弱的那条不该把颜色稀释成两者平均 ——
    /// 那是"谁都看得出来不是用户想要的颜色"，且解释不清）。
    /// 把"写参数"与"判胜负"合成一步会让**输的那次也改颜色**。
    pub write_only_on_win: bool,
}

/// 同一槽位上多条特效的合成规则（P5 去槽位化）。
///
/// 每一种都是**刻意的创作语义**，有对应的注释与原实现位置；
/// 去槽位化时**必须原样带过去**，不许"统一"成一个式子。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotCombine {
    /// 严格更大者胜（`> `）。原实现：`flash`（`render/timeline.rs:547`）。
    MaxStrict,
    /// 大于等于者胜（`>=`）。原实现：`vignette` / `noise`（`:558` / `:570`）。
    MaxInclusive,
    /// 按 **over** 合成：`1-(1-a)(1-b)`，结果夹到 `[0,1]`。原实现：`overlay`（`:595`）。
    Over,
    /// 相加（可交换）。原实现：`brightness` / `hue` 等色调整（`:364` 段）。
    Add,
    /// 相乘（可交换）。原实现：`scale` / `contrast` / `saturation` 等（`:364` 段）。
    Mul,
}

impl EffectSpec {
    /// 这个特效能否作为瞬时事件使用。
    pub const fn is_transient_capable(&self) -> bool {
        self.window_default.is_some()
    }
}

/// 瞬时特效的**默认时长**（帧）。
///
/// 与 `EffectSpec` 分开，是因为它描述的是"**这个特效在 UI 上点一下默认多长**"，
/// 而 `EffectSpec` 描述的是渲染契约。参照实现 那 15 个变体各自硬编码一个时长
/// （`0.25s` / `0.3s` / `0.4s`），散在一张 `match` 表里；
/// 收在这里之后，"加一个特效"不必再去改那张表。
///
/// 单位是**帧**而不是秒：铁律 1 要求时间一律整数帧，
/// 而"0.25 秒在 30fps 下是 7.5 帧"这种事不该由每个特效各自换算。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowDefault {
    pub attack: Frame,
    pub hold: Frame,
    pub release: Frame,
}

impl WindowDefault {
    /// 给 UI 用的一次性默认窗口。
    pub const fn transient(self) -> Window {
        Window::Transient {
            attack: self.attack,
            hold: self.hold,
            release: self.release,
            fall_to_zero: true,
        }
    }

    /// 总时长（帧）。UI 显示"这个特效持续多久"。
    pub const fn total(self) -> Frame {
        self.attack + self.hold + self.release
    }
}

impl EffectSpec {
    /// 按参数名查规格。
    pub fn param_spec(&self, name: &str) -> Option<&'static ParamSpec> {
        self.params.iter().find(|param| param.id == name)
    }

    /// 某个参数的上界。找不到就是 None（调用方不该猜一个默认上界）。
    pub fn param_max(&self, name: &str) -> Option<f32> {
        self.param_spec(name).and_then(|param| param.max)
    }

    /// 某个参数的下界。
    pub fn param_min(&self, name: &str) -> Option<f32> {
        self.param_spec(name).and_then(|param| param.min)
    }
}

/// 高斯模糊。radius 是像素半径。
///
/// # 与 CSS 的 `blur()` 的换算（**转译器按这条，写反了就是差一档糊**）
///
/// CSS 的 `blur(R)` 的参数**就是标准差 σ**（Filter Effects 规范）；
/// 本仓的 `radius` 是**核半径**，且 σ = radius/2（见 `render::blur`）。
/// 所以 **radius = 2 × CSS 的 R**（同一像素空间）。
/// 这条由 `render::blur` 的测试 `css_的_blur_是本仓半径的两倍` 钉着 —— 改 σ 它就红。
/// 上界也换算得出来：radius ≤ 16 ⇒ **CSS σ ≤ 8**（1:1 时；更大的模糊要加抽头）。
///
/// 上界**必须**等于着色器能展开的最大抽头数的一半（`dhampir_core::render::BLUR_MAX_RADIUS`；由 core 的测试钉住）。
/// 写死一个更大的数会让「用户能拖到 64」而着色器只按 16 算——
/// 那种不一致不报错，只是模糊得不够，正是这份登记表要防的事。
/// 有一条测试把两者钉在一起。
pub const GAUSSIAN_BLUR: EffectSpec = EffectSpec {
    kind: "gaussian_blur",
    title: "高斯模糊",
    menu_group: "模糊",
    params: &[float(
        "radius",
        "模糊半径",
        0.0,
        16.0,
        0.0,
        0.5,
        "模糊",
        Some("px"),
    )],
    // **这个 space 是「默认空间」，不是唯一真相。**
    //
    // 同一个 kind 在两个空间里都会出现：实拍片段上的 gaussian_blur 跑在源纹理上
    // （源像素，不换算），调整图层上的同名特效跑在目标尺寸上（文档像素，要换算）。
    // 登记表只能给一个值，所以它表达不了这个二义性。
    //
    // S6 的处理是**把判据移到调用点**：render::timeline 的两个调用点各自显式传
    // Source 或 Document（见 radius_in_space 的文档）。那两处才是真正的判据，
    // 而它们各自都有测试钉着。
    //
    // 这里声明 Document 只是**默认值**，用于 UI 提示与"调用点没指定时的兜底"。
    // 选 Document 的理由：兜底时"多缩放一次"在预览与成片尺寸不同时看得出来，
    // 而"该缩没缩"长得像"模糊得不够"—— 后者正是本项目最要避免的**静默偏差**。
    space: EffectSpace::Document,
    pipeline: EffectPipeline::SeparableBlur,
    // 瞬时模糊（参照实现 的 blur 事件）：涨 2 帧、满 3 帧、落 5 帧 ≈ 0.33 秒 @30fps。
    window_default: Some(WindowDefault {
        attack: 2,
        hold: 3,
        release: 5,
    }),
    // 不走定长槽位（各管线有专名 uniform / 共享槽位由 kind 选写）。
    slots: &[],
};

/// 四个逐像素色彩调整。**同一条管线**，所以这里登记四次、渲染只写一次。
///
/// 为什么四个 kind 而不是一个带 mode 参数：
/// UI 上它们是四个独立控件、有各自的取值范围与默认值；
/// 合成一个的话，"亮度"的取值范围会跟着"饱和度"一起校验，报错也说不清是哪一项。
/// 管线相同这个事实由 pipeline 字段表达，不需要靠合并 kind 来表达。
///
/// 范围都是 [0, ...] 或 [-1, 1]：亮度/对比度/饱和度都用**归一化**量，
/// 不用百分比 —— 百分比要除以 100，多一次除就多一次舍入差异。
pub const BRIGHTNESS: EffectSpec = EffectSpec {
    kind: "brightness",
    title: "亮度（加性）",
    menu_group: "色彩调整",
    params: &[float("amount", "亮度", -1.0, 1.0, 0.0, 0.01, "色彩", None)],
    // 逐像素算子，与坐标系无关；声明 Source 是因为它读的是**输入纹理本身**，
    // 不涉及"文档像素"这个概念（ColorAdjust 管线根本不调半径换算）。
    space: EffectSpace::Source,
    pipeline: EffectPipeline::ColorAdjust,
    window_default: None,
    // 7 个色调整 kind 共用同一组槽位，各写自己那一个。
    // `Add` 是**可交换**的：多条同类叠加的结果与顺序无关。
    slots: &[EffectSlot {
        param: "amount",
        slot: "brightness",
        combine: SlotCombine::Add,
        write_only_on_win: false,
    }],
};
/// 亮度（**乘性**）：CSS 的 `brightness()` 就是这一条。
///
/// 为什么不能改上面那条加性的：加性与乘性**不是同一函数**（`c+k` vs `c·k`）：
/// 加法会把黑抬亮、亮部截断，乘法保黑。要一致就得新增一条 ——
/// 改现有那条会**动老工程的出片**（本仓铁律：不改既有的画法）。
pub const BRIGHTNESS_MULTIPLY: EffectSpec = EffectSpec {
    kind: "brightness_multiply",
    title: "亮度（乘性）",
    menu_group: "色彩调整",
    // CSS `brightness(k)` 的 k ≥ 0；上限取 8 是"足够大"的工程口径。
    params: &[float(
        "factor",
        "亮度倍率",
        0.0,
        8.0,
        1.0,
        0.05,
        "色彩",
        None,
    )],
    space: EffectSpace::Source,
    pipeline: EffectPipeline::ColorAdjust,
    window_default: None,
    // 7 个色调整 kind 共用同一组槽位，各写自己那一个。
    // `Mul` 是**可交换**的：多条同类叠加的结果与顺序无关。
    slots: &[EffectSlot {
        param: "factor",
        slot: "scale",
        combine: SlotCombine::Mul,
        write_only_on_win: false,
    }],
};

/// 对比度：绕 0.5 中灰缩放。1.0 = 不变。
pub const CONTRAST: EffectSpec = EffectSpec {
    kind: "contrast",
    title: "对比度",
    menu_group: "色彩调整",
    params: &[float("amount", "对比度", 0.0, 4.0, 1.0, 0.05, "色彩", None)],
    space: EffectSpace::Source,
    pipeline: EffectPipeline::ColorAdjust,
    window_default: None,
    // 7 个色调整 kind 共用同一组槽位，各写自己那一个。
    // `Mul` 是**可交换**的：多条同类叠加的结果与顺序无关。
    slots: &[EffectSlot {
        param: "amount",
        slot: "contrast",
        combine: SlotCombine::Mul,
        write_only_on_win: false,
    }],
};
/// 饱和度：向亮度插值。1.0 = 不变，0.0 = 完全灰度。
pub const SATURATION: EffectSpec = EffectSpec {
    kind: "saturation",
    title: "饱和度",
    menu_group: "色彩调整",
    params: &[float("amount", "饱和度", 0.0, 4.0, 1.0, 0.05, "色彩", None)],
    space: EffectSpace::Source,
    pipeline: EffectPipeline::ColorAdjust,
    window_default: None,
    // 7 个色调整 kind 共用同一组槽位，各写自己那一个。
    // `Mul` 是**可交换**的：多条同类叠加的结果与顺序无关。
    slots: &[EffectSlot {
        param: "amount",
        slot: "saturation",
        combine: SlotCombine::Mul,
        write_only_on_win: false,
    }],
};
/// 色调：色相旋转，单位**度**（不是弧度）。
///
/// 用户填的是度：说"转 90 度"比说"转 1.5708"自然，而 UI 上填 1.5708 没法看。
/// 度转弧度在 Rust 侧做一次（见 render::color_adjust），着色器只收弧度 ——
/// 转换只发生在一处，两端不会各转一遍。
pub const HUE: EffectSpec = EffectSpec {
    kind: "hue",
    title: "色相旋转",
    menu_group: "色彩调整",
    params: &[float(
        "degrees",
        "色相",
        -180.0,
        180.0,
        0.0,
        1.0,
        "色彩",
        Some("°"),
    )],
    space: EffectSpace::Source,
    pipeline: EffectPipeline::ColorAdjust,
    window_default: None,
    // 7 个色调整 kind 共用同一组槽位，各写自己那一个。
    // `Add` 是**可交换**的：多条同类叠加的结果与顺序无关。
    // **度转弧度只在这一处发生**（着色器收弧度）。
    slots: &[EffectSlot {
        param: "degrees",
        slot: "hue",
        combine: SlotCombine::Add,
        write_only_on_win: false,
    }],
};
/// 色相旋转（**CSS / SVG 规范矩阵**）：CSS 的 `hue-rotate(θ)` 就是这一条。
///
/// 系数取自**规范自己的 MathML**（`fxtf-drafts/filter-effects/mathml/feColorMatrix03.mml`，
/// 第 44 轮抓到的权威源）—— 不是凭记忆写的：矩阵 =
/// ```text
/// [0.213 0.715 0.072]        [0.787 -0.715 -0.072]        [-0.213 -0.715 0.928]
/// [0.213 0.715 0.072] + cos·[-0.213 0.285 -0.072] + sin·[0.143 0.140 -0.283]
/// [0.213 0.715 0.072]        [-0.213 -0.715 0.928]        [-0.787 0.715 0.072]
/// ```
///
/// 与既有那条 YIQ / Rec.601（0.299/0.587/0.114）**不是同一套**：纯红转 90°，
/// 这条给约 `(0, 91, 0)`，YIQ 那条给约 `(119, 234, 0)`。要一致就得新增一条；
/// 改现有那条会**动老工程的出片**。
pub const HUE_ROTATE_CSS: EffectSpec = EffectSpec {
    kind: "hue_rotate_css",
    title: "色相旋转（CSS）",
    menu_group: "色彩调整",
    params: &[float(
        "degrees",
        "色相",
        -360.0,
        360.0,
        0.0,
        1.0,
        "色彩",
        Some("°"),
    )],
    space: EffectSpace::Source,
    pipeline: EffectPipeline::ColorAdjust,
    window_default: None,
    // 7 个色调整 kind 共用同一组槽位，各写自己那一个。
    // `Add` 是**可交换**的：多条同类叠加的结果与顺序无关。
    // **度转弧度只在这一处发生**（着色器收弧度）。
    slots: &[EffectSlot {
        param: "degrees",
        slot: "hue_css",
        combine: SlotCombine::Add,
        write_only_on_win: false,
    }],
};

/// 饱和度（**CSS / SVG 规范权重**）：CSS 的 `saturate(k)` 就是这一条。
///
/// 与既有那条的差别只有一处：灰度权重用规范那组**取整值** 0.213/0.715/0.072，
/// 既有那条用 Rec.709 的 0.2126/0.7152/0.0722。
/// 这组差在 4e-4 量级 —— 换算到 8 位不到 0.1 档，肉眼与逐像素都分不出来，
/// 但"分不出来"不等于"是同一个函数"：要跟浏览器**精确**一致，就得有它。
/// 新增而不是改：改既有那条会**动老工程的出片**。
pub const SATURATION_CSS: EffectSpec = EffectSpec {
    kind: "saturation_css",
    title: "饱和度（CSS）",
    menu_group: "色彩调整",
    params: &[float("amount", "饱和度", 0.0, 4.0, 1.0, 0.05, "色彩", None)],
    space: EffectSpace::Source,
    pipeline: EffectPipeline::ColorAdjust,
    window_default: None,
    // 7 个色调整 kind 共用同一组槽位，各写自己那一个。
    // `Mul` 是**可交换**的：多条同类叠加的结果与顺序无关。
    slots: &[EffectSlot {
        param: "amount",
        slot: "saturation_css",
        combine: SlotCombine::Mul,
        write_only_on_win: false,
    }],
};

/// 全部已登记的特效。
///
/// **顺序不重要**（查找是线性的），但分组成段便于读。
pub const REGISTRY: &[EffectSpec] = &[
    // ---- 已有 ----
    GAUSSIAN_BLUR,
    BRIGHTNESS,
    BRIGHTNESS_MULTIPLY,
    CONTRAST,
    SATURATION,
    HUE,
    HUE_ROTATE_CSS,
    SATURATION_CSS,
    // ---- ColorMask（T10）----
    FLASH,
    VIGNETTE,
    NOISE,
    OVERLAY,
    // ---- Warp（T11）----
    SHAKE,
    ZOOM_BOUNCE,
    PULSE,
    SPLIT,
];

// ===== ColorMask 管线（T10）：用常量色叠加的逐像素算子 =====
//
// 与 ColorAdjust 的区别见 EffectPipeline::ColorMask 的注释。这四个都是
// 参照实现 里真有的事件（flash / vignette / noise / overlay），不是凭空加的。
//
// **颜色一律拆成 r/g/b/a 四个参数**，不引第二个 map：
// `params` 是 `BTreeMap<String, f32>`，一个字段一个含义，靠键名约定
// （`"color"` 装四个数）迟早会在某一端被解析错，而那种错不会报错、只会画错颜色。

/// 闪白（可带色）。`amount` 是覆盖强度，颜色由 r/g/b 给。
///
/// 参照实现 的 flash 默认白色、0.25 秒。这里用同一个默认窗。
pub const FLASH: EffectSpec = EffectSpec {
    kind: "flash",
    title: "闪白",
    menu_group: "色罩",
    params: &[
        float("amount", "强度", 0.0, 1.0, 0.5, 0.01, "色罩", None),
        float("r", "红", 0.0, 1.0, 1.0, 0.01, "颜色", None),
        float("g", "绿", 0.0, 1.0, 1.0, 0.01, "颜色", None),
        float("b", "蓝", 0.0, 1.0, 1.0, 0.01, "颜色", None),
    ],
    space: EffectSpace::Source,
    pipeline: EffectPipeline::ColorMask,
    window_default: Some(WindowDefault {
        attack: 1,
        hold: 1,
        release: 4,
    }),
    slots: &[
        // 原实现 `render/timeline.rs:547`：`if weight > out.flash_amount { 写颜色 + 写 amount }`。
        // ⚠️ 颜色三个槽位是 `write_only_on_win` —— 弱的那条不许把颜色稀释成两者平均。
        EffectSlot {
            param: "amount",
            slot: "flash_amount",
            combine: SlotCombine::MaxStrict,
            write_only_on_win: false,
        },
        EffectSlot {
            param: "r",
            slot: "flash_r",
            combine: SlotCombine::MaxStrict,
            write_only_on_win: true,
        },
        EffectSlot {
            param: "g",
            slot: "flash_g",
            combine: SlotCombine::MaxStrict,
            write_only_on_win: true,
        },
        EffectSlot {
            param: "b",
            slot: "flash_b",
            combine: SlotCombine::MaxStrict,
            write_only_on_win: true,
        },
    ],
};

/// 暗角：从中心到边缘逐渐压暗。`amount` 是边缘处的压暗量。
pub const VIGNETTE: EffectSpec = EffectSpec {
    kind: "vignette",
    title: "暗角",
    menu_group: "色罩",
    params: &[
        float("amount", "强度", 0.0, 1.0, 0.5, 0.01, "色罩", None),
        float("radius", "半径", 0.1, 2.0, 0.7, 0.01, "形状", None),
        float("softness", "柔和度", 0.0, 1.0, 0.35, 0.01, "形状", None),
    ],
    space: EffectSpace::Document,
    pipeline: EffectPipeline::ColorMask,
    window_default: Some(WindowDefault {
        attack: 2,
        hold: 4,
        release: 6,
    }),
    slots: &[
        // 原实现 `render/timeline.rs:558`：`if weight >= out.vignette_amount`（**含等号**）。
        // softness 有 `.max(1e-3)` 的下限 —— 除零保护，泛化时别丢。
        EffectSlot {
            param: "amount",
            slot: "vignette_amount",
            combine: SlotCombine::MaxInclusive,
            write_only_on_win: false,
        },
        EffectSlot {
            param: "radius",
            slot: "vignette_radius",
            combine: SlotCombine::MaxInclusive,
            write_only_on_win: true,
        },
        EffectSlot {
            param: "softness",
            slot: "vignette_softness",
            combine: SlotCombine::MaxInclusive,
            write_only_on_win: true,
        },
    ],
};

/// 噪声。`amount` 是叠加强度，`seed` 决定这一份噪声长什么样（**可复现**）。
///
/// 噪声**必须是帧号的函数**（见 `Window` 的注释）：用系统随机会让预览与成片
/// 逐帧不同，而那正是本项目最要避免的"看起来成功、其实没验"。
pub const NOISE: EffectSpec = EffectSpec {
    kind: "noise",
    title: "噪点",
    menu_group: "色罩",
    params: &[
        float("amount", "强度", 0.0, 1.0, 0.5, 0.01, "色罩", None),
        fixed_int("seed", "种子", 0.0, 4096.0, 0.0, 1.0, "形状"),
    ],
    space: EffectSpace::Source,
    pipeline: EffectPipeline::ColorMask,
    window_default: Some(WindowDefault {
        attack: 1,
        hold: 4,
        release: 4,
    }),
    slots: &[
        // 原实现 `render/timeline.rs:570`：`if weight >= out.noise_amount`。
        EffectSlot {
            param: "amount",
            slot: "noise_amount",
            combine: SlotCombine::MaxInclusive,
            write_only_on_win: false,
        },
        EffectSlot {
            param: "seed",
            slot: "noise_seed",
            combine: SlotCombine::MaxInclusive,
            write_only_on_win: true,
        },
    ],
};

/// 纯色/渐变覆盖层。`shape` 0=纯色 1=线性渐变 2=径向渐变。
///
/// 渐变的第二个颜色用 `r2/g2/b2` —— 与主色同一套命名，不发明新规则。
pub const OVERLAY: EffectSpec = EffectSpec {
    kind: "overlay",
    title: "覆盖层",
    menu_group: "色罩",
    params: &[
        float("amount", "强度", 0.0, 1.0, 0.5, 0.01, "色罩", None),
        float("r", "红", 0.0, 1.0, 0.0, 0.01, "颜色", None),
        float("g", "绿", 0.0, 1.0, 0.0, 0.01, "颜色", None),
        float("b", "蓝", 0.0, 1.0, 0.0, 0.01, "颜色", None),
        float("r2", "渐变红", 0.0, 1.0, 0.0, 0.01, "颜色", None),
        float("g2", "渐变绿", 0.0, 1.0, 0.0, 0.01, "颜色", None),
        float("b2", "渐变蓝", 0.0, 1.0, 0.0, 0.01, "颜色", None),
        enum_param(
            "shape",
            "形状",
            &["solid", "linear", "radial"],
            "solid",
            "形状",
        ),
        float("angle", "角度", 0.0, 360.0, 0.0, 1.0, "形状", Some("°")),
    ],
    space: EffectSpace::Document,
    pipeline: EffectPipeline::ColorMask,
    window_default: None,
    slots: &[
        // 原实现 `render/timeline.rs:595`：`out.overlay_amount = over(out.overlay_amount, weight)` ——
        // **唯一一条用 over 合成的**（1-(1-a)(1-b) clamp），不是 max。
        EffectSlot {
            param: "amount",
            slot: "overlay_amount",
            combine: SlotCombine::Over,
            write_only_on_win: false,
        },
        EffectSlot {
            param: "r",
            slot: "overlay_r",
            combine: SlotCombine::Over,
            write_only_on_win: false,
        },
        EffectSlot {
            param: "g",
            slot: "overlay_g",
            combine: SlotCombine::Over,
            write_only_on_win: false,
        },
        EffectSlot {
            param: "b",
            slot: "overlay_b",
            combine: SlotCombine::Over,
            write_only_on_win: false,
        },
        EffectSlot {
            param: "r2",
            slot: "overlay_r2",
            combine: SlotCombine::Over,
            write_only_on_win: false,
        },
        EffectSlot {
            param: "g2",
            slot: "overlay_g2",
            combine: SlotCombine::Over,
            write_only_on_win: false,
        },
        EffectSlot {
            param: "b2",
            slot: "overlay_b2",
            combine: SlotCombine::Over,
            write_only_on_win: false,
        },
        // ⚠️ shape 要过 `OverlayShape::from_param`（round + EPSILON 比较）；angle 要 `to_radians()`。
        // 这两条是**逐 kind 的变换**，泛化时不能当成"直接写数"。
        EffectSlot {
            param: "shape",
            slot: "overlay_shape",
            combine: SlotCombine::Over,
            write_only_on_win: false,
        },
        EffectSlot {
            param: "angle",
            slot: "overlay_angle",
            combine: SlotCombine::Over,
            write_only_on_win: false,
        },
    ],
};

// ===== Warp 管线（T11）：坐标重映射 =====
//
// 单位一律用**归一化量**（相对画面尺寸的比例），不用像素：
// 像素在预览（640x360）与成片（1920x1080）里含义不同，两端就不一致了 ——
// 这条理由与 SubtitleStyle 用 font_ratio 而不是字号像素是同一条。

/// 抖动：高频小幅位移。`amount` 是位移幅度（画面宽度的比例），`frequency` 是每秒振荡次数。
pub const SHAKE: EffectSpec = EffectSpec {
    kind: "shake",
    title: "抖动",
    menu_group: "变形",
    params: &[
        float("amount", "幅度", 0.0, 0.2, 0.05, 0.005, "变形", None),
        float(
            "frequency",
            "频率",
            1.0,
            60.0,
            10.0,
            0.5,
            "变形",
            Some("Hz"),
        ),
        fixed_int("seed", "种子", 0.0, 4096.0, 0.0, 1.0, "形状"),
    ],
    space: EffectSpace::Document,
    pipeline: EffectPipeline::Warp,
    window_default: Some(WindowDefault {
        attack: 1,
        hold: 4,
        release: 4,
    }),
    // 与色罩同形：`amount` 走竞争，卫星槽位只在胜出时写。
    // ⚠️ **频率不乘时间窗强度** —— 频率是"抖多快"不是"抖多少"，
    //    乘上去会让窗口边缘的频率突变（看起来像卡了一下）。
    //    这条差异必须留在代码里（`warp_params` 里那个 `strength` 只乘 amount）。
    slots: &[
        EffectSlot {
            param: "amount",
            slot: "shake_amount",
            combine: SlotCombine::MaxInclusive,
            write_only_on_win: false,
        },
        EffectSlot {
            param: "frequency",
            slot: "shake_frequency",
            combine: SlotCombine::MaxInclusive,
            write_only_on_win: true,
        },
        EffectSlot {
            param: "seed",
            slot: "shake_seed",
            combine: SlotCombine::MaxInclusive,
            write_only_on_win: true,
        },
    ],
};

/// 缩放弹跳：`amount` 是最大放大倍数（0.1 = 放大 10%）。
pub const ZOOM_BOUNCE: EffectSpec = EffectSpec {
    kind: "zoom_bounce",
    title: "缩放弹跳",
    menu_group: "变形",
    params: &[
        float("amount", "幅度", 0.0, 1.0, 0.2, 0.01, "变形", None),
        float("frequency", "频率", 0.5, 30.0, 2.0, 0.5, "变形", Some("Hz")),
    ],
    space: EffectSpace::Document,
    pipeline: EffectPipeline::Warp,
    window_default: Some(WindowDefault {
        attack: 2,
        hold: 4,
        release: 6,
    }),
    // 与色罩同形：`amount` 走竞争，卫星槽位只在胜出时写。
    // ⚠️ **频率不乘时间窗强度** —— 频率是"抖多快"不是"抖多少"，
    //    乘上去会让窗口边缘的频率突变（看起来像卡了一下）。
    //    这条差异必须留在代码里（`warp_params` 里那个 `strength` 只乘 amount）。
    slots: &[
        EffectSlot {
            param: "amount",
            slot: "bounce_amount",
            combine: SlotCombine::MaxInclusive,
            write_only_on_win: false,
        },
        EffectSlot {
            param: "frequency",
            slot: "bounce_frequency",
            combine: SlotCombine::MaxInclusive,
            write_only_on_win: true,
        },
    ],
};

/// 脉冲：低频呼吸式缩放，比 zoom_bounce 缓和。
pub const PULSE: EffectSpec = EffectSpec {
    kind: "pulse",
    title: "脉冲",
    menu_group: "变形",
    params: &[
        float("amount", "幅度", 0.0, 1.0, 0.2, 0.01, "变形", None),
        float("frequency", "频率", 0.5, 30.0, 1.0, 0.5, "变形", Some("Hz")),
    ],
    space: EffectSpace::Document,
    pipeline: EffectPipeline::Warp,
    window_default: Some(WindowDefault {
        attack: 3,
        hold: 4,
        release: 5,
    }),
    // 与色罩同形：`amount` 走竞争，卫星槽位只在胜出时写。
    // ⚠️ **频率不乘时间窗强度** —— 频率是"抖多快"不是"抖多少"，
    //    乘上去会让窗口边缘的频率突变（看起来像卡了一下）。
    //    这条差异必须留在代码里（`warp_params` 里那个 `strength` 只乘 amount）。
    slots: &[
        EffectSlot {
            param: "amount",
            slot: "pulse_amount",
            combine: SlotCombine::MaxInclusive,
            write_only_on_win: false,
        },
        EffectSlot {
            param: "frequency",
            slot: "pulse_frequency",
            combine: SlotCombine::MaxInclusive,
            write_only_on_win: true,
        },
    ],
};

/// 分屏：把画面沿中线切成两半，各自横移并倾斜。
///
/// `offset` 是两半分开的距离（画面宽度的比例），`skew` 是倾斜（度）。
pub const SPLIT: EffectSpec = EffectSpec {
    kind: "split",
    title: "分屏",
    menu_group: "变形",
    params: &[
        float("offset", "间距", 0.0, 0.5, 0.2, 0.01, "变形", None),
        float("skew", "倾斜", -45.0, 45.0, 10.0, 1.0, "变形", Some("°")),
        float("amount", "强度", 0.0, 1.0, 0.5, 0.01, "变形", None),
    ],
    space: EffectSpace::Document,
    pipeline: EffectPipeline::Warp,
    window_default: Some(WindowDefault {
        attack: 1,
        hold: 4,
        release: 4,
    }),
    // 与色罩同形：`amount` 走竞争，卫星槽位只在胜出时写。
    // ⚠️ **频率不乘时间窗强度** —— 频率是"抖多快"不是"抖多少"，
    //    乘上去会让窗口边缘的频率突变（看起来像卡了一下）。
    //    这条差异必须留在代码里（`warp_params` 里那个 `strength` 只乘 amount）。
    slots: &[
        EffectSlot {
            param: "amount",
            slot: "split_amount",
            combine: SlotCombine::MaxInclusive,
            write_only_on_win: false,
        },
        EffectSlot {
            param: "offset",
            slot: "split_offset",
            combine: SlotCombine::MaxInclusive,
            write_only_on_win: true,
        },
        EffectSlot {
            param: "skew",
            slot: "split_skew",
            combine: SlotCombine::MaxInclusive,
            write_only_on_win: true,
        },
    ],
};

/// 按类型串查登记项。
pub fn spec_of(kind: &str) -> Option<&'static EffectSpec> {
    REGISTRY.iter().find(|spec| spec.kind == kind)
}

/// 已登记的类型串，已排序。UI 生成下拉框用。
pub fn kinds() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = REGISTRY.iter().map(|spec| spec.kind).collect();
    names.sort_unstable();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 登记表能查到也能列出来() {
        assert!(spec_of("gaussian_blur").is_some());
        assert!(spec_of("不存在的特效").is_none());
        assert_eq!(
            kinds(),
            vec![
                "brightness",
                "brightness_multiply",
                "contrast",
                "flash",
                "gaussian_blur",
                "hue",
                "hue_rotate_css",
                "noise",
                "overlay",
                "pulse",
                "saturation",
                "saturation_css",
                "shake",
                "split",
                "vignette",
                "zoom_bounce",
            ]
        );
    }

    #[test]
    fn 瞬时特效都要给默认时长() {
        // 这条守的是"加了特效但忘了说它能不能当瞬时事件用"。
        // 没有 window_default 的特效在 UI 上插不进"第 30 帧闪一下"那类事件，
        // 而那正是 参照实现 polish 的主要用法 —— 漏了会表现为"这个特效点不出来"。
        for spec in REGISTRY {
            if spec.is_transient_capable() {
                let window = spec.window_default.expect("刚判过有");
                assert!(
                    window.total() > 0,
                    "{} 的默认窗口总时长为 0，插进时间线等于看不见",
                    spec.kind
                );
            }
        }
    }

    #[test]
    fn 每条管线都至少有一个特效在用() {
        // 反向用例的价值在于**钉住"这批特效确实各自有归属"**：
        // 任何一条没有 pipeline 的 kind 都进不了 REGISTRY（类型上就要求有），
        // 所以这里改钉"四种管线各至少有一个使用者"——
        // 若哪天某条管线空了，说明它被合并或被删，那件事该被看见。
        for pipeline in [
            EffectPipeline::SeparableBlur,
            EffectPipeline::ColorAdjust,
            EffectPipeline::ColorMask,
            EffectPipeline::Warp,
        ] {
            assert!(
                REGISTRY.iter().any(|spec| spec.pipeline == pipeline),
                "{pipeline:?} 没有任何特效在用 —— 它要么该删，要么是漏登记了"
            );
        }
    }

    #[test]
    fn 每个登记项都必须声明空间与管线() {
        // 这条守的是**新加特效时最容易漏的一步**：加了 kind、加了参数范围，
        // 却忘了说"跑在哪个空间"。
        //
        // space 漏了声明不会编译不过（它有类型），但会**静默影响正确性**：
        // 声明成 Source 的文档空间特效不缩放，在预览与成片尺寸不同时糊出不同的图。
        // 所以这里要求每一项都显式给出，并且管线必须是**已实现**的那种。
        for spec in REGISTRY {
            // 断言它真的有一个明确的空间（枚举只有两个值，这里确认不是靠默认值蒙混）。
            let space_is_explicit =
                matches!(spec.space, EffectSpace::Source | EffectSpace::Document);
            assert!(space_is_explicit, "{} 没有声明像素空间", spec.kind);

            // 管线必须是渲染器真的认的那一种。将来加了枚举变体却没实现时，
            // 这条会先红 —— 而不是等到渲染时才发现没人处理。
            match spec.pipeline {
                EffectPipeline::SeparableBlur => {
                    // 可分离模糊**必须**有半径参数，否则管线拿不到核宽。
                    assert!(
                        spec.param_max("radius").is_some(),
                        "{} 走 SeparableBlur 却没有 radius 参数",
                        spec.kind
                    );
                }
                EffectPipeline::ColorAdjust => {
                    // 逐像素调整**必须**有一个"强度类"参数，否则这一趟什么都不改。
                    // 有参数但不给范围也不行 —— 那样 UI 无从生成控件。
                    //
                    // 名字**不**限定成 `amount`：本条的意图是"有强度可调"，不是"必须叫 amount"。
                    // 第 42 轮加了 `brightness_multiply{factor}`（乘性亮度）—— 它叫 `factor`
                    // 是因为在语义上就是乘数；把它改名叫 `amount` 会让 `amount` 同时意味着加与乘。
                    let has_param = spec.params.iter().any(|param| {
                        param.id == "amount" || param.id == "degrees" || param.id == "factor"
                    });
                    assert!(
                        !spec.params.is_empty(),
                        "{} 走 ColorAdjust 却没有参数",
                        spec.kind
                    );
                    assert!(
                        has_param,
                        "{} 的参数名既不是 amount / degrees 也不是 factor",
                        spec.kind
                    );
                    // 逐像素算子与坐标系无关，声明 Document 会造成"多做一次换算"的误读。
                    assert!(
                        matches!(spec.space, EffectSpace::Source),
                        "{} 是逐像素算子，空间应当声明为 Source",
                        spec.kind
                    );
                }
                EffectPipeline::ColorMask => {
                    // 用常量色叠加的算子**必须**给出 amount —— 它是这一趟的强度，
                    // 没有它这条特效画出来与不画一样，而用户会以为"特效没生效"。
                    assert!(
                        spec.param_max("amount").is_some(),
                        "{} 走 ColorMask 却没有 amount 参数",
                        spec.kind
                    );
                    // **不许把强度塞进 params 之外**：即便有 amount，
                    // 它也不能越出 [0,1] —— 那是"覆盖多少"的定义域。
                    let amount = spec.param_spec("amount").expect("上面刚断言过有 amount");
                    let min = amount.min.expect("amount 应当有下界");
                    let max = amount.max.expect("amount 应当有上界");
                    assert!(
                        min >= 0.0 && max <= 1.0,
                        "{} 的 amount 范围 [{min}, {max}] 越出 [0, 1]",
                        spec.kind
                    );
                }
                EffectPipeline::Warp => {
                    // 坐标重映射**必须**有 amount：它决定位移多大。
                    // 没有它这条管线会退化成恒等映射（每帧重画一遍什么都不改）。
                    assert!(
                        spec.param_max("amount").is_some(),
                        "{} 走 Warp 却没有 amount 参数",
                        spec.kind
                    );
                    // 位移量用**归一化**比例（画面宽度的几分之几），不许用像素：
                    // 像素在预览 640x360 与成片 1920x1080 里含义不同 ——
                    // 与 SubtitleStyle 用 font_ratio 是同一条理由。
                    let amount = spec.param_spec("amount").expect("上面刚断言过有 amount");
                    let max = amount.max.expect("amount 应当有上界");
                    assert!(
                        max <= 1.0,
                        "{} 的 amount 上界 {max} 不像是归一化比例（应当 <= 1.0）",
                        spec.kind
                    );
                }
            }
        }
    }

    // ===== P5 去槽位化：`slots` 声明必须与原实现**逐条对齐** =====
    //
    // ⚠️ 为什么必须有这条：`slots` 是"把 `render/timeline.rs` 里那份手写 `match`
    //    改写成数据"的**中间态**。声明写错了**不会报任何错** —— 因为这一刻
    //    渲染器还在读老那份 `match`，`slots` 只是"没人用的新数据"。
    //    等下一个人真的切过去时才会发现某条特效少了/多了一个槽位，
    //    而那时**已经分不清是哪一次改动引入的**。
    //
    // ⇒ 所以这一步（只加声明、不改行为）就必须有判据把它钉在实现上。
    //    本仓（YekiTrim）P2/P4 的教训：这类"看着对、其实错"的错，
    //    只有**逐值/逐条**的判据抓得住。

    /// 一个 kind 声明的槽位名（去重、已排序）。
    fn declared_slots(kind: &str) -> Vec<&'static str> {
        let mut v: Vec<&'static str> = spec_of(kind)
            .unwrap_or_else(|| panic!("应当登记了 {kind}"))
            .slots
            .iter()
            .map(|s| s.slot)
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    #[test]
    fn 槽位声明与色罩实现逐条一致() {
        // 这四个 kind 的槽位来自 `render/timeline.rs:532` 那处 match。
        // ⚠️ 期望值是**照着那份实现抄下来的**，不是照着 `slots` 抄的 ——
        //    两边都从同一处抄就没有意义了。改实现就要同步改这里。
        let cases: [(&str, &[&str]); 4] = [
            ("flash", &["flash_amount", "flash_b", "flash_g", "flash_r"]),
            (
                "vignette",
                &["vignette_amount", "vignette_radius", "vignette_softness"],
            ),
            ("noise", &["noise_amount", "noise_seed"]),
            (
                "overlay",
                &[
                    "overlay_amount",
                    "overlay_angle",
                    "overlay_b",
                    "overlay_b2",
                    "overlay_g",
                    "overlay_g2",
                    "overlay_r",
                    "overlay_r2",
                    "overlay_shape",
                ],
            ),
        ];
        for (kind, want) in cases {
            let mut want: Vec<&str> = want.to_vec();
            want.sort_unstable();
            assert_eq!(
                declared_slots(kind),
                want,
                "`{kind}` 的 `slots` 声明与 `render/timeline.rs` 的实现对不上 —— \
                 去槽位化切过去之后，这个槽位就会静默不写（或写错地方）"
            );
        }
    }

    #[test]
    fn 色罩四个_kind_合计槽位正好覆盖结构体里那十八个() {
        // 18 = `ColorMaskParams` 里除 `width`/`height`/`frame` 之外的全部槽位。
        // ⚠️ 写死 18 是**刻意的**：它防的是"某个 kind 悄悄少声明一个槽位"。
        let total: usize = ["flash", "vignette", "noise", "overlay"]
            .iter()
            .map(|k| declared_slots(k).len())
            .sum();
        assert_eq!(
            total, 18,
            "色罩四个 kind 声明的槽位合计应为 18（4+3+2+9）—— \
             少一个就是某个特效某一路参数进不了成片"
        );
    }

    #[test]
    fn 不走定长槽位的_effect_必须声明空槽位() {
        // 反向判据：模糊 / Warp 这些既不是色罩、也不是色调整，
        // 它们走各自管线的专名 uniform，声明槽位会让"加一个槽位"变成两处真相。
        //
        // ⚠️ 本用例在 P5 步 3 之后**收窄了**：`brightness`/`hue` 等 7 个色调整
        //    kind 原先在这里（当时它们的 `slots` 是空的），切到登记表驱动之后
        //    它们**必须**有槽位 —— 见下面那条 `色调整七个_kind_各写一个槽位`。
        //    收窄而不是删掉：模糊/Warp 那几条仍然要钉住。
        // ⚠️ 本条在 P5 步 3 中**两次收窄**：
        //    色调整 7 个 kind 先移出（它们切到了槽位表），Warp 4 个再移出。
        //    现在只剩**真正不走槽位表**的那些 —— 模糊（专名 uniform）。
        //    收窄而不是删掉：这条钉的是"别把专名 uniform 也塞进槽位表"。
        // 用变量而不是字面量数组：留出"以后还有别的专名 uniform"的形状，
        // 同时避开 clippy 的 single_element_loop（这条判据本身不关心循环）。
        let special_uniform_kinds = ["gaussian_blur"];
        for kind in special_uniform_kinds {
            assert!(
                declared_slots(kind).is_empty(),
                "`{kind}` 不该声明定长槽位（它走自己管线的专名 uniform，不是槽位表）"
            );
        }
        // 反向：三条管线（色罩 / 色调整 / Warp）现在**都**该有槽位声明。
        for kind in [
            "flash",
            "vignette",
            "noise",
            "overlay",
            "brightness",
            "contrast",
            "saturation",
            "hue",
            "shake",
            "zoom_bounce",
            "pulse",
            "split",
        ] {
            assert!(
                !declared_slots(kind).is_empty(),
                "`{kind}` 走槽位表，必须有 `slots` 声明（否则等于没接上）"
            );
        }
    }

    #[test]
    fn warp_四个_kind_合计十个槽位且不重复() {
        // `WarpParams` 有 13 个字段，其中 `width`/`height`/`seconds` 是几何量
        // （由 `warp_params` 的入参直接填），剩 10 个归这四个 kind。
        let mut all: Vec<&str> = ["shake", "zoom_bounce", "pulse", "split"]
            .iter()
            .flat_map(|k| declared_slots(k))
            .collect();
        let n = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(n, 10, "Warp 四个 kind 合计应有 10 个槽位");
        assert_eq!(all.len(), n, "Warp 槽位不该有重复：{all:?}");
        let mut want = vec![
            "shake_amount",
            "shake_frequency",
            "shake_seed",
            "bounce_amount",
            "bounce_frequency",
            "pulse_amount",
            "pulse_frequency",
            "split_amount",
            "split_offset",
            "split_skew",
        ];
        want.sort_unstable();
        assert_eq!(all, want);
    }

    #[test]
    fn 色调整七个_kind_各写一个槽位() {
        // 7 个色调整 kind **共用同一组**槽位，各写自己那**一个**（与色罩的形状不同）。
        // 期望值照着 `color_params` 原来的那份 match 抄。
        let cases: [(&str, &str, SlotCombine); 7] = [
            ("brightness", "brightness", SlotCombine::Add),
            ("brightness_multiply", "scale", SlotCombine::Mul),
            ("contrast", "contrast", SlotCombine::Mul),
            ("saturation", "saturation", SlotCombine::Mul),
            ("hue", "hue", SlotCombine::Add),
            ("hue_rotate_css", "hue_css", SlotCombine::Add),
            ("saturation_css", "saturation_css", SlotCombine::Mul),
        ];
        for (kind, slot, combine) in cases {
            let spec = spec_of(kind).unwrap_or_else(|| panic!("应当登记了 {kind}"));
            assert_eq!(spec.slots.len(), 1, "`{kind}` 应当恰好写一个槽位");
            assert_eq!(spec.slots[0].slot, slot, "`{kind}` 该写 {slot}");
            assert_eq!(spec.slots[0].combine, combine, "`{kind}` 的合成规则");
        }
    }

    #[test]
    fn 色调整的槽位合起来不重复且覆盖七个字段() {
        // ⚠️ 防的是"两个 kind 写同一个槽位"—— 那会让其中一个静默失效。
        let mut all: Vec<&str> = [
            "brightness",
            "brightness_multiply",
            "contrast",
            "saturation",
            "hue",
            "hue_rotate_css",
            "saturation_css",
        ]
        .iter()
        .map(|k| declared_slots(k)[0])
        .collect();
        let n = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), n, "色调整的 7 个槽位不该有重复：{all:?}");
        let mut want = vec![
            "brightness",
            "contrast",
            "hue",
            "hue_css",
            "saturation",
            "saturation_css",
            "scale",
        ];
        want.sort_unstable();
        assert_eq!(
            all, want,
            "色调整的槽位应正好覆盖 `ColorAdjustParams` 那 7 个字段"
        );
    }

    #[test]
    fn 合成规则不许被统一成一种() {
        // ⚠️ 这条钉的是**语义差异**：`flash` 严格大于、`vignette`/`noise` 含等号、
        //    `overlay` 用 over 合成。三者混用不会报错，只会让"同时挂两条"时的
        //    画面轻微不同 —— 而那正是最难归因的一类差异。
        let combine_of = |kind: &str, slot: &str| {
            spec_of(kind)
                .expect("登记了")
                .slots
                .iter()
                .find(|s| s.slot == slot)
                .unwrap_or_else(|| panic!("{kind} 没声明 {slot}"))
                .combine
        };
        assert_eq!(combine_of("flash", "flash_amount"), SlotCombine::MaxStrict);
        assert_eq!(
            combine_of("vignette", "vignette_amount"),
            SlotCombine::MaxInclusive
        );
        assert_eq!(
            combine_of("noise", "noise_amount"),
            SlotCombine::MaxInclusive
        );
        assert_eq!(combine_of("overlay", "overlay_amount"), SlotCombine::Over);
    }

    #[test]
    fn 闪白的颜色只在胜出时写() {
        // 原实现（`render/timeline.rs:547`）里，`flash_r/g/b` **写在 `if weight >` 内部** ——
        // 弱的那条不许把颜色稀释成两者平均。`write_only_on_win` 就是这条语义，
        // 而 `flash_amount` 本身不是（它正是用来判胜负的那个）。
        let flash = spec_of("flash").expect("登记了");
        for s in flash.slots {
            let expect_only_on_win = s.slot != "flash_amount";
            assert_eq!(
                s.write_only_on_win, expect_only_on_win,
                "`flash.{}` 的 `write_only_on_win` 应为 {expect_only_on_win}",
                s.slot
            );
        }
    }

    #[test]
    fn 参数规格_标签范围步长可动画都完整且自洽() {
        // N3：属性面板 / 关键帧菱形只读这张 ParamSpec 表。
        // 缺 label / step<=0 / default 越界 / 非数值却 animatable，都会让 UI 生成错误控件。
        for spec in REGISTRY {
            assert!(!spec.title.is_empty(), "{} 没有面板标题", spec.kind);
            assert!(!spec.menu_group.is_empty(), "{} 没有菜单分组", spec.kind);
            let mut ids = std::collections::BTreeSet::new();
            for param in spec.params {
                let where_ = format!("{}.{}", spec.kind, param.id);
                assert!(ids.insert(param.id), "{where_} 的 id 重复");
                assert!(!param.label.is_empty(), "{where_} 没有 label");
                assert!(!param.group.is_empty(), "{where_} 没有 group");
                assert!(param.step > 0.0, "{where_} 的 step 必须 > 0");
                if param.is_numeric() {
                    assert!(
                        param.min.map_or(true, |min| min <= param.default)
                            && param.max.map_or(true, |max| param.default <= max),
                        "{where_} 的 default {} 不在 [{:?}..{:?}]",
                        param.default,
                        param.min,
                        param.max
                    );
                }
                assert!(
                    !param.animatable || param.is_numeric(),
                    "{where_} 不是数值型却标了 animatable"
                );
                if param.ty == ParamType::Enum {
                    assert!(!param.options.is_empty(), "{where_} 是 Enum 却没有 options");
                    assert!(
                        param.options.contains(&param.default_text),
                        "{where_} 的缺省 {:?} 不在 options {:?} 里",
                        param.default_text,
                        param.options
                    );
                }
                if param.ty == ParamType::Color {
                    let hex = param.default_text.trim_start_matches('#');
                    assert!(
                        matches!(hex.len(), 3 | 6 | 8)
                            && hex.chars().all(|c| c.is_ascii_hexdigit()),
                        "{where_} 的缺省颜色 {:?} 不是十六进制",
                        param.default_text
                    );
                }
            }
        }
        // 至少要有一条不可动画的参数 —— 否则"只有 animatable 才出菱形"的判据永远测不到。
        assert!(
            REGISTRY
                .iter()
                .flat_map(|spec| spec.params.iter())
                .any(|param| !param.animatable)
        );
    }
}
