//! PR 式编辑操作：**纯函数**，CLI 与预览都调它。
//!
//! # 为什么单独一个模块，而不是写进 CLI
//!
//! 剪辑操作（剃刀、修剪、波纹删除、序列设置）是**业务规则**。
//! 一旦 CLI 和预览各写一遍，两边就会各自演化 —— 而"同一份工程在两条路上结果不同"
//! 是这个项目最贵的那条不变量。所以规则只有这一份：CLI 调它，wasm 也调它，
//! 前端只负责把点击翻成一次调用（check-web-invariants.mjs 的"app.js 不许有业务规则"）。
//!
//! # 一条纪律：**有错就不改**
//!
//! 每个操作都先在副本上改、再走一遍完整校验；只要有一条 error，就把**原样的 doc**
//! 还回去，连同问题清单。半改状态比失败更难查 —— 它会让人以为操作成功了。
//!
//! # 与 PR 对齐的几处语义（这几条最容易做错）
//!
//! * **剃刀**：切点两侧的源帧必须**连续**。右侧的 source_in 要按时间基换算推进，
//!   直接抄左边的 source_in 会让右半段跳回开头。
//! * **修剪**：PR 里拖出点不动入点、拖入点不动画面 —— 也就是 Out 只改 end、
//!   In 改 start 的同时把 source_in 推进相应的素材帧数。
//! * **波纹删除**：删掉之后，**同一条轨道上后面的元素整体左移**被删掉的时长，
//!   而不是留一个洞。
//! * **序列设置改帧率**：所有**序列帧号**（start / end / 转场时长 / 标记 / 关键帧）
//!   都要按**时间**重算。只改 timebase 会让整条时间线变速 —— 那是这类操作里
//!   最容易被漏掉、而且漏了以后"画面看起来完全正常"的一处。
//!   source_in **不动**：它是素材自己的帧号，与序列帧率无关。

use crate::layer::{Layer, TrackV2, source_frame_at_rate};
use crate::project::ProjectDoc;
use crate::project::validate_project_doc;
use crate::schema::{Easing, Frame, Issue, Keyframe, TimebaseDto};

/// 一次编辑的结果。
#[derive(Debug, Clone, PartialEq)]
pub struct EditOutcome {
    /// 通过校验的新工程；**有 error 时是原样的那一份**。
    pub doc: ProjectDoc,
    /// 全部问题（错误 + 警告）。
    pub issues: Vec<Issue>,
    /// 这次操作实际做了什么，给人看的（CLI 打印、界面提示）。
    pub summary: String,
}

/// 校验层里属于**警告**（不阻断）的代码。
///
/// is_ok() 靠这张表判断"这次操作到底成没成"。**新加一种警告就要来这里加一笔** ——
/// 忘了加的表现是"一次成功的编辑被报成失败"，而 edit.rs 里有一条测试专门盯它。
const WARNING_CODES: [&str; 2] = ["unused_asset", "timebase_changed_by_migration"];

impl EditOutcome {
    /// 这次操作成没成（**警告不算失败**）。
    pub fn is_ok(&self) -> bool {
        !self
            .issues
            .iter()
            .any(|issue| !WARNING_CODES.contains(&issue.code.as_str()))
    }
}

/// 修剪哪一边。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrimEdge {
    /// 入点：画面**不动**（保持当前画面），起点与 source_in 一起推进。
    In,
    /// 出点：起点**不动**，只改结束。
    Out,
}

/// 从素材库往轨道上放一个引用。
#[derive(Debug, Clone, PartialEq)]
pub struct InsertRequest {
    pub track_id: String,
    pub asset_id: String,
    /// 放在序列的哪一帧。
    pub at: Frame,
    /// 素材内起点（**素材自己的帧号**）。
    pub source_in: Frame,
    /// 占多长（序列帧数）。
    pub length: Frame,
    /// 不给就按 asset id 生成一个唯一的。
    pub id: Option<String>,
}

/// 把候选工程交出去：过了就返回它，没过就把原样的还回去。
fn commit(original: &ProjectDoc, candidate: ProjectDoc) -> EditOutcome {
    let issues = validate_project_doc(&candidate);
    let mut all = issues.errors.clone();
    all.extend(issues.warnings.clone());
    if issues.is_ok() {
        EditOutcome {
            doc: candidate,
            issues: all,
            summary: String::new(),
        }
    } else {
        // **一个字段都不改**：让调用方看到的就是"什么都没发生 + 为什么"。
        EditOutcome {
            doc: original.clone(),
            issues: all,
            summary: String::new(),
        }
    }
}

/// 找一个元素在哪儿。返回 (轨下标, 层下标)。
fn locate(doc: &ProjectDoc, layer_id: &str) -> Option<(usize, usize)> {
    for (track_index, track) in doc.timeline.tracks.iter().enumerate() {
        for (layer_index, layer) in track.layers.iter().enumerate() {
            if layer.id == layer_id {
                return Some((track_index, layer_index));
            }
        }
    }
    None
}

/// 全局唯一的元素 id（v2 要求全局唯一）。
fn unique_id(doc: &ProjectDoc, base: &str) -> String {
    let taken = |candidate: &str| {
        doc.timeline
            .tracks
            .iter()
            .any(|track| track.layers.iter().any(|layer| layer.id == candidate))
    };
    if !taken(base) {
        return base.to_string();
    }
    let mut index = 2;
    loop {
        let candidate = format!("{base}-{index}");
        if !taken(&candidate) {
            return candidate;
        }
        index += 1;
    }
}

/// 素材自己的时间基。没登记就退回序列的（等于恒等换算）。
fn asset_timebase(doc: &ProjectDoc, asset_id: &str) -> TimebaseDto {
    doc.assets
        .iter()
        .find(|asset| asset.id == asset_id)
        .and_then(|asset| asset.timebase)
        .unwrap_or(doc.timeline.timebase)
}

fn no_such_layer(doc: &ProjectDoc, layer_id: &str) -> EditOutcome {
    EditOutcome {
        doc: doc.clone(),
        issues: vec![Issue::new(
            "no_such_layer",
            "timeline",
            format!("没有这个元素：{layer_id}"),
        )],
        summary: String::new(),
    }
}

/// 从素材库往轨道上放一个引用（PR：从素材箱拖到时间线）。
///
/// 轨道内**不许重叠** —— 是覆盖还是插入是两件事，而契约现在只表达得了前者。
/// 重叠会被契约层报 layer_overlap，操作整体不生效。
pub fn insert_reference(doc: &ProjectDoc, request: &InsertRequest) -> EditOutcome {
    if request.length <= 0 {
        return EditOutcome {
            doc: doc.clone(),
            issues: vec![Issue::new(
                "length_not_positive",
                "length",
                "放进轨道的长度必须是正的".to_string(),
            )],
            summary: String::new(),
        };
    }
    let Some(track_index) = doc
        .timeline
        .tracks
        .iter()
        .position(|track| track.id == request.track_id)
    else {
        return EditOutcome {
            doc: doc.clone(),
            issues: vec![Issue::new(
                "no_such_track",
                "timeline.tracks",
                format!("没有这条轨道：{}", request.track_id),
            )],
            summary: String::new(),
        };
    };
    let mut candidate = doc.clone();
    let id = match request.id.clone() {
        Some(explicit) => explicit,
        None => unique_id(doc, &request.asset_id),
    };
    candidate.timeline.tracks[track_index].layers.push(Layer {
        backdrop_effects: Vec::new(),
        id: id.clone(),
        start: request.at,
        end: request.at.saturating_add(request.length),
        transform: crate::layer::TransformV2::default(),
        opacity: 1.0,
        blend: crate::layer::BlendMode::Normal,
        corner_radius: 0.0,
        clip: None,
        mask: None,
        shadow: None,
        enabled: true,
        gain: 1.0,
        recorded: crate::layer::Recorded::default(),
        source: Some(crate::layer::SourceRef {
            asset_id: request.asset_id.clone(),
            source_in: request.source_in,
            // 新建的层**默认原速**。速率是表达意图的东西，
            // 给个非 1.0 的默认值会让每次"新建片段"都静默变成变速。
            source_rate: 1.0,
        }),
        // 新建的层默认**不循环**：静默循环会把"素材长度配错了"藏起来。
        // 要循环得显式说。
        loop_source: false,
        effects: Vec::new(),
        transition_in: None,
        keyframes: Vec::new(),
    });
    // 同一轨内按起点排序：契约不要求有序，但**存下来的顺序稳定**才谈得上逐字节可比。
    candidate.timeline.tracks[track_index]
        .layers
        .sort_by_key(|layer| layer.start);
    let mut outcome = commit(doc, candidate);
    if outcome.is_ok() {
        outcome.summary = format!(
            "在轨道 {} 的第 {} 帧放入 {}（{} 帧）",
            request.track_id, request.at, request.asset_id, request.length
        );
    }
    outcome
}

/// 层内关键帧重映射：`shift` 是「新局部帧 = 旧局部帧 + shift」的平移量；
/// 只保留落在 `[0, duration)` 里的键，返回被丢弃的键数。
///
/// 局部帧是相对图层起点的：trim 入点 / roll / slide 会把图层起点（与内容基准）挪走，
/// 不重映射的话关键帧就会贴在错误的画面上，或落到层外被校验拒绝。
fn remap_layer_keyframes(layer: &mut Layer, duration: Frame, shift: Frame) -> usize {
    let before = layer.keyframes.len();
    layer.keyframes.retain_mut(|key| {
        key.frame = key.frame.saturating_add(shift);
        key.frame >= 0 && key.frame < duration
    });
    before - layer.keyframes.len()
}

/// 修剪一个元素的边缘。
pub fn trim(doc: &ProjectDoc, layer_id: &str, edge: TrimEdge, to_frame: Frame) -> EditOutcome {
    let Some((track_index, layer_index)) = locate(doc, layer_id) else {
        return no_such_layer(doc, layer_id);
    };
    let mut candidate = doc.clone();
    let timebase = candidate.timeline.timebase;
    // **先把要用的东西读出来，再拿可变借用。** 借用与改动的边界摆整齐，
    // 混在一起写出来的就是"既要 &mut 又要 &"那种绕不过去的报错。
    let (start, source_in, asset_id, source_rate) = {
        let layer = &candidate.timeline.tracks[track_index].layers[layer_index];
        (
            layer.start,
            layer.source.as_ref().map(|source| source.source_in),
            layer.source.as_ref().map(|source| source.asset_id.clone()),
            // 带上 rate：**变速片段上，"被剪掉的那几帧"对应的素材帧数是 `帧数 × rate`**。
            // 漏了它，修剪入点之后内容会往前跳（时长仍然对，所以看不出来）。
            layer
                .source
                .as_ref()
                .map_or(1.0, |source| source.source_rate),
        )
    };
    let asset = match asset_id.as_deref() {
        Some(id) => asset_timebase(&candidate, id),
        None => timebase,
    };
    // 入点：**画面不动** —— 把 source_in 推进"被剪掉的那几帧"对应的素材帧数。
    let advanced = match (edge, source_in) {
        (TrimEdge::In, Some(source_in)) => source_frame_at_rate(
            source_in,
            to_frame.saturating_sub(start),
            source_rate,
            &timebase,
            &asset,
        )
        .ok(),
        _ => None,
    };
    let layer = &mut candidate.timeline.tracks[track_index].layers[layer_index];
    // 关键帧是层内帧：入点修剪把起点推进 delta，内容基准随之左移 delta；
    // 出点修剪只缩时长，落在新时长外的键丢弃。
    let dropped = match edge {
        TrimEdge::Out => {
            layer.end = to_frame;
            let duration = layer.end - layer.start;
            remap_layer_keyframes(layer, duration, 0)
        }
        TrimEdge::In => {
            if let Some(value) = advanced {
                if let Some(target) = layer.source.as_mut() {
                    target.source_in = value;
                }
            }
            let delta = to_frame.saturating_sub(layer.start);
            layer.start = to_frame;
            let duration = layer.end.saturating_sub(layer.start);
            remap_layer_keyframes(layer, duration, delta.saturating_neg())
        }
    };
    let mut outcome = commit(doc, candidate);
    if outcome.is_ok() {
        outcome.summary = format!("修剪元素 {layer_id} 到 {to_frame}");
        if dropped > 0 {
            outcome
                .summary
                .push_str(&format!("（丢弃 {dropped} 个越界关键帧）"));
        }
    }
    outcome
}

/// 剃刀插进切缝的那个键要继承的缓动。
///
/// 本仓的求值语义是**用相邻对里后一个键的缓动**插值（`curve::opacity_from`），
/// 所以插进去的键继承的必须是**排序后第一个落在切点右侧的键**的缓动 ——
/// 它顶替的正是它原本所在那一段的右端角色。切点之后没有键时，顶替的是末尾那一段，
/// 缓动取最后一个键的。这一条不照抄的话左半段会漂（`plan/t4-design.md` 3.3 那行「49 落键」）。
fn seam_easing(keys: &[Keyframe], cut: Frame) -> Easing {
    keys.iter()
        .filter(|key| key.frame >= cut)
        .min_by_key(|key| key.frame)
        .or_else(|| keys.iter().max_by_key(|key| key.frame))
        .map(|key| key.easing.clone())
        .unwrap_or_default()
}

/// 剃刀：在某一帧把一个元素切成两个。
///
/// **切点两侧的源帧必须连续** —— 右侧的 source_in 是"切点那一刻的素材帧号"，
/// 直接抄左边的会让右半段跳回开头（画面上一眼看得出来，但只有真去看才发现）。
///
/// **关键帧**：两半各自补一个切缝上的键，好让拼接处的画面接得上。
/// 承诺的边界见下面的注释与 `plan/t4-design.md` 3.3 —— 切缝两帧与两端点恒精确，
/// 但不承诺逐帧精确。
pub fn split(doc: &ProjectDoc, layer_id: &str, at_frame: Frame) -> EditOutcome {
    let Some((track_index, layer_index)) = locate(doc, layer_id) else {
        return no_such_layer(doc, layer_id);
    };
    let original = doc.timeline.tracks[track_index].layers[layer_index].clone();
    if at_frame <= original.start || at_frame >= original.end {
        return EditOutcome {
            doc: doc.clone(),
            issues: vec![Issue::new(
                "split_outside_layer",
                "at",
                format!(
                    "切点 {at_frame} 必须落在元素区间 ({}, {}) 里面",
                    original.start, original.end
                ),
            )],
            summary: String::new(),
        };
    }
    let mut candidate = doc.clone();
    let timebase = candidate.timeline.timebase;
    let asset = original
        .source
        .as_ref()
        .map(|source| asset_timebase(&candidate, &source.asset_id))
        .unwrap_or_else(|| timebase);
    let local = at_frame - original.start;

    let right_id = unique_id(doc, &format!("{layer_id}-b"));
    let mut left = original.clone();
    left.end = at_frame;
    let mut right = original.clone();
    right.id = right_id.clone();
    right.start = at_frame;
    // **源帧连续**：右侧从"切点那一刻的素材帧"开始。
    right.source = match original.source.as_ref() {
        Some(source) => {
            // **必须带上 rate**：变速片段上，切点对应的素材帧是 `local × rate` 而不是 `local`。
            // 用 `source_frame_at`（原速那条）会把右半段的入点算少 ——
            // 症状是"切开之后右半段的内容往前跳了一截"，而两半各自的时长都对。
            let advanced = source_frame_at_rate(
                source.source_in,
                local,
                source.source_rate,
                &timebase,
                &asset,
            )
            .unwrap_or_else(|_| source.source_in.saturating_add(local));
            Some(crate::layer::SourceRef {
                asset_id: source.asset_id.clone(),
                source_in: advanced,
                source_rate: source.source_rate,
            })
        }
        None => None,
    };
    // 转场属于"入场那一刀"，所以留在左半段；右半段的入点是一个硬切。
    right.transition_in = None;
    // 标记是相对元素起点的偏移 —— 右半段只保留落在它里面的，并重新定位。
    right.recorded.markers = original
        .recorded
        .markers
        .iter()
        .filter(|marker| marker.frame >= local)
        .map(|marker| {
            let mut moved = marker.clone();
            moved.frame -= local;
            moved
        })
        .collect();
    left.recorded.markers = original
        .recorded
        .markers
        .iter()
        .filter(|marker| marker.frame < local)
        .cloned()
        .collect();
    // 关键帧：切缝两侧各补一个"当时的值"，好让拼接处的画面接得上。
    //
    // **承诺的边界**（见 `plan/t4-design.md` 3.3，数字是量出来的，写在用例里）：
    // 左半段的 `local-1` 与右半段的 `local` 这两帧、以及元素两端，值**恒精确**；
    // `linear` / `ease_in` 这类**幂律**缓动逐帧精确；`ease_out` / `ease_in_out`
    // 不是幂律，半段内部有**有界**偏差。所以**不做**"逐帧精确"的承诺，
    // 也**不做**"多插几个键把缓动拟合回来"——那会引入另一种误差，两头都比现在差。
    //
    // 没有关键帧时这段空转（`left` / `right` 已经从原来那份额外克隆过来，
    // 关键帧本来就是空的），老路径的行为逐字节不变。
    let keys = &original.keyframes;
    if !keys.is_empty() {
        // **每个 target 各补一个接缝键**，不是整份 keyframes 补一个。
        // 补错了会把别的曲线拉到现在这一帧上（例如给 scale 补一个取 opacity 值的键）。
        let mut targets: Vec<&str> = keys.iter().map(|key| key.target.as_str()).collect();
        targets.sort_unstable();
        targets.dedup();

        let mut left_keys: Vec<Keyframe> = keys
            .iter()
            .filter(|key| key.frame < local)
            .cloned()
            .collect();
        let mut right_keys: Vec<Keyframe> = keys
            .iter()
            .filter(|key| key.frame >= local)
            .map(|key| {
                // 整体左移 `local`：这样它们相对新起点仍是原来的相对位置。
                let mut moved = key.clone();
                moved.frame -= local;
                moved
            })
            .collect();

        for target in targets {
            if !left_keys
                .iter()
                .any(|key| key.frame == local - 1 && key.target == target)
            {
                left_keys.push(Keyframe {
                    frame: local - 1,
                    target: target.to_string(),
                    value: crate::curve::channel_from(original.opacity, keys, target, local - 1),
                    easing: seam_easing(keys, local),
                });
            }
            if !right_keys
                .iter()
                .any(|key| key.frame == 0 && key.target == target)
            {
                right_keys.push(Keyframe {
                    frame: 0,
                    target: target.to_string(),
                    value: crate::curve::channel_from(original.opacity, keys, target, local),
                    easing: seam_easing(keys, local),
                });
            }
        }

        left_keys.sort_by_key(|key| key.frame);
        left.keyframes = left_keys;

        right_keys.sort_by_key(|key| key.frame);
        right.keyframes = right_keys;
    }

    let layers = &mut candidate.timeline.tracks[track_index].layers;
    layers[layer_index] = left;
    layers.push(right);
    layers.sort_by_key(|layer| layer.start);

    let mut outcome = commit(doc, candidate);
    if outcome.is_ok() {
        outcome.summary = format!("在 {at_frame} 处把 {layer_id} 切成两段（新元素 {right_id}）");
    }
    outcome
}

