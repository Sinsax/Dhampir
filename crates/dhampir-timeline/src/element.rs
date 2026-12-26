//! 元素类型注册表（N3）：属性面板与关键帧菱形的数据真源。
//!
//! 元素类型是**通用编辑器概念**，不含 YekiTrim 业务：贴纸 / 花字由宿主编译成通用元素。
//! `ElementTypeSpec.props` 与 `EffectSpec.params` 共用同一张 `ParamSpec` 表 ——
//! 属性面板只按它生成控件，**没有按 kind 手写的 Vue 表单**。
//!
//! 六种：video | image | audio | adjustment | subtitle | danmaku。
//! `element_kind` 是纯函数，从现有 `Layer` / 轨道形状推出类型（不给文档加业务字段）：
//! - 轨道是 subtitle / danmaku → subtitle / danmaku（轨道级样式，元素级剪辑不可用）；
//! - 有 source → 按 asset.kind 映射（video / audio / image）；
//! - 无 source、有 effects → adjustment；
//! - 都没有 → None（占位层没有属性面板）。

use crate::layer::Layer;
use crate::project::{AssetKind, ProjectDoc};
use crate::schema::{Frame, ParamSpec, ParamType, TrackKind};

/// 元素类型支持的能力（命令 `when` 的判据；菜单/快捷键直接读它，别散落 kind 判断）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElementCapabilities {
    pub trim: bool,
    pub split: bool,
    pub ripple: bool,
    pub roll: bool,
    pub slip: bool,
    pub slide: bool,
    pub keyframe: bool,
    pub effects: bool,
}

/// 一种元素类型的完整声明。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ElementTypeSpec {
    pub kind: &'static str,
    pub label: &'static str,
    pub track_kinds: &'static [TrackKind],
    /// 属性面板的字段（与 EffectSpec.params 同一张 ParamSpec 表）。
    pub props: &'static [ParamSpec],
    pub capabilities: ElementCapabilities,
    pub default_duration: Option<Frame>,
    pub icon: &'static str,
}

/// 可动画的 Float 属性。
const fn anim(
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

/// 不可动画的 Float 属性（不在 `TRANSFORM_TARGETS` 里的量）。
const fn fixed(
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
        animatable: false,
        unit,
        options: &[],
        default_text: "",
    }
}

const OPACITY: ParamSpec = anim("opacity", "不透明度", 0.0, 1.0, 1.0, 0.01, "外观", None);
const X: ParamSpec = anim("x", "X 位移", -4096.0, 4096.0, 0.0, 1.0, "变换", Some("px"));
const Y: ParamSpec = anim("y", "Y 位移", -4096.0, 4096.0, 0.0, 1.0, "变换", Some("px"));
const SCALE: ParamSpec = anim("scale", "缩放", 0.05, 10.0, 1.0, 0.01, "变换", None);
const ROTATION: ParamSpec = anim(
    "rotation",
    "旋转",
    -360.0,
    360.0,
    0.0,
    1.0,
    "变换",
    Some("°"),
);
const CORNER_RADIUS: ParamSpec = fixed(
    "corner_radius",
    "圆角",
    0.0,
    400.0,
    0.0,
    1.0,
    "外观",
    Some("px"),
);
/// 音频增益：**不设上界**（与 `validate_timeline_v2` 的 `gain >= 0` 同口径）。
const GAIN: ParamSpec = ParamSpec {
    id: "gain",
    label: "音量",
    ty: ParamType::Float,
    min: Some(0.0),
    max: None,
    default: 1.0,
    step: 0.01,
    group: "音频",
    animatable: false,
    unit: None,
    options: &[],
    default_text: "",
};

