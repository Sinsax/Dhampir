//! 把 host API 的返回体形状导成 JSON Schema —— `schema/host-api-v10.d.ts` 的上游。
//!
//! 跑：
//!   cargo run -q -p dhampir-host-protocol --features json-schema --example emit_host_api_schema
//!
//! 为什么不手写 .d.ts：**手写的类型一定会漂**（与 timeline-contract 同一条纪律）。
//! 从 Rust 类型推导，就只有一份来源；`scripts/host-api-contract.mjs` 每次守卫都重导一遍。

use std::collections::BTreeMap;

use dhampir_host_protocol::{
    AnimInfoView, AnimLoadResult, AnimQueryResult, AssetInfoView, BeginFrameResult, CacheStatsView,
    Capabilities, CommandOutcome, DanmakuFrameItemView, DanmakuItemView, EditResultView,
    EditorStateView, EffectView, ExportAcceptedView, ExportState, ExportStatusView,
    FrameCacheStatsView, FrameResult, GopSliceView, HistoryView, LayerView, OpenResult,
    OverlayView, ProbeResult, RectView, SampleView, SetSubtitlesResult, SourceView, SourcesResult,
    TextCellView, TextFrameErrorView, TextFrameItemView, TextFrameResult, TextFrameStyleView,
    TextItemView, TextPartView, TextPlacementView, TextStyleView, TransformView, UploadStatsView,
};
use schemars::JsonSchema;
use serde_json::{Map, Value};

fn main() {
    let mut defs: BTreeMap<String, Value> = BTreeMap::new();
    collect::<SampleView>(&mut defs);
    collect::<CacheStatsView>(&mut defs);
    collect::<ProbeResult>(&mut defs);
    collect::<Capabilities>(&mut defs);
    collect::<OpenResult>(&mut defs);
    collect::<TransformView>(&mut defs);
    collect::<EffectView>(&mut defs);
    collect::<LayerView>(&mut defs);
    collect::<RectView>(&mut defs);
    collect::<TextStyleView>(&mut defs);
    collect::<TextItemView>(&mut defs);
    collect::<DanmakuItemView>(&mut defs);
    collect::<OverlayView>(&mut defs);
    collect::<FrameResult>(&mut defs);
    collect::<SourceView>(&mut defs);
    collect::<SourcesResult>(&mut defs);
    collect::<AnimInfoView>(&mut defs);
    collect::<AnimLoadResult>(&mut defs);
    collect::<AnimQueryResult>(&mut defs);
    collect::<HistoryView>(&mut defs);
    collect::<CommandOutcome>(&mut defs);
    collect::<EditorStateView>(&mut defs);
    collect::<AssetInfoView>(&mut defs);
    collect::<GopSliceView>(&mut defs);
    collect::<ExportState>(&mut defs);
    collect::<ExportAcceptedView>(&mut defs);
    collect::<ExportStatusView>(&mut defs);
    collect::<EditResultView>(&mut defs);
    collect::<BeginFrameResult>(&mut defs);
    collect::<FrameCacheStatsView>(&mut defs);
    collect::<UploadStatsView>(&mut defs);
    collect::<TextFrameStyleView>(&mut defs);
    collect::<TextPartView>(&mut defs);
    collect::<TextCellView>(&mut defs);
    collect::<TextFrameItemView>(&mut defs);
    collect::<DanmakuFrameItemView>(&mut defs);
    collect::<TextPlacementView>(&mut defs);
    collect::<TextFrameResult>(&mut defs);
    collect::<TextFrameErrorView>(&mut defs);
    collect::<SetSubtitlesResult>(&mut defs);

    let mut root = Map::new();
    root.insert(
        "$defs".to_string(),
        Value::Object(defs.into_iter().collect()),
    );
    println!(
        "{}",
        serde_json::to_string_pretty(&Value::Object(root)).expect("schema 序列化失败")
    );
}

/// `schema_for!` 的根对象就是 T 自己，不在 `$defs` 里。
/// 把根对象也搬进 `$defs`（键 = title），合成一份「所有 host API 类型」的 schema。
fn collect<T: JsonSchema>(defs: &mut BTreeMap<String, Value>) {
    let mut root = match serde_json::to_value(schemars::schema_for!(T)) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("schema 序列化失败：{error}");
            std::process::exit(1);
        }
    };
    let object = root.as_object_mut().expect("schema 根应当是对象");
    object.remove("$schema");
    let name = object
        .get("title")
        .and_then(Value::as_str)
        .expect("schema 根缺 title")
        .to_string();
    // `$defs` 里的同名定义没有 title；根对象带 title，比较前先去掉（TS 不读它）。
    object.remove("title");
    let nested = object
        .remove("$defs")
        .unwrap_or_else(|| Value::Object(Map::new()));
    if let Value::Object(nested) = nested {
        for (key, value) in nested {
            merge(defs, key, value);
        }
    }
    merge(defs, name, root);
}

fn merge(defs: &mut BTreeMap<String, Value>, name: String, value: Value) {
    if let Some(existing) = defs.get(&name) {
        if existing != &value {
            eprintln!("同名定义 {name} 的内容不一致——两个 Rust 类型共用一个名字？");
            std::process::exit(1);
        }
        return;
    }
    defs.insert(name, value);
}
