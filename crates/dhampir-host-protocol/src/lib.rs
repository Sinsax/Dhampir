//! 宿主 API 的**返回体形状**。
//!
//! # 为什么需要这个模块
//!
//! 跨边界的不止渲染契约。wasm 宿主往页面回的这些 JSON 同样跨了边界，
//! 但以前它们是用 `serde_json::json!` 手写的宏 —— **没有类型、没有名字、没有守卫**。
//! 下游一旦依赖它们，就变成了**改不动的隐式契约**，而且比显式契约更危险：
//! 改的人不知道有人在用。
//!
//! 所以把形状提出来命名。**这一步刻意不改任何字段名或结构** ——
//! 目标就是「让形状有名字」，而不是顺手改形状。改形状是另一次破坏性改动。
//!
//! # 版本
//!
//! 形状冻结在 [`HOST_API_VERSION`]。**字段增减都要 +1**，而版本号本身
//! **不在每个返回体里**：往每个形状里塞一个 version 键，每加一次版本就要动所有形状，
//! 而这里的形状是钉死的（每条都有键集断言）—— 问一次记住就够了。
//!
//! 那对端怎么知道对面是哪个版本？问：wasm 侧有 `dhampir_host_api_version`，
//! 文档在 `docs/host-api.md`。**那两处与这个常量由守卫比对**（scripts/api-surface.mjs），
//! 所以「升了常量忘了改文档」不会静默通过。
//!
//! ## v1 -> v2（T2.7）
//!
//! [`FrameResult`] 多了 `overlay`：这一帧的文字覆盖层（要画哪几行字、各占哪个归一化矩形）。
//! 加键就是**破坏性改动** —— 按本仓口径（对端拿到的形状变了）版本要跟着升。
//!
//! ## v2 -> v3（T3.2c）
//!
//! [`OverlayView`] 多了 `danmaku` 与 `dropped_danmaku`：弹幕与字幕共用这一帧的文字覆盖层，
//! 但**分成两个键**（落点规则不同：字幕居中于整条目标宽，弹幕按自己的宽度左对齐）。
//! 又是加键，所以再升一次版本。
//!
//! 弹幕那一条带上 `lane` / `enter` / `exit`：只比矩形的话，**泳道被分配错了**
//! （两条换了位置）在单帧里可能完全看不出来 —— 而那正是两端最容易漂的地方。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use dhampir_timeline::layer::{BlendMode, LAYER_SCHEMA_VERSION, TimelineV2};
use dhampir_timeline::schema::{Frame, Issue, TimebaseDto};

/// `dhampir_demux_samples` 里的一条样本。
///
/// **键名保持单字母**（o/s/d/u/k）：那是当初手写时定下的，改键名属于破坏性改动。
/// 但字段名现在是可读的 —— 这正是「给形状命名」的意义：
/// 以前它只是 json! 里的一个字符串，没人说得清 d 到底是偏移还是时间戳。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SampleView {
    #[serde(rename = "o")]
    pub offset: usize,
    #[serde(rename = "s")]
    pub size: usize,
    #[serde(rename = "d")]
    pub dts: u64,
    #[serde(rename = "u")]
    pub duration: u32,
    #[serde(rename = "k")]
    pub is_sync: bool,
}

/// `dhampir_cache_stats` 的返回体。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheStatsView {
    pub vram_bytes: usize,
    pub ram_bytes: usize,
    pub vram_len: usize,
    pub ram_len: usize,
    pub vram_over: bool,
    pub ram_over: bool,
}
/// `dhampir_project_render_probe` 的返回体（离屏渲染的像素摘要）。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProbeResult {
    pub frame: Frame,
    pub width: u32,
    pub height: u32,
    /// 这一帧实际画了几层。
    pub layers: usize,
    pub bytes: usize,
    /// 像素的 FNV-1a 64，十六进制。
    pub digest: String,
}
/// 一份实现的能力声明。
///
/// **为什么需要它**：`BlendMode::is_implemented()` 是**编译期**的知识，
/// 而分离模式下「对方能不能做」是**运行期**的事实 —— 前端新、后端旧是常态。
/// 把编译期的假设当成运行期的保证，正是那种「在自己机器上永远测不出来」的坑。
///
/// 没有它，用户配了一个后端不支持的东西，要等**分钟级任务跑完**才报错。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Capabilities {
    /// 对端支持的契约版本。
    pub timeline_versions: Vec<u32>,
    /// **只列真正实现的**混合模式。
    pub blend_modes: Vec<BlendMode>,
    /// 支持的特效 kind。
    pub effects: Vec<String>,
    /// 能渲染的最大模糊半径（0 = 不支持模糊）。
    pub max_blur_radius: u32,
    /// 有没有解码器。
    pub has_decoder: bool,
    /// 能不能编码成片（浏览器只有 PNG 序列，所以这里是 false）。
    pub has_encoder: bool,
}

impl Capabilities {
    /// 由**编译期的谓词**与**唯一特效注册表**推出可推的部分；宿主特有的事实由调用方给。
    ///
    /// `effects` 不再由调用方传：它从 [`dhampir_effects::REGISTRY`] 派生 ——
    /// 能力表与校验表因此是**同一份**数据。
    pub fn new(max_blur_radius: u32, has_decoder: bool, has_encoder: bool) -> Self {
        Self::from_registry(
            dhampir_effects::REGISTRY,
            max_blur_radius,
            has_decoder,
            has_encoder,
        )
    }

    /// 同 [`Capabilities::new`]，但用调用方给的注册表（测试 / 自定义注册表用）。
    ///
    /// 能力清单仍然由注册表**派生**（不是调用方手写一串 kind）——
    /// 加一条同管线的特效只需改注册表，`Capabilities.effects` 自动出现它。
    pub fn from_registry(
        registry: &[dhampir_effects::EffectSpec],
        max_blur_radius: u32,
        has_decoder: bool,
        has_encoder: bool,
    ) -> Self {
        Self {
            timeline_versions: vec![LAYER_SCHEMA_VERSION],
            // **从谓词筛，不手写** —— 手写一份支持清单一定会与渲染器漂开。
            blend_modes: BlendMode::ALL
                .into_iter()
                .filter(|mode| mode.is_implemented())
                .collect(),
            effects: registry.iter().map(|spec| spec.kind.to_string()).collect(),
            max_blur_radius,
            has_decoder,
            has_encoder,
        }
    }
}

/// **出片前的预检**：这份工程里有没有超出对端能力的东西。
///
/// 与 `unimplemented_blends()` 的区别很重要：那个问「**我自己**能不能做」，
/// 这个问「**对端**能不能做」。分离模式下这是两个不同的问题。
///
/// 返回的是**提交前**就能报的错，而不是等任务跑完。
pub fn precheck(timeline: &TimelineV2, capabilities: &Capabilities) -> Vec<Issue> {
    let mut issues = Vec::new();
    if !capabilities.timeline_versions.contains(&timeline.schema) {
        issues.push(Issue::new(
            "schema_unsupported_by_peer",
            "timeline.schema",
            format!(
                "对端只认契约 v{:?}，而这份是 v{}",
                capabilities.timeline_versions, timeline.schema
            ),
        ));
        // 版本都不认，字段的含义无从谈起 —— 直接返回，别给一堆二次错误。
        return issues;
    }
    for (track_index, track) in timeline.tracks.iter().enumerate() {
        for (layer_index, layer) in track.layers.iter().enumerate() {
            let path = format!("tracks[{track_index}].layers[{layer_index}]");
            if !capabilities.blend_modes.contains(&layer.blend) {
                issues.push(Issue::new(
                    "blend_unsupported_by_peer",
                    &format!("{path}.blend"),
                    format!("对端不支持混合模式 {:?}", layer.blend),
                ));
            }
            for (effect_index, effect) in layer.effects.iter().enumerate() {
                let effect_path = format!("{path}.effects[{effect_index}]");
                if !capabilities.effects.iter().any(|kind| kind == &effect.kind) {
                    issues.push(Issue::new(
                        "effect_unsupported_by_peer",
                        &effect_path,
                        format!("对端不支持特效 {}", effect.kind),
                    ));
                    continue;
                }
                // 参数上限也属于能力：登记表知道契约允许到哪，对端才知道自己做到哪。
                // 参数值现在是 `ParamValue`（数值 / 布尔 / 文本），只有数值型才参与半径比较。
                if let Some(radius) = effect.params.get("radius").and_then(|value| value.as_f32()) {
                    if radius.is_finite() && radius > capabilities.max_blur_radius as f32 {
                        issues.push(Issue::new(
                            "effect_exceeds_capability",
                            &format!("{effect_path}.params.radius"),
                            format!(
                                "半径 {radius} 超出对端上限 {}",
                                capabilities.max_blur_radius
                            ),
                        ));
                    }
                }
            }
        }
    }
    issues
}

/// 序列化成 JSON 字符串。
///
/// 所有字段都可序列化，所以这里的兜底**理论上不可达** ——
/// 但把兜底放在一个地方，好过在每个导出里各写一次 unwrap。
pub fn to_json<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| String::from("{\"error\":\"序列化失败\"}"))
}
/// 形状版本。**字段增减都要 +1。**
///
/// 对端问版本用的是 wasm 侧的 `dhampir_host_api_version`，不是这个常量本身 ——
/// 文档在 `docs/host-api.md`，那份与这个值由 `scripts/api-surface.mjs` 比对。
///
/// ## v3 -> v4（T4.3）
///
/// 多了一对导出 `dhampir_project_undo` / `dhampir_project_redo`。
/// **形状一个都没变**（两者都沿用编辑那套 `{ok, summary, issues}`）—— 升版本是因为
/// 对端能看到的**导出面**变了：老前端不会知道有这两条路，而新前端对着老宿主调它们
/// 会直接 `undefined`。这正是「问一次版本」要拦的那类错配。
/// ## v4 -> v5
///
/// **形状面**多了四个键，都在 `overlay.subtitle_style` 里：
/// `shadow_color` / `shadow_dx_px` / `shadow_dy_px` / `shadow_blur_px`
/// （文字阴影）。**导出面一个都没动。**
///
/// 为什么**必须**升（即使四个键都能缺省）：规矩是「**wasm 返回体加字段即视为 API 变更**」
/// （T2.7 就是这么升到 2 的）—— 对端拿到的形状变了就是破坏性改动，不管变的是谁
/// "觉得"重要的字段。T4.3 那次升版本的理由正好相反（形状没变、导出面变了），
/// 两次合起来说明判据是"对端能看到的东西变了"，不是"某一类东西变了"。
///
/// 老工程**一个键都不多**：四个字段都带 `skip_serializing_if`，缺省值不进返回体
/// （与"既有工程逐字节不变"同一条口径，有单测钉着）。
///
/// ## v5 -> v6
///
/// **导出面**多了两条：`dhampir_asset_load_animation` 与
/// `dhampir_asset_animation_info` —— 引擎自己解码动图（GIF / 动画 WebP），
/// 宿主不再逐帧喂位图。**既有形状一个键都没动。**
///
/// 与 v3 -> v4 同一类：形状没变、**导出面变了**。老前端不会知道有这两条路，
/// 新前端对着老宿主调会拿到 `undefined` —— 这正是「问一次版本」要拦的错配。
///
/// 为什么不攒一个更大的版本：动图这条路的契约面就是这两条导出加
/// [`AnimInfoView`]，而版本号的作用是**拦住两端错配**，不是攒够一批才升。
///
/// ## v6 -> v7
///
/// **形状面**多了一个键：`overlay.subtitle_style.anchor_bottom`（文字块底边的归一化 y）。
/// **导出面一个都没动。**
///
/// 与 v4 -> v5（`shadow_*` 四键）**完全同类**：wasm 返回体加字段即视为 API 变更，
/// 即使该键能缺省、即使老对端"不会用到它" —— 对端拿到的形状变了就是破坏性改动。
///
/// 老工程**一个键都不多**：`anchor_bottom` 带 `skip_serializing_if = "is_one_f32_view"`，
/// 缺省 1.0 不进返回体（与"既有工程逐字节不变"同一口径，有单测钉着）。
///
/// ## v7 -> v8（N0 命令层）
///
/// **导出面**多三条：`dhampir_command_apply` / `dhampir_command_specs` /
/// `dhampir_editor_state`；**返回体**多 `CommandOutcome` / `EditorStateView` /
/// `HistoryView`（camelCase）。`rev`：`open` 成功为 0；成功的文档命令 / undo / redo
/// 各 +1；失败、noop 与 view 不涨。`dhampir_project_edit` 仍是无 rev 参数的低层入口。
///
/// 同一批 `project_schema` 1→2：删 `ProjectDoc.view`，`dhampir_project_open` 只认 v2。
/// 文档形状的变化不属本常量的范围，但同轮发生，记在这里免得对表时对不上。
///
/// ## v8 -> v9（N3）
///
/// 返回体形状一个键都没动；**导出面多一条** `dhampir_editor_schema` ——
/// 属性面板 / 关键帧菱形读的 `ElementTypeSpec.props` + `EffectSpec.params`。
/// 按「导出面变化也是破坏性变更」的口径，版本 +1。
pub const HOST_API_VERSION: u32 = 10;