/// 轨道级样式字段（subtitle / danmaku）：不可动画、不走 `TRANSFORM_TARGETS`。
const fn style_float(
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
        ty: ParamType::Float,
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

const fn style_int(
    id: &'static str,
    label: &'static str,
    min: f32,
    max: f32,
    default: f32,
    group: &'static str,
) -> ParamSpec {
    ParamSpec {
        id,
        label,
        ty: ParamType::Int,
        min: Some(min),
        max: Some(max),
        default,
        step: 1.0,
        group,
        animatable: false,
        unit: None,
        options: &[],
        default_text: "",
    }
}

const SUBTITLE_FONT_RATIO: ParamSpec =
    style_float("font_ratio", "字号比例", 0.01, 0.3, 0.0667, 0.001, "字幕");
const SUBTITLE_BOTTOM_MARGIN: ParamSpec =
    style_float("bottom_margin", "底边距", 0.0, 1.0, 0.1111, 0.001, "字幕");
const SUBTITLE_COLOR: ParamSpec =
    dhampir_effects::color_param("color", "文字颜色", "#dcbda0", "字幕");
const SUBTITLE_OUTLINE: ParamSpec = dhampir_effects::bool_param("outline", "描边", true, "字幕");
const SUBTITLE_STROKE_RATIO: ParamSpec = style_float(
    "stroke_ratio",
    "描边宽度",
    0.0,
    0.05,
    0.0056,
    0.0005,
    "字幕",
);
const SUBTITLE_STROKE_COLOR: ParamSpec =
    dhampir_effects::color_param("stroke_color", "描边颜色", "#403c3b", "字幕");
const SUBTITLE_FONT_WEIGHT: ParamSpec =
    style_int("font_weight", "字重", 100.0, 900.0, 400.0, "字体");
const SUBTITLE_FONT_FAMILY: ParamSpec =
    dhampir_effects::text_param("font_family", "字体族", "", "字体");

const DANMAKU_LANES: ParamSpec = style_int("lanes", "泳道数", 1.0, 32.0, 8.0, "弹幕");
const DANMAKU_FONT_RATIO: ParamSpec =
    style_float("font_ratio", "字号比例", 0.01, 0.2, 0.04, 0.001, "弹幕");
const DANMAKU_OPACITY: ParamSpec = style_float("opacity", "不透明度", 0.0, 1.0, 0.9, 0.01, "弹幕");
const DANMAKU_COLOR: ParamSpec =
    dhampir_effects::color_param("color", "文字颜色", "#ffffff", "弹幕");
const DANMAKU_OUTLINE: ParamSpec = dhampir_effects::bool_param("outline", "描边", true, "弹幕");
const DANMAKU_STROKE_RATIO: ParamSpec =
    style_float("stroke_ratio", "描边宽度", 0.0, 0.05, 0.0, 0.0005, "弹幕");
const DANMAKU_FONT_WEIGHT: ParamSpec =
    style_int("font_weight", "字重", 100.0, 900.0, 400.0, "字体");
const DANMAKU_FONT_FAMILY: ParamSpec =
    dhampir_effects::text_param("font_family", "字体族", "", "字体");

const SUBTITLE_PROPS: &[ParamSpec] = &[
    SUBTITLE_FONT_RATIO,
    SUBTITLE_BOTTOM_MARGIN,
    SUBTITLE_COLOR,
    SUBTITLE_OUTLINE,
    SUBTITLE_STROKE_RATIO,
    SUBTITLE_STROKE_COLOR,
    SUBTITLE_FONT_WEIGHT,
    SUBTITLE_FONT_FAMILY,
];
const DANMAKU_PROPS: &[ParamSpec] = &[
    DANMAKU_LANES,
    DANMAKU_FONT_RATIO,
    DANMAKU_OPACITY,
    DANMAKU_COLOR,
    DANMAKU_OUTLINE,
    DANMAKU_STROKE_RATIO,
    DANMAKU_FONT_WEIGHT,
    DANMAKU_FONT_FAMILY,
];

const VIDEO_PROPS: &[ParamSpec] = &[OPACITY, X, Y, SCALE, ROTATION, CORNER_RADIUS];
const IMAGE_PROPS: &[ParamSpec] = &[OPACITY, X, Y, SCALE, ROTATION, CORNER_RADIUS];
const AUDIO_PROPS: &[ParamSpec] = &[GAIN];
const ADJUSTMENT_PROPS: &[ParamSpec] = &[OPACITY, X, Y, SCALE, ROTATION];

const CAP_FULL: ElementCapabilities = ElementCapabilities {
    trim: true,
    split: true,
    ripple: true,
    roll: true,
    slip: true,
    slide: true,
    keyframe: true,
    effects: true,
};
/// 轨道级样式元素（字幕 / 弹幕）：层跟着整条轨，不参与元素级剪辑。
const CAP_TRACK_STYLE: ElementCapabilities = ElementCapabilities {
    trim: false,
    split: false,
    ripple: false,
    roll: false,
    slip: false,
    slide: false,
    keyframe: false,
    effects: false,
};
const CAP_AUDIO: ElementCapabilities = ElementCapabilities {
    trim: true,
    split: true,
    ripple: true,
    roll: true,
    slip: true,
    slide: true,
    keyframe: false,
    effects: false,
};

/// 首批元素类型注册表。
pub const ELEMENT_TYPES: &[ElementTypeSpec] = &[
    ElementTypeSpec {
        kind: "video",
        label: "视频片段",
        track_kinds: &[TrackKind::Video],
        props: VIDEO_PROPS,
        capabilities: CAP_FULL,
        default_duration: None,
        icon: "video",
    },
    ElementTypeSpec {
        kind: "image",
        label: "图片",
        track_kinds: &[TrackKind::Video],
        props: IMAGE_PROPS,
        capabilities: CAP_FULL,
        default_duration: None,
        icon: "image",
    },
    ElementTypeSpec {
        kind: "audio",
        label: "音频",
        track_kinds: &[TrackKind::Audio],
        props: AUDIO_PROPS,
        capabilities: CAP_AUDIO,
        default_duration: None,
        icon: "audio",
    },
    ElementTypeSpec {
        kind: "adjustment",
        label: "调整图层",
        track_kinds: &[TrackKind::Video],
        props: ADJUSTMENT_PROPS,
        capabilities: CAP_FULL,
        default_duration: None,
        icon: "sliders",
    },
    ElementTypeSpec {
        kind: "subtitle",
        label: "字幕轨",
        track_kinds: &[TrackKind::Subtitle],
        props: SUBTITLE_PROPS,
        capabilities: CAP_TRACK_STYLE,
        default_duration: None,
        icon: "caption",
    },
    ElementTypeSpec {
        kind: "danmaku",
        label: "弹幕轨",
        track_kinds: &[TrackKind::Danmaku],
        props: DANMAKU_PROPS,
        capabilities: CAP_TRACK_STYLE,
        default_duration: None,
        icon: "danmaku",
    },
];

/// 按 kind 查元素类型声明。
pub fn element_type(kind: &str) -> Option<&'static ElementTypeSpec> {
    ELEMENT_TYPES.iter().find(|spec| spec.kind == kind)
}