/// 移动一个元素（换起点、可选换轨）。移动**不**推动别人 —— 那是波纹的活。
pub fn move_layer(
    doc: &ProjectDoc,
    layer_id: &str,
    to_start: Frame,
    to_track: Option<&str>,
) -> EditOutcome {
    let Some((track_index, layer_index)) = locate(doc, layer_id) else {
        return no_such_layer(doc, layer_id);
    };
    let mut candidate = doc.clone();
    let layer = candidate.timeline.tracks[track_index]
        .layers
        .remove(layer_index);
    let length = layer.end.saturating_sub(layer.start);
    let target_track = match to_track {
        Some(id) => match candidate
            .timeline
            .tracks
            .iter()
            .position(|track| track.id == id)
        {
            Some(index) => index,
            None => {
                return EditOutcome {
                    doc: doc.clone(),
                    issues: vec![Issue::new(
                        "no_such_track",
                        "timeline.tracks",
                        format!("没有这条轨道：{id}"),
                    )],
                    summary: String::new(),
                };
            }
        },
        None => track_index,
    };
    let mut moved = layer;
    moved.start = to_start.max(0);
    moved.end = moved.start.saturating_add(length);
    candidate.timeline.tracks[target_track].layers.push(moved);
    candidate.timeline.tracks[target_track]
        .layers
        .sort_by_key(|layer| layer.start);
    let mut outcome = commit(doc, candidate);
    if outcome.is_ok() {
        outcome.summary = format!("把 {layer_id} 移到第 {to_start} 帧");
    }
    outcome
}

/// 删除一个元素。ripple 为真时，**同一条轨道上后面的元素整体左移**被删掉的时长。
pub fn remove(doc: &ProjectDoc, layer_id: &str, ripple: bool) -> EditOutcome {
    let Some((track_index, layer_index)) = locate(doc, layer_id) else {
        return no_such_layer(doc, layer_id);
    };
    let mut candidate = doc.clone();
    let removed = candidate.timeline.tracks[track_index]
        .layers
        .remove(layer_index);
    let gap = removed.end.saturating_sub(removed.start);
    if ripple && gap > 0 {
        for layer in candidate.timeline.tracks[track_index].layers.iter_mut() {
            if layer.start >= removed.end {
                layer.start -= gap;
                layer.end -= gap;
            }
        }
    }
    let mut outcome = commit(doc, candidate);
    if outcome.is_ok() {
        outcome.summary = if ripple {
            format!("删除 {layer_id}，后面的元素左移 {gap} 帧")
        } else {
            format!("删除 {layer_id}，留下 {gap} 帧的空档")
        };
    }
    outcome
}

/// 粘贴剪贴板层（N4）：把整组层对齐到 `at` 帧，放到 `track_id` 轨上。
///
/// * 只认**同一 timebase**：与当前文档不一致时直接拒绝，不做换算。
/// * 只改 `id` / `start` / `end`；效果、关键帧、转场、标记等字段原样带过。
/// * 新 id 用 `unique_id`（全局唯一）；同轨重叠 / 未知素材由 `commit` 的整文档校验拒绝。
pub fn paste_layers(
    doc: &ProjectDoc,
    layers: &[Layer],
    timebase: &TimebaseDto,
    track_id: &str,
    at: Frame,
) -> EditOutcome {
    if layers.is_empty() {
        return reject(
            doc,
            "empty_clipboard",
            "clipboard.layers",
            "剪贴板里没有可粘贴的层".to_string(),
        );
    }
    if timebase.num != doc.timeline.timebase.num || timebase.den != doc.timeline.timebase.den {
        return reject(
            doc,
            "timebase_mismatch",
            "clipboard.timebase",
            format!(
                "剪贴板时基 {}/{} 与当前文档 {}/{} 不一致（不做换算）",
                timebase.num, timebase.den, doc.timeline.timebase.num, doc.timeline.timebase.den
            ),
        );
    }
    let Some(track_index) = doc
        .timeline
        .tracks
        .iter()
        .position(|track| track.id == track_id)
    else {
        return reject(
            doc,
            "no_such_track",
            "clipboard.track",
            format!("没有这条轨道：{track_id}"),
        );
    };
    let min_start = layers.iter().map(|layer| layer.start).min().unwrap_or(0);
    let shift = at - min_start;
    let mut candidate = doc.clone();
    for layer in layers {
        let mut pasted = layer.clone();
        pasted.id = unique_id(&candidate, &layer.id);
        pasted.start = layer.start.saturating_add(shift);
        pasted.end = layer.end.saturating_add(shift);
        candidate.timeline.tracks[track_index].layers.push(pasted);
    }
    candidate.timeline.tracks[track_index]
        .layers
        .sort_by_key(|layer| layer.start);
    let mut outcome = commit(doc, candidate);
    if outcome.is_ok() {
        outcome.summary = format!("粘贴 {} 层到 {track_id} 第 {at} 帧", layers.len());
    }
    outcome
}

/// 复制到原层之后（N4）：同轨、紧接原层 `end`，时长不变；新 id 全局唯一。
///
/// 多选时逐个复制到各自原层之后；任一落点与同轨层重叠，整批由 `commit` 拒绝。
pub fn duplicate_layers(doc: &ProjectDoc, layer_ids: &[String]) -> EditOutcome {
    if layer_ids.is_empty() {
        return reject(
            doc,
            "empty_selection",
            "selection",
            "没有选中要复制的层".to_string(),
        );
    }
    let mut candidate = doc.clone();
    let mut created = Vec::new();
    for layer_id in layer_ids {
        let Some((track_index, layer_index)) = locate(&candidate, layer_id) else {
            return no_such_layer(doc, layer_id);
        };
        let original = candidate.timeline.tracks[track_index].layers[layer_index].clone();
        let length = original.end.saturating_sub(original.start);
        let mut copy = original.clone();
        copy.id = unique_id(&candidate, &original.id);
        copy.start = original.end;
        copy.end = original.end.saturating_add(length);
        created.push(copy.id.clone());
        candidate.timeline.tracks[track_index].layers.push(copy);
    }
    for track in candidate.timeline.tracks.iter_mut() {
        track.layers.sort_by_key(|layer| layer.start);
    }
    let mut outcome = commit(doc, candidate);
    if outcome.is_ok() {
        outcome.summary = format!(
            "复制 {} 层到原层之后：{}",
            created.len(),
            created.join(", ")
        );
    }
    outcome
}

/// 一次删除多层（N4：多选 cut）。任何一层不存在则整批不生效。
pub fn remove_layers(doc: &ProjectDoc, layer_ids: &[String]) -> EditOutcome {
    if layer_ids.is_empty() {
        return reject(
            doc,
            "empty_selection",
            "selection",
            "没有选中要删除的层".to_string(),
        );
    }
    let ops: Vec<EditOp> = layer_ids
        .iter()
        .map(|layer| EditOp::Remove {
            layer: layer.clone(),
            ripple: false,
        })
        .collect();
    apply_batch(doc, &ops)
}

/// 拒绝一次操作：原样还回 doc，只附一条 issue。
fn reject(doc: &ProjectDoc, code: &str, path: &str, message: String) -> EditOutcome {
    EditOutcome {
        doc: doc.clone(),
        issues: vec![Issue::new(code, path, message)],
        summary: String::new(),
    }
}

/// 同轨里按起点排在本层**之后**的最近一层（不要求紧邻）。
fn next_layer_index(track: &TrackV2, layer_index: usize) -> Option<usize> {
    let start = track.layers[layer_index].start;
    track
        .layers
        .iter()
        .enumerate()
        .filter(|(index, layer)| *index != layer_index && layer.start >= start)
        .min_by_key(|(_, layer)| layer.start)
        .map(|(index, _)| index)
}

/// 同轨里按起点排在本层**之前**的最近一层（不要求紧邻）。
fn previous_layer_index(track: &TrackV2, layer_index: usize) -> Option<usize> {
    let start = track.layers[layer_index].start;
    track
        .layers
        .iter()
        .enumerate()
        .filter(|(index, layer)| *index != layer_index && layer.start < start)
        .max_by_key(|(_, layer)| layer.start)
        .map(|(index, _)| index)
}

/// 波纹修剪：修剪边缘，并让**同一条轨道上**后面的元素整体平移，把空档合上。
///
/// 与 [`trim`] 的差别只有一处：`trim` 只改被修剪的那一层，这里还会把
/// 「被剪掉的时长」从同轨后续元素里还回去 —— 这就是波纹编辑的规则。
///
/// * `TrimEdge::Out`：出点移到 `to`（`start` / `source_in` 不动），同轨
///   `start >= 原 end` 的元素整体平移 `to - 原 end` 帧。
/// * `TrimEdge::In`：入点移到 `to`（`source_in` 同步推进、画面不动），然后把
///   **这一层与同轨后面的元素**整体平移 `-(to - 原 start)` —— 结果就是这一层的
///   时间线起点不变、时长按修剪量变化，后面的元素跟着合上空档。
///
/// 平移后出现重叠 / 负帧 / 越出素材范围时，候选过不了 [`commit`] 的校验，
/// 原样的 doc 连同问题清单一起返回（不留半改状态）。
///
/// 关键帧是**相对层起点**的：入点修剪按被推进的 delta 把键左移（出点只缩时长），
/// 超出新时长的键丢弃并在 summary 里报数量；标记 / 转场时长不重映射。
pub fn ripple_trim(
    doc: &ProjectDoc,
    layer_id: &str,
    edge: TrimEdge,
    to_frame: Frame,
) -> EditOutcome {
    let Some((track_index, layer_index)) = locate(doc, layer_id) else {
        return no_such_layer(doc, layer_id);
    };
    let mut candidate = doc.clone();
    let timebase = candidate.timeline.timebase;
    let original = candidate.timeline.tracks[track_index].layers[layer_index].clone();

    let (start, source_in, asset_id, source_rate) = (
        original.start,
        original.source.as_ref().map(|source| source.source_in),
        original
            .source
            .as_ref()
            .map(|source| source.asset_id.clone()),
        original
            .source
            .as_ref()
            .map_or(1.0, |source| source.source_rate),
    );
    let asset = match asset_id.as_deref() {
        Some(id) => asset_timebase(&candidate, id),
        None => timebase,
    };
    // 入点：与 trim 同一条规则 —— 画面不动，source_in 推进「被剪掉的那几帧」。
    let advanced = match (edge, source_in) {
        (TrimEdge::In, Some(source_in)) => source_frame_at_rate(
            source_in,
            to_frame.saturating_sub(start),
            source_rate,
            &timebase,
            &asset,
        )
        .ok(),
        _ => None,
    };

    // 先按普通 trim 改这一层（与 trim 完全同一条规则）。
    {
        let layer = &mut candidate.timeline.tracks[track_index].layers[layer_index];
        match edge {
            TrimEdge::Out => layer.end = to_frame,
            TrimEdge::In => {
                if let Some(value) = advanced {
                    if let Some(target) = layer.source.as_mut() {
                        target.source_in = value;
                    }
                }
                layer.start = to_frame;
            }
        }
    }

    // 再按「同轨、在被修剪层之后」整体平移：入点修剪连这一层一起移（让它留在原起点），
    // 出点修剪只移后面的元素。原 doc 合法（无重叠）时，start >= 原 end 就是「后面」。
    let shift = match edge {
        TrimEdge::Out => to_frame.saturating_sub(original.end),
        TrimEdge::In => original.start.saturating_sub(to_frame),
    };
    for layer in candidate.timeline.tracks[track_index].layers.iter_mut() {
        let trimmed_in = edge == TrimEdge::In && layer.id == layer_id;
        if trimmed_in || layer.start >= original.end {
            // 极端 `to`（i64::MIN/MAX）下普通加法会溢出 panic；饱和加法让候选照样
            // 走到 commit 的校验里被拒绝，而不是把进程打崩。
            layer.start = layer.start.saturating_add(shift);
            layer.end = layer.end.saturating_add(shift);
        }
    }

    // 关键帧是层内帧：被修剪的那一层按内容基准左移（入点修剪推进了 delta），
    // 出点修剪只缩时长；同轨后续层整层平移、局部帧不变。
    let dropped = {
        let layer = &mut candidate.timeline.tracks[track_index].layers[layer_index];
        let duration = layer.end.saturating_sub(layer.start);
        let key_shift = if edge == TrimEdge::In {
            to_frame.saturating_sub(original.start).saturating_neg()
        } else {
            0
        };
        remap_layer_keyframes(layer, duration, key_shift)
    };

    let mut outcome = commit(doc, candidate);
    if outcome.is_ok() {
        outcome.summary =
            format!("波纹修剪元素 {layer_id} 到 {to_frame}（同轨后续元素平移 {shift} 帧）");
        if dropped > 0 {
            outcome
                .summary
                .push_str(&format!("（丢弃 {dropped} 个越界关键帧）"));
        }
    }
    outcome
}

/// 滚动（roll）：把 `layer` 与同轨**紧邻**下一层之间的切点移到 `to`。
///
/// `layer` 是切点**左边**那一层；右边那一层由同轨按起点排序推出，
/// 且必须真的贴在一起（`right.start == left.end`）。左层出点与右层入点
/// 一起移动：**两层总时长不变**；右层 `source_in` 同步推进，画面不动。
///
/// 没有紧邻右层、`to` 落到两层之外、或移动后越出素材范围 → 原 doc + issue。
pub fn roll(doc: &ProjectDoc, layer_id: &str, to_frame: Frame) -> EditOutcome {
    let Some((track_index, layer_index)) = locate(doc, layer_id) else {
        return no_such_layer(doc, layer_id);
    };
    let track = &doc.timeline.tracks[track_index];
    let left = &track.layers[layer_index];
    let Some(right_index) = next_layer_index(track, layer_index) else {
        return reject(
            doc,
            "roll_needs_adjacent_layers",
            "layer",
            format!("元素 {layer_id} 在同轨上没有紧邻的右层，不能 roll"),
        );
    };
    let right = &track.layers[right_index];
    if right.start != left.end {
        return reject(
            doc,
            "roll_needs_adjacent_layers",
            "layer",
            format!(
                "roll 只能对同轨紧邻的两层做：{layer_id} 的 end={} 与右层的 start={} 之间有空隙",
                left.end, right.start
            ),
        );
    }
    if to_frame <= left.start || to_frame >= right.end {
        return reject(
            doc,
            "roll_out_of_bounds",
            "to",
            format!(
                "切点 {to_frame} 必须严格落在 ({}, {}) 里面",
                left.start, right.end
            ),
        );
    }

    let delta = to_frame - left.end;
    let timebase = doc.timeline.timebase;
    let right_source_after = right.source.as_ref().map(|source| {
        let asset = asset_timebase(doc, &source.asset_id);
        source_frame_at_rate(
            source.source_in,
            delta,
            source.source_rate,
            &timebase,
            &asset,
        )
        .unwrap_or_else(|_| source.source_in.saturating_add(delta))
    });
    if right_source_after.is_some_and(|value| value < 0) {
        return reject(
            doc,
            "roll_out_of_source",
            "source_in",
            format!("roll 之后 {layer_id} 右层的 source_in 会变成负数，越出素材范围"),
        );
    }

    let mut candidate = doc.clone();
    let dropped = {
        let track = &mut candidate.timeline.tracks[track_index];
        track.layers[layer_index].end = to_frame;
        track.layers[right_index].start = to_frame;
        if let (Some(source), Some(value)) = (
            track.layers[right_index].source.as_mut(),
            right_source_after,
        ) {
            source.source_in = value;
        }
        // 关键帧是层内帧：左层起点不动、只缩/放时长；右层起点跟着切点走且
        // source_in 推进了 delta ⇒ 内容基准左移 delta，键按 -delta 平移。
        let left = &mut track.layers[layer_index];
        let left_duration = left.end.saturating_sub(left.start);
        let mut dropped = remap_layer_keyframes(left, left_duration, 0);
        let right = &mut track.layers[right_index];
        let right_duration = right.end.saturating_sub(right.start);
        dropped += remap_layer_keyframes(right, right_duration, delta.saturating_neg());
        dropped
    };

    let mut outcome = commit(doc, candidate);
    if outcome.is_ok() {
        outcome.summary = format!("roll {layer_id} 的切点到 {to_frame}（两层总时长不变）");
        if dropped > 0 {
            outcome
                .summary
                .push_str(&format!("（丢弃 {dropped} 个越界关键帧）"));
        }
    }
    outcome
}

/// 滑移（slip）：只改 `source_in`，**时长与位置都不变**。
///
/// `by` 的单位是**时间线帧**（与 Move/Trim 的帧同一单位，正数 = 素材往后走）；
/// 换算到素材帧时带上 `source_rate` 与时间基（[`source_frame_at_rate`]）。
/// 没有素材引用的层不能 slip；越出素材范围（负 source_in 或末帧超过 frame_count）
/// 时整次操作不生效。
pub fn slip(doc: &ProjectDoc, layer_id: &str, by: Frame) -> EditOutcome {
    let Some((track_index, layer_index)) = locate(doc, layer_id) else {
        return no_such_layer(doc, layer_id);
    };
    let layer = &doc.timeline.tracks[track_index].layers[layer_index];
    let Some(source) = layer.source.as_ref() else {
        return reject(
            doc,
            "slip_needs_source",
            "layer",
            format!("元素 {layer_id} 没有素材引用，不能 slip"),
        );
    };
    let timebase = doc.timeline.timebase;
    let asset = asset_timebase(doc, &source.asset_id);
    let next_source_in =
        source_frame_at_rate(source.source_in, by, source.source_rate, &timebase, &asset)
            .unwrap_or_else(|_| source.source_in.saturating_add(by));
    if next_source_in < 0 {
        return reject(
            doc,
            "slip_out_of_source",
            "source_in",
            format!("slip 之后 {layer_id} 的 source_in 会变成负数（by={by}），越出素材范围"),
        );
    }

    let mut candidate = doc.clone();
    if let Some(target) = candidate.timeline.tracks[track_index].layers[layer_index]
        .source
        .as_mut()
    {
        target.source_in = next_source_in;
    }
    let mut outcome = commit(doc, candidate);
    if outcome.is_ok() {
        outcome.summary = format!("slip {layer_id} 的 source_in 到 {next_source_in}（by {by}）");
    }
    outcome
}