/// `dhampir_project_open` 的返回体。
///
/// 两种形态：解析成功带 `issues`，解析失败带 `error`。
/// 用 `skip_serializing_if` 保证**每个形态只出现自己那几个键** ——
/// 直接 `Option` 序列化会多出 `null` 字段，那是形状变化。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenResult {
    pub parsed: bool,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issues: Option<Vec<Issue>>,
    /// **warnings**：不阻断载入（例如「登记了但没被引用」）。
    /// 与 errors 分开而不是给 Issue 加 severity —— Issue 是已冻结契约的一部分。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warnings: Option<Vec<Issue>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl OpenResult {
    /// 解析成功。`ok` 表示**校验**是否通过（解析成功但校验不过也是正常的）。
    pub fn opened(issues: Vec<Issue>) -> Self {
        Self {
            parsed: true,
            ok: issues.is_empty(),
            issues: Some(issues),
            warnings: None,
            error: None,
        }
    }

    /// 从工程文件的校验结果来。**errors 决定 ok，warnings 单独给出** ——
    /// 把警告混进 errors 会让「有提示」看起来像「不能用」。
    pub fn from_doc_issues(issues: &dhampir_timeline::project::DocIssues) -> Self {
        Self {
            parsed: true,
            ok: issues.is_ok(),
            issues: Some(issues.errors.clone()),
            warnings: Some(issues.warnings.clone()),
            error: None,
        }
    }

    /// 连 JSON 都没解析成功。
    pub fn unparsed(message: String) -> Self {
        Self {
            parsed: false,
            ok: false,
            issues: None,
            warnings: None,
            error: Some(message),
        }
    }
}

/// 图层清单里的变换。**键名仍是 `rotation_deg`** ——
/// v2 的契约把它改名成了 `rotation`，但这是宿主 API 的形状，改名属于破坏性改动，不在这里顺手做。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TransformView {
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    pub rotation_deg: f32,
}

#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectView {
    pub kind: String,
    pub params: BTreeMap<String, dhampir_timeline::schema::ParamValue>,
}

/// 图层清单里的一层。
///
/// `clip_id` 这个名字**比 v2 的 `layer` 命名早**。保留它是因为改键名是破坏性改动 ——
/// 而这一步的目标只是给形状命名。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerView {
    pub clip_id: String,
    pub source: String,
    pub source_frame: Frame,
    pub opacity: f32,
    /// 是不是「为了转场把前一片段冻在末帧」造出来的那一层。
    pub frozen_for_transition: bool,
    pub transform: TransformView,
    pub effects: Vec<EffectView>,
}

/// 归一化矩形（相对**文档坐标系**）：与 `text_layout::NormalizedRect` 逐字段同名。
///
/// 形状在这里**再定义一次**，而不是直接拿那个类型来序列化：宿主 API 的形状是本模块的事，
/// 而 `NormalizedRect` 是共享几何的一部分 —— 让后者牵着前者走，等于把契约形状
/// 交给一个可以随时改的内部结构。两边的对应关系由下面那个 `From` 实现与它的单测钉住。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RectView {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl From<dhampir_timeline::text_layout::NormalizedRect> for RectView {
    fn from(rect: dhampir_timeline::text_layout::NormalizedRect) -> Self {
        Self {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
        }
    }
}

/// 要画的一行字：内容 + 它占的行盒（归一化，相对文档坐标系）。
/// 一类文字的画法：颜色 + 描边。**字幕与弹幕各一套**。
///
/// # 为什么这里没有 `From<核心层的 TextStyle>`
///
/// **依赖是单向的**：`dhampir-core` 依赖 `dhampir-timeline`，反过来不行
/// （见 `scripts/check-dep-graph.mjs`）。所以这个视图结构自己带全字段，
/// 由**调用方**（wasm 宿主 / worker 的 CLI）逐字段构造 ——
/// 那几个 crate 才同时看得见 core 与 timeline。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TextStyleView {
    pub color: [u8; 4],
    pub outline: bool,
    /// 描边宽度（**目标像素**）。0 = "从字号推"（老行为）。
    pub stroke_px: f32,
    pub stroke_color: [u8; 4],
    /// **文字阴影的颜色**（`None` = 不画阴影，默认）。
    ///
    /// 求值层已经解析完（`None` 与"alpha = 0"是同一个答案），宿主只照用。
    /// 契约里那个字段是 `SubtitleStyle::shadow_color`，这里**同名同形**。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_color: Option<[u8; 4]>,
    /// 阴影的水平偏移（**文档像素**，与 `transform.x/y` 同一坐标系）。
    ///
    /// 与 `stroke_px` 同一条量纲：求值层拿到的那个尺寸（默认路径上就是导出尺寸）。
    /// 两边都**不**在这里再换算一次 —— 换算要文档尺寸与目标尺寸两个数，
    /// 而这一层只有前者（见 `docs/host-api.md` 的 v4 -> v5 那一节）。
    #[serde(default, skip_serializing_if = "is_zero_f32_view")]
    pub shadow_dx_px: f32,
    /// 阴影的垂直偏移（文档像素，**正数向下**）。
    #[serde(default, skip_serializing_if = "is_zero_f32_view")]
    pub shadow_dy_px: f32,
    /// **阴影的模糊半径**（像素；0 = 硬阴影）。
    ///
    /// 契约里是 `shadow_blur_ratio`（占高的比例），求值层按高换算成像素带到这里 ——
    /// 与 `stroke_ratio` -> `stroke_px` 的既有分工一致。
    ///
    /// **两端核不同**：浏览器是 canvas 的 `shadowBlur`，出片侧是 ffmpeg 的 `gblur`，
    /// 只保证"观感近似"，不保证逐像素一致（见 `SubtitleStyle::shadow_blur_ratio`）。
    #[serde(default, skip_serializing_if = "is_zero_f32_view")]
    pub shadow_blur_px: f32,
    /// **文字块底边的归一化 y**（1.0 = 贴底）。
    ///
    /// 契约里那个字段是 `SubtitleStyle::anchor_bottom`，这里**同名同形**。
    /// 宿主拿它表达"上 / 中 / 下"三档纵向位置。
    ///
    /// ⚠️ 与 `bottom_margin` 的分工：那个字段曾经**身兼两职**（距底边 + 左右安全宽），
    /// 现在左右归 `safe_width_ratio`、纵向归本字段。缺省 1.0 = 贴底 = 老行为。
    #[serde(default = "one_f32_view", skip_serializing_if = "is_one_f32_view")]
    pub anchor_bottom: f32,
}

/// `skip_serializing_if` 用：**1.0 不写进返回体**。
///
/// 与 `is_zero_f32_view` 同一条理由 —— **缺省值不进形状**，老对端读到的键集一个都不多。
fn is_one_f32_view(value: &f32) -> bool {
    *value == 1.0
}

fn one_f32_view() -> f32 {
    1.0
}

/// `skip_serializing_if` 用：0 的浮点量不写进返回体。
///
/// 与契约层的 `is_zero_f32` 同款，但那个在 `dhampir-timeline::layer` 里是私有的
/// （这一层与那一层各管各的形状）—— 不为了少写三行把它改成 `pub`。
/// 比法用 `== 0.0`：`-0.0` 也走"不写"那一支，而它在 JSON 里是 `-0.0`，是个没意义的新键。
fn is_zero_f32_view(value: &f32) -> bool {
    *value == 0.0
}

#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextItemView {
    pub text: String,
    pub rect: RectView,
    /// 这一帧的不透明度（淡入淡出）。**契约层算好的**，宿主只照用。
    pub opacity: f32,
    /// 这一帧的纵向偏移（文档像素，正为向下）。
    pub dy_px: f32,
    /// **这一条的颜色**（已解析：cue 自带覆盖轨道默认）。
    ///
    /// 放在条目上而不是只放轨道级：同一轨里不同的条可以有自己的颜色
    /// （ASS 的 `\c`），而"这一条该用什么颜色"这件事**求值层已经判完了** ——
    /// 两端各判一次就会在"有的条有颜色、有的没有"的工程上分叉。
    pub color: [u8; 4],
}

impl From<dhampir_timeline::text_layout::TextLine> for TextItemView {
    fn from(line: dhampir_timeline::text_layout::TextLine) -> Self {
        // 只服务"没有逐条样式"的老调用方：满不透明、不位移、白色。
        Self {
            text: line.text,
            rect: RectView::from(line.rect),
            opacity: 1.0,
            dy_px: 0.0,
            color: [255, 255, 255, 255],
        }
    }
}

/// 要画的一条弹幕：内容 + **这一帧**的矩形 + 泳道与在屏区间。
///
/// 四个字段一起给，是为了让「两端给出同一张表」**能逐字段对账**：只比矩形的话，
/// 泳道被分配错了（两条换了位置）在单帧里可能看不出来。
///
/// `rect` 是**这一帧**的滚动位置（帧的函数），不像字幕那样是静态行盒 ——
/// 别把它当成「这条弹幕的框」存起来复用。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DanmakuItemView {
    pub text: String,
    pub rect: RectView,
    /// 第几泳道。0 是**最上面**那条。
    pub lane: u32,
    /// 第一次出现的帧（闭区间起点）。
    pub enter: Frame,
    /// 最后一次出现的帧（**闭**区间终点）。
    pub exit: Frame,
    /// 这一帧的不透明度（**已含弹幕的基础不透明度**）。
    pub opacity: f32,
    /// 这一帧的纵向偏移（文档像素）。
    pub dy_px: f32,
    /// **这一条的颜色**（已解析：cue 自带覆盖轨道默认）。
    pub color: [u8; 4],
}

/// 某一帧的文字覆盖层：这一帧还要画哪几行字、哪几条弹幕。
///
/// # 为什么与 `layers` 分开
///
/// 图层说的是「哪张纹理怎么叠」，文字**没有纹理** —— 它要先由宿主栅格化成位图。
/// 塞进一个结构里会让「谁负责栅格化」变含糊，而含糊的代价是两端各自决定。
/// 所以这里是两个字段，不是把字塞进某一张 `LayerView`。
///
/// # 为什么字幕与弹幕也分开
///
/// 两者的**落点规则不同**：字幕的每一行居中于整条目标宽，弹幕按自己的宽度左对齐、
/// 位置是帧的函数。混在一个数组里就得在每个元素上带一个种类标签 ——
/// 而那与「这里是纯结构」的定位冲突。
///
/// # 键名与另外两处逐字段同名
///
/// `items[{text,rect}]`、`danmaku[{text,rect,lane,enter,exit}]`、`color`、`outline`、
/// `dropped_lines`、`dropped_danmaku` 与 CLI 的 `subtitle` 子命令、预览宿主的
/// `dhampir_project_text_frame` 一致 —— 三处同名，比对时不需要一张映射表（映射表自己会漂）。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OverlayView {
    /// 按轨道顺序（先画的在前），轨内按行。
    pub items: Vec<TextItemView>,
    /// 同一帧里活着的弹幕条，按轨道顺序、轨内按分配顺序。
    pub danmaku: Vec<DanmakuItemView>,
    /// **字幕**的画法。
    ///
    /// 与 `danmaku_style` 分开：**字幕与弹幕的默认色本来就不同**
    /// —— 共用一个字段时**必然有一个错**，而"两边的字都看得见"
    /// 让人以为没问题。
    pub subtitle_style: TextStyleView,
    /// **弹幕**的画法。
    pub danmaku_style: TextStyleView,
    /// 因为超过 `max_lines` 被丢弃的**行数**（所有字幕轨加起来）。
    pub dropped_lines: usize,
    /// 因为泳道排不下被丢弃的**弹幕条数**（所有弹幕轨加起来）。
    pub dropped_danmaku: usize,
}

/// `dhampir_project_frame` 的返回体。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameResult {
    pub frame: Frame,
    pub layers: Vec<LayerView>,
    /// 这一帧的文字覆盖层。
    ///
    /// **没有字幕时这个键根本不出现**，而不是给一个空数组：「没有字幕」与
    /// 「有字幕但这一帧是空的」在评估层就是同一个答案（`None`），
    /// 在这里为它们造出两种形状，等于把那个区分又搬回来一次。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay: Option<OverlayView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `dhampir_project_sources_for` 里的一条源。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceView {
    pub source: String,
    pub source_frame: Frame,
    /// 由**整数帧号**经时间基算出的秒数（frame * den / num）。
    pub seconds: f64,
}

/// `dhampir_project_sources_for` 的返回体。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourcesResult {
    pub frame: Frame,
    pub sources: Vec<SourceView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// 一张动图的元信息（`dhampir_asset_load_animation` 与 `dhampir_asset_animation_info` 的 `info`）。
