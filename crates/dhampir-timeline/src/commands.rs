//! 文档编辑命令层（N0）：稳定 command id → `EditOp` → `edit::apply`。
//!
//! 这一层只负责 UI 身份与参数入口；文档变更仍走 `edit.rs` 的 `EditOp` / `apply`，
//! 历史由宿主持有（`history::History`）。host_api 9 已接 `dhampir_command_apply` /
//! `dhampir_command_specs` / `dhampir_editor_state` / `dhampir_editor_schema`；
//! 快捷键与菜单接线在 Web 侧（`editor-command-registry.js`）。

use serde_json::{Value, json};

use crate::edit::{EditOp, EditOutcome, apply};
use crate::project::ProjectDoc;

/// 一个文档编辑命令的元数据。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct CommandSpec {
    pub id: &'static str,
    pub title: &'static str,
    pub scope: &'static str,
    pub args_schema: Value,
    /// 连续输入（拖拽 / 拖滑杆）的合并语义：`"gesture"` = 调用方应带 `coalesceKey`
    /// 走 `dhampir_command_apply_ex`（一次手势一步撤销）；`"none"` = 每次一条历史。
    pub coalesce: &'static str,
}

/// 哪些命令带手势合并语义（拖拽 move/trim/roll/slip/slide / 拖滑杆 setProps）。
fn coalesce_of(command_id: &str) -> &'static str {
    match command_id {
        "timeline.move"
        | "timeline.trim"
        | "timeline.ripple_trim"
        | "timeline.roll"
        | "timeline.slip"
        | "timeline.slide"
        | "timeline.setProps" => "gesture",
        _ => "none",
    }
}

/// 命令分发失败的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandError {
    UnknownCommand(String),
    BadArgs(String),
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CommandError::UnknownCommand(id) => write!(f, "unknown command: {id}"),
            CommandError::BadArgs(message) => write!(f, "bad command args: {message}"),
        }
    }
}

impl std::error::Error for CommandError {}

/// 现有六个文档操作的命令 id → `EditOp` 的 serde op tag。
const COMMANDS: &[(&str, &str, &str)] = &[
    ("timeline.insert", "Insert", "insert"),
    ("timeline.trim", "Trim", "trim"),
    ("timeline.split", "Split", "split"),
    ("timeline.move", "Move", "move"),
    ("timeline.remove", "Remove", "remove"),
    ("timeline.set_sequence", "Set Sequence", "set_sequence"),
    // N2 核心剪辑的四个新 op。前六个 id 一个都不许动（键位 / 菜单 / 日志认的是它们）。
    ("timeline.ripple_trim", "Ripple Trim", "ripple_trim"),
    ("timeline.roll", "Roll", "roll"),
    ("timeline.slip", "Slip", "slip"),
    ("timeline.slide", "Slide", "slide"),
    // N3：属性与关键帧（id 用契约原文的 camelCase，前 10 条一个都不动）。
    ("timeline.setProps", "Set Props", "set_props"),
    ("timeline.setKeyframes", "Set Keyframes", "set_keyframes"),
    // N4：剪贴板（paste/duplicate）与多选 cut 的批量删除。前 12 条 id 一个都不动。
    ("clipboard.paste", "Paste Layers", "paste"),
    ("clipboard.duplicate", "Duplicate Layers", "duplicate"),
    ("timeline.removeMany", "Remove Many", "remove_many"),
];