/// 滑动（slide）：把 `layer` 平移 `by` 帧，并相应 trim 同轨紧邻的前后两层。
///
/// 右移 `by > 0`：前一层出点伸 `by`（变长），后一层入点收 `by`（`source_in` 同步推进），
/// 选中层自己时长不变。左移相反。**两侧都必须紧邻且能容纳 delta**
/// （前层/后层不能缩到 0、source 不能越界），否则整体拒绝、doc 原样返回。
///
/// 选中层只改位置（`source_in` 不变）；前后层的 `source_in` 按时间线帧换算。
/// 关键帧相对各自层起点：前层超出新时长的键丢弃、后层按 -by 平移（内容基准跟着
/// source_in 走）；选中层整层平移、局部帧不变。超出新时长的键丢弃并在 summary 里报数量。
pub fn slide(doc: &ProjectDoc, layer_id: &str, by: Frame) -> EditOutcome {
    let Some((track_index, layer_index)) = locate(doc, layer_id) else {
        return no_such_layer(doc, layer_id);
    };
    let track = &doc.timeline.tracks[track_index];
    let (Some(previous_index), Some(next_index)) = (
        previous_layer_index(track, layer_index),
        next_layer_index(track, layer_index),
    ) else {
        return reject(
            doc,
            "slide_needs_adjacent_layers",
            "layer",
            format!("slide 需要同轨前后都有紧邻层，而 {layer_id} 没有"),
        );
    };
    let previous = &track.layers[previous_index];
    let layer = &track.layers[layer_index];
    let next = &track.layers[next_index];
    if previous.end != layer.start || next.start != layer.end {
        return reject(
            doc,
            "slide_needs_adjacent_layers",
            "layer",
            format!(
                "slide 只能对同轨紧邻的前后层做：{layer_id} 的区间 ({}, {}) 与前后层没有贴在一起",
                layer.start, layer.end
            ),
        );
    }
    if by > 0 && by >= next.end - next.start {
        return reject(
            doc,
            "slide_out_of_bounds",
            "by",
            format!("右移 {by} 帧会让后层缩到 0 帧或更短，不能 slide"),
        );
    }
    if by < 0 && by.unsigned_abs() >= (previous.end - previous.start) as u64 {
        return reject(
            doc,
            "slide_out_of_bounds",
            "by",
            format!(
                "左移 {} 帧会让前层缩到 0 帧或更短，不能 slide",
                by.unsigned_abs()
            ),
        );
    }

    let timebase = doc.timeline.timebase;
    let next_source_after = next.source.as_ref().map(|source| {
        let asset = asset_timebase(doc, &source.asset_id);
        source_frame_at_rate(source.source_in, by, source.source_rate, &timebase, &asset)
            .unwrap_or_else(|_| source.source_in.saturating_add(by))
    });
    if next_source_after.is_some_and(|value| value < 0) {
        return reject(
            doc,
            "slide_out_of_source",
            "source_in",
            "slide 之后后层的 source_in 会变成负数，越出素材范围".to_string(),
        );
    }

    let mut candidate = doc.clone();
    let dropped = {
        let track = &mut candidate.timeline.tracks[track_index];
        track.layers[previous_index].end += by;
        track.layers[layer_index].start += by;
        track.layers[layer_index].end += by;
        track.layers[next_index].start += by;
        if let (Some(source), Some(value)) =
            (track.layers[next_index].source.as_mut(), next_source_after)
        {
            source.source_in = value;
        }
        // 关键帧是层内帧：前层只缩/放时长；选中层整层平移、局部帧不变；
        // 后层起点跟着走且 source_in 推进了 by ⇒ 内容基准左移 by，键按 -by 平移。
        let previous = &mut track.layers[previous_index];
        let previous_duration = previous.end.saturating_sub(previous.start);
        let mut dropped = remap_layer_keyframes(previous, previous_duration, 0);
        // 选中层：局部帧不动（层区间与内容一起平移）。
        let next = &mut track.layers[next_index];
        let next_duration = next.end.saturating_sub(next.start);
        dropped += remap_layer_keyframes(next, next_duration, by.saturating_neg());
        dropped
    };

    let mut outcome = commit(doc, candidate);
    if outcome.is_ok() {
        outcome.summary = format!("slide {layer_id} 平移 {by} 帧（前后紧邻层相应 trim）");
        if dropped > 0 {
            outcome
                .summary
                .push_str(&format!("（丢弃 {dropped} 个越界关键帧）"));
        }
    }
    outcome
}

/// 序列设置：改帧率 / 分辨率。
///
/// **改帧率必须重算所有序列帧号**（见模块头）。用四舍五入而不是向下取整：
/// 这一步要保住的是"时刻"，而向下取整会系统性地把每个元素往前偏半帧，
/// 二十个元素之后就明显了。
pub fn set_sequence(
    doc: &ProjectDoc,
    timebase: TimebaseDto,
    width: u32,
    height: u32,
) -> EditOutcome {
    if timebase.num == 0 || timebase.den == 0 {
        return EditOutcome {
            doc: doc.clone(),
            issues: vec![Issue::new(
                "invalid_timebase",
                "timebase",
                "帧率不合法".to_string(),
            )],
            summary: String::new(),
        };
    }
    let from = doc.timeline.timebase;
    let mut candidate = doc.clone();
    let scale = |frame: Frame| rescale_frame(frame, &from, &timebase);

    for track in candidate.timeline.tracks.iter_mut() {
        for layer in track.layers.iter_mut() {
            layer.start = scale(layer.start);
            layer.end = scale(layer.end);
            if let Some(transition) = layer.transition_in.as_mut() {
                transition.duration = scale(transition.duration).max(0);
            }
            for keyframe in layer.keyframes.iter_mut() {
                keyframe.frame = scale(keyframe.frame);
            }
            for marker in layer.recorded.markers.iter_mut() {
                // 元素内标记是**相对**起点的，所以也按时间重算。
                marker.frame = scale(marker.frame);
            }
        }
    }
    for marker in candidate.timeline.markers.iter_mut() {
        marker.frame = scale(marker.frame);
    }
    candidate.timeline.timebase = timebase;
    if width > 0 {
        candidate.render_hints.width = width;
    }
    if height > 0 {
        candidate.render_hints.height = height;
    }
    let mut outcome = commit(doc, candidate);
    if outcome.is_ok() {
        outcome.summary = format!(
            "序列帧率 {}/{} -> {}/{}；输出 {}x{}",
            from.num,
            from.den,
            timebase.num,
            timebase.den,
            outcome.doc.render_hints.width,
            outcome.doc.render_hints.height
        );
    }
    outcome
}

/// 一次编辑操作。**CLI 与 wasm 共用这一个形状** —— 前端不需要认识第二种。
///
/// 用 internally-tagged（一个 op 字段带上其余参数，形如
/// {"op": "split", "layer": "c", "at": 75}）而不是位置参数：
/// 它是**数据**，能被脚本生成、能进日志、能原样重放；
/// 而命令行开关的集合每加一个操作就要动一次解析器。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EditOp {
    /// 从素材库往轨道上放一个引用。
    Insert {
        track: String,
        asset: String,
        at: Frame,
        source_in: Frame,
        length: Frame,
        #[serde(default)]
        id: Option<String>,
    },
    /// 修剪边缘。
    Trim {
        layer: String,
        edge: TrimEdge,
        to: Frame,
    },
    /// 剃刀。
    Split { layer: String, at: Frame },
    /// 移动。
    Move {
        layer: String,
        to: Frame,
        #[serde(default)]
        track: Option<String>,
    },
    /// 删除（ripple 为真时波纹删除）。
    Remove {
        layer: String,
        #[serde(default)]
        ripple: bool,
    },
    /// 序列设置。
    SetSequence {
        timebase: TimebaseDto,
        #[serde(default)]
        width: u32,
        #[serde(default)]
        height: u32,
    },
    /// 波纹修剪：修剪边缘，并把同轨后续元素整体平移。
    RippleTrim {
        layer: String,
        edge: TrimEdge,
        to: Frame,
    },
    /// 滚动：移动本层与同轨紧邻下一层之间的切点（两层总时长不变）。
    Roll { layer: String, to: Frame },
    /// 滑移：只改 source_in（`by` 为时间线帧），位置与时长不变。
    Slip { layer: String, by: Frame },
    /// 滑动：移动本层，并相应 trim 同轨紧邻的前后两层。
    Slide { layer: String, by: Frame },
    /// 设置一个属性值（N3）：`path` 是 `ElementTypeSpec.props` 的 id，
    /// 或 `effect.<下标>.<参数名>`。未知 path / 越界由这里拒绝。
    SetProps {
        layer: String,
        path: String,
        value: crate::schema::ParamValue,
    },
    /// 整条替换某个 `target` 的关键帧曲线（N3）。空列表 = 删除这条曲线。
    /// `frame` 是**相对图层起点**的帧号（0..duration）。
    SetKeyframes {
        layer: String,
        target: String,
        keyframes: Vec<Keyframe>,
    },
    /// 粘贴剪贴板层（N4）：`layers` 是整层 JSON；`timebase` 必须与当前文档一致。
    Paste {
        layers: Vec<Layer>,
        timebase: TimebaseDto,
        track: String,
        at: Frame,
    },
    /// 复制选中层到原层之后（N4）：同轨、紧接原层 end，新 id 全局唯一。
    Duplicate { layers: Vec<String> },
    /// 一次删除多层（N4：多选 cut）—— 原子批量。
    RemoveMany { layers: Vec<String> },
    /// 原子批量操作：按顺序应用，任何一步失败则整体不生效。
    Batch { ops: Vec<EditOp> },
}

/// 执行一次编辑操作。**唯一的入口** —— CLI 与 wasm 都走这里。
pub fn apply(doc: &ProjectDoc, op: &EditOp) -> EditOutcome {
    match op {
        EditOp::Insert {
            track,
            asset,
            at,
            source_in,
            length,
            id,
        } => insert_reference(
            doc,
            &InsertRequest {
                track_id: track.clone(),
                asset_id: asset.clone(),
                at: *at,
                source_in: *source_in,
                length: *length,
                id: id.clone(),
            },
        ),
        EditOp::Trim { layer, edge, to } => trim(doc, layer, *edge, *to),
        EditOp::Split { layer, at } => split(doc, layer, *at),
        EditOp::Move { layer, to, track } => move_layer(doc, layer, *to, track.as_deref()),
        EditOp::Remove { layer, ripple } => remove(doc, layer, *ripple),
        EditOp::SetSequence {
            timebase,
            width,
            height,
        } => set_sequence(doc, *timebase, *width, *height),
        EditOp::RippleTrim { layer, edge, to } => ripple_trim(doc, layer, *edge, *to),
        EditOp::Roll { layer, to } => roll(doc, layer, *to),
        EditOp::Slip { layer, by } => slip(doc, layer, *by),
        EditOp::Slide { layer, by } => slide(doc, layer, *by),
        EditOp::SetProps { layer, path, value } => set_props(doc, layer, path, value),
        EditOp::SetKeyframes {
            layer,
            target,
            keyframes,
        } => set_keyframes(doc, layer, target, keyframes),
        EditOp::Paste {
            layers,
            timebase,
            track,
            at,
        } => paste_layers(doc, layers, timebase, track, *at),
        EditOp::Duplicate { layers } => duplicate_layers(doc, layers),
        EditOp::RemoveMany { layers } => remove_layers(doc, layers),
        EditOp::Batch { ops } => apply_batch(doc, ops),
    }
}

/// 顺序执行一组编辑操作，只在全部成功后提交一次。
///
/// 中间失败时返回原始 doc，不让半改状态逃出去；成功时 summary 串起各步摘要。
fn apply_batch(doc: &ProjectDoc, ops: &[EditOp]) -> EditOutcome {
    let mut current = doc.clone();
    let mut summaries = Vec::new();
    for (index, op) in ops.iter().enumerate() {
        let outcome = apply(&current, op);
        if !outcome.is_ok() {
            return EditOutcome {
                doc: doc.clone(),
                issues: outcome.issues,
                summary: format!("batch 第 {} 步失败，整体未应用", index + 1),
            };
        }
        current = outcome.doc;
        if !outcome.summary.is_empty() {
            summaries.push(outcome.summary);
        }
    }
    let mut result = commit(doc, current);
    if result.is_ok() {
        result.summary = if summaries.is_empty() {
            format!("批量编辑（{} 步）", ops.len())
        } else {
            format!("批量编辑（{} 步）：{}", ops.len(), summaries.join(" → "))
        };
    }
    result
}

/// 一次被拒绝的编辑：doc 原样返回，issues 里一条错。
fn rejected(original: &ProjectDoc, code: &str, path: &str, message: String) -> EditOutcome {
    EditOutcome {
        doc: original.clone(),
        issues: vec![Issue::new(code, path, message)],
        summary: String::new(),
    }
}

/// 参数范围检查 —— `ParamSpec.min/max` 是唯一真源。
fn param_range_issue(
    param: &crate::schema::ParamSpec,
    value: f32,
    code: &str,
    path: &str,
) -> Option<Issue> {
    let below = param.min.is_some_and(|min| value < min);
    let above = param.max.is_some_and(|max| value > max);
    if value.is_finite() && !below && !above {
        return None;
    }
    let range = match (param.min, param.max) {
        (Some(min), Some(max)) => format!("{min}..={max}"),
        (Some(min), None) => format!(">= {min}"),
        (None, Some(max)) => format!("<= {max}"),
        (None, None) => "任意有限数".to_string(),
    };
    Some(Issue::new(
        code,
        path,
        format!("{} 必须在 {range}，得到 {value}", param.id),
    ))
}

/// 整数参数（`ParamType::Int`）要整数值 —— 范围合法但 1.5 这种值会让
/// `seed` / `shape` 这类参数的含义变掉（UI 生成的是 step=1 的整数控件）。
fn param_int_issue(
    param: &crate::schema::ParamSpec,
    value: f32,
    code: &str,
    path: &str,
) -> Option<Issue> {
    if param.ty == crate::schema::ParamType::Int && value.fract() != 0.0 {
        Some(Issue::new(
            code,
            path,
            format!("{} 是整数参数，得到 {value}", param.id),
        ))
    } else {
        None
    }
}

/// `#rgb` / `#rrggbb` / `#rrggbbaa` → RGBA 字节（认不出返回 None）。
fn hex_to_rgba(text: &str) -> Option<[u8; 4]> {
    let rgba = crate::project::parse_hex_color(text)?;
    let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some([byte(rgba[0]), byte(rgba[1]), byte(rgba[2]), byte(rgba[3])])
}

/// 把轨道级样式字段写进 `TrackV2.subtitle` / `TrackV2.danmaku`。
///
/// 轨道上没有对应样式（例如刚拷来的层挂在了没有 style 的轨上）时拒绝 ——
/// 静默在轨道上造一份默认样式会让整条轨的其他层一起变样。
fn write_track_style(
    doc: &mut ProjectDoc,
    track_index: usize,
    path: &str,
    value: &crate::schema::ParamValue,
) -> Result<(), (&'static str, String)> {
    use crate::schema::TrackKind;
    let track = &mut doc.timeline.tracks[track_index];
    match track.kind {
        TrackKind::Subtitle => {
            let Some(style) = track.subtitle.as_mut() else {
                return Err(("unknown_prop_path", "这条字幕轨没有轨道样式".to_string()));
            };
            let f32v = || {
                value
                    .as_f32()
                    .ok_or(("prop_type_mismatch", format!("{path} 需要数值")))
            };
            let color = || {
                value
                    .as_str()
                    .and_then(hex_to_rgba)
                    .ok_or_else(|| ("prop_bad_color", format!("{path} 需要十六进制颜色")))
            };
            match path {
                "font_ratio" => style.font_ratio = f32v()?,
                "bottom_margin" => style.bottom_margin = f32v()?,
                "color" => style.color = color()?,
                "outline" => {
                    style.outline = value
                        .as_bool()
                        .ok_or(("prop_type_mismatch", format!("{path} 需要布尔值")))?
                }
                "stroke_ratio" => style.stroke_ratio = f32v()?,
                "stroke_color" => style.stroke_color = color()?,
                "font_weight" => style.font_weight = f32v()?.round() as u32,
                "font_family" => {
                    let text = value
                        .as_str()
                        .ok_or(("prop_type_mismatch", format!("{path} 需要文本")))?;
                    style.font_family = if text.is_empty() {
                        None
                    } else {
                        Some(text.to_string())
                    };
                }
                other => {
                    return Err((
                        "prop_not_wired",
                        format!("字幕轨样式属性 {other} 还没有写入落点"),
                    ));
                }
            }
        }
        TrackKind::Danmaku => {
            let Some(spec) = track.danmaku.as_mut() else {
                return Err(("unknown_prop_path", "这条弹幕轨没有轨道样式".to_string()));
            };
            let f32v = || {
                value
                    .as_f32()
                    .ok_or(("prop_type_mismatch", format!("{path} 需要数值")))
            };
            let color = || {
                value
                    .as_str()
                    .and_then(hex_to_rgba)
                    .ok_or_else(|| ("prop_bad_color", format!("{path} 需要十六进制颜色")))
            };
            match path {
                "lanes" => spec.lanes = f32v()?.round() as u32,
                "font_ratio" => spec.font_ratio = f32v()?,
                "opacity" => spec.opacity = f32v()?,
                "color" => spec.color = color()?,
                "outline" => {
                    spec.outline = value
                        .as_bool()
                        .ok_or(("prop_type_mismatch", format!("{path} 需要布尔值")))?
                }
                "stroke_ratio" => spec.stroke_ratio = f32v()?,
                "font_weight" => spec.font_weight = f32v()?.round() as u32,
                "font_family" => {
                    let text = value
                        .as_str()
                        .ok_or(("prop_type_mismatch", format!("{path} 需要文本")))?;
                    spec.font_family = if text.is_empty() {
                        None
                    } else {
                        Some(text.to_string())
                    };
                }
                other => {
                    return Err((
                        "prop_not_wired",
                        format!("弹幕轨样式属性 {other} 还没有写入落点"),
                    ));
                }
            }
        }
        TrackKind::Video | TrackKind::Audio => {
            return Err(("unknown_prop_path", "这条轨不是字幕/弹幕轨".to_string()));
        }
    }
    Ok(())
}