///
/// # 这些数是**解码器读出来的事实**，不是登记表里的申报
///
/// `frame_count` 与 `frame_delays_ms` 在工程 JSON 里也有一份（宿主录入时探测的）。
/// 两份不一致时**以这里为准**（方案 §8.3-2）：解码器读的是文件本身，
/// 而「映射用一张表、像素用另一张表」会把漂移请回来 —— 症状是动图越播越偏。
///
/// 宿主拿到后应当把它写回资产表（`insert_with_delays` 那条路）。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnimInfoView {
    /// "gif" 或 "webp" —— **按 magic 认出来的**，不是按扩展名。
    pub format: String,
    /// 画布宽（动图每一帧都是整张画布）。
    pub width: u32,
    /// 画布高。
    pub height: u32,
    pub frame_count: usize,
    /// 文件里写的循环次数；**0 = 无限循环**（两个格式同语义）。
    pub loop_count: u32,
    /// 一圈总时长（毫秒）。
    pub total_ms: u64,
    /// 逐帧延迟表 —— 就是 `frame_delays_ms` 的真值，长度等于 `frame_count`。
    pub frame_delays_ms: Vec<u32>,
    /// 传到显存后占多少字节（估算，不含驱动对齐）。宿主拿它记账。
    pub bytes: u64,
}

/// `dhampir_asset_load_animation` 的返回体。
///
/// 形状与 [`OpenResult`] 同款（`parsed` / `ok` / 成功键 / 失败键），
/// 理由也一样：**每个形态只出现自己那几个键** —— 少一个 `null` 就少一类
/// 「对端读到 `undefined.length`」的崩。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnimLoadResult {
    /// 容器认出来了没有（magic 对上）。**认出来但解不开**时它是 true、`ok` 是 false。
    pub parsed: bool,
    /// 整张图解完并传上 GPU 了没有。false 时 `error` 一定有。
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info: Option<AnimInfoView>,
    /// 失败原因（人读的）。**这一层不返回 issues 数组**：动图加载是「成或不成」
    /// 一件事，不是一串可忽略的警告 —— 与 `open()` 那种「载入了但有毛病」不同。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `dhampir_asset_animation_info` 的返回体：**只查，不加载**。
///
/// 用途是诊断与幂等：宿主在重放/重连之后想知道「这个资产现在在不在引擎里、
/// 帧数是多少」，而不想再传一遍几十 MB 的字节。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnimQueryResult {
    /// 引擎现在**手里有没有**这个动图（有 = 这一层由引擎供帧，宿主别再 set_bitmap）。
    pub loaded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info: Option<AnimInfoView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// 编辑历史的可读状态（`dhampir_editor_state` 与命令回执里的 `history`）。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryView {
    pub can_undo: bool,
    pub can_redo: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redo_label: Option<String>,
}

/// `dhampir_command_apply` 的回执。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandOutcome {
    pub ok: bool,
    pub rev: u32,
    pub summary: String,
    #[serde(default)]
    pub issues: Vec<Issue>,
    pub history: HistoryView,
}

/// `dhampir_editor_state` 的返回体。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditorStateView {
    pub rev: u32,
    pub history: HistoryView,
}

// ---------------------------------------------------------------------------
// S4 — 薄宿主：原先 `timeline_host.rs` 用 `json!` 手拼的公开返回体。
//
// 这些形状以前只活在 `json!` 的字面量里 —— 键名没有类型，漏一个键要到 JS 那边
// 读 `undefined` 才知道。现在它们与 `FrameResult` 等一样是 host_api 的命名 struct，
// 并进入 `schema/host-api-v10.d.ts`。
//
// **`HOST_API_VERSION` 不动**：这里只是把既有形状命名，没有加减任何字段。
// 键集由 `tests` 里逐键钉住（`json!` 的 BTreeMap 序与 struct 声明序不同，
// 但 JSON 对象无序；比较一律先 `serde_json::to_value` 再比键集）。
// ---------------------------------------------------------------------------

/// `dhampir_project_edit` / `dhampir_project_undo` / `dhampir_project_redo` 的回执。
///
/// 三个导出共用这一套 `{ok, summary, issues}`：成功时 `summary` 是这一步做了什么
/// （undo / redo 是「撤销：…」/「重做：…」）、`issues` 为空；失败时 `issues` 至少一条。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditResultView {
    pub ok: bool,
    pub summary: String,
    #[serde(default)]
    pub issues: Vec<Issue>,
}

/// `dhampir_project_begin_frame` 回执里的预渲染缓存读数（`cache`）。
///
/// **只给人看，不参与任何判定**：建表是惰性的（在 draw 里按 sink 尺寸建），
/// 所以第一次问时 `enabled` 可能还是 false。`size` 是 `[宽, 高]`，`format` 是
/// wgpu 纹理格式的 Debug 名（`"Rgba8UnormSrgb"` 之类）。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameCacheStatsView {
    pub requested: bool,
    pub enabled: bool,
    pub hits: u64,
    pub misses: u64,
    pub stored: u64,
    pub capacity: usize,
    pub size: [u32; 2],
    pub format: String,
    pub back_seconds: f32,
    pub forward_seconds: f32,
}

/// `dhampir_project_begin_frame` 回执里的上传计数（`uploads`，阶段 4 的观测值）。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadStatsView {
    pub reused: u64,
    pub copied: u64,
    pub submits: u64,
    pub skipped: u64,
}

/// `dhampir_project_begin_frame` 的返回体。
///
/// 成功：`{ok, frame, need, reuse, dropped, cached, cache, uploads}`；
/// 失败：`{ok:false, error, frame:null, need:[], reuse:[], dropped:0}` ——
/// 失败形状也**键一个都不少**（缺键在 JS 那边是 `undefined.length` 抛异常），
/// 所以 `frame` 永远是键（null 不是省略），而 `cached` / `cache` / `uploads`
/// 只在成功形状里出现。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeginFrameResult {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub frame: Option<Frame>,
    pub need: Vec<String>,
    pub reuse: Vec<String>,
    pub dropped: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<FrameCacheStatsView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uploads: Option<UploadStatsView>,
}

impl BeginFrameResult {
    /// `begin_frame` 的失败形状：**键一个都不少**（见类型说明）。
    pub fn failed(message: &str) -> Self {
        Self {
            ok: false,
            error: Some(message.to_string()),
            frame: None,
            need: Vec::new(),
            reuse: Vec::new(),
            dropped: 0,
            cached: None,
            cache: None,
            uploads: None,
        }
    }
}

/// `dhampir_project_text_frame` 清单里的**画法**（`subtitle_style` / `danmaku_style`
/// 以及每条 `placements[].style`）。
///
/// 与 [`TextStyleView`] 的区别：那个是 `dhampir_project_frame` 的 `overlay` 形状
/// （缺省值省略、不带外圈 / 字体族 / 字重）；这一份是给 JS 栅格化用的画法。
///
/// # ⚠️ 两端形状目前漂着（S4 只命名，不修）
///
/// wasm 的 `text_frame_style` 发 12 个键（含 `outer_stroke_px` / `outer_stroke_color` /
/// `family` / `weight`）；worker CLI 的 `text_style_view` 只有 8 个键（自 97ad124
/// 起就没跟上）。这 4 个字段因此是 `Option`：wasm 填 `Some(...)`（其中 `family` 是
/// `Option<Option<String>>`：`Some(None)` 序列化成 `null`，与改前的 `json!` 一致），
/// worker 留 `None` → **不进 JSON**，两边键集都保持原样。要统一成一份 12 键形状
/// 得升 host_api 版本（跨端形状变更），不在 S4 做。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextFrameStyleView {
    pub color: [u8; 4],
    pub outline: bool,
    pub stroke_px: f32,
    pub stroke_color: [u8; 4],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outer_stroke_px: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outer_stroke_color: Option<[u8; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<u32>,
    pub shadow_color: Option<[u8; 4]>,
    pub shadow_dx_px: f32,
    pub shadow_dy_px: f32,
    pub shadow_blur_px: f32,
}

/// 高亮分段的一段（`TextItem::parts[]`）：文字 + 已解析的颜色。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextPartView {
    pub text: String,
    pub color: [u8; 4],
}

/// 逐字格子（`TextItem::cells[]`）：每个字的位置 + 这一帧它自己的变换。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextCellView {
    pub ch: String,
    pub offset_em: f32,
    pub advance_em: f32,
    pub scale: f32,
    pub rotation_deg: f32,
    pub offset_x_em: f32,
    pub offset_y_em: f32,
}

/// `dhampir_project_text_frame` 的 `items[]`：这一帧要画的字幕行。
///
/// 与 `dhampir_project_frame` 的 [`TextItemView`] 相比多了栅格化需要的量
/// （`dx_px` / `font_ratio` / `scale` / `parts` / `cells`）—— 那一份是「画什么」的
/// 归一化摘要，这一份是「怎么栅格化」的完整清单。
///
/// `style` 只在 worker CLI 的 `subtitle` 输出里出现（它没有帧级样式可回退）；
/// wasm 的 `text_frame` 把样式放在 `placements[].style` 与 `subtitle_style` /
/// `danmaku_style` 上，这一项留 `None` 时**不进 JSON**（键集与改前一致）。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextFrameItemView {
    pub text: String,
    pub rect: RectView,
    pub opacity: f32,
    pub dy_px: f32,
    pub dx_px: f32,
    pub color: [u8; 4],
    pub font_ratio: f32,
    pub scale: f32,
    pub parts: Vec<TextPartView>,
    pub cells: Vec<TextCellView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<TextFrameStyleView>,
}

/// `dhampir_project_text_frame` 的 `danmaku[]`：一条弹幕条目。
///
/// 字段是 [`TextFrameItemView`] 的全套 + 弹幕自己的 `lane` / `enter` / `exit` /
/// `travel_frames`（**平铺**，不嵌套 —— 形状与改前 `json!` 相同）。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DanmakuFrameItemView {
    pub text: String,
    pub rect: RectView,
    pub opacity: f32,
    pub dy_px: f32,
    pub dx_px: f32,
    pub color: [u8; 4],
    pub font_ratio: f32,
    pub scale: f32,
    pub parts: Vec<TextPartView>,
    pub cells: Vec<TextCellView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<TextFrameStyleView>,
    pub lane: u32,
    pub enter: Frame,
    pub exit: Frame,
    pub travel_frames: i64,
}

/// `dhampir_project_text_frame` 的 `placements[]` / `danmaku_placements[]`：
/// 一条要栅格化的字 + 目标像素落点。
///
/// `x` / `y` 允许为负（位图左上角在画面外）；`border_px` 是共享几何算好的描边宽度。
/// 弹幕条目多带 `lane` / `enter` / `exit` 三个键（字幕没有）。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextPlacementView {
    pub text: String,
    pub rect: RectView,
    pub x: i32,
    pub y: i32,
    pub bitmap_width: u32,
    pub bitmap_height: u32,
    pub font_px: u32,
    pub opacity: f32,
    pub border_px: u32,
    pub color: [u8; 4],
    pub scale: f32,
    pub style: TextFrameStyleView,
    pub visible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<Frame>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<Frame>,
}

/// `dhampir_project_text_frame` 的返回体（成功形状）。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextFrameResult {
    pub frame: Frame,
    pub sequence: [u32; 2],
    pub target: [u32; 2],
    pub subtitle_assets: usize,
    pub items: Vec<TextFrameItemView>,
    pub danmaku: Vec<DanmakuFrameItemView>,
    pub placements: Vec<TextPlacementView>,
    pub danmaku_placements: Vec<TextPlacementView>,
    pub subtitle_style: Option<TextFrameStyleView>,
    pub danmaku_style: Option<TextFrameStyleView>,
    pub dropped_lines: usize,
    pub dropped_danmaku: usize,
    pub unplaced_lines: usize,
    pub unplaced_danmaku: usize,
    pub issues: Vec<Issue>,
}

/// `dhampir_project_text_frame` 的失败形状（没载入工程 / 宿主没 attach）。
///
/// 它与成功形状**不是同一套键**：没有 `sequence` / `target` / `subtitle_style` /
/// `danmaku_style`，却保留着 v1 时代的 `color` / `outline` 两个 null 键。
/// 这不是笔误 —— 改键集是破坏性改动（host_api 8 不升版本），所以原样收进类型。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextFrameErrorView {
    pub frame: Frame,
    pub error: String,
    pub subtitle_assets: usize,
    pub items: Vec<TextFrameItemView>,
    pub danmaku: Vec<DanmakuFrameItemView>,
    pub placements: Vec<TextPlacementView>,
    pub danmaku_placements: Vec<TextPlacementView>,
    pub color: Option<[u8; 4]>,
    pub outline: Option<bool>,
    pub dropped_lines: usize,
    pub dropped_danmaku: usize,
    pub unplaced_lines: usize,
    pub unplaced_danmaku: usize,
    pub issues: Vec<Issue>,
}

impl TextFrameErrorView {
    /// 失败形状：数组为空、计数为 0、`color` / `outline` 为 null。
    pub fn failed(frame: Frame, message: &str) -> Self {
        Self {
            frame,
            error: message.to_string(),
            subtitle_assets: 0,
            items: Vec::new(),
            danmaku: Vec::new(),
            placements: Vec::new(),
            danmaku_placements: Vec::new(),
            color: None,
            outline: None,
            dropped_lines: 0,
            dropped_danmaku: 0,
            unplaced_lines: 0,
            unplaced_danmaku: 0,
            issues: Vec::new(),
        }
    }
}