/// 从现有 `Layer` 形状推出元素类型 kind（纯函数，不给文档加业务字段）。
///
/// 有 source → 按 asset.kind；无 source 有 effects → adjustment；其余 → None。
pub fn element_kind(layer: &Layer, doc: &ProjectDoc) -> Option<&'static str> {
    // 字幕 / 弹幕是**轨道级样式**：两者素材都是 subtitle，只能靠所在轨的种类区分。
    if let Some(track) = doc.timeline.tracks.iter().find(|track| {
        track
            .layers
            .iter()
            .any(|candidate| candidate.id == layer.id)
    }) {
        match track.kind {
            TrackKind::Subtitle => return Some("subtitle"),
            TrackKind::Danmaku => return Some("danmaku"),
            TrackKind::Video | TrackKind::Audio => {}
        }
    }
    if let Some(source) = &layer.source {
        let asset = doc
            .assets
            .iter()
            .find(|asset| asset.id == source.asset_id)?;
        return match asset.kind {
            AssetKind::Video => Some("video"),
            AssetKind::Audio => Some("audio"),
            AssetKind::Image | AssetKind::ImageSequence => Some("image"),
            // 字幕层不在首批注册表里 —— 没有声明就不出属性面板（不是回退成 video）。
            AssetKind::Subtitle => None,
        };
    }
    if !layer.effects.is_empty() {
        return Some("adjustment");
    }
    None
}