/// 供 UI / TS 生成读取的命令清单。参数 schema 是最小形状，后续再接完整 ParamSpec。
pub fn command_specs() -> Vec<CommandSpec> {
    let object = |required: &[&str], properties: Value| json!({ "type": "object", "required": required, "properties": properties });
    vec![
        CommandSpec {
            id: COMMANDS[0].0,
            title: COMMANDS[0].1,
            scope: "doc",
            coalesce: coalesce_of(COMMANDS[0].0),
            args_schema: object(
                &["track", "asset", "at", "source_in", "length"],
                json!({
                    "track": { "type": "string" },
                    "asset": { "type": "string" },
                    "at": { "type": "integer" },
                    "source_in": { "type": "integer" },
                    "length": { "type": "integer" },
                    "id": { "type": "string" }
                }),
            ),
        },
        CommandSpec {
            id: COMMANDS[1].0,
            title: COMMANDS[1].1,
            scope: "doc",
            coalesce: coalesce_of(COMMANDS[1].0),
            args_schema: object(
                &["layer", "edge", "to"],
                json!({
                    "layer": { "type": "string" },
                    "edge": { "type": "string", "enum": ["in", "out"] },
                    "to": { "type": "integer" }
                }),
            ),
        },
        CommandSpec {
            id: COMMANDS[2].0,
            title: COMMANDS[2].1,
            scope: "doc",
            coalesce: coalesce_of(COMMANDS[2].0),
            args_schema: object(
                &["layer", "at"],
                json!({ "layer": { "type": "string" }, "at": { "type": "integer" } }),
            ),
        },
        CommandSpec {
            id: COMMANDS[3].0,
            title: COMMANDS[3].1,
            scope: "doc",
            coalesce: coalesce_of(COMMANDS[3].0),
            args_schema: object(
                &["layer", "to"],
                json!({
                    "layer": { "type": "string" },
                    "to": { "type": "integer" },
                    "track": { "type": "string" }
                }),
            ),
        },
        CommandSpec {
            id: COMMANDS[4].0,
            title: COMMANDS[4].1,
            scope: "doc",
            coalesce: coalesce_of(COMMANDS[4].0),
            args_schema: object(
                &["layer"],
                json!({
                    "layer": { "type": "string" },
                    "ripple": { "type": "boolean" }
                }),
            ),
        },
        CommandSpec {
            id: COMMANDS[5].0,
            title: COMMANDS[5].1,
            scope: "doc",
            coalesce: coalesce_of(COMMANDS[5].0),
            args_schema: object(
                &["timebase", "width", "height"],
                json!({
                    "timebase": { "type": "object" },
                    "width": { "type": "integer" },
                    "height": { "type": "integer" }
                }),
            ),
        },
        CommandSpec {
            id: COMMANDS[6].0,
            title: COMMANDS[6].1,
            scope: "doc",
            coalesce: coalesce_of(COMMANDS[6].0),
            args_schema: object(
                &["layer", "edge", "to"],
                json!({
                    "layer": { "type": "string" },
                    "edge": { "type": "string", "enum": ["in", "out"] },
                    "to": { "type": "integer" }
                }),
            ),
        },
        CommandSpec {
            id: COMMANDS[7].0,
            title: COMMANDS[7].1,
            scope: "doc",
            coalesce: coalesce_of(COMMANDS[7].0),
            args_schema: object(
                &["layer", "to"],
                json!({ "layer": { "type": "string" }, "to": { "type": "integer" } }),
            ),
        },
        CommandSpec {
            id: COMMANDS[8].0,
            title: COMMANDS[8].1,
            scope: "doc",
            coalesce: coalesce_of(COMMANDS[8].0),
            args_schema: object(
                &["layer", "by"],
                json!({ "layer": { "type": "string" }, "by": { "type": "integer" } }),
            ),
        },
        CommandSpec {
            id: COMMANDS[9].0,
            title: COMMANDS[9].1,
            scope: "doc",
            coalesce: coalesce_of(COMMANDS[9].0),
            args_schema: object(
                &["layer", "by"],
                json!({ "layer": { "type": "string" }, "by": { "type": "integer" } }),
            ),
        },
        CommandSpec {
            id: COMMANDS[10].0,
            title: COMMANDS[10].1,
            scope: "doc",
            coalesce: coalesce_of(COMMANDS[10].0),
            args_schema: object(
                &["layer", "path", "value"],
                json!({
                    "layer": { "type": "string" },
                    "path": { "type": "string" },
                    "value": {
                        "type": ["number", "boolean", "string"],
                        "description": "ParamValue：数值 / 布尔 / 文本（Enum·Color·AssetRef 走文本）"
                    }
                }),
            ),
        },
        CommandSpec {
            id: COMMANDS[11].0,
            title: COMMANDS[11].1,
            scope: "doc",
            coalesce: coalesce_of(COMMANDS[11].0),
            args_schema: object(
                &["layer", "target", "keyframes"],
                json!({
                    "layer": { "type": "string" },
                    "target": { "type": "string" },
                    "keyframes": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["frame", "value"],
                            "properties": {
                                "frame": { "type": "integer" },
                                "value": { "type": "number" },
                                "easing": { "type": "string" }
                            }
                        }
                    }
                }),
            ),
        },
        CommandSpec {
            id: COMMANDS[12].0,
            title: COMMANDS[12].1,
            scope: "doc",
            coalesce: coalesce_of(COMMANDS[12].0),
            args_schema: object(
                &["layers", "timebase", "track", "at"],
                json!({
                    "layers": { "type": "array", "items": { "type": "object" } },
                    "timebase": {
                        "type": "object",
                        "required": ["num", "den"],
                        "properties": { "num": { "type": "integer" }, "den": { "type": "integer" } }
                    },
                    "track": { "type": "string" },
                    "at": { "type": "integer" }
                }),
            ),
        },
        CommandSpec {
            id: COMMANDS[13].0,
            title: COMMANDS[13].1,
            scope: "doc",
            coalesce: coalesce_of(COMMANDS[13].0),
            args_schema: object(
                &["layers"],
                json!({ "layers": { "type": "array", "items": { "type": "string" } } }),
            ),
        },
        CommandSpec {
            id: COMMANDS[14].0,
            title: COMMANDS[14].1,
            scope: "doc",
            coalesce: coalesce_of(COMMANDS[14].0),
            args_schema: object(
                &["layers"],
                json!({ "layers": { "type": "array", "items": { "type": "string" } } }),
            ),
        },
    ]
}