/// `dhampir_project_set_subtitles` 的返回体。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetSubtitlesResult {
    pub ok: bool,
    pub asset: String,
    pub cues: usize,
    pub skipped: usize,
    #[serde(default)]
    pub issues: Vec<Issue>,
}

// ---------------------------------------------------------------------------
// 两宿主共用的 core → 视图转换宏
//
// 为什么是宏而不是 `From`：`dhampir-host-protocol` 不许依赖 `dhampir-core`
// （`scripts/check-dep-graph.mjs`），`dhampir-core` 也不许依赖它。宏在**调用方**展开 ——
// 那里同时看得见两边；字段映射只写这一份，wasm 与 worker 就不会各写一份然后漂开。
// ---------------------------------------------------------------------------

/// 从 `dhampir_core::overlay::TextStyle` 的字段构造 [`TextFrameStyleView`]（wasm 的 12 键画法）。
///
/// worker 的 8 键画法是在此基础上把 4 个 `Option` 字段覆盖成 `None`（见该类型说明）。
#[macro_export]
macro_rules! text_frame_style_view {
    ($style:expr) => {
        $crate::TextFrameStyleView {
            color: $style.color,
            outline: $style.outline,
            stroke_px: $style.stroke_px,
            stroke_color: $style.stroke_color,
            outer_stroke_px: ::core::option::Option::Some($style.outer_stroke_px),
            outer_stroke_color: ::core::option::Option::Some($style.outer_stroke_color),
            family: ::core::option::Option::Some($style.family.clone()),
            weight: ::core::option::Option::Some($style.weight),
            shadow_color: $style.shadow_color,
            shadow_dx_px: $style.shadow_dx_px,
            shadow_dy_px: $style.shadow_dy_px,
            shadow_blur_px: $style.shadow_blur_px,
        }
    };
}

/// 从 `dhampir_core::overlay::TextItem` 构造 [`TextFrameItemView`]（`style` 留 `None`）。
///
/// 逐条颜色 / 缩放 / 高亮分段 / 逐字格子都要带上 —— 它们是两端对拍的依据。
#[macro_export]
macro_rules! text_frame_item_view {
    ($item:expr) => {
        $crate::TextFrameItemView {
            text: $item.text.clone(),
            rect: $item.rect.into(),
            opacity: $item.opacity,
            dy_px: $item.dy_px,
            dx_px: $item.dx_px,
            color: $item.color,
            font_ratio: $item.font_ratio,
            scale: $item.scale,
            parts: $item
                .parts
                .iter()
                .map(|part| $crate::TextPartView {
                    text: part.text.clone(),
                    color: part.color,
                })
                .collect(),
            cells: $item
                .cells
                .iter()
                .map(|cell| $crate::TextCellView {
                    ch: cell.ch.to_string(),
                    offset_em: cell.offset_em,
                    advance_em: cell.advance_em,
                    scale: cell.scale,
                    rotation_deg: cell.rotation_deg,
                    offset_x_em: cell.offset_x_em,
                    offset_y_em: cell.offset_y_em,
                })
                .collect(),
            style: ::core::option::Option::None,
        }
    };
}

