//! 样本工程的守卫：**它必须永远能通过当前 schema 的校验**。
//!
//! 样本是 v2 元素模型的**裸契约**（顶层 `schema: 4`），由 `load_doc` 包成工程壳。
//!
//! 为什么用测试而不是脚本：样本工程是 M4 双端比对的输入，它一旦与 schema 脱节，
//! 比对就变成了「两份都跑不起来的工程」，而那种失败看起来会像渲染问题。
//! 放在 cargo test 里，改 schema 的人会立刻看到它红。
//!
//! 覆盖要求（plan M4 T4.5）：3–5 个片段 + 1 个转场 + 2 个特效 + 关键帧。

const SAMPLE: &str = include_str!("../../../fixtures/sample-project.json");

use dhampir_timeline::layer::{LAYER_SCHEMA_VERSION, TimelineV2, validate_timeline_v2};
use dhampir_timeline::schema::TrackKind;

fn sample() -> TimelineV2 {
    serde_json::from_str(SAMPLE).expect("样本工程必须是合法 JSON 且符合 schema")
}

#[test]
fn 样本工程能解析并通过校验() {
    let timeline = sample();
    assert_eq!(
        timeline.schema, LAYER_SCHEMA_VERSION,
        "样本必须是最新契约版本"
    );
    let issues = validate_timeline_v2(&timeline);
    assert!(issues.is_empty(), "样本工程没能通过校验：{:#?}", issues);
}

#[test]
fn 样本工程能载入成工程壳() {
    // check-dual-end 的 wasm 侧（dhampir_sample_project_render_png）与 native 的
    // render_project 都走 load_doc：v2 裸契约 → 壳，资产表由 source 合成。
    let doc = dhampir_timeline::project::load_doc(SAMPLE).expect("v2 裸契约应当能载入");
    assert_eq!(doc.timeline.schema, LAYER_SCHEMA_VERSION);
    assert_eq!(doc.assets.len(), 5, "四个视频素材 + 一个音频素材");
    assert!(doc.assets.iter().all(|asset| asset.frame_count.is_none()));
}

#[test]
fn 样本工程覆盖了该覆盖的东西() {
    let timeline = sample();

    let video_layers: Vec<_> = timeline
        .tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Video)
        .flat_map(|track| track.layers.iter())
        .collect();
    assert!(
        (3..=5).contains(&video_layers.len()),
        "视频图层数应当在 3..=5，得到 {}",
        video_layers.len()
    );

    let transitions = video_layers
        .iter()
        .filter(|layer| layer.transition_in.is_some())
        .count();
    assert_eq!(transitions, 1, "应当恰好有 1 个转场");

    let effects: usize = video_layers.iter().map(|layer| layer.effects.len()).sum();
    assert_eq!(effects, 2, "应当恰好有 2 个特效");
    for layer in &video_layers {
        for effect in &layer.effects {
            assert_eq!(effect.kind, "gaussian_blur", "样本里的特效应当都在注册表里");
        }
    }

    let keyframed = video_layers
        .iter()
        .filter(|layer| !layer.keyframes.is_empty())
        .count();
    assert!(keyframed >= 1, "应当至少有一个图层带关键帧");

    assert!(
        timeline
            .tracks
            .iter()
            .any(|track| track.kind == TrackKind::Audio),
        "应当有一条音频轨——它不进渲染图，但要参与时间线长度"
    );
}

#[test]
fn 样本工程的特效参数在注册表范围内() {
    // 这条把样本工程与**特效登记表**也对上：光通过结构校验不够，
    // 参数还得在实现真正能做的范围里（radius 上界由 BLUR_MAX_RADIUS 决定）。
    let timeline = sample();
    // 默认校验入口用 `dhampir-effects::REGISTRY`（唯一登记表）——
    // 参数是否在实现范围内也由这一份表判定。
    assert!(validate_timeline_v2(&timeline).is_empty());
}