/// 把 UI 命令 id + 参数对象变成现有 `EditOp` 的 serde 值。
pub fn op_for_command(id: &str, args: &Value) -> Result<EditOp, CommandError> {
    let Some((_, _, op_tag)) = COMMANDS.iter().find(|(command_id, _, _)| *command_id == id) else {
        return Err(CommandError::UnknownCommand(id.to_string()));
    };
    let Some(object) = args.as_object() else {
        return Err(CommandError::BadArgs(
            "args must be a JSON object".to_string(),
        ));
    };
    let mut with_tag = object.clone();
    with_tag.insert("op".to_string(), Value::String((*op_tag).to_string()));
    serde_json::from_value(Value::Object(with_tag))
        .map_err(|error| CommandError::BadArgs(error.to_string()))
}

/// 执行一个文档命令；校验与原子性沿用 `edit::apply`。
pub fn apply_command(
    doc: &ProjectDoc,
    id: &str,
    args: &Value,
) -> Result<EditOutcome, CommandError> {
    let op = op_for_command(id, args)?;
    Ok(apply(doc, &op))
}

/// 给属性面板 / 关键帧菱形用的 schema（N3）：`ElementTypeSpec.props` + `EffectSpec.params`。
///
/// **与 Rust 注册表同源** —— UI 不写第二张表。由 wasm `dhampir_editor_schema()` 导出。
pub fn editor_schema_json() -> Value {
    let param_json = |param: &crate::schema::ParamSpec| {
        let default = match param.default_value() {
            crate::schema::ParamValue::Number(v) => json!(v),
            crate::schema::ParamValue::Bool(v) => json!(v),
            crate::schema::ParamValue::Text(v) => json!(v),
        };
        json!({
            "id": param.id,
            "label": param.label,
            "type": param.ty,
            "min": param.min,
            "max": param.max,
            "default": default,
            "step": param.step,
            "group": param.group,
            "animatable": param.animatable,
            "unit": param.unit,
            "options": param.options,
        })
    };
    let elements: Vec<Value> = crate::element::ELEMENT_TYPES
        .iter()
        .map(|spec| {
            json!({
                "kind": spec.kind,
                "label": spec.label,
                "track_kinds": spec.track_kinds,
                "props": spec.props.iter().map(&param_json).collect::<Vec<_>>(),
                "capabilities": {
                    "trim": spec.capabilities.trim,
                    "split": spec.capabilities.split,
                    "ripple": spec.capabilities.ripple,
                    "roll": spec.capabilities.roll,
                    "slip": spec.capabilities.slip,
                    "slide": spec.capabilities.slide,
                    "keyframe": spec.capabilities.keyframe,
                    "effects": spec.capabilities.effects,
                },
                "default_duration": spec.default_duration,
                "icon": spec.icon,
            })
        })
        .collect();
    let effects: Vec<Value> = dhampir_effects::REGISTRY
        .iter()
        .map(|spec| {
            json!({
                "kind": spec.kind,
                "title": spec.title,
                "menu_group": spec.menu_group,
                "pipeline": format!("{:?}", spec.pipeline),
                "space": format!("{:?}", spec.space),
                "window_default": spec.window_default.map(|w| json!({
                    "attack": w.attack,
                    "hold": w.hold,
                    "release": w.release,
                })),
                "params": spec.params.iter().map(&param_json).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({ "version": 1, "elements": elements, "effects": effects })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::TrimEdge;

    #[test]
    fn specs_are_unique_and_schema_is_json_object() {
        let specs = command_specs();
        let mut ids = std::collections::BTreeSet::new();
        for spec in &specs {
            assert!(ids.insert(spec.id), "重复命令 id: {}", spec.id);
            assert_eq!(spec.scope, "doc");
            assert_eq!(spec.args_schema["type"], "object");
            assert!(spec.args_schema["required"].is_array());
        }
        assert_eq!(
            specs.len(),
            15,
            "前 12 条 + N4 的 paste / duplicate / removeMany"
        );
    }

    #[test]
    fn split_command_maps_to_same_edit_op() {
        let args = json!({ "layer": "c", "at": 75 });
        assert_eq!(
            op_for_command("timeline.split", &args).expect("command"),
            EditOp::Split {
                layer: "c".to_string(),
                at: 75
            }
        );
    }

    #[test]
    fn trim_and_remove_commands_use_existing_serde_shapes() {
        let trim = op_for_command(
            "timeline.trim",
            &json!({ "layer": "c", "edge": "in", "to": 3 }),
        )
        .expect("trim");
        assert!(matches!(trim, EditOp::Trim { .. }));
        let remove = op_for_command("timeline.remove", &json!({ "layer": "c" })).expect("remove");
        assert_eq!(
            remove,
            EditOp::Remove {
                layer: "c".to_string(),
                ripple: false
            }
        );
    }

    #[test]
    fn unknown_command_and_bad_args_are_errors() {
        assert_eq!(
            op_for_command("timeline.nope", &json!({})),
            Err(CommandError::UnknownCommand("timeline.nope".to_string()))
        );
        assert!(matches!(
            op_for_command("timeline.split", &json!({ "layer": "c" })),
            Err(CommandError::BadArgs(_))
        ));
        assert!(matches!(
            op_for_command("timeline.split", &json!([1, 2])),
            Err(CommandError::BadArgs(_))
        ));
    }

    #[test]
    fn existing_six_command_ids_are_unchanged() {
        let ids: Vec<&str> = command_specs().iter().map(|spec| spec.id).collect();
        assert_eq!(
            &ids[..6],
            &[
                "timeline.insert",
                "timeline.trim",
                "timeline.split",
                "timeline.move",
                "timeline.remove",
                "timeline.set_sequence",
            ]
        );
    }

    #[test]
    fn n2_new_commands_map_to_new_edit_ops() {
        let ripple = op_for_command(
            "timeline.ripple_trim",
            &json!({ "layer": "c", "edge": "out", "to": 12 }),
        )
        .expect("ripple trim");
        assert_eq!(
            ripple,
            EditOp::RippleTrim {
                layer: "c".to_string(),
                edge: TrimEdge::Out,
                to: 12,
            }
        );
        let roll =
            op_for_command("timeline.roll", &json!({ "layer": "c", "to": 12 })).expect("roll");
        assert_eq!(
            roll,
            EditOp::Roll {
                layer: "c".to_string(),
                to: 12
            }
        );
        let slip =
            op_for_command("timeline.slip", &json!({ "layer": "c", "by": -3 })).expect("slip");
        assert_eq!(
            slip,
            EditOp::Slip {
                layer: "c".to_string(),
                by: -3
            }
        );
        let slide =
            op_for_command("timeline.slide", &json!({ "layer": "c", "by": 3 })).expect("slide");
        assert_eq!(
            slide,
            EditOp::Slide {
                layer: "c".to_string(),
                by: 3
            }
        );
    }

    #[test]
    fn n2_new_command_schemas_require_their_args() {
        assert!(matches!(
            op_for_command("timeline.ripple_trim", &json!({ "layer": "c", "to": 3 })),
            Err(CommandError::BadArgs(_))
        ));
        assert!(matches!(
            op_for_command("timeline.roll", &json!({ "layer": "c" })),
            Err(CommandError::BadArgs(_))
        ));
        assert!(matches!(
            op_for_command("timeline.slip", &json!({ "layer": "c" })),
            Err(CommandError::BadArgs(_))
        ));
        assert!(matches!(
            op_for_command("timeline.slide", &json!({ "layer": "c" })),
            Err(CommandError::BadArgs(_))
        ));
    }

    #[test]
    fn n3_new_commands_map_to_new_edit_ops() {
        let props = op_for_command(
            "timeline.setProps",
            &json!({ "layer": "c", "path": "opacity", "value": 0.5 }),
        )
        .expect("setProps");
        assert_eq!(
            props,
            EditOp::SetProps {
                layer: "c".to_string(),
                path: "opacity".to_string(),
                value: 0.5.into(),
            }
        );
        let keys = op_for_command(
            "timeline.setKeyframes",
            &json!({ "layer": "c", "target": "opacity", "keyframes": [{ "frame": 0, "value": 0.5 }] }),
        )
        .expect("setKeyframes");
        match keys {
            EditOp::SetKeyframes {
                layer,
                target,
                keyframes,
            } => {
                assert_eq!(layer, "c");
                assert_eq!(target, "opacity");
                assert_eq!(keyframes.len(), 1);
                assert_eq!(keyframes[0].frame, 0);
                assert_eq!(keyframes[0].value, 0.5);
                assert_eq!(keyframes[0].easing, crate::schema::Easing::Linear);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(
            op_for_command(
                "timeline.setProps",
                &json!({ "layer": "c", "path": "opacity" })
            ),
            Err(CommandError::BadArgs(_))
        ));
        assert!(matches!(
            op_for_command(
                "timeline.setKeyframes",
                &json!({ "layer": "c", "target": "opacity" })
            ),
            Err(CommandError::BadArgs(_))
        ));
    }

    #[test]
    fn n3_old_ten_command_ids_are_unchanged() {
        let ids: Vec<&str> = command_specs().iter().map(|spec| spec.id).collect();
        assert_eq!(
            &ids[..10],
            &[
                "timeline.insert",
                "timeline.trim",
                "timeline.split",
                "timeline.move",
                "timeline.remove",
                "timeline.set_sequence",
                "timeline.ripple_trim",
                "timeline.roll",
                "timeline.slip",
                "timeline.slide",
            ]
        );
        assert_eq!(
            &ids[10..12],
            &["timeline.setProps", "timeline.setKeyframes"]
        );
        assert_eq!(
            &ids[12..],
            &[
                "clipboard.paste",
                "clipboard.duplicate",
                "timeline.removeMany"
            ]
        );
    }

    #[test]
    fn n4_clipboard_commands_map_to_new_edit_ops() {
        let layers = vec![json!({ "id": "c", "start": 60, "end": 90 })];
        let paste = op_for_command(
            "clipboard.paste",
            &json!({ "layers": layers, "timebase": { "num": 30, "den": 1 }, "track": "v1", "at": 120 }),
        )
        .expect("clipboard.paste");
        match paste {
            EditOp::Paste {
                layers,
                timebase,
                track,
                at,
            } => {
                assert_eq!(layers.len(), 1);
                assert_eq!(layers[0].id, "c");
                assert_eq!(timebase, crate::schema::TimebaseDto { num: 30, den: 1 });
                assert_eq!(track, "v1");
                assert_eq!(at, 120);
            }
            other => panic!("unexpected {other:?}"),
        }
        let duplicate = op_for_command("clipboard.duplicate", &json!({ "layers": ["c"] }))
            .expect("clipboard.duplicate");
        assert_eq!(
            duplicate,
            EditOp::Duplicate {
                layers: vec!["c".to_string()]
            }
        );
        let many = op_for_command("timeline.removeMany", &json!({ "layers": ["a", "c"] }))
            .expect("timeline.removeMany");
        assert_eq!(
            many,
            EditOp::RemoveMany {
                layers: vec!["a".to_string(), "c".to_string()]
            }
        );
        assert!(matches!(
            op_for_command(
                "clipboard.paste",
                &json!({ "layers": [], "track": "v1", "at": 0 })
            ),
            Err(CommandError::BadArgs(_))
        ));
        assert!(matches!(
            op_for_command("clipboard.duplicate", &json!({})),
            Err(CommandError::BadArgs(_))
        ));
        assert!(matches!(
            op_for_command("timeline.removeMany", &json!({})),
            Err(CommandError::BadArgs(_))
        ));
    }

    #[test]
    fn n4_new_ids_are_appended_after_the_existing_twelve() {
        let ids: Vec<&str> = command_specs().iter().map(|spec| spec.id).collect();
        assert_eq!(
            &ids[..12],
            &[
                "timeline.insert",
                "timeline.trim",
                "timeline.split",
                "timeline.move",
                "timeline.remove",
                "timeline.set_sequence",
                "timeline.ripple_trim",
                "timeline.roll",
                "timeline.slip",
                "timeline.slide",
                "timeline.setProps",
                "timeline.setKeyframes",
            ]
        );
        assert_eq!(
            &ids[12..],
            &[
                "clipboard.paste",
                "clipboard.duplicate",
                "timeline.removeMany"
            ]
        );
    }

    #[test]
    fn 手势命令标了_gesture_合并语义() {
        let specs = command_specs();
        for spec in &specs {
            let want = matches!(
                spec.id,
                "timeline.move"
                    | "timeline.trim"
                    | "timeline.ripple_trim"
                    | "timeline.roll"
                    | "timeline.slip"
                    | "timeline.slide"
                    | "timeline.setProps"
            );
            assert_eq!(
                spec.coalesce,
                if want { "gesture" } else { "none" },
                "{} 的 coalesce",
                spec.id
            );
        }
        let set_props = specs
            .iter()
            .find(|spec| spec.id == "timeline.setProps")
            .expect("setProps");
        assert_eq!(
            set_props.args_schema["properties"]["value"]["type"],
            json!(["number", "boolean", "string"])
        );
    }

    #[test]
    fn n3_editor_schema_has_elements_effects_and_param_specs() {
        let schema = editor_schema_json();
        assert_eq!(schema["version"], 1);
        let elements = schema["elements"].as_array().expect("elements");
        assert_eq!(elements.len(), 6);
        let kinds: Vec<&str> = elements
            .iter()
            .map(|e| e["kind"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            vec![
                "video",
                "image",
                "audio",
                "adjustment",
                "subtitle",
                "danmaku"
            ]
        );
        for element in elements {
            assert!(element["props"].as_array().is_some_and(|p| !p.is_empty()));
            for prop in element["props"].as_array().unwrap() {
                for field in [
                    "id",
                    "label",
                    "type",
                    "min",
                    "max",
                    "default",
                    "step",
                    "group",
                    "animatable",
                    "unit",
                    "options",
                ] {
                    assert!(prop.get(field).is_some(), "{prop:?} 缺 {field}");
                }
            }
        }
        let effects = schema["effects"].as_array().expect("effects");
        assert_eq!(effects.len(), dhampir_effects::REGISTRY.len());
        for effect in effects {
            assert!(effect["title"].as_str().is_some_and(|s| !s.is_empty()));
            assert!(effect["menu_group"].as_str().is_some_and(|s| !s.is_empty()));
            for param in effect["params"].as_array().expect("params") {
                let ty = param["type"].as_str().expect("type");
                assert!(
                    matches!(
                        ty,
                        "float" | "int" | "bool" | "enum" | "color" | "asset_ref" | "text"
                    ),
                    "未知 type {ty}"
                );
                assert!(param["animatable"].is_boolean());
                if ty == "enum" {
                    assert!(
                        param["options"]
                            .as_array()
                            .is_some_and(|options| !options.is_empty()),
                        "enum 必须有 options：{param:?}"
                    );
                }
                if ty == "float" || ty == "int" {
                    assert!(param["default"].is_number());
                }
                if ty == "bool" {
                    assert!(param["default"].is_boolean());
                }
                if ty == "enum" || ty == "color" || ty == "asset_ref" || ty == "text" {
                    assert!(param["default"].is_string());
                }
            }
        }
        // 六种元素类型的 capabilities：字幕/弹幕是轨道级样式，不能 trim/split。
        let subtitle = elements
            .iter()
            .find(|e| e["kind"] == "subtitle")
            .expect("subtitle");
        assert_eq!(subtitle["capabilities"]["trim"], false);
        assert_eq!(subtitle["capabilities"]["split"], false);
        let danmaku = elements
            .iter()
            .find(|e| e["kind"] == "danmaku")
            .expect("danmaku");
        assert_eq!(danmaku["capabilities"]["slide"], false);
        let blur = effects
            .iter()
            .find(|effect| effect["kind"] == "gaussian_blur")
            .expect("gaussian_blur");
        let radius = &blur["params"][0];
        assert_eq!(radius["label"], "模糊半径");
        assert_eq!(radius["min"], 0.0);
        assert_eq!(radius["max"], 16.0);
        assert_eq!(radius["step"], 0.5);
        assert_eq!(radius["animatable"], true);
        let noise = effects
            .iter()
            .find(|effect| effect["kind"] == "noise")
            .expect("noise");
        let seed = noise["params"]
            .as_array()
            .unwrap()
            .iter()
            .find(|param| param["id"] == "seed")
            .expect("seed");
        assert_eq!(seed["animatable"], false);
        assert_eq!(elements[2]["props"][0]["id"], "gain");
        assert!(elements[2]["props"][0]["max"].is_null());
    }
}