/// 从 `dhampir_core::overlay::DanmakuTextItem` 构造 [`DanmakuFrameItemView`]。
///
/// 弹幕不做横向抖动 / 逐字 / 高亮分段 / 缩放（`DanmakuTextItem` 上没有那些字段）：
/// `dx_px = 0.0`、`scale = 1.0`、`parts` / `cells` 为空 —— 与改前的手拼字面量一致。
#[macro_export]
macro_rules! danmaku_frame_item_view {
    ($item:expr) => {
        $crate::DanmakuFrameItemView {
            text: $item.text.clone(),
            rect: $item.rect.into(),
            opacity: $item.opacity,
            dy_px: $item.dy_px,
            dx_px: 0.0,
            color: $item.color,
            font_ratio: $item.font_ratio,
            scale: 1.0,
            parts: ::std::vec::Vec::new(),
            cells: ::std::vec::Vec::new(),
            style: ::core::option::Option::None,
            lane: $item.lane,
            enter: $item.enter,
            exit: $item.exit,
            travel_frames: $item.travel_frames,
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 取一个 JSON 对象的所有键，排序后返回。
    ///
    /// **排序是为了让断言与键的书写顺序无关** —— 否则它测的是序列化顺序，不是形状。
    fn keys(value: &serde_json::Value) -> Vec<String> {
        let mut out: Vec<String> = value
            .as_object()
            .expect("应当是对象")
            .keys()
            .cloned()
            .collect();
        out.sort();
        out
    }

    fn sorted(items: &[&str]) -> Vec<String> {
        let mut out: Vec<String> = items.iter().map(|s| s.to_string()).collect();
        out.sort();
        out
    }

    /// v6 的三个形状：**成功形态只出自己那几个键**（与 OpenResult 同一条口径）。
    #[test]
    fn 动图信息形状的键集是钉死的() {
        let info = AnimInfoView {
            format: "gif".to_string(),
            width: 280,
            height: 280,
            frame_count: 66,
            loop_count: 0,
            total_ms: 2200,
            frame_delays_ms: vec![30, 30, 200],
            bytes: 20_684_800,
        };
        let info_keys = sorted(&[
            "format",
            "width",
            "height",
            "frame_count",
            "loop_count",
            "total_ms",
            "frame_delays_ms",
            "bytes",
        ]);
        assert_eq!(keys(&serde_json::to_value(&info).unwrap()), info_keys);

        let loaded = AnimLoadResult {
            parsed: true,
            ok: true,
            info: Some(info.clone()),
            error: None,
        };
        let value = serde_json::to_value(&loaded).unwrap();
        assert_eq!(keys(&value), sorted(&["parsed", "ok", "info"]));
        assert_eq!(keys(&value["info"]), info_keys);

        // 失败形态：不许出现 info，也不许出现 null。
        let failed = AnimLoadResult {
            parsed: true,
            ok: false,
            info: None,
            error: Some("动图解不开：截断了".to_string()),
        };
        let value = serde_json::to_value(&failed).unwrap();
        assert_eq!(keys(&value), sorted(&["parsed", "ok", "error"]));
        assert!(value.get("info").is_none(), "失败形态不该有 info 键");

        // 查得到 / 查不到两种形态。
        let found = AnimQueryResult {
            loaded: true,
            info: Some(info),
            error: None,
        };
        assert_eq!(
            keys(&serde_json::to_value(&found).unwrap()),
            sorted(&["loaded", "info"])
        );
        let missing = AnimQueryResult {
            loaded: false,
            info: None,
            error: None,
        };
        assert_eq!(
            keys(&serde_json::to_value(&missing).unwrap()),
            sorted(&["loaded"])
        );
    }

    /// 版本常量与 docs/host-api.md 那一行由 scripts/api-surface.mjs 比对；
    /// 这里再钉一遍**这一版是 9** —— 免得有人改了形状却忘了升版本，
    /// 而「忘了升」正是版本号要防的那件事。
    #[test]
    fn 属性面板把版本推到九() {
        assert_eq!(HOST_API_VERSION, 10);
    }

    /// ⚠️ `anchor_bottom` 缺省（1.0）时**不许进返回体** ——
    /// 与 `shadow_*` 那条"老对端读到的键集一个都不多"同一口径。
    /// 少了这条，v7 就会把**每一个**老工程的返回体都撑大一个键。
    #[test]
    fn 纵向锚缺省时不进返回体() {
        let view = TextStyleView {
            color: [255, 255, 255, 255],
            outline: true,
            stroke_px: 0.0,
            stroke_color: [0, 0, 0, 255],
            shadow_color: None,
            shadow_dx_px: 0.0,
            shadow_dy_px: 0.0,
            shadow_blur_px: 0.0,
            anchor_bottom: 1.0,
        };
        let json = to_json(&view);
        assert!(
            !json.contains("anchor_bottom"),
            "缺省 1.0 不该出现，实际：{json}"
        );
        // 显式配了才出现 —— 否则这个字段等于没接上
        let lit = TextStyleView {
            anchor_bottom: 0.3,
            ..view
        };
        assert!(
            to_json(&lit).contains("\"anchor_bottom\":0.3"),
            "显式配了必须写出来，实际：{}",
            to_json(&lit)
        );
    }

    #[test]
    fn 打开成功只出现三个键() {
        let result = OpenResult::opened(Vec::new());
        assert!(result.ok);
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(keys(&value), sorted(&["parsed", "ok", "issues"]));
        // 关键：**不许出现 error 的 null**。Option 直接序列化会多出这个键，那就是形状变化。
        assert!(value.get("error").is_none(), "成功形态不该有 error 键");
    }

    #[test]
    fn 打开失败只出现三个键() {
        let result = OpenResult::unparsed("不是 JSON".to_string());
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(keys(&value), sorted(&["parsed", "ok", "error"]));
        assert!(value.get("issues").is_none(), "失败形态不该有 issues 键");
    }

    #[test]
    fn 工程文件校验有警告时_ok_仍为真_但警告要出现() {
        // 「有提示」不该看起来像「不能用」。
        let issues = dhampir_timeline::project::DocIssues {
            errors: Vec::new(),
            warnings: vec![Issue::new(
                "unused_asset",
                "assets[0]",
                "登记了但没被引用".to_string(),
            )],
        };
        let result = OpenResult::from_doc_issues(&issues);
        assert!(result.parsed && result.ok);
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(
            keys(&value),
            sorted(&["parsed", "ok", "issues", "warnings"])
        );
        assert_eq!(value["warnings"].as_array().map(Vec::len), Some(1));
    }

    #[test]
    fn 工程文件校验有错时_ok_为假() {
        let issues = dhampir_timeline::project::DocIssues {
            errors: vec![Issue::new("nope", "p", "m".to_string())],
            warnings: Vec::new(),
        };
        let result = OpenResult::from_doc_issues(&issues);
        assert!(result.parsed);
        assert!(!result.ok);
    }

    #[test]
    fn 校验不过时_parsed_为真而_ok_为假() {
        // 这两个字段是**两件事**：JSON 能不能解析 vs 工程能不能用。
        let issue = Issue::new("x", "y", "z".to_string());
        let result = OpenResult::opened(vec![issue]);
        assert!(result.parsed, "解析成功了");
        assert!(!result.ok, "但校验没过");
    }

    #[test]
    fn 图层清单的键是钉死的() {
        let result = FrameResult {
            frame: 0,
            layers: vec![LayerView {
                clip_id: "l1".to_string(),
                source: "a.mp4".to_string(),
                source_frame: 10,
                opacity: 0.5,
                frozen_for_transition: true,
                transform: TransformView {
                    x: 1.0,
                    y: 2.0,
                    scale: 1.5,
                    rotation_deg: 90.0,
                },
                effects: vec![EffectView {
                    kind: "gaussian_blur".to_string(),
                    params: BTreeMap::from([(
                        "radius".to_string(),
                        dhampir_timeline::schema::ParamValue::from(4.0_f32),
                    )]),
                }],
            }],
            overlay: None,
            error: None,
        };
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(keys(&value), sorted(&["frame", "layers"]));
        let layer = &value["layers"][0];
        assert_eq!(
            keys(layer),
            sorted(&[
                "clip_id",
                "source",
                "source_frame",
                "opacity",
                "frozen_for_transition",
                "transform",
                "effects"
            ])
        );
        assert_eq!(
            keys(&layer["transform"]),
            sorted(&["x", "y", "scale", "rotation_deg"])
        );
        assert_eq!(keys(&layer["effects"][0]), sorted(&["kind", "params"]));
    }

    #[test]
    fn 变换的键名仍是_rotation_deg() {
        // v2 的**契约**把它改名成了 rotation，但宿主 API 的形状改名是另一次破坏性改动。
        // 这条测试把这个「刻意不改」钉住 —— 否则将来有人会顺手改掉。
        let transform = TransformView {
            x: 0.0,
            y: 0.0,
            scale: 1.0,
            rotation_deg: 0.0,
        };
        let value = serde_json::to_value(transform).unwrap();
        assert!(value.get("rotation_deg").is_some());
        assert!(value.get("rotation").is_none());
    }

    #[test]
    fn 源清单的键是钉死的() {
        let result = SourcesResult {
            frame: 30,
            sources: vec![SourceView {
                source: "a.mp4".to_string(),
                source_frame: 29,
                seconds: 29.0 / 30.0,
            }],
            error: None,
        };
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(keys(&value), sorted(&["frame", "sources"]));
        assert_eq!(
            keys(&value["sources"][0]),
            sorted(&["source", "source_frame", "seconds"])
        );
    }

    #[test]
    fn 没有工程时是带_error_的空清单() {
        let result = FrameResult {
            frame: 0,
            layers: Vec::new(),
            overlay: None,
            error: Some("还没有载入通过校验的工程".to_string()),
        };
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(keys(&value), sorted(&["frame", "layers", "error"]));
    }

    /// 有文字时：**多出来的是 overlay 这一个键**，且它的子键集是钉死的。
    #[test]
    fn 有文字时多出_overlay_这一个键() {
        let result = FrameResult {
            frame: 7,
            layers: Vec::new(),
            overlay: Some(OverlayView {
                items: vec![TextItemView {
                    text: "第一行中文".to_string(),
                    rect: RectView {
                        x: 0.25,
                        y: 0.8,
                        width: 0.5,
                        height: 0.066,
                    },
                    opacity: 1.0,
                    dy_px: 0.0,
                    color: [255, 240, 200, 255],
                }],
                danmaku: vec![DanmakuItemView {
                    text: "飘过".to_string(),
                    rect: RectView {
                        x: 0.9,
                        y: 0.0,
                        width: 0.08,
                        height: 0.048,
                    },
                    lane: 0,
                    enter: 10,
                    exit: 250,
                    opacity: 0.9,
                    dy_px: 0.0,
                    color: [255, 255, 255, 255],
                }],
                subtitle_style: TextStyleView {
                    color: [255, 240, 200, 255],
                    outline: false,
                    stroke_px: 0.0,
                    stroke_color: [0, 0, 0, 255],
                    shadow_color: None,
                    shadow_dx_px: 0.0,
                    shadow_dy_px: 0.0,
                    shadow_blur_px: 0.0,
                    anchor_bottom: 1.0,
                },
                danmaku_style: TextStyleView {
                    color: [255, 255, 255, 255],
                    outline: true,
                    stroke_px: 0.0,
                    stroke_color: [0, 0, 0, 255],
                    // 弹幕那半边**恒不画阴影**（`DanmakuSpec` 没有阴影字段）。
                    shadow_color: None,
                    shadow_dx_px: 0.0,
                    shadow_dy_px: 0.0,
                    shadow_blur_px: 0.0,
                    anchor_bottom: 1.0,
                },
                dropped_lines: 3,
                dropped_danmaku: 2,
            }),
            error: None,
        };
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(keys(&value), sorted(&["frame", "layers", "overlay"]));
        let overlay = &value["overlay"];
        assert_eq!(
            keys(overlay),
            sorted(&[
                "items",
                "danmaku",
                "subtitle_style",
                "danmaku_style",
                "dropped_lines",
                "dropped_danmaku"
            ])
        );
        assert_eq!(
            keys(&overlay["items"][0]),
            sorted(&["text", "rect", "opacity", "dy_px", "color"])
        );
        assert_eq!(
            keys(&overlay["items"][0]["rect"]),
            sorted(&["x", "y", "width", "height"])
        );
        // 弹幕那一条：泳道与在屏区间必须在，否则「泳道分配错了」在单帧里查不出来。
        assert_eq!(
            keys(&overlay["danmaku"][0]),
            sorted(&[
                "text", "rect", "lane", "enter", "exit", "opacity", "dy_px", "color"
            ])
        );
        assert_eq!(
            keys(&overlay["danmaku"][0]["rect"]),
            sorted(&["x", "y", "width", "height"])
        );
        assert_eq!(overlay["danmaku"][0]["lane"], serde_json::json!(0));
        assert_eq!(overlay["danmaku"][0]["exit"], serde_json::json!(250));
    }

    /// **反向**：没有文字时不许出现 `overlay` 键。
    ///
    /// `Option` 直接序列化会多出一个 `null`，那是形状变化 —— 对端拿到的
    /// 「这一帧什么都没有」与「这个宿主不懂文字」会长得一模一样。
    #[test]
    fn 没有文字时不许出现_overlay_键() {
        let result = FrameResult {
            frame: 0,
            layers: Vec::new(),
            overlay: None,
            error: None,
        };
        let value = serde_json::to_value(&result).unwrap();
        assert!(
            value.get("overlay").is_none(),
            "没有文字时不该有 overlay 键"
        );
        // 反过来说：有文字时**必须**有，否则这条反向用例本身是恒真的。
        let with_text = FrameResult {
            frame: 0,
            layers: Vec::new(),
            overlay: Some(OverlayView {
                items: vec![TextItemView {
                    text: "x".to_string(),
                    rect: RectView {
                        x: 0.0,
                        y: 0.0,
                        width: 1.0,
                        height: 0.1,
                    },
                    opacity: 1.0,
                    dy_px: 0.0,
                    color: [255, 255, 255, 255],
                }],
                danmaku: Vec::new(),
                subtitle_style: TextStyleView {
                    color: [255, 255, 255, 255],
                    outline: true,
                    stroke_px: 0.0,
                    stroke_color: [0, 0, 0, 255],
                    shadow_color: None,
                    shadow_dx_px: 0.0,
                    shadow_dy_px: 0.0,
                    shadow_blur_px: 0.0,
                    anchor_bottom: 1.0,
                },
                danmaku_style: TextStyleView {
                    color: [255, 255, 255, 255],
                    outline: true,
                    stroke_px: 0.0,
                    stroke_color: [0, 0, 0, 255],
                    // 弹幕那半边**恒不画阴影**（`DanmakuSpec` 没有阴影字段）。
                    shadow_color: None,
                    shadow_dx_px: 0.0,
                    shadow_dy_px: 0.0,
                    shadow_blur_px: 0.0,
                    anchor_bottom: 1.0,
                },
                dropped_lines: 0,
                dropped_danmaku: 0,
            }),
            error: None,
        };
        let value = serde_json::to_value(&with_text).unwrap();
        assert!(value.get("overlay").is_some(), "有文字时必须有 overlay 键");
    }

    /// **只有弹幕**的一帧：`items` 空但 `danmaku` 不空，形状照样成立。
    ///
    /// 这条钉的是「字幕与弹幕两个键各自独立」—— 把两者合成一个数组的话，
    /// 这条就写不出来（而症状是"弹幕工程看起来像没有文字"）。
    #[test]
    fn 只有弹幕时_danmaku_可以非空而_items_为空() {
        let result = FrameResult {
            frame: 1,
            layers: Vec::new(),
            overlay: Some(OverlayView {
                items: Vec::new(),
                danmaku: vec![DanmakuItemView {
                    text: "只此一条".to_string(),
                    rect: RectView {
                        x: 0.5,
                        y: 0.048,
                        width: 0.2,
                        height: 0.048,
                    },
                    lane: 1,
                    enter: 0,
                    exit: 30,
                    opacity: 1.0,
                    dy_px: 0.0,
                    color: [255, 255, 255, 255],
                }],
                subtitle_style: TextStyleView {
                    color: [255, 255, 255, 255],
                    outline: true,
                    stroke_px: 0.0,
                    stroke_color: [0, 0, 0, 255],
                    shadow_color: None,
                    shadow_dx_px: 0.0,
                    shadow_dy_px: 0.0,
                    shadow_blur_px: 0.0,
                    anchor_bottom: 1.0,
                },
                danmaku_style: TextStyleView {
                    color: [255, 255, 255, 255],
                    outline: true,
                    stroke_px: 0.0,
                    stroke_color: [0, 0, 0, 255],
                    // 弹幕那半边**恒不画阴影**（`DanmakuSpec` 没有阴影字段）。
                    shadow_color: None,
                    shadow_dx_px: 0.0,
                    shadow_dy_px: 0.0,
                    shadow_blur_px: 0.0,
                    anchor_bottom: 1.0,
                },

                dropped_lines: 0,
                dropped_danmaku: 0,
            }),
            error: None,
        };
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(value["overlay"]["items"].as_array().map(Vec::len), Some(0));
        assert_eq!(
            value["overlay"]["danmaku"].as_array().map(Vec::len),
            Some(1)
        );
    }

    /// 矩形与文本行的字段是**逐字段对应**的：换名或漏字段都在这条上红。
    #[test]
    fn 矩形与文本行逐字段对应() {
        use dhampir_timeline::text_layout::{NormalizedRect, TextLine};
        let rect = NormalizedRect {
            x: 0.125,
            y: 0.75,
            width: 0.5,
            height: 0.0625,
        };
        let view = RectView::from(rect);
        assert_eq!(
            view,
            RectView {
                x: 0.125,
                y: 0.75,
                width: 0.5,
                height: 0.0625
            }
        );
        let item = TextItemView::from(TextLine {
            text: "两行\n两行".to_string(),
            parts: vec![],
            rect,
            font_ratio: 0.04,
            scale: 1.0,
        });
        let value = serde_json::to_value(&item).unwrap();
        assert_eq!(value["text"], serde_json::json!("两行\n两行"));
        assert_eq!(value["rect"]["x"], serde_json::json!(0.125));
        assert_eq!(value["rect"]["height"], serde_json::json!(0.0625));
    }

    /// **文字阴影那四个键**：给出来时必须在，缺省时**一个都不许出现**。
    ///
    /// 这条同时钉两件事：
    ///   1. 升到 v5 的那个形状变化是**真的**（对端能看见 shadow_* 四个键）；
    ///   2. 老工程（没写过阴影）拿到的形状**与 v4 逐字节相同** —— 少了
    ///      `skip_serializing_if`，这里会多出 `"shadow_color":null` 这种没意义的键。
    #[test]
    fn 文字阴影的四个键缺省时不出现() {
        let plain = TextStyleView {
            color: [255, 255, 255, 255],
            outline: true,
            stroke_px: 0.0,
            stroke_color: [0, 0, 0, 255],
            shadow_color: None,
            shadow_dx_px: 0.0,
            shadow_dy_px: 0.0,
            shadow_blur_px: 0.0,
            anchor_bottom: 1.0,
        };
        let value = serde_json::to_value(plain).unwrap();
        assert_eq!(
            keys(&value),
            sorted(&["color", "outline", "stroke_px", "stroke_color"]),
            "没有阴影时多出了键：{value}"
        );

        let shadowed = TextStyleView {
            shadow_color: Some([0, 0, 0, 102]),
            shadow_dy_px: 2.0,
            shadow_blur_px: 12.0,
            ..plain
        };
        let value = serde_json::to_value(shadowed).unwrap();
        assert_eq!(
            keys(&value),
            sorted(&[
                "color",
                "outline",
                "stroke_px",
                "stroke_color",
                "shadow_color",
                "shadow_dy_px",
                "shadow_blur_px",
            ]),
            "给了阴影却不出现键：{value}"
        );
        // `shadow_dx_px` 是 0：它与默认值相同，于是不写 —— 读回默认值仍然是 0。
        assert_eq!(value["shadow_color"], serde_json::json!([0, 0, 0, 102]));
        assert_eq!(value["shadow_blur_px"], serde_json::json!(12.0));
    }

    #[test]
    fn 样本表的键仍是单字母() {
        // 改键名是破坏性改动，所以 o/s/d/u/k 原样保留；
        // 但字段名（offset/size/dts/duration/is_sync）让含义第一次有了出处。
        let sample = SampleView {
            offset: 100,
            size: 4,
            dts: 0,
            duration: 1000,
            is_sync: true,
        };
        let value = serde_json::to_value(sample).unwrap();
        assert_eq!(keys(&value), sorted(&["o", "s", "d", "u", "k"]));
    }

    #[test]
    fn 缓存账的键是钉死的() {
        let stats = CacheStatsView {
            vram_bytes: 1,
            ram_bytes: 2,
            vram_len: 3,
            ram_len: 4,
            vram_over: false,
            ram_over: true,
        };
        let value = serde_json::to_value(stats).unwrap();
        assert_eq!(
            keys(&value),
            sorted(&[
                "vram_bytes",
                "ram_bytes",
                "vram_len",
                "ram_len",
                "vram_over",
                "ram_over"
            ])
        );
    }

    #[test]
    fn 能力声明里的混合模式是从谓词推出来的() {
        // **不是手写的清单** —— 手写一份一定会与渲染器漂开。
        // 第 31 轮起是全部 9 条（后 5 条走读回型回路，见 D13）—— 但"走哪条路"是另一回事：
        // 那条区分由 `uses_fixed_equation` 表达，能力清单只回答"能不能画"。
        let caps = Capabilities::new(16, false, false);
        assert_eq!(caps.blend_modes, BlendMode::ALL.to_vec());
        assert_eq!(caps.timeline_versions, vec![LAYER_SCHEMA_VERSION]);
    }

    #[test]
    fn 对端版本不认就只报一条() {
        let caps = Capabilities::new(16, false, false);
        let mut timeline = TimelineV2 {
            schema: 99,
            timebase: dhampir_timeline::schema::TimebaseDto { num: 60, den: 1 },
            markers: Vec::new(),
            tracks: Vec::new(),
        };
        timeline.tracks.push(dhampir_timeline::layer::TrackV2 {
            id: "v".to_string(),
            kind: dhampir_timeline::schema::TrackKind::Video,
            layers: Vec::new(),
            subtitle: None,
            danmaku: None,
            gain: 1.0,
        });
        let issues = precheck(&timeline, &caps);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].code, "schema_unsupported_by_peer");
    }

    #[test]
    fn 预检能指出是对端的哪一项不支持() {
        let mut layer = dhampir_timeline::layer::Layer {
            backdrop_effects: Vec::new(),
            id: "l1".to_string(),
            start: 0,
            end: 10,
            transform: dhampir_timeline::layer::TransformV2::default(),
            opacity: 1.0,
            blend: BlendMode::Overlay, // 对端不支持
            corner_radius: 0.0,
            clip: None,
            mask: None,
            shadow: None,
            enabled: true,
            gain: 1.0,
            recorded: dhampir_timeline::layer::Recorded::default(),
            source: None,
            loop_source: false,
            effects: vec![
                dhampir_timeline::schema::Effect {
                    kind: "gaussian_blur".to_string(),
                    params: std::collections::BTreeMap::from([(
                        "radius".to_string(),
                        dhampir_timeline::schema::ParamValue::from(64.0_f32),
                    )]),
                    ..Default::default()
                },
                dhampir_timeline::schema::Effect {
                    kind: "vignette".to_string(), // 对端没有这个特效
                    params: std::collections::BTreeMap::new(),
                    ..Default::default()
                },
            ],
            transition_in: None,
            keyframes: Vec::new(),
        };
        layer.blend = BlendMode::Overlay;
        let timeline = TimelineV2 {
            schema: LAYER_SCHEMA_VERSION,
            timebase: dhampir_timeline::schema::TimebaseDto { num: 60, den: 1 },
            markers: Vec::new(),
            tracks: vec![dhampir_timeline::layer::TrackV2 {
                id: "v".to_string(),
                kind: dhampir_timeline::schema::TrackKind::Video,
                layers: vec![layer],
                subtitle: None,
                danmaku: None,
                gain: 1.0,
            }],
        };
        // 对端：支持模糊但半径上限只有 16；没有 vignette。
        let blur_only = [dhampir_effects::GAUSSIAN_BLUR];
        let mut caps = Capabilities::from_registry(&blur_only, 16, true, true);
        // **模拟一个旧对端**：第 31 轮起本仓 9 条混合模式都能画，所以"对端不支持某条"
        // 只能由"它声明得少"来表达（真实世界里就是对方版本旧）。
        caps.blend_modes.truncate(4);
        let issues = precheck(&timeline, &caps);
        let mut codes: Vec<&str> = issues.iter().map(|i| i.code.as_str()).collect();
        codes.sort();
        assert_eq!(
            codes,
            vec![
                "blend_unsupported_by_peer",
                "effect_exceeds_capability",
                "effect_unsupported_by_peer"
            ]
        );
        // path 要指到具体字段，否则用户不知道该改哪一项。
        assert!(issues.iter().any(|i| i.path.ends_with(".blend")));
        assert!(issues.iter().any(|i| i.path.ends_with(".params.radius")));
        // 半径那条要带上对端上限，否则用户不知道怎么改。
        assert!(issues.iter().any(|i| i.message.contains("16")));
    }

    #[test]
    fn 对端全支持时预检是空的() {
        let timeline = TimelineV2 {
            schema: LAYER_SCHEMA_VERSION,
            timebase: dhampir_timeline::schema::TimebaseDto { num: 60, den: 1 },
            markers: Vec::new(),
            tracks: Vec::new(),
        };
        let caps = Capabilities::new(16, true, true);
        assert!(precheck(&timeline, &caps).is_empty());
    }

    // ------------------------------------------------------------------
    // S4 — 原先 `timeline_host.rs` 用 `json!` 手拼的 12 个公开返回体。
    // 这里把它们的**键集**钉住：加 / 减字段 = 改 host_api 形状 = 升版本。
    // ------------------------------------------------------------------

    fn wasm_style() -> TextFrameStyleView {
        TextFrameStyleView {
            color: [255, 255, 255, 255],
            outline: true,
            stroke_px: 2.0,
            stroke_color: [0, 0, 0, 255],
            outer_stroke_px: Some(0.0),
            outer_stroke_color: Some([255, 255, 255, 255]),
            family: Some(None),
            weight: Some(400),
            shadow_color: None,
            shadow_dx_px: 0.0,
            shadow_dy_px: 0.0,
            shadow_blur_px: 0.0,
        }
    }

    fn one_rect() -> RectView {
        RectView {
            x: 0.1,
            y: 0.2,
            width: 0.3,
            height: 0.4,
        }
    }

    #[test]
    fn 编辑回执的键集是_ok_summary_issues() {
        let value = serde_json::to_value(&EditResultView {
            ok: false,
            summary: String::new(),
            issues: vec![Issue::new("x", "y", "z".to_string())],
        })
        .unwrap();
        assert_eq!(keys(&value), sorted(&["issues", "ok", "summary"]));
        assert_eq!(
            keys(&value["issues"][0]),
            sorted(&["code", "path", "message"])
        );
    }

    #[test]
    fn begin_frame_回执的成功与失败形状键集都是钉死的() {
        let cache = FrameCacheStatsView {
            requested: true,
            enabled: false,
            hits: 1,
            misses: 2,
            stored: 3,
            capacity: 4,
            size: [320, 180],
            format: "Rgba8UnormSrgb".to_string(),
            back_seconds: 2.0,
            forward_seconds: 3.0,
        };
        let ok = BeginFrameResult {
            ok: true,
            error: None,
            frame: Some(42),
            need: vec!["a".to_string()],
            reuse: Vec::new(),
            dropped: 0,
            cached: Some(true),
            cache: Some(cache),
            uploads: Some(UploadStatsView {
                reused: 1,
                copied: 2,
                submits: 3,
                skipped: 4,
            }),
        };
        let value = serde_json::to_value(&ok).unwrap();
        assert_eq!(
            keys(&value),
            sorted(&[
                "ok", "frame", "need", "reuse", "dropped", "cached", "cache", "uploads"
            ])
        );
        assert_eq!(
            keys(&value["cache"]),
            sorted(&[
                "requested",
                "enabled",
                "hits",
                "misses",
                "stored",
                "capacity",
                "size",
                "format",
                "back_seconds",
                "forward_seconds"
            ])
        );
        assert_eq!(
            keys(&value["uploads"]),
            sorted(&["reused", "copied", "submits", "skipped"])
        );
        assert_eq!(value["frame"], serde_json::json!(42));

        let failed = serde_json::to_value(&BeginFrameResult::failed("boom")).unwrap();
        assert_eq!(
            keys(&failed),
            sorted(&["ok", "error", "frame", "need", "reuse", "dropped"])
        );
        assert_eq!(failed["frame"], serde_json::Value::Null);
        assert_eq!(failed["ok"], serde_json::json!(false));
        assert!(failed.get("cached").is_none());
    }

    #[test]
    fn text_frame_成功形状的键集是钉死的() {
        let style = wasm_style();
        let item = TextFrameItemView {
            text: "hi".to_string(),
            rect: one_rect(),
            opacity: 1.0,
            dy_px: 0.0,
            dx_px: 0.0,
            color: [255, 255, 255, 255],
            font_ratio: 0.05,
            scale: 1.0,
            parts: Vec::new(),
            cells: Vec::new(),
            style: None,
        };
        let danmaku = DanmakuFrameItemView {
            text: "hi".to_string(),
            rect: one_rect(),
            opacity: 1.0,
            dy_px: 0.0,
            dx_px: 0.0,
            color: [255, 255, 255, 255],
            font_ratio: 0.05,
            scale: 1.0,
            parts: Vec::new(),
            cells: Vec::new(),
            style: None,
            lane: 0,
            enter: 0,
            exit: 10,
            travel_frames: 60,
        };
        let placement = TextPlacementView {
            text: "hi".to_string(),
            rect: one_rect(),
            x: 0,
            y: 0,
            bitmap_width: 320,
            bitmap_height: 20,
            font_px: 16,
            opacity: 1.0,
            border_px: 4,
            color: [255, 255, 255, 255],
            scale: 1.0,
            style: style.clone(),
            visible: true,
            lane: None,
            enter: None,
            exit: None,
        };
        let result = TextFrameResult {
            frame: 0,
            sequence: [320, 180],
            target: [320, 180],
            subtitle_assets: 1,
            items: vec![item],
            danmaku: vec![danmaku],
            placements: vec![placement.clone()],
            danmaku_placements: vec![TextPlacementView {
                lane: Some(0),
                enter: Some(0),
                exit: Some(10),
                ..placement
            }],
            subtitle_style: Some(style),
            danmaku_style: None,
            dropped_lines: 0,
            dropped_danmaku: 0,
            unplaced_lines: 0,
            unplaced_danmaku: 0,
            issues: Vec::new(),
        };
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(
            keys(&value),
            sorted(&[
                "frame",
                "sequence",
                "target",
                "subtitle_assets",
                "items",
                "danmaku",
                "placements",
                "danmaku_placements",
                "subtitle_style",
                "danmaku_style",
                "dropped_lines",
                "dropped_danmaku",
                "unplaced_lines",
                "unplaced_danmaku",
                "issues"
            ])
        );
        assert_eq!(
            keys(&value["items"][0]),
            sorted(&[
                "text",
                "rect",
                "opacity",
                "dy_px",
                "dx_px",
                "color",
                "font_ratio",
                "scale",
                "parts",
                "cells"
            ])
        );
        assert!(
            value["items"][0].get("style").is_none(),
            "wasm 的 items 不带 style"
        );
        assert_eq!(
            keys(&value["danmaku"][0]),
            sorted(&[
                "text",
                "rect",
                "opacity",
                "dy_px",
                "dx_px",
                "color",
                "font_ratio",
                "scale",
                "parts",
                "cells",
                "lane",
                "enter",
                "exit",
                "travel_frames"
            ])
        );
        assert_eq!(
            keys(&value["placements"][0]),
            sorted(&[
                "text",
                "rect",
                "x",
                "y",
                "bitmap_width",
                "bitmap_height",
                "font_px",
                "opacity",
                "border_px",
                "color",
                "scale",
                "style",
                "visible"
            ])
        );
        assert_eq!(
            keys(&value["danmaku_placements"][0]),
            sorted(&[
                "text",
                "rect",
                "x",
                "y",
                "bitmap_width",
                "bitmap_height",
                "font_px",
                "opacity",
                "border_px",
                "color",
                "scale",
                "style",
                "visible",
                "lane",
                "enter",
                "exit"
            ])
        );
        assert_eq!(
            keys(&value["subtitle_style"]),
            sorted(&[
                "color",
                "outline",
                "stroke_px",
                "stroke_color",
                "outer_stroke_px",
                "outer_stroke_color",
                "family",
                "weight",
                "shadow_color",
                "shadow_dx_px",
                "shadow_dy_px",
                "shadow_blur_px"
            ])
        );
        assert_eq!(value["danmaku_style"], serde_json::Value::Null);
    }

    #[test]
    fn text_frame_失败形状的键集是钉死的() {
        let value =
            serde_json::to_value(&TextFrameErrorView::failed(7, "还没有载入通过校验的工程"))
                .unwrap();
        assert_eq!(
            keys(&value),
            sorted(&[
                "frame",
                "error",
                "subtitle_assets",
                "items",
                "danmaku",
                "placements",
                "danmaku_placements",
                "color",
                "outline",
                "dropped_lines",
                "dropped_danmaku",
                "unplaced_lines",
                "unplaced_danmaku",
                "issues"
            ])
        );
        assert_eq!(value["color"], serde_json::Value::Null);
        assert_eq!(value["outline"], serde_json::Value::Null);
        assert_eq!(value["items"], serde_json::json!([]));
    }

    #[test]
    fn 字幕解析回执的键集是钉死的() {
        let value = serde_json::to_value(&SetSubtitlesResult {
            ok: true,
            asset: "s.srt".to_string(),
            cues: 3,
            skipped: 1,
            issues: Vec::new(),
        })
        .unwrap();
        assert_eq!(
            keys(&value),
            sorted(&["ok", "asset", "cues", "skipped", "issues"])
        );
    }

    #[test]
    fn 样式漂移用_optional_字段保形_wasm_12_键_worker_8_键() {
        let wasm = serde_json::to_value(wasm_style()).unwrap();
        assert_eq!(
            keys(&wasm),
            sorted(&[
                "color",
                "outline",
                "stroke_px",
                "stroke_color",
                "outer_stroke_px",
                "outer_stroke_color",
                "family",
                "weight",
                "shadow_color",
                "shadow_dx_px",
                "shadow_dy_px",
                "shadow_blur_px"
            ])
        );
        assert_eq!(
            wasm["family"],
            serde_json::Value::Null,
            "family 的 null 也在"
        );

        // worker 的 8 键：4 个漂移字段留 None ⇒ 不进 JSON。
        let worker = serde_json::to_value(TextFrameStyleView {
            outer_stroke_px: None,
            outer_stroke_color: None,
            family: None,
            weight: None,
            ..wasm_style()
        })
        .unwrap();
        assert_eq!(
            keys(&worker),
            sorted(&[
                "color",
                "outline",
                "stroke_px",
                "stroke_color",
                "shadow_color",
                "shadow_dx_px",
                "shadow_dy_px",
                "shadow_blur_px"
            ])
        );
        assert!(worker.get("outer_stroke_px").is_none());
    }
}

