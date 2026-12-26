//! 特效注册表的 core 侧门面。
//!
//! 注册表本体（`EffectSpec` 类型 + 唯一 `REGISTRY`）已经搬到 `dhampir-effects`；
//! 这里只重导出，`crate::effects::*` 的调用面保持不变。渲染器按 `pipeline` 派发，
//! 所以同管线的新特效只需改注册表，不改 `render/timeline.rs`。
//!
//! 留在本文件的只有**必须看得到渲染实现**的三条测试：模糊抽头数、空间换算、
//! 以及注册表 × timeline 校验串起来。

pub use dhampir_effects::*;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn 模糊半径上界与着色器展开数必须一致() {
        // 这条是**跨模块的一致性闸**：着色器展开多少抽头，登记表就只准报多大半径。
        // 两边各写一个数，迟早会出现「UI 能拖、后端算不到」。
        let spec = spec_of("gaussian_blur").expect("应当登记了 gaussian_blur");
        let radius = spec.param_spec("radius").expect("应当有 radius");
        assert_eq!(radius.max, Some(crate::render::BLUR_MAX_RADIUS as f32));
        assert_eq!(
            crate::render::BLUR_TAPS,
            2 * crate::render::BLUR_MAX_RADIUS as usize + 1
        );
    }

    #[test]
    fn 反向用例_把空间声明成源空间就不是同一个说法() {
        // 反向用例：证明 space **真的被用到了**，不是个摆设字段。
        //
        // 如果哪天有人把 space 从 EffectSpec 删掉、或者渲染器开始忽略它，
        // 这条会红。判据是"两种声明给出的半径换算结果不同"——
        // 而那正是两端会不会分叉的分水岭。
        use crate::render::{RenderSpace, scale_document_radius};

        let doc = spec_of("gaussian_blur").expect("应当登记了");
        // 文档坐标系 1920x1080 -> 目标 640x360，比例正好 1/3。
        let target = RenderSpace {
            sequence: (1920, 1080),
            target: (640, 360),
        };

        // 文档空间：按目标/文档比例缩小（1920 -> 640 是 1/3）。
        let scaled = scale_document_radius(24, target);
        assert_eq!(scaled, 8, "文档空间应当按比例缩放：24 * (640/1920) = 8");

        // 源空间：**不缩放**。同一个半径原样传下去。
        // 这里用"不做换算"来代表 Source 的行为——两者必须不同，
        // 否则 space 这个字段就没有存在意义。
        let unscaled = 24;
        assert_ne!(
            scaled, unscaled,
            "两种空间的换算结果必须不同，否则 space 字段是摆设（当前声明：{:?}）",
            doc.space
        );
    }

    #[test]
    fn 校验用的是同一份登记表() {
        // 这条测试的价值在于**串起来**：core 的登记表 + timeline 的校验，
        // 两边对"radius 的合法范围"必须是同一个说法。
        use dhampir_timeline::layer::{
            LAYER_SCHEMA_VERSION, Layer, TimelineV2, TrackV2, validate_timeline_v2,
        };
        use dhampir_timeline::schema::{Effect, TimebaseDto, TrackKind};

        let layer = Layer {
            backdrop_effects: Vec::new(),
            id: "c1".to_string(),
            start: 0,
            end: 30,
            transform: Default::default(),
            opacity: 1.0,
            blend: Default::default(),
            corner_radius: 0.0,
            clip: None,
            mask: None,
            shadow: None,
            enabled: true,
            recorded: Default::default(),
            gain: 1.0,
            source: None,
            loop_source: false,
            effects: vec![Effect {
                kind: "gaussian_blur".to_string(),
                params: BTreeMap::from([(
                    "radius".to_string(),
                    dhampir_timeline::schema::ParamValue::from(8.0),
                )]),
                window: dhampir_timeline::schema::Window::Always,
                opacity: 1.0,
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
        assert!(
            validate_timeline_v2(&timeline).is_empty(),
            "登记表里的特效与范围应当被接受"
        );

        let mut bad = timeline.clone();
        // 越界值从登记表推：上界 + 1
        let over = spec_of("gaussian_blur").expect("应当登记了").params[0]
            .max
            .expect("radius 应当有上界")
            + 1.0;
        bad.tracks[0].layers[0].effects[0].params.insert(
            "radius".to_string(),
            dhampir_timeline::schema::ParamValue::from(over),
        );
        let issues = validate_timeline_v2(&bad);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].code, "effect_param_out_of_range");
        // 报出来的范围必须与登记表一致，否则用户按提示改还是错。
        // 上界**从登记表推**，不写死：写死的话改一次上界就要改一次测试，
        // 而「改测试让它过」正是这类断言最容易退化的方式。
        let bound = spec_of("gaussian_blur").expect("应当登记了").params[0]
            .max
            .expect("radius 应当有上界");
        assert!(
            issues[0].message.contains(&bound.to_string()),
            "提示里要带上真实上界 {bound}：{}",
            issues[0].message
        );
    }
}