/// 参数值的人读描述（报错消息用）。
fn describe_param_value(value: &crate::schema::ParamValue) -> String {
    match value {
        crate::schema::ParamValue::Number(v) => format!("{v}"),
        crate::schema::ParamValue::Bool(v) => format!("{v}"),
        crate::schema::ParamValue::Text(v) => format!("{v:?}"),
    }
}

/// 一个 `ParamValue` 对不对得上它的 `ParamSpec`（类型 / 范围 / 选项 / 颜色 / 文本长度）。
///
/// 返回 `(错误码后缀, 消息)`；`None` = 通过。AssetRef 的「素材存在」要整份文档
/// 的 asset 表，那一半在 `project.rs::validate_project_doc_with` 里查。
pub fn param_value_problem(
    param: &crate::schema::ParamSpec,
    value: &crate::schema::ParamValue,
) -> Option<(&'static str, String)> {
    use crate::schema::{ParamType, ParamValue};
    let shown = describe_param_value(value);
    match param.ty {
        ParamType::Float | ParamType::Int => {
            let ParamValue::Number(number) = value else {
                return Some((
                    "type_mismatch",
                    format!("{} 需要数值，得到 {}", param.id, shown),
                ));
            };
            if let Some(issue) = param_range_issue(param, *number, "", "") {
                return Some(("out_of_range", issue.message));
            }
            if let Some(issue) = param_int_issue(param, *number, "", "") {
                return Some(("not_integer", issue.message));
            }
            None
        }
        ParamType::Bool => match value {
            ParamValue::Bool(_) => None,
            _ => Some((
                "type_mismatch",
                format!("{} 需要布尔值，得到 {}", param.id, shown),
            )),
        },
        ParamType::Enum => match value {
            ParamValue::Text(text) if param.options.contains(&text.as_str()) => None,
            ParamValue::Text(text) => Some((
                "not_in_option",
                format!(
                    "{} 只能是 {:?} 之一，得到 {:?}",
                    param.id, param.options, text
                ),
            )),
            _ => Some((
                "type_mismatch",
                format!("{} 需要文本选项，得到 {}", param.id, shown),
            )),
        },
        ParamType::Color => match value {
            ParamValue::Text(text) if is_hex_color(text) => None,
            ParamValue::Text(text) => Some((
                "bad_color",
                format!("{} 需要 #rgb/#rrggbb/#rrggbbaa，得到 {:?}", param.id, text),
            )),
            _ => Some((
                "type_mismatch",
                format!("{} 需要颜色文本，得到 {}", param.id, shown),
            )),
        },
        ParamType::AssetRef => match value {
            ParamValue::Text(text) if !text.is_empty() => None,
            ParamValue::Text(_) => Some(("empty_asset", format!("{} 需要非空的素材 id", param.id))),
            _ => Some((
                "type_mismatch",
                format!("{} 需要素材 id 文本，得到 {}", param.id, shown),
            )),
        },
        ParamType::Text => match value {
            ParamValue::Text(text) if text.chars().count() <= 1024 => None,
            ParamValue::Text(_) => Some((
                "text_too_long",
                format!("{} 的文本超过 1024 个字符", param.id),
            )),
            _ => Some((
                "type_mismatch",
                format!("{} 需要文本，得到 {}", param.id, shown),
            )),
        },
    }
}

/// `#rgb` / `#rrggbb` / `#rrggbbaa`（与 `project::parse_hex_color` 同口径）。
fn is_hex_color(text: &str) -> bool {
    let hex = text.trim().trim_start_matches('#');
    matches!(hex.len(), 3 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit())
}

/// 文档校验层用：把一个参数值的问题写进 `issues`（错误码 `effect_param_*`）。
pub fn validate_param_value(
    param: &crate::schema::ParamSpec,
    value: &crate::schema::ParamValue,
    path: &str,
    issues: &mut Vec<Issue>,
) {
    if let Some((suffix, message)) = param_value_problem(param, value) {
        issues.push(Issue::new(&format!("effect_param_{suffix}"), path, message));
    }
}

/// 设置一个属性（N3）：只接受 `ElementTypeSpec.props` 声明的 layer 级属性，
/// 或 `effect.<下标>.<参数名>`（`EffectSpec.params` 的 ParamSpec）。
/// 未知 path / 越界 / 类型不符一律拒绝，doc 一个字节都不动。
fn set_props(
    doc: &ProjectDoc,
    layer_id: &str,
    path: &str,
    value: &crate::schema::ParamValue,
) -> EditOutcome {
    let Some((track_index, layer_index)) = locate(doc, layer_id) else {
        return rejected(
            doc,
            "unknown_layer",
            "layer",
            format!("找不到图层：{layer_id}"),
        );
    };
    let layer = &doc.timeline.tracks[track_index].layers[layer_index];

    // ① 轨道级样式（字幕 / 弹幕）：样式住在 `TrackV2.subtitle` / `danmaku` 上，
    //    不是图层字段。先于 layer 级属性判，否则会掉进下面的「prop_not_wired」。
    let track_kind = doc.timeline.tracks[track_index].kind;
    if matches!(
        track_kind,
        crate::schema::TrackKind::Subtitle | crate::schema::TrackKind::Danmaku
    ) {
        if let Some(element) = crate::element::element_type_of(layer, doc) {
            if let Some(param) = element.props.iter().find(|param| param.id == path) {
                if let Some((suffix, message)) = param_value_problem(param, value) {
                    return EditOutcome {
                        doc: doc.clone(),
                        issues: vec![Issue::new(&format!("prop_{suffix}"), path, message)],
                        summary: String::new(),
                    };
                }
                let mut candidate = doc.clone();
                if let Err((code, message)) =
                    write_track_style(&mut candidate, track_index, path, value)
                {
                    return rejected(doc, code, path, message);
                }
                let mut outcome = commit(doc, candidate);
                if outcome.is_ok() {
                    outcome.summary =
                        format!("设置 {layer_id}.{path} = {}", describe_param_value(value));
                }
                return outcome;
            }
        }
    }

    // ② layer 级属性：只认 ElementTypeSpec.props 里声明过的 id。
    if let Some(element) = crate::element::element_type_of(layer, doc) {
        if let Some(param) = element.props.iter().find(|param| param.id == path) {
            if let Some((suffix, message)) = param_value_problem(param, value) {
                return EditOutcome {
                    doc: doc.clone(),
                    issues: vec![Issue::new(&format!("prop_{suffix}"), path, message)],
                    summary: String::new(),
                };
            }
            let Some(value) = value.as_f32() else {
                return rejected(
                    doc,
                    "prop_type_mismatch",
                    path,
                    format!("{} 需要数值", param.id),
                );
            };
            let mut candidate = doc.clone();
            let target_layer = &mut candidate.timeline.tracks[track_index].layers[layer_index];
            match path {
                "opacity" => target_layer.opacity = value,
                "x" => target_layer.transform.x = value,
                "y" => target_layer.transform.y = value,
                "scale" => target_layer.transform.scale = value,
                "rotation" => target_layer.transform.rotation = value,
                "corner_radius" => target_layer.corner_radius = value,
                "gain" => target_layer.gain = value,
                other => {
                    // 注册表声明了 props，却没有 setProps 的落点 = 接线漏了；报错，不静默。
                    return rejected(
                        doc,
                        "prop_not_wired",
                        other,
                        format!("属性 {other} 还没有 setProps 的写入落点"),
                    );
                }
            }
            let mut outcome = commit(doc, candidate);
            if outcome.is_ok() {
                outcome.summary = format!("设置 {layer_id}.{path} = {value}");
            }
            return outcome;
        }
    }

    // ③ 特效参数：effect.<下标>.<参数名>。
    if let Some(parsed) = crate::schema::parse_effect_target(path) {
        let Some(effect) = layer.effects.get(parsed.index) else {
            return rejected(
                doc,
                "unknown_prop_path",
                path,
                format!("图层 {layer_id} 没有 effect.{}", parsed.index),
            );
        };
        let Some(spec) = dhampir_effects::spec_of(&effect.kind) else {
            return rejected(
                doc,
                "unknown_effect",
                path,
                format!("没有登记叫 {} 的特效", effect.kind),
            );
        };
        let Some(param) = spec.param_spec(&parsed.param) else {
            return rejected(
                doc,
                "unknown_prop_path",
                path,
                format!("{} 没有参数 {}", effect.kind, parsed.param),
            );
        };
        if let Some((suffix, message)) = param_value_problem(param, value) {
            return EditOutcome {
                doc: doc.clone(),
                issues: vec![Issue::new(&format!("prop_{suffix}"), path, message)],
                summary: String::new(),
            };
        }
        let mut candidate = doc.clone();
        candidate.timeline.tracks[track_index].layers[layer_index].effects[parsed.index]
            .params
            .insert(parsed.param.clone(), value.clone());
        let mut outcome = commit(doc, candidate);
        if outcome.is_ok() {
            outcome.summary = format!("设置 {layer_id}.{path} = {}", describe_param_value(value));
        }
        return outcome;
    }

    rejected(
        doc,
        "unknown_prop_path",
        path,
        format!(
            "未知属性路径：{path}（不是 ElementTypeSpec.props 的 id，也不是 effect.<i>.<param>）"
        ),
    )
}

/// 关键帧 target → 它的 ParamSpec（只返回可动画的）。
/// Err 里是 issue code：`unknown_keyframe_target` / `keyframe_target_not_animatable`。
fn keyframe_target_spec(
    layer: &Layer,
    doc: &ProjectDoc,
    target: &str,
) -> Result<&'static crate::schema::ParamSpec, &'static str> {
    if crate::schema::TRANSFORM_TARGETS.contains(&target) {
        let Some(element) = crate::element::element_type_of(layer, doc) else {
            return Err("unknown_keyframe_target");
        };
        let Some(prop) = element.props.iter().find(|param| param.id == target) else {
            return Err("keyframe_target_not_animatable");
        };
        return if prop.animatable {
            Ok(prop)
        } else {
            Err("keyframe_target_not_animatable")
        };
    }
    let Some(parsed) = crate::schema::parse_effect_target(target) else {
        return Err("unknown_keyframe_target");
    };
    let Some(effect) = layer.effects.get(parsed.index) else {
        return Err("unknown_keyframe_target");
    };
    let Some(spec) = dhampir_effects::spec_of(&effect.kind) else {
        return Err("unknown_keyframe_target");
    };
    let Some(param) = spec.param_spec(&parsed.param) else {
        return Err("unknown_keyframe_target");
    };
    if param.animatable {
        Ok(param)
    } else {
        Err("keyframe_target_not_animatable")
    }
}

/// 整条替换一个 target 的关键帧曲线（N3）。frame 相对图层起点；
/// 越界 / 重复帧 / 非可动画 target / 值越界都在这里拒绝。
fn set_keyframes(
    doc: &ProjectDoc,
    layer_id: &str,
    target: &str,
    keyframes: &[Keyframe],
) -> EditOutcome {
    let Some((track_index, layer_index)) = locate(doc, layer_id) else {
        return rejected(
            doc,
            "unknown_layer",
            "layer",
            format!("找不到图层：{layer_id}"),
        );
    };
    let layer = &doc.timeline.tracks[track_index].layers[layer_index];
    let param = match keyframe_target_spec(layer, doc, target) {
        Ok(param) => param,
        Err(code) => {
            return rejected(
                doc,
                code,
                target,
                format!("关键帧目标 {target} 不可用（{code}）"),
            );
        }
    };

    let duration = layer.duration();
    let mut normalized: Vec<Keyframe> = Vec::with_capacity(keyframes.len());
    let mut seen = std::collections::BTreeSet::new();
    for key in keyframes {
        if key.frame < 0 || key.frame >= duration {
            return rejected(
                doc,
                "keyframe_out_of_clip",
                target,
                format!(
                    "关键帧在第 {} 帧（相对图层起点），而图层只有 {} 帧",
                    key.frame, duration
                ),
            );
        }
        if let Some(issue) =
            param_range_issue(param, key.value, "keyframe_value_out_of_range", target)
        {
            return EditOutcome {
                doc: doc.clone(),
                issues: vec![issue],
                summary: String::new(),
            };
        }
        if !seen.insert(key.frame) {
            return rejected(
                doc,
                "duplicate_keyframe_frame",
                target,
                format!("同一 target 在第 {} 帧有两个关键帧", key.frame),
            );
        }
        normalized.push(Keyframe {
            target: target.to_string(),
            ..key.clone()
        });
    }
    normalized.sort_by_key(|key| key.frame);

    let mut candidate = doc.clone();
    let layer_mut = &mut candidate.timeline.tracks[track_index].layers[layer_index];
    // effect.<i>.<param> 的 target：如果 effect.params 还没有这个键，先物化 ParamSpec.default
    // （校验层要求关键帧 target 的参数在 params 里存在；否则菱形新增会被 keyframe_effect_param 拒绝）。
    if let Some(parsed) = crate::schema::parse_effect_target(target) {
        let effect_mut = &mut layer_mut.effects[parsed.index];
        if !effect_mut.params.contains_key(&parsed.param) {
            effect_mut
                .params
                .insert(parsed.param.clone(), param.default_value());
        }
    }
    let mut rest: Vec<Keyframe> = layer_mut
        .keyframes
        .iter()
        .filter(|key| key.target != target)
        .cloned()
        .collect();
    rest.extend(normalized.iter().cloned());
    layer_mut.keyframes = rest;

    let mut outcome = commit(doc, candidate);
    if outcome.is_ok() {
        outcome.summary = if keyframes.is_empty() {
            format!("删除 {layer_id} 的 {target} 关键帧")
        } else {
            format!(
                "设置 {layer_id} 的 {target} 关键帧（{} 个）",
                keyframes.len()
            )
        };
    }
    outcome
}