// ============================================================================
// 素材取用契约
// ============================================================================
//
// 远端模式下前端**不能下载整片**（几 GB），只能"只取我需要的这一段"。
// 而"最小可解单位"在 H.264 里就是 **GOP** —— 只有关键帧能起解，
// 想解第 N 帧必须从它前面最近的关键帧开始喂。
//
// 所以分片按 GOP 切，不是按字节切。按字节切会让前端拿到"起点不是关键帧"的片段，
// **解不出第一帧**。
//
// 而 S3.2 定的 proxy 规格本身就是关键帧对齐的（-g 60 -keyint_min 60 -sc_threshold 0），
// 所以切片天然对齐 —— 不需要额外算索引。

/// 后端**现在能提供**的素材信息。
///
/// 与工程文件里资产表的关系：资产表是「工程里记了什么」，
/// 这一份是「后端现在能提供什么」。两者**信息重叠但不相同** ——
/// 例如工程里登记了原片，而原片离线、只剩 proxy。
///
/// **不一致时以后端为准**，且前端要能把差异报给用户，而不是默默用另一份。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetInfoView {
    pub id: String,
    pub kind: String,
    /// 总帧数。**没有它就无法校验素材内越界**（见 project::validate_project_doc）。
    pub frame_count: Frame,
    pub timebase: TimebaseDto,
    pub width: u32,
    pub height: u32,
    /// 关键帧间隔（帧）。切片按它对齐；0 表示未知，此时**不能**按 GOP 切。
    pub gop_length: u32,
    /// 后端有没有可编辑用的低码率代理。
    pub proxy_available: bool,
}