/// 元素类型声明（`element_kind` + 注册表查找）。
pub fn element_type_of(layer: &Layer, doc: &ProjectDoc) -> Option<&'static ElementTypeSpec> {
    element_kind(layer, doc).and_then(element_type)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layer::{Layer, TimelineV2, TrackV2};
    use crate::project::Asset;
    use crate::schema::{TimebaseDto, TrackKind};
    use std::collections::BTreeMap;

    fn asset(id: &str, kind: AssetKind) -> Asset {
        Asset {
            id: id.to_string(),
            kind,
            name: id.to_string(),
            uri: format!("{id}.bin"),
            frame_count: None,
            timebase: None,
            frame_delays_ms: None,
            width: None,
            height: None,
            content_hash: None,
            tags: BTreeMap::new(),
            note: String::new(),
        }
    }

    fn layer(id: &str, source: Option<&str>) -> Layer {
        Layer {
            backdrop_effects: Vec::new(),
            id: id.to_string(),
            start: 0,
            end: 10,
            transform: Default::default(),
            opacity: 1.0,
            blend: Default::default(),
            corner_radius: 0.0,
            clip: None,
            mask: None,
            shadow: None,
            enabled: true,
            gain: 1.0,
            recorded: Default::default(),
            source: source.map(|asset_id| crate::layer::SourceRef {
                asset_id: asset_id.to_string(),
                source_in: 0,
                source_rate: 1.0,
            }),
            loop_source: false,
            effects: Vec::new(),
            transition_in: None,
            keyframes: Vec::new(),
        }
    }

    fn doc_with(assets: Vec<Asset>, layers: Vec<Layer>) -> ProjectDoc {
        let timeline = TimelineV2 {
            schema: crate::layer::LAYER_SCHEMA_VERSION,
            timebase: TimebaseDto { num: 30, den: 1 },
            markers: Vec::new(),
            tracks: vec![TrackV2 {
                id: "v".to_string(),
                kind: TrackKind::Video,
                layers,
                subtitle: None,
                danmaku: None,
                gain: 1.0,
            }],
        };
        let mut doc = crate::project::shell_from_timeline(timeline);
        doc.assets = assets;
        doc
    }

    #[test]
    fn 元素类型按形状推出_无业务字段() {
        let mut doc = doc_with(
            vec![
                asset("v", AssetKind::Video),
                asset("a", AssetKind::Audio),
                asset("i", AssetKind::Image),
                asset("s", AssetKind::Subtitle),
            ],
            vec![
                layer("v-layer", Some("v")),
                layer("a-layer", Some("a")),
                layer("i-layer", Some("i")),
                layer("s-layer", Some("s")),
                layer("adj", None),
                layer("empty", None),
            ],
        );
        doc.timeline.tracks[0].layers[4].effects = vec![crate::schema::Effect::default()];
        assert_eq!(
            element_kind(&doc.timeline.tracks[0].layers[0], &doc),
            Some("video")
        );
        assert_eq!(
            element_kind(&doc.timeline.tracks[0].layers[1], &doc),
            Some("audio")
        );
        assert_eq!(
            element_kind(&doc.timeline.tracks[0].layers[2], &doc),
            Some("image")
        );
        assert_eq!(element_kind(&doc.timeline.tracks[0].layers[3], &doc), None);
        assert_eq!(
            element_kind(&doc.timeline.tracks[0].layers[4], &doc),
            Some("adjustment")
        );
        assert_eq!(element_kind(&doc.timeline.tracks[0].layers[5], &doc), None);
    }

    #[test]
    fn 字幕与弹幕层按轨道种类推出各自类型() {
        let mut doc = doc_with(
            vec![asset("s", AssetKind::Subtitle)],
            vec![layer("sub-layer", Some("s"))],
        );
        doc.timeline.tracks = vec![
            TrackV2 {
                id: "v".to_string(),
                kind: TrackKind::Video,
                layers: Vec::new(),
                subtitle: None,
                danmaku: None,
                gain: 1.0,
            },
            TrackV2 {
                id: "sub".to_string(),
                kind: TrackKind::Subtitle,
                layers: vec![layer("sub-layer", Some("s"))],
                subtitle: Some(Default::default()),
                danmaku: None,
                gain: 1.0,
            },
            TrackV2 {
                id: "dm".to_string(),
                kind: TrackKind::Danmaku,
                layers: vec![layer("dm-layer", Some("s"))],
                subtitle: None,
                danmaku: Some(Default::default()),
                gain: 1.0,
            },
        ];
        assert_eq!(
            element_kind(&doc.timeline.tracks[1].layers[0], &doc),
            Some("subtitle")
        );
        assert_eq!(
            element_kind(&doc.timeline.tracks[2].layers[0], &doc),
            Some("danmaku")
        );
        assert!(
            !element_type("subtitle")
                .expect("subtitle 已登记")
                .capabilities
                .trim
        );
        assert!(
            !element_type("danmaku")
                .expect("danmaku 已登记")
                .capabilities
                .split
        );
    }

    #[test]
    fn 元素类型属性表与可动画集合自洽() {
        for spec in ELEMENT_TYPES {
            assert!(!spec.label.is_empty(), "{} 没有 label", spec.kind);
            assert!(!spec.props.is_empty(), "{} 没有属性", spec.kind);
            let mut ids = std::collections::BTreeSet::new();
            for prop in spec.props {
                assert!(ids.insert(prop.id), "{}.{} 重复", spec.kind, prop.id);
                assert!(prop.step > 0.0, "{}.{} 的 step <= 0", spec.kind, prop.id);
                if prop.is_numeric() {
                    assert!(
                        prop.min.map_or(true, |min| min <= prop.default)
                            && prop.max.map_or(true, |max| prop.default <= max),
                        "{}.{} 的 default 不在范围内",
                        spec.kind,
                        prop.id
                    );
                } else {
                    assert!(
                        !prop.animatable,
                        "{}.{} 非数值却标了 animatable",
                        spec.kind, prop.id
                    );
                }
                if prop.animatable {
                    assert!(
                        crate::schema::TRANSFORM_TARGETS.contains(&prop.id),
                        "{}.{} 标了 animatable，却不是 TRANSFORM_TARGETS 的一员（关键帧 target 接不上）",
                        spec.kind,
                        prop.id
                    );
                }
            }
        }
        // audio 的 gain 必须无上界（与校验层同口径），否则 UI 会给它编一个假上限。
        let gain = element_type("audio").expect("audio 已登记").props[0];
        assert_eq!(gain.id, "gain");
        assert_eq!(gain.max, None);
    }
}