/// 把一个序列帧号从一种时间基换算到另一种（**按时间，四舍五入**）。
///
/// 中间量用 i128；分母恒正（num/den 都是 u32 且已校验非零），所以这里
/// 用最朴素的 (n + d/2) / d 就得到"四舍五入"，不需要处理符号。
fn rescale_frame(frame: Frame, from: &TimebaseDto, to: &TimebaseDto) -> Frame {
    if from.num == 0 || from.den == 0 || to.num == 0 || to.den == 0 {
        return frame;
    }
    let numerator = i128::from(frame) * i128::from(from.den) * i128::from(to.num);
    let denominator = i128::from(from.num) * i128::from(to.den);
    if denominator == 0 {
        return frame;
    }
    let rounded = (numerator + denominator / 2) / denominator;
    rounded.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layer::{BlendMode, Marker, Recorded, SourceRef, TrackV2, TransformV2};
    use crate::project::{Asset, AssetKind, shell_from_timeline};
    use crate::schema::{Easing, Keyframe, TrackKind};

    /// 缺省 target 的简写：这些用例讲的是不透明度曲线，别让 target 喧宾夺主。
    fn opacity_target() -> String {
        crate::schema::default_keyframe_target()
    }

    fn tb(num: u32, den: u32) -> TimebaseDto {
        TimebaseDto { num, den }
    }

    /// 一个 60fps 的素材（与 30fps 的序列不同帧率 —— 换算才有得测）。
    fn clip_asset() -> Asset {
        Asset {
            id: "clip".to_string(),
            kind: AssetKind::Video,
            name: "clip".to_string(),
            uri: "proxy.mp4".to_string(),
            frame_count: Some(480),
            timebase: Some(tb(60, 1)),
            frame_delays_ms: None,
            width: Some(1920),
            height: Some(1080),
            content_hash: None,
            tags: Default::default(),
            note: String::new(),
        }
    }

    fn layer(id: &str, start: Frame, end: Frame, source_in: Option<Frame>) -> Layer {
        Layer {
            backdrop_effects: Vec::new(),
            id: id.to_string(),
            start,
            end,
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
            source: source_in.map(|source_in| SourceRef {
                asset_id: "clip".to_string(),
                source_in,
                source_rate: 1.0,
            }),
            loop_source: false,
            effects: Vec::new(),
            transition_in: None,
            keyframes: Vec::new(),
        }
    }

    fn doc(timeline_tb: TimebaseDto, layers: Vec<Layer>) -> ProjectDoc {
        let mut built = shell_from_timeline(crate::layer::TimelineV2 {
            schema: crate::layer::LAYER_SCHEMA_VERSION,
            timebase: timeline_tb,
            markers: Vec::new(),
            tracks: vec![TrackV2 {
                id: "v1".to_string(),
                kind: TrackKind::Video,
                layers,
                subtitle: None,
                danmaku: None,
                gain: 1.0,
            }],
        });
        built.assets = vec![clip_asset()];
        built
    }

    fn ids(outcome: &EditOutcome) -> Vec<String> {
        outcome.doc.timeline.tracks[0]
            .layers
            .iter()
            .map(|layer| layer.id.clone())
            .collect()
    }

    #[test]
    fn 剃刀之后两段的源帧必须连续() {
        // 30fps 序列 + 60fps 素材：每步走两帧。
        // 在 10 处切开：左半段最后一帧落在素材 18，右半段必须从 20 开始。
        let original = doc(tb(30, 1), vec![layer("c", 0, 30, Some(0))]);
        let outcome = split(&original, "c", 10);
        assert!(outcome.is_ok(), "{:?}", outcome.issues);
        assert_eq!(ids(&outcome), vec!["c".to_string(), "c-b".to_string()]);
        let left = &outcome.doc.timeline.tracks[0].layers[0];
        let right = &outcome.doc.timeline.tracks[0].layers[1];
        assert_eq!((left.start, left.end), (0, 10));
        assert_eq!((right.start, right.end), (10, 30));
        assert_eq!(left.source.as_ref().unwrap().source_in, 0);
        assert_eq!(
            right.source.as_ref().unwrap().source_in,
            20,
            "右半段必须接着走，不是跳回开头"
        );
    }

    #[test]
    fn 剃刀不接受落在元素外面的切点() {
        let original = doc(tb(30, 1), vec![layer("c", 10, 20, Some(0))]);
        for at in [10, 20, 5, 30] {
            let outcome = split(&original, "c", at);
            assert!(!outcome.is_ok(), "切点 {at} 不该被接受");
            assert_eq!(
                ids(&outcome),
                vec!["c".to_string()],
                "不生效时元素一个都不该变"
            );
        }
    }

    #[test]
    fn 剃刀切带关键帧的元素_切缝两帧与端点精确() {
        // 关键帧 0 处 0.25、100 处 1.0，缓动取 `ease_in_out` —— **非幂律**，最坏的那一种。
        // 承诺三条：切缝两帧（左 49、右 0 也就是原 50）与两端点（原 0、原 100）的值
        // == 原曲线在那几帧的值。半段内部的偏差是有界的，这里**不作断言**。
        let mut original = doc(tb(30, 1), vec![layer("c", 0, 101, Some(0))]);
        let keys = vec![
            Keyframe {
                frame: 0,
                target: opacity_target(),
                value: 0.25,
                easing: Easing::EaseInOut,
            },
            Keyframe {
                frame: 100,
                target: opacity_target(),
                value: 1.0,
                easing: Easing::EaseInOut,
            },
        ];
        original.timeline.tracks[0].layers[0].keyframes = keys.clone();
        let opacity = original.timeline.tracks[0].layers[0].opacity;

        let at = 50;
        let outcome = split(&original, "c", at);
        assert!(outcome.is_ok(), "{:?}", outcome.issues);
        let left = &outcome.doc.timeline.tracks[0].layers[0];
        let right = &outcome.doc.timeline.tracks[0].layers[1];
        assert_eq!((left.start, left.end), (0, at));
        assert_eq!((right.start, right.end), (at, 101));
        // 两半的关键帧落在自己的合法范围内这件事由 `commit` 的校验兜着 ——
        // 越界会报 `keyframe_out_of_clip`、`is_ok()` 就不会成立。

        // 比的是"每一半自己的曲线"与"原曲线在同一绝对帧上"。
        // 只钉切缝与端点：这几帧的相等是**逐位**的（两边走的是同一个 `opacity_from`）。
        for (half, offset, local_frames) in
            [(left, 0, vec![0, at - 1]), (right, at, vec![0, 100 - at])]
        {
            for local in local_frames {
                let got = crate::curve::opacity_from(half.opacity, &half.keyframes, local);
                let want = crate::curve::opacity_from(opacity, &keys, offset + local);
                assert_eq!(got, want, "第 {local} 帧（原坐标 {}）", offset + local);
            }
        }
    }

    #[test]
    fn 切点正好落在键上时右半段不再插一个重复的() {
        let mut original = doc(tb(30, 1), vec![layer("c", 0, 21, Some(0))]);
        original.timeline.tracks[0].layers[0].keyframes = vec![
            Keyframe {
                frame: 0,
                target: opacity_target(),
                value: 0.0,
                easing: Easing::Linear,
            },
            Keyframe {
                frame: 10,
                target: opacity_target(),
                value: 1.0,
                easing: Easing::Linear,
            },
            Keyframe {
                frame: 20,
                target: opacity_target(),
                value: 0.5,
                easing: Easing::Linear,
            },
        ];
        let outcome = split(&original, "c", 10);
        assert!(outcome.is_ok(), "{:?}", outcome.issues);
        // 右半段：原来的 frame 10 左移成 frame 0 —— 它本身就是切缝上的键，别插重复的。
        let right = &outcome.doc.timeline.tracks[0].layers[1];
        assert_eq!(right.keyframes.len(), 2);
        assert_eq!(
            (right.keyframes[0].frame, right.keyframes[0].value),
            (0, 1.0)
        );
        assert_eq!(right.keyframes[1].frame, 10);
        // 左半段：保留 frame 0，再补一个 frame 9（切缝）。
        let left = &outcome.doc.timeline.tracks[0].layers[0];
        assert_eq!(left.keyframes.len(), 2);
        assert_eq!(left.keyframes[0].frame, 0);
        assert_eq!(left.keyframes[1].frame, 9);
    }

    #[test]
    fn 波纹删除把后面的元素整体左移() {
        let original = doc(
            tb(30, 1),
            vec![layer("a", 0, 10, Some(0)), layer("b", 10, 25, Some(0))],
        );
        let outcome = remove(&original, "a", true);
        assert!(outcome.is_ok(), "{:?}", outcome.issues);
        assert_eq!(ids(&outcome), vec!["b".to_string()]);
        let moved = &outcome.doc.timeline.tracks[0].layers[0];
        assert_eq!((moved.start, moved.end), (0, 15));
    }

    #[test]
    fn 普通删除留下空档() {
        let original = doc(
            tb(30, 1),
            vec![layer("a", 0, 10, Some(0)), layer("b", 10, 25, Some(0))],
        );
        let outcome = remove(&original, "a", false);
        assert!(outcome.is_ok());
        let kept = &outcome.doc.timeline.tracks[0].layers[0];
        assert_eq!(
            (kept.start, kept.end),
            (10, 25),
            "不留空档的删除就不是普通删除了"
        );
    }

    #[test]
    fn 移动撞上别的元素要整体不生效() {
        let original = doc(
            tb(30, 1),
            vec![layer("a", 0, 10, Some(0)), layer("b", 100, 110, Some(0))],
        );
        let outcome = move_layer(&original, "b", 5, None);
        assert!(!outcome.is_ok(), "重叠必须被拦住");
        assert!(
            outcome
                .issues
                .iter()
                .any(|issue| issue.code == "layer_overlap")
        );
        // **原样还回来**：不能留下"b 已经挪过去了"这种半改状态。
        assert_eq!(outcome.doc.timeline.tracks[0].layers[1].start, 100);
    }

    #[test]
    fn 修剪入点保持画面_出点保持起点() {
        let original = doc(tb(30, 1), vec![layer("c", 0, 30, Some(0))]);
        // 入点推到 10：起点变成 10，源内起点推进 20（30->60 是两步一帧）
        let trimmed = trim(&original, "c", TrimEdge::In, 10);
        assert!(trimmed.is_ok(), "{:?}", trimmed.issues);
        let layer = &trimmed.doc.timeline.tracks[0].layers[0];
        assert_eq!((layer.start, layer.end), (10, 30));
        assert_eq!(layer.source.as_ref().unwrap().source_in, 20);

        // 出点拉到 20：起点与源内起点都不动
        let out = trim(&original, "c", TrimEdge::Out, 20);
        assert!(out.is_ok());
        let layer = &out.doc.timeline.tracks[0].layers[0];
        assert_eq!((layer.start, layer.end), (0, 20));
        assert_eq!(layer.source.as_ref().unwrap().source_in, 0);
    }

    #[test]
    fn 改序列帧率要按时间重算所有序列帧号() {
        let mut original = doc(tb(30, 1), vec![layer("c", 0, 30, Some(7))]);
        original.timeline.markers.push(Marker {
            id: "m".to_string(),
            frame: 15,
            name: String::new(),
            color: None,
        });
        original.timeline.tracks[0].layers[0]
            .recorded
            .markers
            .push(Marker {
                id: "lm".to_string(),
                frame: 10,
                name: String::new(),
                color: None,
            });
        let outcome = set_sequence(&original, tb(60, 1), 1280, 720);
        assert!(outcome.is_ok(), "{:?}", outcome.issues);
        let layer = &outcome.doc.timeline.tracks[0].layers[0];
        assert_eq!(
            (layer.start, layer.end),
            (0, 60),
            "30 帧 @30fps = 1 秒 -> 60 帧 @60fps"
        );
        assert_eq!(
            layer.recorded.markers[0].frame, 20,
            "元素内标记也要按时间走"
        );
        assert_eq!(outcome.doc.timeline.markers[0].frame, 30);
        // **source_in 不动**：它是素材自己的帧号，与序列帧率无关。
        assert_eq!(layer.source.as_ref().unwrap().source_in, 7);
        assert_eq!(outcome.doc.render_hints.width, 1280);
    }

    #[test]
    fn 序列帧率不合法要整体不生效() {
        let original = doc(tb(30, 1), vec![layer("c", 0, 30, Some(0))]);
        let outcome = set_sequence(&original, tb(0, 1), 0, 0);
        assert!(!outcome.is_ok());
        assert_eq!(outcome.doc.timeline.timebase.num, 30, "不许改一半");
    }

    #[test]
    fn 插入引用会按起点排序并给唯一_id() {
        let original = doc(tb(30, 1), vec![layer("clip", 100, 110, Some(0))]);
        // 不给 id -> 按 asset id 生成，且必须避开已占用的 clip
        let outcome = insert_reference(
            &original,
            &InsertRequest {
                track_id: "v1".to_string(),
                asset_id: "clip".to_string(),
                at: 0,
                source_in: 0,
                length: 10,
                id: None,
            },
        );
        assert!(outcome.is_ok(), "{:?}", outcome.issues);
        assert_eq!(
            ids(&outcome),
            vec!["clip-2".to_string(), "clip".to_string()],
            "按起点排序"
        );
    }

    #[test]
    fn 插入到不存在的轨道要报错而不是新建() {
        let original = doc(tb(30, 1), vec![]);
        let outcome = insert_reference(
            &original,
            &InsertRequest {
                track_id: "nope".to_string(),
                asset_id: "clip".to_string(),
                at: 0,
                source_in: 0,
                length: 10,
                id: None,
            },
        );
        assert!(!outcome.is_ok());
        assert!(
            outcome
                .issues
                .iter()
                .any(|issue| issue.code == "no_such_track")
        );
    }

    #[test]
    fn 校验层的警告代码都在白名单里() {
        // is_ok() 靠白名单判断"不阻断的提示"。新加一种警告却忘了登记，
        // 会让一次成功的编辑被报成失败 —— 这条就是防它的。
        let mut original = doc(tb(30, 1), vec![layer("c", 0, 30, Some(0))]);
        original.assets.push(Asset {
            id: "unused".to_string(),
            ..clip_asset()
        });
        let issues = validate_project_doc(&original);
        assert!(issues.is_ok(), "只有警告时不该报错：{:?}", issues.errors);
        assert!(!issues.warnings.is_empty(), "这条测试要一个警告才有意义");
        for warning in &issues.warnings {
            assert!(
                WARNING_CODES.contains(&warning.code.as_str()),
                "未登记的警告代码：{}",
                warning.code
            );
        }
        for error in &issues.errors {
            assert!(
                !WARNING_CODES.contains(&error.code.as_str()),
                "错误被当成警告放行了：{}",
                error.code
            );
        }
    }

    #[test]
    fn 操作的_json_形状能往返() {
        let op = EditOp::Split {
            layer: "c".to_string(),
            at: 75,
        };
        let text = serde_json::to_string(&op).expect("能序列化");
        assert_eq!(text, "{\"op\":\"split\",\"layer\":\"c\",\"at\":75}");
        let back: EditOp = serde_json::from_str(&text).expect("能反序列化");
        assert_eq!(back, op);
        // 修剪的 edge 用 in / out 两个小写词。
        let trim_op = EditOp::Trim {
            layer: "c".to_string(),
            edge: TrimEdge::In,
            to: 3,
        };
        assert_eq!(
            serde_json::to_string(&trim_op).expect("能序列化"),
            "{\"op\":\"trim\",\"layer\":\"c\",\"edge\":\"in\",\"to\":3}"
        );
    }

    #[test]
    fn batch_applies_ops_in_order_and_returns_one_summary() {
        let original = doc(tb(30, 1), vec![layer("c", 0, 30, Some(0))]);
        let ops = vec![
            EditOp::Split {
                layer: "c".to_string(),
                at: 10,
            },
            EditOp::Trim {
                layer: "c-b".to_string(),
                edge: TrimEdge::Out,
                to: 20,
            },
        ];
        let outcome = apply(&original, &EditOp::Batch { ops });
        assert!(outcome.is_ok(), "{:?}", outcome.issues);
        assert_eq!(ids(&outcome), vec!["c".to_string(), "c-b".to_string()]);
        assert_eq!(outcome.doc.timeline.tracks[0].layers[1].end, 20);
        assert!(outcome.summary.contains("批量编辑（2 步）"));
    }

    #[test]
    fn batch_failure_leaves_document_untouched() {
        let original = doc(tb(30, 1), vec![layer("c", 0, 30, Some(0))]);
        let ops = vec![
            EditOp::Split {
                layer: "c".to_string(),
                at: 10,
            },
            EditOp::Split {
                layer: "missing".to_string(),
                at: 5,
            },
        ];
        let outcome = apply(&original, &EditOp::Batch { ops });
        assert!(!outcome.is_ok());
        assert_eq!(ids(&outcome), vec!["c".to_string()]);
        assert_eq!(outcome.doc, original);
        assert!(outcome.summary.contains("第 2 步失败"));
    }

    #[test]
    fn empty_batch_is_a_noop() {
        let original = doc(tb(30, 1), vec![layer("c", 0, 30, Some(0))]);
        let outcome = apply(&original, &EditOp::Batch { ops: Vec::new() });
        assert!(outcome.is_ok(), "{:?}", outcome.issues);
        assert_eq!(outcome.doc, original);
        assert_eq!(outcome.summary, "批量编辑（0 步）");
    }

    #[test]
    fn batch_serializes_as_tagged_ops() {
        let op = EditOp::Batch {
            ops: vec![EditOp::Split {
                layer: "c".to_string(),
                at: 75,
            }],
        };
        let value = serde_json::to_value(&op).expect("能序列化");
        assert_eq!(value["op"], "batch");
        assert_eq!(value["ops"][0]["op"], "split");
        let back: EditOp = serde_json::from_value(value).expect("能反序列化");
        assert_eq!(back, op);
    }

    // ---- N2 核心剪辑：RippleTrim / Roll / Slip / Slide ----

    /// 再加一条轨道（用来证明这些 op 只动同轨）。
    fn with_second_track(mut original: ProjectDoc, layers: Vec<Layer>) -> ProjectDoc {
        let mut track = original.timeline.tracks[0].clone();
        track.id = "v2".to_string();
        track.layers = layers;
        original.timeline.tracks.push(track);
        original
    }

    fn doc_bytes(doc: &ProjectDoc) -> Vec<u8> {
        serde_json::to_vec(doc).expect("文档能序列化")
    }

    fn assert_valid(doc: &ProjectDoc, context: &str) {
        let issues = validate_project_doc(doc);
        assert!(issues.is_ok(), "{context}: {:?}", issues.errors);
        for track in &doc.timeline.tracks {
            for layer in &track.layers {
                assert!(
                    layer.end > layer.start,
                    "{context}: {} 的时长必须 > 0",
                    layer.id
                );
                if let Some(source) = &layer.source {
                    assert!(
                        source.source_in >= 0,
                        "{context}: {} 的 source_in 必须 >= 0",
                        layer.id
                    );
                }
            }
            let mut spans: Vec<(Frame, Frame)> = track
                .layers
                .iter()
                .map(|layer| (layer.start, layer.end))
                .collect();
            spans.sort();
            for pair in spans.windows(2) {
                assert!(pair[0].1 <= pair[1].0, "{context}: 同轨重叠 {pair:?}");
            }
        }
    }

    /// 每条 fixture 都走一遍 apply → History undo → redo，**逐字节**比对。
    fn assert_apply_undo_redo_bytes(original: &ProjectDoc, op: &EditOp) -> ProjectDoc {
        let outcome = apply(original, op);
        assert!(outcome.is_ok(), "{op:?}: {:?}", outcome.issues);
        let before = doc_bytes(original);
        let after = doc_bytes(&outcome.doc);
        let mut history = crate::history::History::new(8);
        history.push("N2", original.clone());
        let undone = history.undo(outcome.doc.clone()).expect("应当有可退的");
        assert_eq!(
            doc_bytes(&undone.doc),
            before,
            "{op:?}: undo 后必须逐字节回到 before"
        );
        let redone = history.redo(undone.doc.clone()).expect("应当有可重做的");
        assert_eq!(
            doc_bytes(&redone.doc),
            after,
            "{op:?}: redo 后必须逐字节回到 after"
        );
        assert_eq!(history.depth(), 1);
        assert_eq!(history.redo_depth(), 0);
        outcome.doc
    }

    #[test]
    fn 波纹修剪出点把同轨后面元素整体左移() {
        let original = doc(
            tb(30, 1),
            vec![
                layer("a", 0, 10, Some(0)),
                layer("b", 10, 20, Some(0)),
                layer("c", 20, 30, Some(0)),
            ],
        );
        let outcome = ripple_trim(&original, "a", TrimEdge::Out, 6);
        assert!(outcome.is_ok(), "{:?}", outcome.issues);
        let layers = &outcome.doc.timeline.tracks[0].layers;
        assert_eq!((layers[0].start, layers[0].end), (0, 6));
        assert_eq!((layers[1].start, layers[1].end), (6, 16));
        assert_eq!((layers[2].start, layers[2].end), (16, 26));
        assert_eq!(layers[0].source.as_ref().unwrap().source_in, 0);
        assert_eq!(layers[1].source.as_ref().unwrap().source_in, 0);
        assert_valid(&outcome.doc, "ripple trim out");
    }

    #[test]
    fn 波纹修剪入点让本层留在原起点_后面的元素跟着合上空档() {
        let original = doc(
            tb(30, 1),
            vec![
                layer("a", 0, 10, Some(0)),
                layer("b", 10, 20, Some(0)),
                layer("c", 20, 30, Some(0)),
            ],
        );
        let outcome = ripple_trim(&original, "a", TrimEdge::In, 3);
        assert!(outcome.is_ok(), "{:?}", outcome.issues);
        let layers = &outcome.doc.timeline.tracks[0].layers;
        assert_eq!((layers[0].start, layers[0].end), (0, 7));
        assert_eq!(
            layers[0].source.as_ref().unwrap().source_in,
            6,
            "3 时间线帧 = 6 素材帧"
        );
        assert_eq!((layers[1].start, layers[1].end), (7, 17));
        assert_eq!((layers[2].start, layers[2].end), (17, 27));
        assert_valid(&outcome.doc, "ripple trim in");
    }

    #[test]
    fn 波纹修剪延长出点把后面元素整体右推() {
        let original = doc(
            tb(30, 1),
            vec![layer("a", 0, 10, Some(0)), layer("b", 10, 20, Some(0))],
        );
        let outcome = ripple_trim(&original, "a", TrimEdge::Out, 15);
        assert!(outcome.is_ok(), "{:?}", outcome.issues);
        let layers = &outcome.doc.timeline.tracks[0].layers;
        assert_eq!((layers[0].start, layers[0].end), (0, 15));
        assert_eq!((layers[1].start, layers[1].end), (15, 25));
        assert_valid(&outcome.doc, "ripple trim extend");
    }

    #[test]
    fn 波纹修剪只动同轨_别的轨道逐字节不变() {
        let original = with_second_track(
            doc(
                tb(30, 1),
                vec![layer("a", 0, 10, Some(0)), layer("b", 10, 20, Some(0))],
            ),
            vec![layer("x", 0, 10, Some(0)), layer("y", 10, 20, Some(0))],
        );
        let outcome = ripple_trim(&original, "a", TrimEdge::Out, 5);
        assert!(outcome.is_ok(), "{:?}", outcome.issues);
        assert_eq!(outcome.doc.timeline.tracks[1], original.timeline.tracks[1]);
    }

    #[test]
    fn 波纹修剪失败时文档逐字节不变() {
        let original = doc(
            tb(30, 1),
            vec![layer("a", 0, 10, Some(0)), layer("b", 10, 20, Some(0))],
        );
        for (edge, to) in [
            (TrimEdge::Out, 0),
            (TrimEdge::Out, -1),
            (TrimEdge::In, 10),
            (TrimEdge::In, 20),
        ] {
            let outcome = ripple_trim(&original, "a", edge, to);
            assert!(!outcome.is_ok(), "edge={edge:?} to={to} 不该成功");
            assert_eq!(doc_bytes(&outcome.doc), doc_bytes(&original));
        }
        let missing = ripple_trim(&original, "missing", TrimEdge::Out, 5);
        assert!(!missing.is_ok());
        assert_eq!(doc_bytes(&missing.doc), doc_bytes(&original));
    }

    #[test]
    fn roll移动切点_总时长守恒且右层源帧接续() {
        let original = doc(
            tb(30, 1),
            vec![layer("a", 0, 10, Some(0)), layer("b", 10, 30, Some(20))],
        );
        let outcome = roll(&original, "a", 6);
        assert!(outcome.is_ok(), "{:?}", outcome.issues);
        let layers = &outcome.doc.timeline.tracks[0].layers;
        assert_eq!((layers[0].start, layers[0].end), (0, 6));
        assert_eq!((layers[1].start, layers[1].end), (6, 30));
        assert_eq!(layers[0].source.as_ref().unwrap().source_in, 0);
        assert_eq!(
            layers[1].source.as_ref().unwrap().source_in,
            12,
            "左移 4 时间线帧 = 素材 -8"
        );
        let total: Frame = layers.iter().map(|layer| layer.duration()).sum();
        assert_eq!(total, 30, "roll 前后两层总时长守恒");
        assert_eq!(layers[0].end, layers[1].start, "切点两边仍贴着");
        assert_valid(&outcome.doc, "roll left");
    }

    #[test]
    fn roll往右移_左层变长右层变短() {
        let original = doc(
            tb(30, 1),
            vec![layer("a", 0, 10, Some(0)), layer("b", 10, 30, Some(20))],
        );
        let outcome = roll(&original, "a", 20);
        assert!(outcome.is_ok(), "{:?}", outcome.issues);
        let layers = &outcome.doc.timeline.tracks[0].layers;
        assert_eq!((layers[0].start, layers[0].end), (0, 20));
        assert_eq!((layers[1].start, layers[1].end), (20, 30));
        assert_eq!(layers[1].source.as_ref().unwrap().source_in, 40);
        let total: Frame = layers.iter().map(|layer| layer.duration()).sum();
        assert_eq!(total, 30);
        assert_valid(&outcome.doc, "roll right");
    }

    #[test]
    fn roll只接受同轨紧邻的两层() {
        let gapped = doc(
            tb(30, 1),
            vec![layer("a", 0, 10, Some(0)), layer("b", 12, 30, Some(20))],
        );
        let outcome = roll(&gapped, "a", 5);
        assert!(!outcome.is_ok());
        assert!(
            outcome
                .issues
                .iter()
                .any(|issue| issue.code == "roll_needs_adjacent_layers")
        );
        assert_eq!(doc_bytes(&outcome.doc), doc_bytes(&gapped));

        let last = doc(tb(30, 1), vec![layer("a", 0, 10, Some(0))]);
        let outcome = roll(&last, "a", 5);
        assert!(!outcome.is_ok());
        assert!(
            outcome
                .issues
                .iter()
                .any(|issue| issue.code == "roll_needs_adjacent_layers")
        );
        assert_eq!(doc_bytes(&outcome.doc), doc_bytes(&last));

        let original = doc(
            tb(30, 1),
            vec![layer("a", 0, 10, Some(0)), layer("b", 10, 30, Some(20))],
        );
        for to in [0, 30, -1, 40] {
            let outcome = roll(&original, "a", to);
            assert!(!outcome.is_ok(), "切点 {to} 越界还不拒绝？");
            assert!(
                outcome
                    .issues
                    .iter()
                    .any(|issue| issue.code == "roll_out_of_bounds")
            );
            assert_eq!(doc_bytes(&outcome.doc), doc_bytes(&original));
        }
    }

    #[test]
    fn roll只动同轨_并且越出素材范围时整体不生效() {
        let mut original = with_second_track(
            doc(
                tb(30, 1),
                vec![layer("a", 0, 10, Some(0)), layer("b", 10, 20, Some(0))],
            ),
            vec![layer("x", 0, 10, Some(0))],
        );
        original.assets[0].frame_count = Some(25);
        assert!(
            validate_project_doc(&original).is_ok(),
            "fixture 本身必须合法"
        );
        let outcome = roll(&original, "a", 15);
        assert!(!outcome.is_ok());
        assert!(
            outcome
                .issues
                .iter()
                .any(|issue| issue.code == "source_range_exceeded")
        );
        assert_eq!(doc_bytes(&outcome.doc), doc_bytes(&original));

        let ok = roll(&original, "a", 12);
        assert!(ok.is_ok(), "{:?}", ok.issues);
        assert_eq!(ok.doc.timeline.tracks[1], original.timeline.tracks[1]);
    }

    #[test]
    fn slip只改source_in_位置与时长不变() {
        let original = doc(tb(30, 1), vec![layer("c", 10, 40, Some(30))]);
        let outcome = slip(&original, "c", 5);
        assert!(outcome.is_ok(), "{:?}", outcome.issues);
        let after = &outcome.doc.timeline.tracks[0].layers[0];
        assert_eq!((after.start, after.end), (10, 40));
        assert_eq!(
            after.source.as_ref().unwrap().source_in,
            40,
            "5 时间线帧 = 10 素材帧"
        );
        let mut expected = original.clone();
        expected.timeline.tracks[0].layers[0]
            .source
            .as_mut()
            .unwrap()
            .source_in = 40;
        assert_eq!(outcome.doc, expected, "除 source_in 外一个字段都不许变");

        let backward = slip(&original, "c", -5);
        assert!(backward.is_ok(), "{:?}", backward.issues);
        assert_eq!(
            backward.doc.timeline.tracks[0].layers[0]
                .source
                .as_ref()
                .unwrap()
                .source_in,
            20
        );
    }

    #[test]
    fn slip换算带上source_rate() {
        let mut original = doc(tb(30, 1), vec![layer("c", 0, 10, Some(0))]);
        original.timeline.tracks[0].layers[0]
            .source
            .as_mut()
            .unwrap()
            .source_rate = 2.0;
        let outcome = slip(&original, "c", 5);
        assert!(outcome.is_ok(), "{:?}", outcome.issues);
        assert_eq!(
            outcome.doc.timeline.tracks[0].layers[0]
                .source
                .as_ref()
                .unwrap()
                .source_in,
            20,
            "5 时间线帧 × 2 倍速 × (60/30) = 20 素材帧"
        );
    }

    #[test]
    fn slip越出素材范围或没有素材时整体不生效() {
        let original = doc(tb(30, 1), vec![layer("c", 10, 40, Some(30))]);
        let negative = slip(&original, "c", -20);
        assert!(!negative.is_ok());
        assert!(
            negative
                .issues
                .iter()
                .any(|issue| issue.code == "slip_out_of_source")
        );
        assert_eq!(doc_bytes(&negative.doc), doc_bytes(&original));

        let beyond = slip(&original, "c", 400);
        assert!(!beyond.is_ok());
        assert_eq!(doc_bytes(&beyond.doc), doc_bytes(&original));

        let no_source = doc(tb(30, 1), vec![layer("c", 0, 10, None)]);
        let outcome = slip(&no_source, "c", 1);
        assert!(!outcome.is_ok());
        assert!(
            outcome
                .issues
                .iter()
                .any(|issue| issue.code == "slip_needs_source")
        );
        assert_eq!(doc_bytes(&outcome.doc), doc_bytes(&no_source));
    }

    #[test]
    fn slide平移选中层并把delta分摊给前后紧邻层() {
        let original = doc(
            tb(30, 1),
            vec![
                layer("a", 0, 10, Some(0)),
                layer("b", 10, 20, Some(100)),
                layer("c", 20, 30, Some(200)),
            ],
        );
        let outcome = slide(&original, "b", 3);
        assert!(outcome.is_ok(), "{:?}", outcome.issues);
        let layers = &outcome.doc.timeline.tracks[0].layers;
        assert_eq!((layers[0].start, layers[0].end), (0, 13));
        assert_eq!((layers[1].start, layers[1].end), (13, 23));
        assert_eq!((layers[2].start, layers[2].end), (23, 30));
        assert_eq!(layers[1].source.as_ref().unwrap().source_in, 100);
        assert_eq!(layers[2].source.as_ref().unwrap().source_in, 206);
        assert_eq!(layers[0].source.as_ref().unwrap().source_in, 0);
        let total: Frame = layers.iter().map(|layer| layer.duration()).sum();
        assert_eq!(total, 30, "三层总时长不变");
        assert_valid(&outcome.doc, "slide right");
    }

    #[test]
    fn slide左移_前层变短后层变长() {
        let original = doc(
            tb(30, 1),
            vec![
                layer("a", 0, 10, Some(0)),
                layer("b", 10, 20, Some(100)),
                layer("c", 20, 30, Some(200)),
            ],
        );
        let outcome = slide(&original, "b", -2);
        assert!(outcome.is_ok(), "{:?}", outcome.issues);
        let layers = &outcome.doc.timeline.tracks[0].layers;
        assert_eq!((layers[0].start, layers[0].end), (0, 8));
        assert_eq!((layers[1].start, layers[1].end), (8, 18));
        assert_eq!((layers[2].start, layers[2].end), (18, 30));
        assert_eq!(layers[2].source.as_ref().unwrap().source_in, 196);
        assert_eq!(layers[1].source.as_ref().unwrap().source_in, 100);
        assert_valid(&outcome.doc, "slide left");
    }

    #[test]
    fn slide要求两侧紧邻且容得下delta() {
        let original = doc(
            tb(30, 1),
            vec![
                layer("a", 0, 10, Some(0)),
                layer("b", 10, 20, Some(100)),
                layer("c", 20, 30, Some(200)),
            ],
        );
        for by in [10, -10, 30] {
            let outcome = slide(&original, "b", by);
            assert!(!outcome.is_ok(), "by={by} 应当越界");
            assert!(
                outcome
                    .issues
                    .iter()
                    .any(|issue| issue.code == "slide_out_of_bounds")
            );
            assert_eq!(doc_bytes(&outcome.doc), doc_bytes(&original));
        }

        let gapped = doc(
            tb(30, 1),
            vec![
                layer("a", 0, 10, Some(0)),
                layer("b", 12, 22, Some(100)),
                layer("c", 22, 32, Some(200)),
            ],
        );
        let outcome = slide(&gapped, "b", 1);
        assert!(!outcome.is_ok());
        assert!(
            outcome
                .issues
                .iter()
                .any(|issue| issue.code == "slide_needs_adjacent_layers")
        );
        assert_eq!(doc_bytes(&outcome.doc), doc_bytes(&gapped));

        let edge = doc(
            tb(30, 1),
            vec![layer("a", 0, 10, Some(0)), layer("b", 10, 20, Some(100))],
        );
        let outcome = slide(&edge, "b", 1);
        assert!(!outcome.is_ok());
        assert!(
            outcome
                .issues
                .iter()
                .any(|issue| issue.code == "slide_needs_adjacent_layers")
        );
        assert_eq!(doc_bytes(&outcome.doc), doc_bytes(&edge));

        let mut low_source = original.clone();
        low_source.timeline.tracks[0].layers[2]
            .source
            .as_mut()
            .unwrap()
            .source_in = 0;
        let outcome = slide(&low_source, "b", -2);
        assert!(!outcome.is_ok());
        assert!(
            outcome
                .issues
                .iter()
                .any(|issue| issue.code == "slide_out_of_source")
        );
        assert_eq!(doc_bytes(&outcome.doc), doc_bytes(&low_source));
    }

    #[test]
    fn n2新op的json形状能往返() {
        let cases = [
            (
                EditOp::RippleTrim {
                    layer: "c".to_string(),
                    edge: TrimEdge::In,
                    to: 3,
                },
                "{\"op\":\"ripple_trim\",\"layer\":\"c\",\"edge\":\"in\",\"to\":3}",
            ),
            (
                EditOp::Roll {
                    layer: "c".to_string(),
                    to: 5,
                },
                "{\"op\":\"roll\",\"layer\":\"c\",\"to\":5}",
            ),
            (
                EditOp::Slip {
                    layer: "c".to_string(),
                    by: -2,
                },
                "{\"op\":\"slip\",\"layer\":\"c\",\"by\":-2}",
            ),
            (
                EditOp::Slide {
                    layer: "c".to_string(),
                    by: 2,
                },
                "{\"op\":\"slide\",\"layer\":\"c\",\"by\":2}",
            ),
        ];
        for (op, want) in cases {
            let text = serde_json::to_string(&op).expect("能序列化");
            assert_eq!(text, want);
            let back: EditOp = serde_json::from_str(&text).expect("能反序列化");
            assert_eq!(back, op);
        }
    }

    #[test]
    fn apply分派四个n2变体() {
        let original = doc(
            tb(30, 1),
            vec![
                layer("a", 0, 10, Some(0)),
                layer("b", 10, 20, Some(20)),
                layer("c", 20, 30, Some(40)),
            ],
        );
        let rolled = apply(
            &original,
            &EditOp::Roll {
                layer: "a".to_string(),
                to: 5,
            },
        );
        assert!(rolled.is_ok(), "{:?}", rolled.issues);
        assert_eq!(rolled.doc.timeline.tracks[0].layers[0].end, 5);
        let slipped = apply(
            &original,
            &EditOp::Slip {
                layer: "b".to_string(),
                by: 1,
            },
        );
        assert!(slipped.is_ok(), "{:?}", slipped.issues);
        assert_eq!(
            slipped.doc.timeline.tracks[0].layers[1]
                .source
                .as_ref()
                .unwrap()
                .source_in,
            22
        );
        let slid = apply(
            &original,
            &EditOp::Slide {
                layer: "b".to_string(),
                by: 1,
            },
        );
        assert!(slid.is_ok(), "{:?}", slid.issues);
        assert_eq!(slid.doc.timeline.tracks[0].layers[1].start, 11);
        let rippled = apply(
            &original,
            &EditOp::RippleTrim {
                layer: "a".to_string(),
                edge: TrimEdge::Out,
                to: 8,
            },
        );
        assert!(rippled.is_ok(), "{:?}", rippled.issues);
        assert_eq!(rippled.doc.timeline.tracks[0].layers[1].start, 8);
    }

    #[test]
    fn n2四个op的fixture_apply_undo_redo逐字节() {
        let base = doc(
            tb(30, 1),
            vec![
                layer("a", 0, 10, Some(0)),
                layer("b", 10, 20, Some(30)),
                layer("c", 20, 30, Some(60)),
            ],
        );
        let cases = [
            EditOp::RippleTrim {
                layer: "a".to_string(),
                edge: TrimEdge::Out,
                to: 6,
            },
            EditOp::RippleTrim {
                layer: "a".to_string(),
                edge: TrimEdge::In,
                to: 3,
            },
            EditOp::Roll {
                layer: "a".to_string(),
                to: 7,
            },
            EditOp::Slip {
                layer: "b".to_string(),
                by: 5,
            },
            EditOp::Slide {
                layer: "b".to_string(),
                by: 2,
            },
        ];
        for op in &cases {
            let after = assert_apply_undo_redo_bytes(&base, op);
            assert_ne!(
                doc_bytes(&after),
                doc_bytes(&base),
                "{op:?} 必须真的改了文档"
            );
        }
    }

    // ===== N3：schema 属性与关键帧 =====

    fn with_gaussian(mut value: Layer, radius: f32) -> Layer {
        value.effects = vec![crate::schema::Effect {
            kind: "gaussian_blur".to_string(),
            params: std::collections::BTreeMap::from([(
                "radius".to_string(),
                crate::schema::ParamValue::from(radius),
            )]),
            ..Default::default()
        }];
        value
    }

    #[test]
    fn n3_set_props_写入图层属性与特效参数并逐字节undo_redo() {
        let base = doc(
            tb(30, 1),
            vec![with_gaussian(layer("c", 0, 30, Some(0)), 4.0)],
        );
        let cases = [
            EditOp::SetProps {
                layer: "c".to_string(),
                path: "opacity".to_string(),
                value: 0.4.into(),
            },
            EditOp::SetProps {
                layer: "c".to_string(),
                path: "x".to_string(),
                value: 12.0.into(),
            },
            EditOp::SetProps {
                layer: "c".to_string(),
                path: "y".to_string(),
                value: (-8.0).into(),
            },
            EditOp::SetProps {
                layer: "c".to_string(),
                path: "scale".to_string(),
                value: 0.5.into(),
            },
            EditOp::SetProps {
                layer: "c".to_string(),
                path: "rotation".to_string(),
                value: 15.0.into(),
            },
            EditOp::SetProps {
                layer: "c".to_string(),
                path: "corner_radius".to_string(),
                value: 4.0.into(),
            },
            EditOp::SetProps {
                layer: "c".to_string(),
                path: "effect.0.radius".to_string(),
                value: 8.0.into(),
            },
        ];
        for op in &cases {
            let after = assert_apply_undo_redo_bytes(&base, op);
            assert_ne!(
                doc_bytes(&after),
                doc_bytes(&base),
                "{op:?} 必须真的改了文档"
            );
        }
        let out = apply(&base, &cases[0]);
        assert_eq!(out.doc.timeline.tracks[0].layers[0].opacity, 0.4);
        let out = apply(&base, &cases[3]);
        assert_eq!(out.doc.timeline.tracks[0].layers[0].transform.scale, 0.5);
        let out = apply(&base, &cases[6]);
        assert_eq!(
            out.doc.timeline.tracks[0].layers[0].effects[0].params["radius"].as_f32(),
            Some(8.0)
        );
    }

    #[test]
    fn n3_set_props_越界未知路径非有限数都拒绝且doc不变() {
        let base = doc(
            tb(30, 1),
            vec![with_gaussian(layer("c", 0, 30, Some(0)), 4.0)],
        );
        let before = doc_bytes(&base);
        let cases: [(&str, &str, f32, &str); 9] = [
            ("c", "opacity", 1.5, "prop_out_of_range"),
            ("c", "scale", 0.0, "prop_out_of_range"),
            ("c", "effect.0.radius", 99.0, "prop_out_of_range"),
            ("c", "effect.0.radius", f32::NAN, "prop_out_of_range"),
            ("c", "nope", 1.0, "unknown_prop_path"),
            ("c", "effect.0.nope", 1.0, "unknown_prop_path"),
            ("c", "effect.9.radius", 1.0, "unknown_prop_path"),
            ("c", "gain", 2.0, "unknown_prop_path"),
            ("missing", "opacity", 0.5, "unknown_layer"),
        ];
        for (layer_id, path, value, code) in cases {
            let outcome = apply(
                &base,
                &EditOp::SetProps {
                    layer: layer_id.to_string(),
                    path: path.to_string(),
                    value: value.into(),
                },
            );
            assert!(!outcome.is_ok(), "{path}={value} 不该被接受");
            assert!(
                outcome.issues.iter().any(|issue| issue.code == code),
                "{path}={value} 期望 {code}，得到 {:?}",
                outcome.issues
            );
            assert_eq!(doc_bytes(&outcome.doc), before, "拒绝时 doc 必须逐字节不变");
        }
    }

    #[test]
    fn n3_set_props_audio_gain不设上界() {
        let mut base = doc(tb(30, 1), vec![layer("a", 0, 30, Some(0))]);
        base.assets[0].kind = AssetKind::Audio;
        let out = apply(
            &base,
            &EditOp::SetProps {
                layer: "a".to_string(),
                path: "gain".to_string(),
                value: 12.0.into(),
            },
        );
        assert!(out.is_ok(), "{:?}", out.issues);
        assert_eq!(out.doc.timeline.tracks[0].layers[0].gain, 12.0);
        let neg = apply(
            &base,
            &EditOp::SetProps {
                layer: "a".to_string(),
                path: "gain".to_string(),
                value: (-1.0).into(),
            },
        );
        assert!(
            neg.issues
                .iter()
                .any(|issue| issue.code == "prop_out_of_range")
        );
        // audio 不暴露视频属性（ElementTypeSpec.props 是白名单）
        let opacity = apply(
            &base,
            &EditOp::SetProps {
                layer: "a".to_string(),
                path: "opacity".to_string(),
                value: 0.5.into(),
            },
        );
        assert!(
            opacity
                .issues
                .iter()
                .any(|issue| issue.code == "unknown_prop_path")
        );
    }

    #[test]
    fn n3_set_props_整数参数拒绝小数() {
        // noise 的 seed 是 ParamType::Int；范围 0..=4096 内的小数 1.5 也非法。
        // 用无素材的调整层：有素材的层挂 ColorMask 会被 effect_would_be_ignored 拦。
        let mut noise = layer("c", 0, 30, None);
        noise.effects = vec![crate::schema::Effect {
            kind: "noise".to_string(),
            params: std::collections::BTreeMap::from([
                ("amount".to_string(), crate::schema::ParamValue::from(0.35)),
                ("seed".to_string(), crate::schema::ParamValue::from(3.0)),
            ]),
            ..Default::default()
        }];
        let base = doc(tb(30, 1), vec![noise]);
        let before = doc_bytes(&base);
        let bad = apply(
            &base,
            &EditOp::SetProps {
                layer: "c".to_string(),
                path: "effect.0.seed".to_string(),
                value: 1.5.into(),
            },
        );
        assert!(!bad.is_ok(), "seed=1.5 不该被接受：{:?}", bad.issues);
        assert!(
            bad.issues
                .iter()
                .any(|issue| issue.code == "prop_not_integer"),
            "{:?}",
            bad.issues
        );
        assert_eq!(doc_bytes(&bad.doc), before, "拒绝时 doc 必须逐字节不变");

        let good = apply(
            &base,
            &EditOp::SetProps {
                layer: "c".to_string(),
                path: "effect.0.seed".to_string(),
                value: 5.0.into(),
            },
        );
        assert!(good.is_ok(), "{:?}", good.issues);
        assert_eq!(
            good.doc.timeline.tracks[0].layers[0].effects[0].params["seed"].as_f32(),
            Some(5.0)
        );
    }

    #[test]
    fn n3_set_keyframes_新增改删与undo_roundtrip() {
        // layer 起点 100：frame 必须相对层内（0..30），不是绝对帧号。
        let base = doc(
            tb(30, 1),
            vec![with_gaussian(layer("c", 100, 130, Some(0)), 4.0)],
        );
        let curve = vec![
            Keyframe {
                frame: 0,
                target: "opacity".to_string(),
                value: 0.0,
                easing: Easing::Linear,
            },
            Keyframe {
                frame: 29,
                target: "opacity".to_string(),
                value: 1.0,
                easing: Easing::EaseInOut,
            },
        ];
        let add = EditOp::SetKeyframes {
            layer: "c".to_string(),
            target: "opacity".to_string(),
            keyframes: curve.clone(),
        };
        let after = assert_apply_undo_redo_bytes(&base, &add);
        assert_eq!(after.timeline.tracks[0].layers[0].keyframes.len(), 2);
        assert_eq!(after.timeline.tracks[0].layers[0].keyframes[1].frame, 29);

        // golden：编辑后求值器在层内帧上真的按这条曲线算（端点 + ease_in_out 中间帧）。
        let layer_after = &after.timeline.tracks[0].layers[0];
        let sample = |frame: Frame| {
            crate::curve::channel_from(
                layer_after.opacity,
                &layer_after.keyframes,
                "opacity",
                frame,
            )
        };
        assert_eq!(sample(0), 0.0);
        assert_eq!(sample(29), 1.0);
        let mid = 14;
        let want = Easing::EaseInOut.apply(mid as f32 / 29.0);
        assert!(
            (sample(mid) - want).abs() < 1e-6,
            "mid={} want={want}",
            sample(mid)
        );

        // 改值 / 改缓动（同 target 整条替换）
        let changed = vec![
            Keyframe {
                frame: 0,
                target: "opacity".to_string(),
                value: 0.2,
                easing: Easing::Linear,
            },
            Keyframe {
                frame: 10,
                target: "opacity".to_string(),
                value: 0.9,
                easing: Easing::BackOut,
            },
        ];
        let change = EditOp::SetKeyframes {
            layer: "c".to_string(),
            target: "opacity".to_string(),
            keyframes: changed,
        };
        let after_change = assert_apply_undo_redo_bytes(&after, &change);
        assert_eq!(
            after_change.timeline.tracks[0].layers[0].keyframes[1].easing,
            Easing::BackOut
        );

        // 另一个 target 的曲线不能被整条替换掉
        let x_curve = vec![Keyframe {
            frame: 5,
            target: "x".to_string(),
            value: 20.0,
            easing: Easing::Linear,
        }];
        let add_x = EditOp::SetKeyframes {
            layer: "c".to_string(),
            target: "x".to_string(),
            keyframes: x_curve,
        };
        let both = assert_apply_undo_redo_bytes(&after_change, &add_x);
        assert_eq!(both.timeline.tracks[0].layers[0].keyframes.len(), 3);
        // 再改 opacity 只动 opacity
        let opacity_again = EditOp::SetKeyframes {
            layer: "c".to_string(),
            target: "opacity".to_string(),
            keyframes: vec![Keyframe {
                frame: 1,
                target: "opacity".to_string(),
                value: 0.5,
                easing: Easing::Linear,
            }],
        };
        let trimmed = apply(&both, &opacity_again);
        assert!(trimmed.is_ok(), "{:?}", trimmed.issues);
        assert_eq!(trimmed.doc.timeline.tracks[0].layers[0].keyframes.len(), 2);
        assert!(
            trimmed.doc.timeline.tracks[0].layers[0]
                .keyframes
                .iter()
                .any(|key| key.target == "x")
        );

        // 空列表 = 删除该 target 的曲线
        let clear = EditOp::SetKeyframes {
            layer: "c".to_string(),
            target: "opacity".to_string(),
            keyframes: vec![],
        };
        let cleared = assert_apply_undo_redo_bytes(&both, &clear);
        assert!(
            cleared.timeline.tracks[0].layers[0]
                .keyframes
                .iter()
                .all(|key| key.target != "opacity")
        );

        // 特效参数也可挂关键帧（effect.<i>.<param>）
        let radius_curve = vec![
            Keyframe {
                frame: 0,
                target: "effect.0.radius".to_string(),
                value: 0.0,
                easing: Easing::Linear,
            },
            Keyframe {
                frame: 20,
                target: "effect.0.radius".to_string(),
                value: 12.0,
                easing: Easing::EaseOut,
            },
        ];
        let radius = EditOp::SetKeyframes {
            layer: "c".to_string(),
            target: "effect.0.radius".to_string(),
            keyframes: radius_curve,
        };
        let with_radius = assert_apply_undo_redo_bytes(&base, &radius);
        assert_eq!(with_radius.timeline.tracks[0].layers[0].keyframes.len(), 2);
    }

    #[test]
    fn n3_set_keyframes_effect参数缺省时先物化_param_default() {
        let mut base = doc(
            tb(30, 1),
            vec![with_gaussian(layer("c", 0, 30, Some(0)), 4.0)],
        );
        base.timeline.tracks[0].layers[0].effects[0].params.clear();
        let op = EditOp::SetKeyframes {
            layer: "c".to_string(),
            target: "effect.0.radius".to_string(),
            keyframes: vec![Keyframe {
                frame: 0,
                target: "effect.0.radius".to_string(),
                value: 8.0,
                easing: Easing::Linear,
            }],
        };
        let out = assert_apply_undo_redo_bytes(&base, &op);
        assert_eq!(
            out.timeline.tracks[0].layers[0].effects[0].params["radius"].as_f32(),
            Some(0.0)
        );
        assert_eq!(out.timeline.tracks[0].layers[0].keyframes.len(), 1);
    }

    #[test]
    fn n3_set_keyframes_拒绝越界帧重复帧未知target与不可动画target() {
        let mut base = doc(tb(30, 1), vec![layer("c", 100, 130, None)]);
        base.timeline.tracks[0].layers[0].effects = vec![crate::schema::Effect {
            kind: "noise".to_string(),
            params: std::collections::BTreeMap::from([
                ("amount".to_string(), crate::schema::ParamValue::from(0.5)),
                ("seed".to_string(), crate::schema::ParamValue::from(1.0)),
            ]),
            ..Default::default()
        }];
        let before = doc_bytes(&base);
        let good = Keyframe {
            frame: 0,
            target: "opacity".to_string(),
            value: 0.5,
            easing: Easing::Linear,
        };
        let cases: [(Vec<Keyframe>, &str); 6] = [
            (
                vec![Keyframe {
                    frame: -1,
                    ..good.clone()
                }],
                "keyframe_out_of_clip",
            ),
            (
                vec![Keyframe {
                    frame: 30,
                    ..good.clone()
                }],
                "keyframe_out_of_clip",
            ),
            (
                vec![
                    good.clone(),
                    Keyframe {
                        frame: 0,
                        value: 0.9,
                        ..good.clone()
                    },
                ],
                "duplicate_keyframe_frame",
            ),
            (
                vec![Keyframe {
                    frame: 0,
                    value: 1.5,
                    ..good.clone()
                }],
                "keyframe_value_out_of_range",
            ),
            (vec![good.clone()], "unknown_keyframe_target"),
            (vec![good.clone()], "keyframe_target_not_animatable"),
        ];
        let targets = [
            "opacity",
            "opacity",
            "opacity",
            "opacity",
            "nope",
            "effect.0.seed",
        ];
        for (index, (keyframes, code)) in cases.into_iter().enumerate() {
            let outcome = apply(
                &base,
                &EditOp::SetKeyframes {
                    layer: "c".to_string(),
                    target: targets[index].to_string(),
                    keyframes,
                },
            );
            assert!(!outcome.is_ok(), "{} 不该被接受", targets[index]);
            assert!(
                outcome.issues.iter().any(|issue| issue.code == code),
                "{} 期望 {code}，得到 {:?}",
                targets[index],
                outcome.issues
            );
            assert_eq!(doc_bytes(&outcome.doc), before, "拒绝时 doc 必须逐字节不变");
        }
    }

    #[test]
    fn n3_new_op的json形状能往返() {
        let op = EditOp::SetProps {
            layer: "c".to_string(),
            path: "opacity".to_string(),
            value: 0.5.into(),
        };
        let text = serde_json::to_string(&op).expect("能序列化");
        assert_eq!(
            text,
            "{\"op\":\"set_props\",\"layer\":\"c\",\"path\":\"opacity\",\"value\":0.5}"
        );
        let back: EditOp = serde_json::from_str(&text).expect("能反序列化");
        assert_eq!(back, op);

        let op = EditOp::SetKeyframes {
            layer: "c".to_string(),
            target: "opacity".to_string(),
            keyframes: vec![Keyframe {
                frame: 0,
                target: "opacity".to_string(),
                value: 0.5,
                easing: Easing::Linear,
            }],
        };
        let text = serde_json::to_string(&op).expect("能序列化");
        assert!(text.starts_with("{\"op\":\"set_keyframes\""));
        let back: EditOp = serde_json::from_str(&text).expect("能反序列化");
        assert_eq!(back, op);
    }

    /// 零依赖的可复现伪随机（属性测试用）。
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 33
        }

        fn range(&mut self, lo: i64, hi: i64) -> i64 {
            lo + (self.next() as i64) % (hi - lo)
        }
    }

    fn random_doc(rng: &mut Lcg, gapless: bool) -> ProjectDoc {
        let count = rng.range(2, 6) as usize;
        let mut layers = Vec::new();
        let mut at = rng.range(0, 5);
        for index in 0..count {
            let duration = rng.range(3, 16);
            let source_in = rng.range(0, 100);
            layers.push(layer(
                &format!("l{index}"),
                at,
                at + duration,
                Some(source_in),
            ));
            at += duration;
            if !gapless {
                at += rng.range(0, 5);
            }
        }
        doc(tb(30, 1), layers)
    }

    #[test]
    fn 属性_波纹修剪_成功必合法_失败原样返回() {
        let mut rng = Lcg(0x0A11_CE01_5EED_1234);
        let mut successes = 0;
        for _ in 0..300 {
            let original = random_doc(&mut rng, false);
            let count = original.timeline.tracks[0].layers.len();
            let index = rng.range(0, count as i64) as usize;
            let target = original.timeline.tracks[0].layers[index].clone();
            let edge = if rng.range(0, 2) == 0 {
                TrimEdge::In
            } else {
                TrimEdge::Out
            };
            let to = match edge {
                TrimEdge::In => target.start + rng.range(-4, target.duration() + 4),
                TrimEdge::Out => target.end + rng.range(-target.duration() - 4, 4),
            };
            let op = EditOp::RippleTrim {
                layer: target.id.clone(),
                edge,
                to,
            };
            let outcome = apply(&original, &op);
            if !outcome.is_ok() {
                assert_eq!(doc_bytes(&outcome.doc), doc_bytes(&original), "{op:?}");
                continue;
            }
            successes += 1;
            assert_valid(&outcome.doc, &format!("{op:?}"));
            let old_layers = &original.timeline.tracks[0].layers;
            let new_layers = &outcome.doc.timeline.tracks[0].layers;
            let shift = match edge {
                TrimEdge::Out => to - target.end,
                TrimEdge::In => target.start - to,
            };
            for old in old_layers {
                let new = new_layers
                    .iter()
                    .find(|layer| layer.id == old.id)
                    .expect("id 不丢");
                if old.id == target.id {
                    assert_eq!(new.start, old.start, "{op:?}: 被修剪层起点不动");
                    assert_eq!(new.end, old.end + shift, "{op:?}: 被修剪层 end");
                } else if old.start >= target.end {
                    assert_eq!(
                        (new.start, new.end),
                        (old.start + shift, old.end + shift),
                        "{op:?}: 同轨后续整体平移"
                    );
                    assert_eq!(
                        new.source.as_ref().map(|source| source.source_in),
                        old.source.as_ref().map(|source| source.source_in)
                    );
                } else {
                    assert_eq!(new, old, "{op:?}: 前面的层一个字段都不许变");
                }
            }
        }
        assert!(successes >= 30, "成功样本太少：{successes}");
    }

    #[test]
    fn 属性_roll_成功总长守恒且无重叠() {
        let mut rng = Lcg(0x0B01_1D12_3456_789A);
        let mut successes = 0;
        for _ in 0..300 {
            let original = random_doc(&mut rng, true);
            let count = original.timeline.tracks[0].layers.len();
            let index = rng.range(0, count as i64) as usize;
            let target = original.timeline.tracks[0].layers[index].clone();
            let to = target.start + rng.range(0, target.duration() + 15);
            let op = EditOp::Roll {
                layer: target.id.clone(),
                to,
            };
            let outcome = apply(&original, &op);
            if !outcome.is_ok() {
                assert_eq!(doc_bytes(&outcome.doc), doc_bytes(&original), "{op:?}");
                continue;
            }
            successes += 1;
            assert_valid(&outcome.doc, &format!("{op:?}"));
            let old_layers = &original.timeline.tracks[0].layers;
            let new_layers = &outcome.doc.timeline.tracks[0].layers;
            let old_total: Frame = old_layers.iter().map(|layer| layer.duration()).sum();
            let new_total: Frame = new_layers.iter().map(|layer| layer.duration()).sum();
            assert_eq!(new_total, old_total, "{op:?}: roll 总时长守恒");
            let old_span = old_layers.iter().map(|layer| layer.end).max().unwrap()
                - old_layers.iter().map(|layer| layer.start).min().unwrap();
            let new_span = new_layers.iter().map(|layer| layer.end).max().unwrap()
                - new_layers.iter().map(|layer| layer.start).min().unwrap();
            assert_eq!(new_span, old_span, "{op:?}: roll 外层跨度也不变");
            let left = new_layers
                .iter()
                .find(|layer| layer.id == target.id)
                .expect("左层还在");
            assert_eq!(left.end, to);
            assert!(
                new_layers
                    .iter()
                    .any(|layer| layer.id != target.id && layer.start == to),
                "{op:?}: 右层仍在切点处开始"
            );
        }
        assert!(successes >= 30, "成功样本太少：{successes}");
    }

    #[test]
    fn 属性_slip_成功时位置与时长不变() {
        let mut rng = Lcg(0x0C02_5F1D_00AB_CDEF);
        let mut successes = 0;
        for _ in 0..300 {
            let original = random_doc(&mut rng, false);
            let count = original.timeline.tracks[0].layers.len();
            let index = rng.range(0, count as i64) as usize;
            let target = original.timeline.tracks[0].layers[index].clone();
            let by = rng.range(-80, 80);
            let op = EditOp::Slip {
                layer: target.id.clone(),
                by,
            };
            let outcome = apply(&original, &op);
            if !outcome.is_ok() {
                assert_eq!(doc_bytes(&outcome.doc), doc_bytes(&original), "{op:?}");
                continue;
            }
            successes += 1;
            assert_valid(&outcome.doc, &format!("{op:?}"));
            let after = outcome.doc.timeline.tracks[0]
                .layers
                .iter()
                .find(|layer| layer.id == target.id)
                .expect("层还在");
            assert_eq!((after.start, after.end), (target.start, target.end));
            assert_eq!(after.duration(), target.duration());
            let mut expected = target.clone();
            expected.source.as_mut().unwrap().source_in = after.source.as_ref().unwrap().source_in;
            assert_eq!(after, &expected, "除 source_in 外一个字段都不许变");
        }
        assert!(successes >= 30, "成功样本太少：{successes}");
    }

    #[test]
    fn 属性_slide_成功时外层跨度与选中层时长不变() {
        let mut rng = Lcg(0x0D03_51DE_1234_ABCD);
        let mut successes = 0;
        for _ in 0..300 {
            let original = random_doc(&mut rng, true);
            let count = original.timeline.tracks[0].layers.len();
            let index = rng.range(0, count as i64) as usize;
            let target = original.timeline.tracks[0].layers[index].clone();
            let by = rng.range(-12, 12);
            let op = EditOp::Slide {
                layer: target.id.clone(),
                by,
            };
            let outcome = apply(&original, &op);
            if !outcome.is_ok() {
                assert_eq!(doc_bytes(&outcome.doc), doc_bytes(&original), "{op:?}");
                continue;
            }
            successes += 1;
            assert_valid(&outcome.doc, &format!("{op:?}"));
            let old_layers = &original.timeline.tracks[0].layers;
            let new_layers = &outcome.doc.timeline.tracks[0].layers;
            let old_total: Frame = old_layers.iter().map(|layer| layer.duration()).sum();
            let new_total: Frame = new_layers.iter().map(|layer| layer.duration()).sum();
            assert_eq!(new_total, old_total, "{op:?}: 三层总时长守恒");
            let after = new_layers
                .iter()
                .find(|layer| layer.id == target.id)
                .expect("层还在");
            assert_eq!(
                after.duration(),
                target.duration(),
                "{op:?}: 选中层时长不变"
            );
            assert_eq!(
                (after.start, after.end),
                (target.start + by, target.end + by),
                "{op:?}: 选中层只平移"
            );
            let old_span = old_layers.iter().map(|layer| layer.end).max().unwrap()
                - old_layers.iter().map(|layer| layer.start).min().unwrap();
            let new_span = new_layers.iter().map(|layer| layer.end).max().unwrap()
                - new_layers.iter().map(|layer| layer.start).min().unwrap();
            assert_eq!(new_span, old_span, "{op:?}: 外层跨度不变");
        }
        assert!(successes >= 30, "成功样本太少：{successes}");
    }

    #[test]
    fn 极端to_by值不panic且文档不变() {
        let original = doc(
            tb(30, 1),
            vec![
                layer("a", 0, 10, Some(0)),
                layer("b", 10, 20, Some(20)),
                layer("c", 20, 30, Some(40)),
            ],
        );
        for to in [i64::MIN, i64::MAX] {
            for edge in [TrimEdge::In, TrimEdge::Out] {
                let outcome = ripple_trim(&original, "a", edge, to);
                assert!(!outcome.is_ok());
                assert_eq!(doc_bytes(&outcome.doc), doc_bytes(&original));
            }
            let outcome = roll(&original, "a", to);
            assert!(!outcome.is_ok());
            assert_eq!(doc_bytes(&outcome.doc), doc_bytes(&original));
        }
        for by in [i64::MIN, i64::MAX] {
            for layer_id in ["a", "b", "c"] {
                let outcome = slip(&original, layer_id, by);
                assert!(!outcome.is_ok(), "slip {layer_id} by {by}");
                assert_eq!(doc_bytes(&outcome.doc), doc_bytes(&original));
            }
            for layer_id in ["a", "b", "c"] {
                let outcome = slide(&original, layer_id, by);
                assert!(!outcome.is_ok(), "slide {layer_id} by {by}");
                assert_eq!(doc_bytes(&outcome.doc), doc_bytes(&original));
            }
        }
    }

    // ===== N4：剪贴板（paste / duplicate / removeMany） =====

    fn n4_clip_layer() -> Layer {
        let mut c = with_gaussian(layer("c", 60, 90, Some(0)), 4.0);
        c.opacity = 0.75;
        c.keyframes = vec![Keyframe {
            frame: 0,
            target: "opacity".to_string(),
            value: 0.2,
            easing: Easing::Linear,
        }];
        c.transition_in = Some(crate::schema::TransitionSpec {
            kind: "cross_dissolve".to_string(),
            duration: 5,
        });
        c
    }

    #[test]
    fn n4_paste_preserves_every_field_except_id_and_position() {
        let c = n4_clip_layer();
        let original = doc(tb(30, 1), vec![layer("a", 0, 30, Some(0)), c.clone()]);
        let payload = vec![c.clone()];
        let op = EditOp::Paste {
            layers: payload,
            timebase: tb(30, 1),
            track: "v1".to_string(),
            at: 120,
        };
        let after = assert_apply_undo_redo_bytes(&original, &op);
        assert_valid(&after, "paste");
        let pasted = after.timeline.tracks[0]
            .layers
            .iter()
            .find(|layer| layer.id != "a" && layer.id != "c")
            .expect("粘贴出来的新层");
        assert_ne!(pasted.id, "c");
        assert_eq!((pasted.start, pasted.end), (120, 150));
        let mut normalized = pasted.clone();
        normalized.id = c.id.clone();
        normalized.start = c.start;
        normalized.end = c.end;
        assert_eq!(normalized, c, "除 id 与位置外必须逐字段相等");
        assert_eq!(pasted.effects, c.effects);
        assert_eq!(pasted.keyframes, c.keyframes);
        assert_eq!(pasted.transition_in, c.transition_in);
        // 第二次粘贴到同一位置 → 新 id 仍全局唯一（重叠会拒绝；换个落点再贴）
        let second = paste_layers(&after, &[c.clone()], &tb(30, 1), "v1", 180);
        assert!(second.is_ok(), "{:?}", second.issues);
        let all_ids: Vec<&str> = second.doc.timeline.tracks[0]
            .layers
            .iter()
            .map(|layer| layer.id.as_str())
            .collect();
        let unique: std::collections::BTreeSet<&str> = all_ids.iter().copied().collect();
        assert_eq!(
            unique.len(),
            all_ids.len(),
            "新 id 必须全局唯一：{all_ids:?}"
        );
    }

    #[test]
    fn n4_paste_keeps_relative_spacing_and_rejects_overlap_or_bad_timebase() {
        let original = doc(
            tb(30, 1),
            vec![layer("a", 0, 30, Some(0)), layer("b", 30, 60, Some(0))],
        );
        let payload = vec![layer("a", 0, 30, Some(0)), layer("b", 30, 60, Some(0))];
        let placed = paste_layers(&original, &payload, &tb(30, 1), "v1", 100);
        assert!(placed.is_ok(), "{:?}", placed.issues);
        let mut spans: Vec<(Frame, Frame)> = placed.doc.timeline.tracks[0]
            .layers
            .iter()
            .map(|layer| (layer.start, layer.end))
            .collect();
        spans.sort();
        assert_eq!(spans, vec![(0, 30), (30, 60), (100, 130), (130, 160)]);

        // 重叠 → layer_overlap 且 doc 一个字节都不动
        let overlap = paste_layers(&original, &payload, &tb(30, 1), "v1", 20);
        assert!(!overlap.is_ok());
        assert!(
            overlap
                .issues
                .iter()
                .any(|issue| issue.code == "layer_overlap")
        );
        assert_eq!(doc_bytes(&overlap.doc), doc_bytes(&original));

        // 时基不一致 → timebase_mismatch，不换算
        let mismatch = paste_layers(&original, &payload, &tb(60, 1), "v1", 100);
        assert!(!mismatch.is_ok());
        assert!(
            mismatch
                .issues
                .iter()
                .any(|issue| issue.code == "timebase_mismatch")
        );
        assert_eq!(doc_bytes(&mismatch.doc), doc_bytes(&original));

        // 没有这条轨道 / 空剪贴板
        let no_track = paste_layers(&original, &payload, &tb(30, 1), "nope", 100);
        assert!(
            no_track
                .issues
                .iter()
                .any(|issue| issue.code == "no_such_track")
        );
        let empty = paste_layers(&original, &[], &tb(30, 1), "v1", 100);
        assert!(
            empty
                .issues
                .iter()
                .any(|issue| issue.code == "empty_clipboard")
        );
    }

    #[test]
    fn n4_duplicate_places_after_original_and_rejects_overlap() {
        let original = doc(tb(30, 1), vec![layer("a", 0, 30, Some(0))]);
        let op = EditOp::Duplicate {
            layers: vec!["a".to_string()],
        };
        let after = assert_apply_undo_redo_bytes(&original, &op);
        assert_valid(&after, "duplicate");
        let layers = &after.timeline.tracks[0].layers;
        assert_eq!(layers.len(), 2);
        let copy = layers.iter().find(|layer| layer.id != "a").expect("副本");
        assert_eq!((copy.start, copy.end), (30, 60));
        assert_eq!(
            copy.source,
            layers.iter().find(|l| l.id == "a").unwrap().source
        );

        let blocked = doc(
            tb(30, 1),
            vec![layer("a", 0, 30, Some(0)), layer("b", 30, 60, Some(0))],
        );
        let blocked_out = duplicate_layers(&blocked, &["a".to_string()]);
        assert!(!blocked_out.is_ok());
        assert!(
            blocked_out
                .issues
                .iter()
                .any(|issue| issue.code == "layer_overlap")
        );
        assert_eq!(doc_bytes(&blocked_out.doc), doc_bytes(&blocked));
        let empty = duplicate_layers(&blocked, &[]);
        assert!(
            empty
                .issues
                .iter()
                .any(|issue| issue.code == "empty_selection")
        );
    }

    #[test]
    fn n4_remove_many_is_atomic() {
        let original = doc(
            tb(30, 1),
            vec![
                layer("a", 0, 30, Some(0)),
                layer("b", 30, 60, Some(0)),
                layer("c", 60, 90, Some(0)),
            ],
        );
        let out = remove_layers(&original, &["a".to_string(), "c".to_string()]);
        assert!(out.is_ok(), "{:?}", out.issues);
        assert_eq!(ids(&out), vec!["b".to_string()]);
        let missing = remove_layers(&original, &["a".to_string(), "nope".to_string()]);
        assert!(!missing.is_ok());
        assert_eq!(doc_bytes(&missing.doc), doc_bytes(&original));
    }

    #[test]
    fn n4_clipboard_ops_serde_roundtrip() {
        let paste = EditOp::Paste {
            layers: vec![layer("c", 60, 90, Some(0))],
            timebase: tb(30, 1),
            track: "v1".to_string(),
            at: 120,
        };
        let value = serde_json::to_value(&paste).expect("serialize");
        assert_eq!(value["op"], "paste");
        let back: EditOp = serde_json::from_value(value).expect("deserialize");
        assert_eq!(back, paste);
        let duplicate = EditOp::Duplicate {
            layers: vec!["c".to_string()],
        };
        let value = serde_json::to_value(&duplicate).expect("serialize");
        assert_eq!(value["op"], "duplicate");
        assert_eq!(serde_json::from_value::<EditOp>(value).unwrap(), duplicate);
        let many = EditOp::RemoveMany {
            layers: vec!["c".to_string()],
        };
        let value = serde_json::to_value(&many).expect("serialize");
        assert_eq!(value["op"], "remove_many");
        assert_eq!(serde_json::from_value::<EditOp>(value).unwrap(), many);
    }

    // ---- N2 关键帧重映射规则 ----

    fn with_opacity_keys(mut l: Layer, keys: &[Frame]) -> Layer {
        l.keyframes = keys
            .iter()
            .map(|frame| Keyframe {
                frame: *frame,
                target: "opacity".to_string(),
                value: 0.5,
                easing: Easing::Linear,
            })
            .collect();
        l
    }

    #[test]
    fn n2_trim入点把层内关键帧按被剪掉的帧左移() {
        let original = doc(
            tb(30, 1),
            vec![with_opacity_keys(
                layer("c", 10, 40, Some(0)),
                &[0, 4, 9, 29],
            )],
        );
        // 入点从 10 修到 14（delta=4）：内容基准左移 4，帧 4 变成 0；帧 0 落到 -4 被丢弃。
        let outcome = assert_apply_undo_redo_bytes(
            &original,
            &EditOp::Trim {
                layer: "c".to_string(),
                edge: TrimEdge::In,
                to: 14,
            },
        );
        let frames: Vec<Frame> = outcome.timeline.tracks[0].layers[0]
            .keyframes
            .iter()
            .map(|k| k.frame)
            .collect();
        assert_eq!(
            frames,
            vec![0, 5, 25],
            "关键帧要跟着内容基准左移并丢掉越界键"
        );
        let applied = apply(
            &original,
            &EditOp::Trim {
                layer: "c".to_string(),
                edge: TrimEdge::In,
                to: 14,
            },
        );
        assert!(applied.summary.contains("丢弃 1 个"), "{}", applied.summary);
    }

    #[test]
    fn n2_trim出点丢弃落在新时长外的关键帧() {
        let original = doc(
            tb(30, 1),
            vec![with_opacity_keys(
                layer("c", 10, 40, Some(0)),
                &[0, 4, 15, 29],
            )],
        );
        let outcome = assert_apply_undo_redo_bytes(
            &original,
            &EditOp::Trim {
                layer: "c".to_string(),
                edge: TrimEdge::Out,
                to: 20,
            },
        );
        let frames: Vec<Frame> = outcome.timeline.tracks[0].layers[0]
            .keyframes
            .iter()
            .map(|k| k.frame)
            .collect();
        // 新时长 10：帧 15、29 越界；前两个不动。
        assert_eq!(frames, vec![0, 4]);
    }

    #[test]
    fn n2_roll重映射两层关键帧_右层键跟着内容走() {
        let original = doc(
            tb(30, 1),
            vec![
                with_opacity_keys(layer("a", 0, 10, Some(0)), &[0, 5, 9]),
                with_opacity_keys(layer("b", 10, 30, Some(20)), &[0, 4, 19]),
            ],
        );
        // 切点 10 -> 6（delta=-4）：左层时长 6（帧 9 丢弃）；右层起点 6、source_in 退 4
        // ⇒ 同一素材帧落在同一时间线帧，局部帧整体 +4。
        let outcome = assert_apply_undo_redo_bytes(
            &original,
            &EditOp::Roll {
                layer: "a".to_string(),
                to: 6,
            },
        );
        let layers = &outcome.timeline.tracks[0].layers;
        let left: Vec<Frame> = layers[0].keyframes.iter().map(|k| k.frame).collect();
        let right: Vec<Frame> = layers[1].keyframes.iter().map(|k| k.frame).collect();
        assert_eq!(left, vec![0, 5], "左层超出新时长的键丢弃");
        assert_eq!(
            right,
            vec![4, 8, 23],
            "右层键按 -delta 平移，仍贴在原内容上"
        );
    }

    #[test]
    fn n2_slide只平移后层关键帧_前层丢弃越界键() {
        let original = doc(
            tb(30, 1),
            vec![
                with_opacity_keys(layer("p", 0, 10, Some(0)), &[0, 5, 9]),
                layer("m", 10, 20, Some(0)),
                with_opacity_keys(layer("n", 20, 30, Some(0)), &[0, 4, 9]),
            ],
        );
        // 选中层右移 3：前层变长（0..13，关键帧不动），后层 23..33 且 source_in 推进 3
        // ⇒ 内容基准左移 3，键 0/4 变 -3/1（0 丢弃），帧 9 变 6。
        let outcome = assert_apply_undo_redo_bytes(
            &original,
            &EditOp::Slide {
                layer: "m".to_string(),
                by: 3,
            },
        );
        let layers = &outcome.timeline.tracks[0].layers;
        let prev: Vec<Frame> = layers[0].keyframes.iter().map(|k| k.frame).collect();
        let next: Vec<Frame> = layers[2].keyframes.iter().map(|k| k.frame).collect();
        assert_eq!(prev, vec![0, 5, 9]);
        assert_eq!(next, vec![1, 6]);
    }

    #[test]
    fn n2_全局校验拒绝越界关键帧() {
        let mut bad = doc(tb(30, 1), vec![layer("c", 0, 10, Some(0))]);
        bad.timeline.tracks[0].layers[0].keyframes = vec![Keyframe {
            frame: 10,
            target: "opacity".to_string(),
            value: 0.5,
            easing: Easing::Linear,
        }];
        let issues = validate_project_doc(&bad);
        assert!(
            issues
                .errors
                .iter()
                .any(|i| i.code == "keyframe_out_of_clip"),
            "{:?}",
            issues.errors
        );
    }
}