/// 一个 GOP 切片。
///
/// **服务器零计算**：它只是「字节范围 + 样本表下标」——
/// 不需要解码、不需要转码、不需要重新封装。
/// 前端拿原始字节范围 + 自己的 MP4 分离器就能喂给解码器。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GopSliceView {
    /// 第几个 GOP（从 0 起）。
    pub index: u64,
    /// 这一段在样本表里的起点下标。
    pub first_sample: u32,
    pub sample_count: u32,
    /// 这一段在文件里的字节范围。
    pub byte_offset: u64,
    pub byte_length: u64,
}

/// 帧号 -> 它所在 GOP 的下标。
///
/// gop_length 为 0 表示未知 —— 返回 None 而不是除零，
/// 也**不是**退回"按帧切"（那会破坏"从关键帧起解"的前提）。
pub fn gop_index_for_frame(frame: Frame, gop_length: u32) -> Option<u64> {
    if gop_length == 0 || frame < 0 {
        return None;
    }
    Some(frame as u64 / u64::from(gop_length))
}

/// 第 index 个 GOP 覆盖的帧区间，**左闭右开**。
///
/// 最后一段会被 frame_count 截断（素材长度通常不是 GOP 长度的整数倍）。
/// 返回 None 表示这个 GOP 完全在素材之外。
pub fn gop_frame_range(index: u64, gop_length: u32, frame_count: Frame) -> Option<(Frame, Frame)> {
    if gop_length == 0 || frame_count <= 0 {
        return None;
    }
    let length = i64::from(gop_length);
    let start = (index as i64).checked_mul(length)?;
    if start >= frame_count {
        return None;
    }
    let end = start.saturating_add(length).min(frame_count);
    Some((start, end))
}

#[cfg(test)]
mod asset_tests {
    use super::*;

    #[test]
    fn 第k个gop恰好覆盖k乘gop到k加1乘gop() {
        // 这是「帧号精确」在分片这一层的最低要求：
        // 取第 k 段，解出来的帧号必须**不多不少**。
        for k in 0..8u64 {
            let (start, end) = gop_frame_range(k, 60, 480).expect("在范围内");
            assert_eq!(start, (k as i64) * 60);
            assert_eq!(end, (k as i64 + 1) * 60);
        }
    }

    #[test]
    fn 最后一段被素材长度截断() {
        let (start, end) = gop_frame_range(2, 60, 155).unwrap();
        assert_eq!((start, end), (120, 155));
        assert!(gop_frame_range(3, 60, 155).is_none());
        assert!(gop_frame_range(0, 60, 0).is_none());
    }

    #[test]
    fn 帧号到_gop_下标的换算与区间互为逆() {
        for frame in 0..300i64 {
            let index = gop_index_for_frame(frame, 60).unwrap();
            let (start, end) = gop_frame_range(index, 60, 480).unwrap();
            assert!(
                frame >= start && frame < end,
                "第 {frame} 帧不在它自己的 GOP 区间里"
            );
        }
    }

    #[test]
    fn gop_长度未知时返回_none_而不是除零或退回按帧切() {
        // 0 表示"未知"。退回按帧切会破坏「只有关键帧能起解」这个前提，
        // 于是前端拿到解不了的片段 —— 那比明确失败更糟。
        assert!(gop_index_for_frame(10, 0).is_none());
        assert!(gop_frame_range(0, 0, 480).is_none());
    }

    #[test]
    fn 负帧号不参与换算() {
        assert!(gop_index_for_frame(-1, 60).is_none());
    }

    #[test]
    fn 相邻两段首尾相接不重叠() {
        // 漏一帧会让拖动时"跳帧"，重叠一帧会让同一帧被取两次。
        let mut previous_end = 0;
        for k in 0..8u64 {
            let (start, end) = gop_frame_range(k, 60, 480).unwrap();
            if k > 0 {
                assert_eq!(start, previous_end, "第 {k} 段与上一段不相接");
            }
            previous_end = end;
        }
    }
}

/// 按**同步样本**把样本表切成 GOP 段。
///
/// # 为什么按 is_sync 切，而不是"每 N 个样本切一刀"
///
/// 真正的 GOP 边界就是关键帧，而 gop_length 只是「通常如此」的期望值。
/// 拿它当切分依据，一旦素材的实际关键帧间隔与期望不符（转码参数变了、或 VFR），
/// 切出来的段就会**起点不是关键帧** —— 前端解不出第一帧。
/// 用 is_sync 则是**读事实**，不是**信期望**。
///
/// # 段与样本表的关系
///
/// 每一段从它的同步样本开始，到下一个同步样本**之前**为止。
/// 样本表开头若有不属于任何关键帧的样本，它们**不属于任何段** ——
/// 那些样本没有可起解的关键帧，本来就解不出来。
/// 所以第 0 段的 first_sample 可能不是 0，这是事实，不是缺口。
///
/// 一个同步样本都没有时返回**空**：那意味着这份素材根本没法按帧定位，
/// 此时切一刀出一个"看起来能用"的段，只会让前端在解码时才失败。
pub fn gop_slices(samples: &[SampleView]) -> Vec<GopSliceView> {
    let sync_indices: Vec<usize> = samples
        .iter()
        .enumerate()
        .filter(|(_, sample)| sample.is_sync)
        .map(|(index, _)| index)
        .collect();
    if sync_indices.is_empty() {
        return Vec::new();
    }

    let mut slices = Vec::with_capacity(sync_indices.len());
    for (position, &first) in sync_indices.iter().enumerate() {
        let end = sync_indices
            .get(position + 1)
            .copied()
            .unwrap_or(samples.len());
        let head = &samples[first];
        // 字节范围取这一段所有样本的并集 —— 用 max 而不是只取最后一个，
        // 免得样本在文件里的顺序与表里的顺序不一致时算短了。
        let mut last_end = head.offset.saturating_add(head.size);
        for sample in &samples[first..end] {
            last_end = last_end.max(sample.offset.saturating_add(sample.size));
        }
        slices.push(GopSliceView {
            index: position as u64,
            first_sample: first as u32,
            sample_count: (end - first) as u32,
            byte_offset: head.offset as u64,
            byte_length: last_end.saturating_sub(head.offset) as u64,
        });
    }
    slices
}

#[cfg(test)]
mod gop_slice_tests {
    use super::*;

    /// 造一张样本表：每 gop 个样本一个关键帧，偏移从 0 开始每条 100 字节。
    fn samples(len: usize, gop: usize) -> Vec<SampleView> {
        (0..len)
            .map(|index| SampleView {
                offset: index * 100,
                size: 100,
                dts: index as u64,
                duration: 1,
                is_sync: index % gop == 0,
            })
            .collect()
    }

    #[test]
    fn 每段从关键帧开始且到下一个关键帧之前为止() {
        let slices = gop_slices(&samples(10, 3));
        assert_eq!(slices.len(), 4, "10 个样本、每 3 个一个关键帧 -> 4 段");
        assert_eq!(slices[0].first_sample, 0);
        assert_eq!(slices[0].sample_count, 3);
        assert_eq!(slices[1].first_sample, 3);
        assert_eq!(slices[2].first_sample, 6);
        // 最后一段到表尾为止（9 是最后一个关键帧，只剩它自己）。
        assert_eq!(slices[3].first_sample, 9);
        assert_eq!(slices[3].sample_count, 1);
    }

    #[test]
    fn 相邻两段首尾相接() {
        // 有空洞会让前端"少一帧"，重叠会让同一帧被取两次。
        let slices = gop_slices(&samples(20, 4));
        for pair in slices.windows(2) {
            assert_eq!(
                pair[0].first_sample + pair[0].sample_count,
                pair[1].first_sample,
                "第 {} 段与下一段不相接",
                pair[0].index
            );
        }
    }

    #[test]
    fn 每段的字节范围覆盖它自己那些样本() {
        let slices = gop_slices(&samples(10, 3));
        for slice in &slices {
            let first = slice.first_sample as usize;
            let last = first + slice.sample_count as usize - 1;
            assert_eq!(slice.byte_offset, (first * 100) as u64);
            // 最后一条样本的末尾（偏移 + 长度）。
            assert_eq!(slice.byte_length, ((last + 1) * 100 - first * 100) as u64);
        }
    }

    #[test]
    fn 开头没有关键帧时那些样本不属于任何段() {
        // 这是事实而不是缺口：它们前面没有可起解的关键帧，本来就解不出来。
        let mut table = samples(10, 3);
        table[0].is_sync = false;
        let slices = gop_slices(&table);
        assert_eq!(
            slices[0].first_sample, 3,
            "第 0 段应当从第一个**关键帧**开始"
        );
    }

    #[test]
    fn 一个关键帧都没有时返回空而不是切一刀() {
        // 那意味着这份素材没法按帧定位。切出一个"看起来能用"的段，
        // 只会让前端在解码时才失败 —— 明确失败好得多。
        let mut table = samples(10, 3);
        for sample in &mut table {
            sample.is_sync = false;
        }
        assert!(gop_slices(&table).is_empty());
        assert!(gop_slices(&[]).is_empty());
    }

    #[test]
    fn 实际关键帧间隔与期望不符时仍然正确() {
        // 这才是"按 is_sync 切"的意义：gop_length 只是期望值。
        // 混合间隔（3、3、7）也要切对，因为它读的是事实。
        let mut table = samples(13, 3);
        for (index, sample) in table.iter_mut().enumerate() {
            sample.is_sync = index == 0 || index == 3 || index == 6;
        }
        let slices = gop_slices(&table);
        assert_eq!(slices.len(), 3);
        assert_eq!(slices[0].sample_count, 3);
        assert_eq!(slices[1].sample_count, 3);
        assert_eq!(slices[2].sample_count, 7, "最后一段一直延伸到表尾");
    }

    #[test]
    fn 每个样本都是关键帧时每段一个样本() {
        let slices = gop_slices(&samples(5, 1));
        assert_eq!(slices.len(), 5);
        for slice in &slices {
            assert_eq!(slice.sample_count, 1);
        }
    }
}

/// 检查后端**声明的**关键帧间隔与样本表里的**实际**间隔是否一致。
///
/// # 为什么需要它
///
/// gop_length 是**声明**，样本表是**事实**。前端会拿 gop_length 去算
/// gop_frame_range，而 gop_slices 读的是事实 —— 两者一旦不一致，
/// 「第 k 段覆盖哪些帧」就有了**两个答案**，而那种分歧不会崩，
/// 只会让画面少一帧或多一帧，非常难查。
///
/// 返回 None 表示没问题（含"间隔无从谈起"的几种正常情形）。
pub fn gop_length_mismatch(samples: &[SampleView], declared: u32) -> Option<Issue> {
    if declared == 0 {
        return Some(Issue::new(
            "gop_length_unknown",
            "gop_length",
            "后端没有声明关键帧间隔 —— 前端无法把帧号换算成段号".to_string(),
        ));
    }

    let sync_indices: Vec<usize> = samples
        .iter()
        .enumerate()
        .filter(|(_, sample)| sample.is_sync)
        .map(|(index, _)| index)
        .collect();

    // 关键帧少于两个时"间隔"无从谈起 —— 那不是不一致。
    // 完全没有关键帧的情形由 gop_slices 返回空来表达，不在这里重复报。
    if sync_indices.len() < 2 {
        return None;
    }

    let declared = declared as usize;
    let spacings: Vec<usize> = sync_indices
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .collect();
    let first_bad = spacings.iter().position(|spacing| *spacing != declared)?;

    Some(Issue::new(
        "gop_length_mismatch",
        &format!("samples[{}]", sync_indices[first_bad]),
        format!(
            "后端声明关键帧间隔 {declared}，而样本表里第 {first_bad} 个关键帧到下一个隔了 {}",
            spacings[first_bad]
        ),
    ))
}

#[cfg(test)]
mod gop_length_tests {
    use super::*;

    fn table(spacing: usize, count: usize) -> Vec<SampleView> {
        (0..count)
            .map(|index| SampleView {
                offset: index * 10,
                size: 10,
                dts: index as u64,
                duration: 1,
                is_sync: index % spacing == 0,
            })
            .collect()
    }

    #[test]
    fn 声明与实际一致时没问题() {
        assert!(gop_length_mismatch(&table(60, 240), 60).is_none());
    }

    #[test]
    fn 不一致时指出第一处并带上两个数字() {
        // 关键帧落在 0 / 60 / 90 / 150：间隔依次是 60 / 30 / 60，
        // 第一处不一致就在 60 与 90 之间。
        let mut samples = table(60, 240);
        for (index, sample) in samples.iter_mut().enumerate() {
            sample.is_sync = [0usize, 60, 90, 150].contains(&index);
        }
        let issue = gop_length_mismatch(&samples, 60).expect("应当报不一致");
        assert_eq!(issue.code, "gop_length_mismatch");
        assert!(
            issue.path.starts_with("samples["),
            "path 要指到具体位置：{}",
            issue.path
        );
        // 提示要同时带上「声明的」与「实际的」，否则用户不知道该改哪一边。
        assert!(issue.message.contains("60"), "{}", issue.message);
        assert!(issue.message.contains("30"), "{}", issue.message);
    }

    #[test]
    fn 没声明间隔要明确报出来() {
        // 0 表示未知。此时前端**不能**按 GOP 换算 —— 那比报错更糟。
        let issue = gop_length_mismatch(&table(60, 120), 0).expect("应当报未声明");
        assert_eq!(issue.code, "gop_length_unknown");
    }

    #[test]
    fn 关键帧少于两个时不算不一致() {
        // 间隔无从谈起。完全没有关键帧的情形由 gop_slices 返回空来表达。
        let mut none_sync = table(60, 10);
        for sample in &mut none_sync {
            sample.is_sync = false;
        }
        assert!(gop_length_mismatch(&none_sync, 60).is_none());
        assert!(gop_length_mismatch(&[], 60).is_none());

        let mut one_sync = table(60, 10);
        for (index, sample) in one_sync.iter_mut().enumerate() {
            sample.is_sync = index == 0;
        }
        assert!(gop_length_mismatch(&one_sync, 60).is_none());
    }
}

// ============================================================================
// 出片任务契约
// ============================================================================
//
// 出片是**分钟级**的（实测：90 帧 640x360 的逐帧渲染加编码就要几分钟），
// 所以它**不能**是同步 HTTP —— 必须「提交 -> 任务号 -> 轮询/推送」。
//
// 这一组形状就是那条链路的契约。放在这里而不是散在服务端代码里，
// 是因为**分离模式与本机模式必须说同一种话**。

/// 出片任务的状态。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportState {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl ExportState {
    /// 是不是**终态** —— 到了这里任务就不该再动。
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }

    /// 允不允许转到 next。
    ///
    /// # 为什么要把这张表写死
    ///
    /// 不写死的话，「任务从完成又变回运行中」这类错误**只在并发下复现**，
    /// 而且一旦发生，前端已经拿到 download_url 又被告知"还在跑" ——
    /// 表现是随机闪烁，几乎不可能靠复现去查。
    ///
    /// 允许 Queued 直接到 Succeeded：任务可能在第一次轮询之前就跑完了。
    /// 那是正常情形，不该被状态机判成非法。
    pub const fn can_transition_to(self, next: Self) -> bool {
        if self.is_terminal() {
            return false;
        }
        matches!(
            (self, next),
            (Self::Queued, Self::Running)
                | (Self::Queued, Self::Succeeded)
                | (Self::Queued, Self::Failed)
                | (Self::Queued, Self::Cancelled)
                | (Self::Running, Self::Succeeded)
                | (Self::Running, Self::Failed)
                | (Self::Running, Self::Cancelled)
        )
    }
}

/// 提交出片后的回执。**只有任务号** —— 别的一律靠查状态拿。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportAcceptedView {
    pub job_id: String,
}

/// 查一个出片任务。
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportStatusView {
    pub job_id: String,
    pub state: ExportState,
    /// 0.0..=1.0。**未知时为 None，不要用 0.0 冒充** ——
    /// 「进度未知」与「进度是零」是两件事，前者界面上该显示不确定态。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_url: Option<String>,
    /// 失败原因。**复用同一套 Issue**，不新造一种错误格式 ——
    /// 前端已经在渲染那一套了，多一种就要多认一次。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Issue>,
}

#[cfg(test)]
mod export_tests {
    use super::*;

    #[test]
    fn 终态不许再转() {
        for state in [
            ExportState::Succeeded,
            ExportState::Failed,
            ExportState::Cancelled,
        ] {
            assert!(state.is_terminal());
            for next in [
                ExportState::Queued,
                ExportState::Running,
                ExportState::Succeeded,
                ExportState::Failed,
                ExportState::Cancelled,
            ] {
                assert!(
                    !state.can_transition_to(next),
                    "{state:?} 是终态，不该能转到 {next:?}"
                );
            }
        }
    }

    #[test]
    fn 未终态只能沿着可行的边走() {
        assert!(ExportState::Queued.can_transition_to(ExportState::Running));
        assert!(
            ExportState::Queued.can_transition_to(ExportState::Succeeded),
            "任务可能在第一次轮询前就跑完"
        );
        assert!(ExportState::Queued.can_transition_to(ExportState::Cancelled));
        assert!(ExportState::Running.can_transition_to(ExportState::Succeeded));
        assert!(ExportState::Running.can_transition_to(ExportState::Failed));
        assert!(ExportState::Running.can_transition_to(ExportState::Cancelled));
        // 回不去：这就是「完成又变回运行中」那条。
        assert!(!ExportState::Running.can_transition_to(ExportState::Queued));
        assert!(!ExportState::Running.can_transition_to(ExportState::Running));
    }

    #[test]
    fn 状态序列化用蛇形且是稳定的字符串() {
        // 状态串是**跨进程**的：本机后端写、前端读。所以它不能随枚举改名字而变。
        assert_eq!(
            serde_json::to_string(&ExportState::Running).unwrap(),
            "\"running\""
        );
        assert_eq!(
            serde_json::to_string(&ExportState::Succeeded).unwrap(),
            "\"succeeded\""
        );
        assert_eq!(
            serde_json::to_string(&ExportState::Cancelled).unwrap(),
            "\"cancelled\""
        );
    }

    #[test]
    fn 可选字段为空时不出现而不是塞_null() {
        let status = ExportStatusView {
            job_id: "j1".to_string(),
            state: ExportState::Running,
            progress: None,
            download_url: None,
            error: None,
        };
        let value = serde_json::to_value(&status).unwrap();
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["job_id", "state"], "为空的可选项不该出现");
    }

    #[test]
    fn 完成时带上下载地址且不带错误() {
        let status = ExportStatusView {
            job_id: "j1".to_string(),
            state: ExportState::Succeeded,
            progress: Some(1.0),
            download_url: Some("/export/j1/download".to_string()),
            error: None,
        };
        let value = serde_json::to_value(&status).unwrap();
        assert!(value.get("download_url").is_some());
        assert!(value.get("error").is_none(), "成功时不该有 error 键");
    }

    #[test]
    fn 失败时带的是同一套_issue_而不是自定义错误串() {
        let status = ExportStatusView {
            job_id: "j1".to_string(),
            state: ExportState::Failed,
            progress: None,
            download_url: None,
            error: Some(Issue::new(
                "encoder_missing",
                "ffmpeg",
                "找不到 ffmpeg".to_string(),
            )),
        };
        let value = serde_json::to_value(&status).unwrap();
        let error = &value["error"];
        let mut keys: Vec<&str> = error
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["code", "message", "path"], "要复用 Issue 的形状");
    }

    #[test]
    fn 命令回执与编辑状态的形状是_camel_case() {
        let history = HistoryView {
            can_undo: true,
            can_redo: false,
            undo_label: Some("剃刀".to_string()),
            redo_label: None,
        };
        let history_value = serde_json::to_value(&history).unwrap();
        assert_eq!(history_value["canUndo"], true);
        assert_eq!(history_value["canRedo"], false);
        assert_eq!(history_value["undoLabel"], "剃刀");
        assert!(history_value.get("redoLabel").is_none());
        assert!(history_value.get("undo_label").is_none());

        let outcome = CommandOutcome {
            ok: true,
            rev: 3,
            summary: "split".to_string(),
            issues: Vec::new(),
            history: history.clone(),
        };
        let mut outcome_keys: Vec<String> = serde_json::to_value(&outcome)
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        outcome_keys.sort_unstable();
        assert_eq!(
            outcome_keys,
            vec!["history", "issues", "ok", "rev", "summary"]
        );
        let state = EditorStateView { rev: 3, history };
        let mut state_keys: Vec<String> = serde_json::to_value(&state)
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        state_keys.sort_unstable();
        assert_eq!(state_keys, vec!["history", "rev"]);
    }
}

// ============================================================================
// S2：效果注册表单源 —— 测试用 registry 里加一条同管线特效即可生效
// ============================================================================

#[cfg(test)]
mod s2_effect_registry_tests {
    use super::*;
    use dhampir_effects::{EffectPipeline, EffectSlot, EffectSpace, EffectSpec, SlotCombine};
    use dhampir_timeline::layer::{
        LAYER_SCHEMA_VERSION, Layer, Recorded, TimelineV2, TrackV2, TransformV2,
    };
    use dhampir_timeline::project::{shell_from_timeline, validate_project_doc_with};
    use dhampir_timeline::schema::{Effect, TimebaseDto, TrackKind};

    const DUMMY: EffectSpec = EffectSpec {
        kind: "dummy_color_adjust",
        title: "测试用色彩调整",
        menu_group: "测试",
        params: &[dhampir_effects::ParamSpec {
            id: "amount",
            label: "强度",
            ty: dhampir_effects::ParamType::Float,
            min: Some(0.0),
            max: Some(1.0),
            default: 0.5,
            step: 0.01,
            group: "测试",
            animatable: true,
            unit: None,
            options: &[],
            default_text: "",
        }],
        space: EffectSpace::Source,
        pipeline: EffectPipeline::ColorAdjust,
        window_default: None,
        slots: &[EffectSlot {
            param: "amount",
            slot: "dummy_amount",
            combine: SlotCombine::Add,
            write_only_on_win: false,
        }],
    };

    fn dummy_registry() -> Vec<EffectSpec> {
        let mut registry = dhampir_effects::REGISTRY.to_vec();
        registry.push(DUMMY);
        registry
    }

    #[test]
    fn 自定义注册表里的一条同管线特效会被校验接受并出现在能力里() {
        // 只改注册表数据：`render/timeline.rs` 一行不改（ColorAdjust 管线早已接上）。
        let registry = dummy_registry();
        let layer = Layer {
            backdrop_effects: Vec::new(),
            id: "l1".to_string(),
            start: 0,
            end: 10,
            transform: TransformV2::default(),
            opacity: 1.0,
            blend: BlendMode::Normal,
            corner_radius: 0.0,
            clip: None,
            mask: None,
            shadow: None,
            enabled: true,
            gain: 1.0,
            recorded: Recorded::default(),
            source: None,
            loop_source: false,
            effects: vec![Effect {
                kind: "dummy_color_adjust".to_string(),
                params: [(
                    "amount".to_string(),
                    dhampir_timeline::schema::ParamValue::from(0.5),
                )]
                .into_iter()
                .collect(),
                ..Default::default()
            }],
            transition_in: None,
            keyframes: Vec::new(),
        };
        let timeline = TimelineV2 {
            schema: LAYER_SCHEMA_VERSION,
            timebase: TimebaseDto { num: 60, den: 1 },
            markers: Vec::new(),
            tracks: vec![TrackV2 {
                id: "v".to_string(),
                kind: TrackKind::Video,
                layers: vec![layer],
                subtitle: None,
                danmaku: None,
                gain: 1.0,
            }],
        };
        let doc = shell_from_timeline(timeline);

        let issues = validate_project_doc_with(&doc, &registry);
        assert!(
            issues.is_ok(),
            "注册表里的 dummy 应当被接受：{:?}",
            issues.errors
        );
        // 反向：默认注册表（没有 dummy）仍然会报 unknown_effect。
        assert!(
            validate_project_doc_with(&doc, dhampir_effects::REGISTRY)
                .errors
                .iter()
                .any(|issue| issue.code == "unknown_effect")
        );

        let caps = Capabilities::from_registry(&registry, 16, false, false);
        assert!(
            caps.effects.iter().any(|kind| kind == "dummy_color_adjust"),
            "Capabilities.effects 应当从注册表派生：{:?}",
            caps.effects
        );
    }
}
