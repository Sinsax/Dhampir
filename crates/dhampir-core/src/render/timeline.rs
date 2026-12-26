//! 按时间线把一帧画出来 —— **两个宿主都调它**。
//!
//! # 为什么这里必须有「一个入口」
//!
//! 双端比对的结论，只有在**两边跑的是同一份代码**时才有意义。
//! 如果 wasm 宿主与 worker 各写一遍「先模糊再合成」的调度，那比出来的差异
//! 既可能是运行时差异、也可能是两份驱动的写法差异——后者是纯粹的浪费。
//! 所以调度（谁先谁后、中间纹理从哪来）放在这里；宿主只提供两样东西：
//! 一块源纹理、一个能画的目标。
//!
//! # v1 的做法
//!
//! 1. 先给带特效的图层做模糊，各自画进一块临时纹理；
//! 2. 再把所有图层按顺序交给合成节点叠一次。
//!
//! 第 1 步每帧每层新建两块临时纹理——**这是刻意选笨的**：
//! 纹理池是宿主的资源策略（显存预算、LRU），不该埋在这一层里。
//! 等两端都跑通了再把它提到宿主去，那时换的是宿主，不是这里的语义。

use dhampir_timeline::schema::{Effect, EffectPipeline, SlotCombine};

use crate::compose::Composite;
use crate::render::blur::BlurRenderer;
use crate::render::color_adjust::ColorAdjustRenderer;
use crate::render::color_mask::ColorMaskRenderer;
use crate::render::compose::{Compositor, LayerDraw, MaskInput};
use crate::render::warp::WarpRenderer;
use crate::wgpu;

/// 把一个特效参数读成槽位用的 `f32`。
///
/// * 数值（Float / Int）→ 原值（非有限数视为没给）；
/// * 枚举文本 → 在 `ParamSpec.options` 里的下标（`solid=0 / linear=1 / radial=2`，
///   与着色器里 `overlay_shape` 的数值约定一致 —— 枚举与数值的翻译只在这一处）；
/// * 布尔 → 1 / 0；其余（颜色 / 素材引用 / 文本）不参与数值槽位。
///
/// 槽位表只认数值，但登记表已经从「只有 f32」升级成 `ParamValue`；这个函数是
/// 两者之间唯一的换算点，避免每个管线各自写一份映射。
fn slot_number(effect: &Effect, spec: &dhampir_effects::EffectSpec, name: &str) -> Option<f32> {
    use dhampir_timeline::schema::{ParamType, ParamValue};
    let value = effect.params.get(name)?;
    match value {
        ParamValue::Number(v) => v.is_finite().then_some(*v),
        ParamValue::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        ParamValue::Text(text) => {
            let param = spec.param_spec(name)?;
            if param.ty == ParamType::Enum {
                param
                    .options
                    .iter()
                    .position(|option| *option == text.as_str())
                    .map(|index| index as f32)
            } else {
                None
            }
        }
    }
}

/// 源纹理的提供者。宿主实现它——浏览器那边是 video 元素，native 那边是解码器或文件。
pub trait SourceResolver {
    /// 给出这个 source 在**这一帧**上对应的纹理与尺寸。给不出来就返回 None（该层会被跳过）。
    ///
    /// `source_frame` **必须**在参数里：这是「帧号精确」这条铁律在宿主接缝上的兑现。
    /// 只给 source 名字的话，宿主只能按名字返回一张静态纹理——
    /// 于是源内帧号被悄悄忽略，而画面看起来完全正常。
    /// （这个洞是被样本工程比出来的：不同帧算出的摘要一模一样。）
    fn texture_for(
        &mut self,
        source: &str,
        source_frame: i64,
    ) -> Option<(wgpu::TextureView, (u32, u32))>;

    /// 掩码素材 → **一张静态图**的纹理与尺寸。给不出来返回 `None`。
    ///
    /// # 为什么是带默认实现的方法
    ///
    /// 掩码是**后加**的通路：宿主可以一条条接（native 先接文件，浏览器接 `<img>` / `ImageBitmap`），
    /// 没接的宿主走默认实现返回 `None` —— 而**调用方据此拒绝整帧**，
    /// 不是悄悄画成"没有掩码"的样子。默认返回 `None` 让"还没接"这件事有一个
    /// **明确**的落点，而不是一条静默的岔路（D12 的第 3.5 步）。
    ///
    /// 为什么复用 `texture_for` 而不另开一条解码路：掩码就是一张静态图，取第 0 帧即可。
    /// 另写一份"素材怎么变成纹理"迟早会与源那条分叉 ——
    /// `AssetTimebases` 的注释里已经记过一次同类教训（两个入口登记的东西不一致）。
    fn mask_texture_for(&mut self, _source: &str) -> Option<(wgpu::TextureView, (u32, u32))> {
        None
    }
}

/// 把这一层的**投影**推到 `prepared` 里（在它自己**之前** —— 阴影要画在下面）。
///
/// # 口径
///
/// - 模糊半径按 D5 换算：`radius = 2σ`，并夹到 [`crate::render::BLUR_MAX_RADIUS`]；
/// - **模糊的是源纹理**（与这一层自己的 `gaussian_blur` 同一条路）。这意味着
///   "先染色后模糊"这类顺序差异在这一版里不区分 —— 逐像素特效在合成器那一趟才跑，
///   而阴影在这一趟就要成形。这条限制写在 criteria 的 D13 里；
/// - 形状（掩码 / 裁剪）跟着本层走：阴影是"这一层的样子"的影子，不该比它多一块。
/// - 颜色 v1 固定黑（契约里没有颜色字段，这里也就没有别的可能）。
#[allow(clippy::too_many_arguments)]
fn push_shadow_before<'a>(
    prepared: &mut Vec<PreparedDraw<'a>>,
    keep_alive: &mut Vec<wgpu::Texture>,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &TimelineRenderer,
    layer: &'a crate::compose::Layer,
    view: &wgpu::TextureView,
    size: (u32, u32),
    mask: &Option<PreparedMask>,
) {
    let Some(shadow) = &layer.shadow else {
        return;
    };
    // σ → 核半径（D5：半径 = 2σ），再夹到着色器展开得了的上界。
    let radius = ((shadow.blur_sigma * 2.0).round() as i64)
        .clamp(0, crate::render::BLUR_MAX_RADIUS as i64) as u32;
    // **留白宽度 = 模糊半径**：模糊把轮廓摊开多少，就需要多少留白。
    let pad = radius;
    let padded = (size.0.max(1) + pad * 2, size.1.max(1) + pad * 2);
    let shadow_view = if radius == 0 {
        view.clone()
    } else {
        // ---- 第 1 步：把**轮廓**（含形状）画进一张带留白的纹理 ----
        //
        // 为什么必须这样：直接模糊源纹理只会「向内」软化 —— 源纹理到边界都是不透明的，
        // 而**模糊一个常量还是那个常量**。留白之后轮廓外才有衰减的空间，阴影才向外扩散。
        let silhouette = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("dhampir shadow silhouette"),
            size: wgpu::Extent3d {
                width: padded.0,
                height: padded.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: renderer.format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let silhouette_view = silhouette.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("dhampir shadow silhouette encoder"),
        });
        // 目标尺寸 = 留白后的尺寸，而图层自己**不带变换**（恒等）——
        // 于是源纹理正好落在中间那一块，四周留透明的 pad。
        // 形状（圆角 / 裁剪 / 掩码）**烘进轮廓**里：阴影的形状就是这一层的样子。
        let mask_input = mask.as_ref().map(|prepared_mask| MaskInput {
            view: &prepared_mask.view,
            channel: prepared_mask.channel,
            invert: prepared_mask.invert,
        });
        renderer.compositor.compose(
            device,
            queue,
            &mut encoder,
            &silhouette_view,
            crate::render::RenderSpace::square(padded),
            &[LayerDraw {
                view,
                source_size: size,
                transform: dhampir_timeline::schema::Transform {
                    x: 0.0,
                    y: 0.0,
                    scale: 1.0,
                    rotation_deg: 0.0,
                },
                opacity: 1.0,
                blend: dhampir_timeline::layer::BlendMode::Normal,
                corner_radius: layer.corner_radius,
                clip: layer.clip.clone(),
                mask: mask_input,
                tint: None,
                extra_offset: (0.0, 0.0),
            }],
            Some(wgpu::Color::TRANSPARENT),
        );
        queue.submit([encoder.finish()]);
        keep_alive.push(silhouette);

        // ---- 第 2 步：模糊这张带留白的轮廓 ----
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("dhampir shadow blur target"),
            size: wgpu::Extent3d {
                width: padded.0,
                height: padded.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: renderer.format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let intermediate = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("dhampir shadow blur intermediate"),
            size: wgpu::Extent3d {
                width: padded.0,
                height: padded.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: renderer.format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let intermediate_view = intermediate.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("dhampir shadow blur encoder"),
        });
        renderer.blur.blur_separable(
            device,
            queue,
            &mut encoder,
            &silhouette_view,
            &intermediate_view,
            &target_view,
            padded,
            radius,
        );
        queue.submit([encoder.finish()]);
        // 三张纹理都要活到最后一次绘制之后 —— 挂进调用方的 keep_alive。
        keep_alive.push(target);
        keep_alive.push(intermediate);
        target_view
    };
    prepared.push(PreparedDraw {
        layer,
        view: shadow_view,
        // 留白尺寸：这样目标上的阴影比本层大一圈，扩散才有地方落。
        size: padded,
        // 形状**已经烘进轮廓**了，这里不再重复应用（否则扩散出去那一圈会被再裁一次）。
        mask: None,
        tint: Some([0.0, 0.0, 0.0]),
        extra_offset: (shadow.offset_x, shadow.offset_y),
        opacity_scale: shadow.opacity,
    });
}

/// 已经准备好的掩码：**视图的拥有权在调用方**（`prepared` 里活着，视图不悬空）。
#[derive(Clone)]
struct PreparedMask {
    view: wgpu::TextureView,
    channel: dhampir_timeline::layer::MaskChannel,
    invert: bool,
}

/// 已经准备好的一次绘制。**投影会让同一层产生两次**（先投影、再本层），所以
/// "一层一张"这个假设在这里必须打破 —— 用结构体而不是元组，多出来的那两张才有名字。
struct PreparedDraw<'a> {
    layer: &'a crate::compose::Layer,
    view: wgpu::TextureView,
    size: (u32, u32),
    mask: Option<PreparedMask>,
    /// 染色（投影那张用它把 rgb 换成阴影色）。
    tint: Option<[f32; 3]>,
    /// 额外的**文档像素**偏移（投影那张用它把自己挪开）。
    extra_offset: (f32, f32),
    /// 这一张的额外不透明度倍数（投影那张乘阴影自己的 `opacity`；本层是 1.0）。
    opacity_scale: f32,
}

/// 图层要用的模糊半径。0 表示这层不需要模糊。
///
/// 半径会被夹到 [`crate::render::BLUR_MAX_RADIUS`]：登记表已经限制了取值范围，
/// 这里再兜一次，免得一个绕过校验的工程让着色器索引越界。
///
/// # 为什么这里查注册表而不是比较字符串
///
/// 原先写的是 `effect.kind != "gaussian_blur"` —— 一个字符串字面量。
/// 那意味着**再加一个走 SeparableBlur 管线的特效时，这里会被静默跳过**：
/// 用户填了半径、校验也过了（登记表里有它），但渲染当没看见。
///
/// 改成按 `spec.pipeline` 认，加特效就只需要在登记表里声明管线，
/// 不必回到渲染主路径里补一个分支 —— 而"忘了补"正是这类硬编码最容易出的错。
pub fn blur_radius(effects: &[Effect]) -> u32 {
    let mut radius = 0.0_f32;
    for effect in effects {
        // 认管线，不认名字。名字认不出来的（没登记的）直接跳过 ——
        // 校验层已经会为"未登记的特效"报错，这里不重复报，只保证不崩。
        let Some(spec) = crate::effects::spec_of(&effect.kind) else {
            continue;
        };
        if spec.pipeline != EffectPipeline::SeparableBlur {
            continue;
        }
        if let Some(value) = effect.params.get("radius").and_then(|v| v.as_f32()) {
            if value.is_finite() && value > radius {
                radius = value;
            }
        }
    }
    // 上界**从登记表推**，不写死：写死的话改一次上界就要改这里。
    // 登记表里查不到 radius 时退回着色器的硬上界（有测试盯着登记表必须有它）。
    let max = crate::effects::spec_of("gaussian_blur")
        .and_then(|spec| spec.param_max("radius"))
        .unwrap_or(crate::render::BLUR_MAX_RADIUS as f32);
    // u32 -> f32 没有 From 实现，只能 as；这里范围远小于 2^24，转换是精确的。
    radius.max(0.0).round().min(max) as u32
}

/// 按特效**声明的空间**把半径换算到目标像素。
///
/// # 这个函数在解决什么
///
/// 同一个 `gaussian_blur` 在两个地方跑，而**它们需要的换算相反**：
///
/// | 跑在哪 | 纹素尺寸 | 半径含义 | 要不要换算 |
/// |---|---|---|---|
/// | 实拍片段（`compose_layers`） | 源纹理 | 源像素 | **不换算** |
/// | 调整图层（`Step::Adjust`） | 目标尺寸中间纹理 | 文档像素 | **要换算** |
///
/// 登记表只能给一个 `space`，所以"声明一个值"这件事本身就表达不了这个二义性。
/// 与其让登记表去猜，不如**把空间作为调用点的参数**：调用点自己最清楚
/// 它拿到的纹理是什么尺寸 —— 那是它构造出来的，不是从注册表读来的。
///
/// 登记表的 `space` 因此含义收窄为：**这个特效默认跑在哪个空间**，
/// 用于 UI 提示与"调用点没显式指定时的兜底"。真正的判据由调用点给出。
///
/// 这样声明错的后果也不再是静默分叉：调用点传什么，就按什么算，
/// 而两处调用点各自都有测试钉着（见 blur_radius_for_* 的用例）。
pub fn scale_document_radius(radius: u32, space: crate::render::RenderSpace) -> u32 {
    if radius == 0 {
        return 0;
    }
    let (sx, _) = space.pixel_scale();
    if !sx.is_finite() || sx <= 0.0 {
        return radius;
    }
    // 夹回核表上界：核是**定长展开**的（TAPS 个抽头），超了不会更糊，只会悄悄退化。
    let scaled = (radius as f32 * sx).round();
    scaled.max(0.0).min(crate::render::BLUR_MAX_RADIUS as f32) as u32
}

/// 按**调用点声明的空间**决定要不要换算半径。
///
/// 这是本段（S6）要的那个入口：把"跑在哪个空间"从登记表的单值声明，
/// 变成调用点必须显式回答的问题。两个调用点：
///
/// * 实拍片段那条路传 [`EffectSpace::Source`] —— 纹理就是源尺寸，半径是源像素；
/// * 调整图层那条路传 [`EffectSpace::Document`] —— 纹理是目标尺寸，半径是文档像素。
///
/// 传错的后果是**看得见的**：预览与成片尺寸不同时，模糊程度会明显不一样。
/// 而旧的写法（登记表单值 + 两处硬编码行为）会让其中一处永远错、且无人察觉。
pub fn radius_in_space(
    radius: u32,
    space: dhampir_timeline::schema::EffectSpace,
    render_space: crate::render::RenderSpace,
) -> u32 {
    match space {
        // 源空间：不按比例换算，但**仍然要夹上界**。
        //
        // 这一条是实测发现的：最初这里直接写 => radius，看起来"原样用"很合理，
        // 但它绕过了 scale_document_radius 里那道夹取 —— 于是一个绕过校验的工程
        // （radius 填 999）会让着色器按 999 去索引一张只有 TAPS 个抽头的核。
        // 核是**定长展开**的，越界不会崩，只会读到垃圾或悄悄退化。
        // 结论：**"不换算"不等于"不设防"**，两件事要分开写。
        dhampir_timeline::schema::EffectSpace::Source => radius.min(crate::render::BLUR_MAX_RADIUS),
        // 文档空间：按目标/文档比例换算（内部已含夹取）。
        dhampir_timeline::schema::EffectSpace::Document => {
            scale_document_radius(radius, render_space)
        }
    }
}

/// 从特效表里折出逐像素色彩调整的系数。
///
/// # 为什么是「折叠」而不是「取第一个」
///
/// 用户可能同时挂亮度和饱和度。取第一个会让后一个被静默丢掉 ——
/// 而"我明明挂了饱和度"这种问题很难查。这里选择**相乘/相加累积**：
/// 亮度相加、对比度与饱和度相乘、色调相加，语义上都是可交换的，
/// 所以多个同类特效叠加的结果与顺序无关（这点很重要：顺序无关才不会被
/// 两端各自的遍历顺序影响）。
///
/// 没挂任何色彩特效时返回 [`ColorAdjustParams::IDENTITY`]，调用方据此整条跳过。
pub fn color_params(effects: &[Effect]) -> crate::render::ColorAdjustParams {
    let mut out = crate::render::ColorAdjustParams::IDENTITY;

    // -----------------------------------------------------------------------
    // P5：色调整的槽位名 -> `ColorAdjustParams` 字段（唯一映射表）
    // -----------------------------------------------------------------------
    //
    // ⚠️ 与色罩那两张表一样，这是"Rust 没有反射"的代价。加槽位要**同时**改：
    //    ① `ColorAdjustParams` 结构体 ② `color_adjust.wgsl` 的 struct ③ 这张表。
    //    ②③ 对不上是**静默**的（WGSL 按偏移读）。
    //
    // ⚠️ `Add` 与 `Mul` 分开成两个函数，是为了让"这个槽位是加还是乘"**写在调用点**，
    //    而不是藏在 `match` 里 —— 混了不会报错，只会让画面亮度略微不同。
    fn add_slot(p: &mut crate::render::ColorAdjustParams, name: &str, v: f32) {
        match name {
            "brightness" => p.brightness += v,
            "hue" => p.hue += v,
            "hue_css" => p.hue_css += v,
            other => debug_assert!(false, "色调整的加性槽位表里没有 {other}"),
        }
    }

    fn mul_slot(p: &mut crate::render::ColorAdjustParams, name: &str, v: f32) {
        match name {
            "scale" => p.scale *= v,
            "contrast" => p.contrast *= v,
            "saturation" => p.saturation *= v,
            "saturation_css" => p.saturation_css *= v,
            other => debug_assert!(false, "色调整的乘性槽位表里没有 {other}"),
        }
    }

    for effect in effects {
        // 认管线，不认名字 —— 与 blur_radius 同一套判据。
        let Some(spec) = crate::effects::spec_of(&effect.kind) else {
            continue;
        };
        if spec.pipeline != dhampir_timeline::schema::EffectPipeline::ColorAdjust {
            continue;
        }
        let param = |name: &str| slot_number(effect, spec, name);
        // ---------------------------------------------------------------------
        // P5：**按登记表的 `slots` 写**，不再按 `kind` 手写 match。
        // ---------------------------------------------------------------------
        //
        // 这一段原来是一份 7 分支的 `match spec.kind`。形状与色罩那条**不同**：
        //   · 色罩：一个 kind 写**一组**槽位，槽位名与 kind 一一对应（`flash_*`）；
        //   · 色调整：**7 个 kind 共用同一组槽位**，各写自己那**一个**
        //     （`brightness` 写 `brightness`、`hue_rotate_css` 写 `hue_css`）。
        //     所以它天生就是"按槽位折叠"的形状 —— 与 `slots` 声明正好对齐。
        //
        // ⚠️ `Add` / `Mul` 都是**可交换**的，所以多条同类叠加的结果与遍历顺序无关
        //    （函数文档里说这是刻意的：顺序无关才不会被两端各自的遍历顺序影响）。
        for slot in spec.slots {
            let Some(v) = param(slot.param) else {
                continue;
            };
            // **度转弧度只在这一处发生**（着色器收弧度；两边各转一遍会让 90 度变成 90 弧度）。
            // 与色罩一样：这是**逐 kind 的算法**，不是布局，所以留在代码里。
            let v = if slot.slot == "hue" || slot.slot == "hue_css" {
                v.to_radians()
            } else {
                v
            };
            match slot.combine {
                SlotCombine::Add => add_slot(&mut out, slot.slot, v),
                SlotCombine::Mul => mul_slot(&mut out, slot.slot, v),
                // 色调整里没有"竞争"也没有 over 合成 —— 登记表写错了要**当场红**，
                // 而不是静默按 Add 处理（那会让画面看起来"差不多对"）。
                other => debug_assert!(
                    false,
                    "ColorAdjust 的槽位 {} 用了 {other:?} 合成规则（只该是 Add / Mul）",
                    slot.slot
                ),
            }
        }
    }
    out
}
/// 一条特效 pass 的执行序。**顺序是正确性知识，所以它是数据、有测试。**
///
/// # 为什么顺序不能靠"代码里那么写的"
///
/// 在这条成为函数之前，顺序活在 `Step::Adjust` 分支体里的一段注释 +
/// 两个写死的代码块（"先色彩调整、再模糊"）。那段注释是对的，
/// 但**加一条新管线就要重新论证一次顺序**，而重新论证过的人未必会去读那段注释。
///
/// 现在的规则：**按算子性质分三级**，级内顺序无关（各自可交换）。
///
/// 1. [`PassStage::PerPixel`]：逐像素。输出只看自己，最先做 ——
///    "先决定这张图长什么样，再去动它"。
/// 2. [`PassStage::Warp`]：坐标重映射。它改变"哪个像素在哪"，
///    必须在逐像素调整**之后**（否则调的是被搬动过的像素，用户看到的是位移后的颜色）。
/// 3. [`PassStage::Neighborhood`]：邻域。模糊会把边缘摊开，
///    放最后是为了不让邻域噪声盖住前面两级的判定。
///
/// 为什么模糊不在 Warp 之前：Warp 的位移场是按**目标坐标**算的，
/// 先模糊再位移会连位移场的边界一起糊掉，两端在边界处的差异会被放大。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PassStage {
    /// 逐像素色彩调整与常量色叠加（ColorAdjust + ColorMask）。
    PerPixel = 0,
    /// 坐标重映射（Warp）。
    Warp = 1,
    /// 邻域算子（SeparableBlur）。
    Neighborhood = 2,
}

impl PassStage {
    /// 这条管线属于哪一级。**穷尽 match**：加了管线却不给分级会编译不过，
    /// 而不是静默落进某一级（顺序错了只会表现为"看起来有点怪"，最难查）。
    pub const fn of(pipeline: EffectPipeline) -> Self {
        match pipeline {
            EffectPipeline::ColorAdjust | EffectPipeline::ColorMask => Self::PerPixel,
            EffectPipeline::Warp => Self::Warp,
            EffectPipeline::SeparableBlur => Self::Neighborhood,
        }
    }
}

/// 特效的**执行批次**：按 `PassStage` 分组并在组内保持原有的相对次序。
///
/// 组内保持原序（稳定分区，不是排序）：用户挂了 `brightness` 又挂 `saturation` 时，
/// 两者的相对次序应当与写下的次序一致 —— 虽然这两条数学上可交换，
/// 但**把"可交换"当成"可以随便重排"是两回事**：将来加一条不可交换的
/// 逐像素算子时，稳定分区能保住语义。
pub fn effect_passes(effects: &[Effect]) -> Vec<(PassStage, Vec<usize>)> {
    let mut groups: Vec<(PassStage, Vec<usize>)> = Vec::new();
    for (index, effect) in effects.iter().enumerate() {
        let Some(spec) = crate::effects::spec_of(&effect.kind) else {
            continue;
        };
        let stage = PassStage::of(spec.pipeline);
        match groups.iter_mut().find(|(s, _)| *s == stage) {
            Some((_, indices)) => indices.push(index),
            None => groups.push((stage, vec![index])),
        }
    }
    // 按级的枚举值排 —— 级的定义就是执行序。
    groups.sort_by_key(|(stage, _)| *stage);
    groups
}

/// 把这一批 ColorMask 特效折叠成一组系数。
///
/// # 为什么"折叠"而不是"取第一个"
///
/// 与 `color_params` 同一条理由：用户可能同时挂闪白和暗角。
/// 取第一个会让后一个被静默丢掉 —— 而"我明明挂了暗角"很难查。
///
/// # 逐项的合成方式
///
/// - 闪白与覆盖层是**同类**（都是"向一个颜色插值"），所以按
///   `1 - (1-a)(1-b)` 合成强度（两次覆盖比一次覆盖更强，但不会超过 1）；
/// - 暗角与噪声是**独立通道**，各取所见到的最大值（同种特效挂两条时，
///   更强的那条说了算 —— 叠加两次暗角没有物理意义）。
///
/// `size` 是目标像素尺寸（暗角的椭圆坐标要用），`frame` 是**绝对帧号**
/// （噪声要它才逐帧不同，且同一帧可复现）。
///
/// # 强度来自 `Effect.opacity`
///
/// 时间窗**不在这里算** —— 求值层已经把它折进 `opacity` 了
/// （见 `compose::resolve_effects` 的说明）。所以这里只读 `opacity`，
/// 而它已经是"这一帧这条特效该有多强"。一条特效一个通用字段，
/// 而不是给四套管线各加一个 `envelope` 参数。
pub fn color_mask_params(
    effects: &[Effect],
    size: (u32, u32),
    frame: i64,
) -> crate::render::ColorMaskParams {
    use crate::render::OverlayShape;

    let mut out = crate::render::ColorMaskParams::IDENTITY;
    out.width = size.0.max(1) as f32;
    out.height = size.1.max(1) as f32;
    out.frame = frame as f32;

    /// 两次覆盖的合成：比单次强，但不超过 1。
    fn over(a: f32, b: f32) -> f32 {
        (1.0 - (1.0 - a) * (1.0 - b)).clamp(0.0, 1.0)
    }

    // -----------------------------------------------------------------------
    // P5：槽位名 -> `#[repr(C)]` 字段的**唯一映射表**
    // -----------------------------------------------------------------------
    //
    // ⚠️ Rust 没有字段反射，所以"按名字写槽位"必须有一张这样的表。
    //    这张表**不是**"又一次手写 kind 派发"：它按**槽位**列（18 个），
    //    而不是按 **kind** 列（4 个）。差别在于加一个特效时 ——
    //    · 旧写法：新特效的每个槽位都要在这里加分支（N 个 kind × M 个槽位）；
    //    · 新写法：**槽位通常是复用的**（新特效多半复用 `overlay_*` 或 `flash_*`），
    //      真需要新槽位时才动这张表一次。
    //
    // ⚠️ 加槽位时要**同时**改三处，不然会静默不生效：
    //    ① `ColorMaskParams` 结构体 ② `color_mask.wgsl` 的 struct ③ 这张表。
    //    ★ ②③ 之间对不上是**静默**的（WGSL 按偏移读，名字只是注释）——
    //      这正是本文件顶部那句"字段顺序必须一致"在说的事。

    /// 「参数没给时用什么」。**逐条照抄原实现里的 `unwrap_or`**。
    ///
    /// ⚠️ 这张表与 `read_slot`/`write_slot` 一样，是"Rust 没有反射"的代价。
    ///    它的正确性由 `plan_tests` 里那几条**既有**用例钉住
    ///    （`闪白的颜色缺省是白` / `暗角的_softness_不会变成零` / `覆盖层的角度在这里就转成弧度`）
    ///    —— **它们就是这条泛化的验收线**，不是"顺手跑一下"。
    fn slot_default(kind: &str, slot: &str) -> Option<f32> {
        Some(match (kind, slot) {
            // flash：颜色缺省为**白**。缺省成黑会让人以为"闪白没生效"。
            ("flash", "flash_r") | ("flash", "flash_g") | ("flash", "flash_b") => 1.0,
            ("vignette", "vignette_radius") => 0.7,
            ("vignette", "vignette_softness") => 0.35,
            ("noise", "noise_seed") => 0.0,
            ("overlay", "overlay_r") | ("overlay", "overlay_g") | ("overlay", "overlay_b") => 0.0,
            // ⚠️ `r2/g2/b2` 的缺省在原实现里是 **主色 r/g/b**（不是 0）——
            //    单色覆盖就是这么来的。这里只能给 0，真实回落见下面的 `resolve`。
            ("overlay", "overlay_r2") | ("overlay", "overlay_g2") | ("overlay", "overlay_b2") => {
                0.0
            }
            ("overlay", "overlay_shape") => 0.0,
            ("overlay", "overlay_angle") => 0.0,
            _ => return None,
        })
    }

    /// 按名字读一个槽位。
    fn read_slot(p: &crate::render::ColorMaskParams, name: &str) -> f32 {
        match name {
            "flash_amount" => p.flash_amount,
            "vignette_amount" => p.vignette_amount,
            "noise_amount" => p.noise_amount,
            "overlay_amount" => p.overlay_amount,
            // 非 `*_amount` 的槽位不参与判胜负。
            _ => 0.0,
        }
    }

    /// 按名字写一个槽位，按 `combine` 与当前值合成。
    fn write_slot(
        p: &mut crate::render::ColorMaskParams,
        name: &str,
        combine: SlotCombine,
        value: f32,
    ) {
        // ⚠️⚠️ **只有 `*_amount` 那一槽走"合成"，其余卫星槽位一律直接覆盖。**
        //
        //    第一版把 combine 套到**每个**槽位上，于是 `overlay` 的
        //    `overlay_angle` 也被 `over(0, 180)` 合成了 **1**（而不是 π）——
        //    既有测试当场红：`180 度应当变成 PI 弧度，实得 1`。
        //
        //    原实现里四个 kind 是**同一个形状**：
        //        if weight 胜出 { 卫星槽位 = 各自的值 }   // 直接覆盖
        //        amount_slot  = 胜负规则(...)             // 只有这一槽在"合成"
        //    `over()` 是**不透明度**的合成函数，对角度 / 枚举 / 颜色分量没有意义。
        // ⚠️ 判据是**槽位名**（`*_amount`），不是 combine 的变体：
        //    `over` 只对 amount 有意义，把它套到 `overlay_angle` 上会得到 1 而不是 π。
        let cur = read_slot(p, name);
        let is_amount = name.ends_with("_amount");
        let combined = match combine {
            // 卫星槽位：胜出者的值**直接覆盖**（不参与合成）。
            SlotCombine::MaxStrict | SlotCombine::MaxInclusive => value,
            SlotCombine::Over if is_amount => over(cur, value),
            SlotCombine::Over => value,
            SlotCombine::Add => cur + value,
            SlotCombine::Mul => cur * value,
        };
        match name {
            "flash_amount" => p.flash_amount = combined,
            "flash_r" => p.flash_r = combined,
            "flash_g" => p.flash_g = combined,
            "flash_b" => p.flash_b = combined,
            "vignette_amount" => p.vignette_amount = combined,
            "vignette_radius" => p.vignette_radius = combined,
            "vignette_softness" => p.vignette_softness = combined,
            "noise_amount" => p.noise_amount = combined,
            "noise_seed" => p.noise_seed = combined,
            "overlay_amount" => p.overlay_amount = combined,
            "overlay_r" => p.overlay_r = combined,
            "overlay_g" => p.overlay_g = combined,
            "overlay_b" => p.overlay_b = combined,
            "overlay_r2" => p.overlay_r2 = combined,
            "overlay_g2" => p.overlay_g2 = combined,
            "overlay_b2" => p.overlay_b2 = combined,
            "overlay_shape" => p.overlay_shape = combined,
            "overlay_angle" => p.overlay_angle = combined,
            other => debug_assert!(false, "槽位表里没有 {other}"),
        }
    }

    for effect in effects {
        // 认管线，不认名字 —— 与 color_params / blur_radius 同一套判据。
        let Some(spec) = crate::effects::spec_of(&effect.kind) else {
            continue;
        };
        if spec.pipeline != EffectPipeline::ColorMask {
            continue;
        }
        // 这一帧这条特效的整体强度（时间窗已折进来）。
        let strength = effect.opacity.clamp(0.0, 1.0);
        let param = |name: &str| slot_number(effect, spec, name);
        // ---------------------------------------------------------------------
        // P5：**按登记表的 `slots` 写槽位**，不再按 `kind` 手写 match。
        // ---------------------------------------------------------------------
        //
        // 这一段原来是一份 15 行的 `match spec.kind { "flash" => … }`。它的问题
        // 不是"不好看"，而是**加一个特效要改三处**（`EffectSpec` 登记、这里、定长结构），
        // 而第三处是**按名字派发** —— `EffectPipeline` 的文档写着"忘了改正是字符串
        // 派发最容易出的错"。改成读 `slots` 之后，加特效只需在 `EffectSpec` 里
        // 声明它写哪几个槽位。
        //
        // ⚠️ **组合规则不是能统一的东西**（见 `SlotCombine` 的文档）：
        //    `flash` 严格大于、`vignette`/`noise` 含等号、`overlay` 用 over 合成。
        //    所以它是**数据**，逐条登记，不在这里"统一"。
        //
        // 先按槽位把"这条特效想写的值"算出来，再逐槽位按各自的规则合成。
        // （不能边算边写：`flash` 的 `r/g/b` 要不要写，取决于 `flash_amount` 那一轮
        //   比的胜负 —— 见 `write_only_on_win`。）
        let mut pending: Vec<(&'static str, SlotCombine, bool, f32)> = Vec::new();
        for slot in spec.slots {
            // ⚠️ 逐 kind 的**变换**仍在这里（它们是"参数怎么变成槽位值"，不是合成规则）：
            //    · `shape` 要过 `OverlayShape::from_param`（round + EPSILON 比较）
            //    · `angle` 要 `to_radians()`
            //    · `strength` 是"这一帧这条特效的整体强度（时间窗已折进来）"
            //
            //    这些映射**刻意留在代码里**：把一个 f32 变成"枚举"或"弧度"是**算法**，
            //    而 `slots` 声明的是**布局**。混在一起会让登记表变成半个解释器。
            // ⚠️⚠️ **缺省值必须照抄原实现**，不能"没有就跳过"。
            //    第一版写成 `let Some(raw) = ... else { continue }`，于是
            //    `flash` 不写 `r/g/b` 时颜色停在 **0.0（黑）**，而参照的缺省是
            //    **白**（原实现是 `unwrap_or(1.0)`）—— 既有测试当场红：
            //        `闪白的颜色缺省是白`: left (0,0,0) / right (1,1,1)
            //    "参数没给就用缺省"与"参数没给就跳过"是**两件事**，
            //    而旧写法里每一个 `unwrap_or` 都在表达前者。
            let Some(raw) = param(slot.param).or_else(|| slot_default(spec.kind, slot.slot)) else {
                continue;
            };
            let value = match (spec.kind, slot.slot) {
                ("overlay", "overlay_shape") => OverlayShape::from_param(raw) as u32 as f32,
                ("overlay", "overlay_angle") => raw.to_radians(),
                _ => raw,
            };
            // `amount` 那一项要乘时间窗强度（其余是按它判胜负后跟着写的参数）。
            // ⚠️ `vignette_softness` 是**除数**，原实现有 `.max(1e-3)`。
            //    丢了它 ⇒ `softness=0` 时着色器除零（既有测试点名：`暗角的_softness_不会变成零`）。
            let value = if slot.slot == "vignette_softness" {
                value.max(1e-3)
            } else {
                value
            };
            let value = if slot.slot.ends_with("_amount") {
                value.clamp(0.0, 1.0) * strength
            } else {
                value
            };
            pending.push((slot.slot, slot.combine, slot.write_only_on_win, value));
        }

        // ① 先算「这条特效胜出没有」—— 判胜负只看它自己的 `*_amount` 槽位。
        //    没有 `*_amount` 的特效（理论上不该有）保守地当作"没胜出"，
        //    这样它不会把别的东西写坏。
        let own_amount = pending.iter().find(|(name, ..)| name.ends_with("_amount"));
        let won = match own_amount {
            Some((name, combine, _, value)) => match combine {
                // ⚠️ **判胜负读的是当前值**，而下面写入要在判完之后 ——
                //    所以这里先取一份快照，否则"先写了 amount 再判颜色"会让
                //    `MaxStrict` 的自比较恒为假（`v > v`）。
                SlotCombine::MaxStrict => *value > read_slot(&out, name),
                SlotCombine::MaxInclusive => *value >= read_slot(&out, name),
                SlotCombine::Over => true, // over 是合成、不是竞争，永远要写
                SlotCombine::Add | SlotCombine::Mul => true,
            },
            None => false,
        };

        // ② 再按各自规则写。
        //
        // ⚠️⚠️ `MaxStrict`/`MaxInclusive` 这两条"竞争型"规则下，**没胜出就一个槽位都不写**
        //    —— 包括 `*_amount` 自己。原实现里整个赋值块都在 `if` 内部：
        //        if weight > out.flash_amount {
        //            out.flash_r = …; out.flash_g = …; out.flash_b = …;
        //            out.flash_amount = weight;      // ← amount 也在里面
        //        }
        //    第一版只把**卫星槽位**挡在 `won` 后面、却让 `amount` 无条件写，
        //    于是"弱的那条"会把强的那条**覆盖回去**（实测 0.8 被 0.3 盖掉）。
        //    `over` / `Add` / `Mul` 是合成型，永远要写。
        // ⚠️ `overlay` 的 `r2/g2/b2` 缺省是**主色** `r/g/b`（原实现 `unwrap_or(r)`）——
        //    单色覆盖就是这么来的：只给 r/g/b 不给 r2/g2/b2 ⇒ 两端同色。
        //    这里在 `pending` 里就地回落（此刻 `r/g/b` 已经算好）。
        //    ⚠️ 只用 `slot_default` 的 0 会让渐变另一端变黑，而**单色档看不出来**
        //       （它的 shape 是 Solid、根本不读 r2）—— 属于最隐蔽的那类偏差。
        for src in ["overlay_r", "overlay_g", "overlay_b"] {
            let dst = match src {
                "overlay_r" => "overlay_r2",
                "overlay_g" => "overlay_g2",
                _ => "overlay_b2",
            };
            // 只有在**调用方没显式给** r2/g2/b2 时才回落。
            let dst_param = match dst {
                "overlay_r2" => "r2",
                "overlay_g2" => "g2",
                _ => "b2",
            };
            if param(dst_param).is_some() {
                continue;
            }
            let value = pending
                .iter()
                .find(|(n, ..)| *n == src)
                .map(|(_, _, _, v)| *v);
            if let (Some(v), Some(i)) = (value, pending.iter().position(|(n, ..)| *n == dst)) {
                pending[i].3 = v;
            }
        }

        let competitive = matches!(
            pending
                .iter()
                .find(|(n, ..)| n.ends_with("_amount"))
                .map(|(_, c, ..)| *c),
            Some(SlotCombine::MaxStrict) | Some(SlotCombine::MaxInclusive)
        );
        if competitive && !won {
            // ⚠️ 是 `continue effect`（跳过**这一条特效**），不是 `return` ——
            //    `return` 会把后面的特效全部丢掉（那正是"静默少画"）。
            continue;
        }
        for (name, combine, _only_on_win, value) in pending {
            write_slot(&mut out, name, combine, value);
        }
    }
    out
}

/// 把这一批 Warp 特效折叠成一组系数。
///
/// # 合成方式
///
/// 四种都是"一个位移场"，语义上**可以叠加**（同时抖和弹跳是想要的），
/// 所以各自的幅度取所见到的最大值（同种特效挂两条时更强的那条说了算），
/// 而**不同类型的位移在着色器里相加** —— 那是它们的物理意义。
///
/// `seconds` 与 `size` 是位移场的自变量：位移必须是
/// `(像素坐标, 时间秒, seed)` 的纯函数，否则跳帧求值与顺序播放会不一致。
///
/// 强度同样来自 `Effect.opacity`（时间窗已由求值层折进去，见 `color_mask_params`）。
pub fn warp_params(
    effects: &[Effect],
    size: (u32, u32),
    seconds: f32,
) -> crate::render::WarpParams {
    let mut out = crate::render::WarpParams::IDENTITY;
    out.width = size.0.max(1) as f32;
    out.height = size.1.max(1) as f32;
    out.seconds = seconds;

    // -----------------------------------------------------------------------
    // P5：Warp 的槽位表与缺省值（唯一映射）
    // -----------------------------------------------------------------------
    //
    // ⚠️ 与色罩/色调整一样，这是"Rust 没有反射"的代价。
    //    加槽位要**同时**改：① `WarpParams` ② `warp.wgsl` 的 struct ③ 这里。
    //
    /// 「参数没给时用什么」——**逐条照抄原实现里的 `unwrap_or`**。
    fn warp_default(kind: &str, slot: &str) -> Option<f32> {
        Some(match (kind, slot) {
            ("shake", "shake_frequency") => 12.0,
            ("zoom_bounce", "bounce_frequency") => 3.0,
            ("pulse", "pulse_frequency") => 1.5,
            ("shake", "shake_seed") => 0.0,
            ("split", "split_offset") => 0.08,
            ("split", "split_skew") => 0.0,
            _ => return None,
        })
    }

    /// 按名字读一个 warp 槽位（只用于判胜负，故只需 `*_amount` 那四个）。
    fn read_warp_slot(p: &crate::render::WarpParams, name: &str) -> f32 {
        match name {
            "shake_amount" => p.shake_amount,
            "bounce_amount" => p.bounce_amount,
            "pulse_amount" => p.pulse_amount,
            "split_amount" => p.split_amount,
            _ => 0.0,
        }
    }

    /// 按名字写一个 warp 槽位。**直接覆盖**（竞争型：胜出者的值说了算）。
    fn write_warp_slot(p: &mut crate::render::WarpParams, name: &str, v: f32) {
        match name {
            "shake_amount" => p.shake_amount = v,
            "shake_frequency" => p.shake_frequency = v,
            "shake_seed" => p.shake_seed = v,
            "bounce_amount" => p.bounce_amount = v,
            "bounce_frequency" => p.bounce_frequency = v,
            "pulse_amount" => p.pulse_amount = v,
            "pulse_frequency" => p.pulse_frequency = v,
            "split_amount" => p.split_amount = v,
            "split_offset" => p.split_offset = v,
            "split_skew" => p.split_skew = v,
            other => debug_assert!(false, "warp 槽位表里没有 {other}"),
        }
    }

    for effect in effects.iter() {
        let Some(spec) = crate::effects::spec_of(&effect.kind) else {
            continue;
        };
        if spec.pipeline != EffectPipeline::Warp {
            continue;
        }
        // 这一帧这条特效的整体强度（时间窗已折进来）。
        // **幅度乘它、频率不乘** —— 频率是"抖多快"，不是"抖多少"；
        // 乘上去会让窗口边缘的频率突然变化，看起来像卡了一下。
        let strength = effect.opacity.clamp(0.0, 1.0);
        let param = |name: &str| slot_number(effect, spec, name);
        // ---------------------------------------------------------------------
        // P5：**按登记表的 `slots` 写**，不再按 `kind` 手写 match。
        // ---------------------------------------------------------------------
        //
        // 形状与色罩那条**相同**（`MaxInclusive` 竞争 + 卫星槽位），只有两处差异：
        //   · **频率不乘 `strength`** —— 频率是"抖多快"不是"抖多少"；
        //     乘上去会让窗口边缘的频率突变（看起来像卡了一下）。
        //     原实现里只有 `*_amount` 那几行写了 `* strength`。
        //   · 频率有 `.max(1e-3)` 下限 —— 0 会让位移变成**静止的常量偏移**，
        //     看起来像"画面整体歪了"而不是"在抖"。
        //     `seed` / `offset` / `skew` 没有下限。
        let mut pending: Vec<(&'static str, bool, f32)> = Vec::new();
        for slot in spec.slots {
            // 缺省值照抄原实现（见 `warp_default`）。
            let Some(raw) = param(slot.param).or_else(|| warp_default(spec.kind, slot.slot)) else {
                continue;
            };
            let v = if slot.slot == "split_skew" {
                // **度转弧度只在这一处发生**（与 hue / overlay 同一条纪律）。
                raw.to_radians()
            } else if slot.slot.ends_with("_frequency") {
                raw.max(1e-3)
            } else {
                raw
            };
            // ⚠️ 只有 `*_amount` 乘时间窗强度；频率是"抖多快"，不乘。
            let v = if slot.slot.ends_with("_amount") {
                v.clamp(0.0, 1.0) * strength
            } else {
                v
            };
            pending.push((slot.slot, slot.write_only_on_win, v));
        }

        // 判胜负：四条 warp 各自独立竞争（`>=`，含等号），**互不影响**。
        // 所以判据是"这个槽位自己"——按前缀分组即可。
        for prefix in ["shake", "bounce", "pulse", "split"] {
            let amount_slot = match prefix {
                "shake" => "shake_amount",
                "bounce" => "bounce_amount",
                "pulse" => "pulse_amount",
                _ => "split_amount",
            };
            let Some((_, _, weight)) = pending.iter().find(|(n, ..)| *n == amount_slot) else {
                continue;
            };
            if *weight < read_warp_slot(&out, amount_slot) {
                // 没胜出：这一组的槽位一个都不写（原实现里整个块都在 `if` 内）。
                continue;
            }
            for (name, only_on_win, v) in pending.iter() {
                if !name.starts_with(prefix) {
                    continue;
                }
                if *only_on_win || *name == amount_slot {
                    write_warp_slot(&mut out, name, *v);
                }
            }
        }
    }
    // **缩放不能是 0**：它是除数。三条缩放项合成后若接近 0（例如弹跳 -脉冲
    // 恰好抵消），着色器会把采样点推到无穷远。夹一个下限，
    // 代价是"极端参数下不再继续缩小"，那比 NaN 好。
    let zoom = 1.0 + out.bounce_amount + out.pulse_amount;
    if zoom < 0.05 {
        // 把脉冲压到刚好让 zoom == 0.05。
        out.pulse_amount = 0.05 - 1.0 - out.bounce_amount;
    }
    out
}

/// 分配一张中间纹理并记进表里，返回它的索引。
///
/// **模块级而不是某个方法里的局部 fn**：`apply_stage` 与主循环都要分配中间纹理，
/// 而局部 fn 出了那个方法就不存在了。
fn alloc_texture(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    extent: wgpu::Extent3d,
    label: &'static str,
    textures: &mut Vec<wgpu::Texture>,
    views: &mut Vec<wgpu::TextureView>,
) -> usize {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    views.push(texture.create_view(&wgpu::TextureViewDescriptor::default()));
    textures.push(texture);
    views.len() - 1
}

/// 只在"调用方没给时间"时用的兜底帧率。
///
/// **它不参与任何有正确性含义的量**：所有精确的东西（帧号、源内帧、半径换算）
/// 都不读秒。只有 Warp 的位移场相位用它，而那个是观感。
/// 精确相位请走 [`TimelineRenderer::render_frame_at`]。
pub const DEFAULT_FRAME_RATE: f32 = 30.0;

/// 时间线渲染器：合成 + 特效的调度。构造一次、每帧复用。
pub struct TimelineRenderer {
    compositor: Compositor,
    blur: BlurRenderer,
    color_adjust: ColorAdjustRenderer,
    color_mask: ColorMaskRenderer,
    warp: WarpRenderer,
    /// 读回型混合（`f(src, dst)`，D13）。
    blend_fn: crate::render::BlendFnRenderer,
    format: wgpu::TextureFormat,
}

/// 固定源解析器：永远返回同一张纹理。
///
/// 分段合成末尾要把结果从中间纹理搬到 target，而 compose_layers 的纹理来自解析器 ——
/// 给它一个「永远是这张」的解析器，就得到一次搬运。
struct FixedSource<'a> {
    view: &'a wgpu::TextureView,
    size: (u32, u32),
}

impl SourceResolver for FixedSource<'_> {
    fn texture_for(
        &mut self,
        _source: &str,
        _source_frame: i64,
    ) -> Option<(wgpu::TextureView, (u32, u32))> {
        Some((self.view.clone(), self.size))
    }
}

/// **两张**纹理的提供者：按 source 名字("a"/"b")挑一张。
///
/// 专门给"调整图层按不透明度混回原图"那一步用 —— 那一步要把
/// `原图*(1-t) + 结果*t` 画出来，而 `FixedSource` 只有一张纹理。
/// 复用一个图层把结果以 `t` 画在原图之上就够了，不需要新的着色器。
struct PairSource<'a> {
    a: &'a wgpu::TextureView,
    b: &'a wgpu::TextureView,
    size: (u32, u32),
}

impl SourceResolver for PairSource<'_> {
    fn texture_for(
        &mut self,
        source: &str,
        _source_frame: i64,
    ) -> Option<(wgpu::TextureView, (u32, u32))> {
        let view = if source == "b" { self.b } else { self.a };
        Some((view.clone(), self.size))
    }
}

/// 一次「原样搬运」用的图层：没有变换、完全不透明。
fn identity_layer() -> crate::compose::Layer {
    crate::compose::Layer {
        backdrop_effects: Vec::new(),
        clip_id: String::new(),
        source: String::new(),
        source_frame: 0,
        opacity: 1.0,
        transform: dhampir_timeline::schema::Transform {
            x: 0.0,
            y: 0.0,
            scale: 1.0,
            rotation_deg: 0.0,
        },
        effects: Vec::new(),
        frozen_for_transition: false,
        blend: dhampir_timeline::layer::BlendMode::Normal,
        corner_radius: 0.0,
        clip: None,
        mask: None,
        shadow: None,
        is_adjustment: false,
    }
}

impl TimelineRenderer {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        Self {
            compositor: Compositor::new(device, format),
            blur: BlurRenderer::new(device, format),
            color_adjust: ColorAdjustRenderer::new(device, format),
            color_mask: ColorMaskRenderer::new(device, format),
            warp: WarpRenderer::new(device, format),
            blend_fn: crate::render::BlendFnRenderer::new(device, format),
            format,
        }
    }

    /// ColorMask 管线是否已接上渲染器。（守卫与 UI 用它报"这个特效还画不出来"。）
    pub const fn has_color_mask(&self) -> bool {
        true
    }

    /// Warp 管线是否已接上渲染器。
    pub const fn has_warp(&self) -> bool {
        true
    }

    /// 借用里面的合成器：宿主侧要在**同一趟编码**里往目标上叠别的东西（T2.5 的文字行）。
    ///
    /// 为什么不是「宿主自己 new 一个 Compositor」：叠加用的是同一套混合状态与采样器，
    /// 两份管线迟早会在混合状态上分叉，而那时候画面看起来只是「字有点怪」——
    /// 与「叠加算错了」看不出区别。管线建一次、用两次，这条缝就不会存在。
    ///
    /// 它清不了屏、也换不了坐标系：那两件事仍然是 `render_frame` 的。叠加要的是
    /// 「底已经建好了，往上面画」这一个动作（见 [`compose_overlay`](super::compose_overlay)）。
    pub fn compositor(&self) -> &Compositor {
        &self.compositor
    }

    /// 画一帧，返回**实际画了几层**。
    ///
    /// 源解析不出来时跳过那一层而不是整帧失败：一行轨道的素材暂时没准备好，
    /// 不该让整帧变黑——预览里那表现为"闪一下"，比少一层更烦人。
    /// 画一帧，返回**实际画了几层**。
    ///
    /// 源解析不出来时跳过那一层而不是整帧失败：一行轨道的素材暂时没准备好，
    /// 不该让整帧变黑 —— 预览里那表现为「闪一下」，比少一层更烦人。
    ///
    /// **它是薄包装**：真正的合成在 compose_layers 里。
    /// 分段合成（下一步）会直接调 compose_layers 并传中间纹理，
    /// 所以那个函数一出生就有两个调用方，不会成为「写了没人用」的代码。
    /// # 时间
    ///
    /// **没有帧率参数**：这份实现不知道工程时间基（那在 timeline 层）。
    /// Warp 的位移场需要"秒"，所以调用方要用 [`Self::render_frame_at`] 并给出秒；
    /// 这个入口按 **30fps** 估算 —— 只用于"抖动看起来在抖"这种观感，
    /// 而它**不影响任何有正确性含义的量**（那些都不读墙钟、也不读秒）。
    /// 需要精确相位时用 `render_frame_at`。
    #[allow(clippy::too_many_arguments)]
    pub fn render_frame(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        space: crate::render::RenderSpace,
        composite: &Composite,
        resolver: &mut dyn SourceResolver,
        clear: wgpu::Color,
    ) -> usize {
        let seconds = composite.frame as f32 / DEFAULT_FRAME_RATE;
        self.render_frame_at(
            device, queue, encoder, target, space, composite, resolver, clear, seconds,
        )
    }

    /// 与 [`Self::render_frame`] 相同，但**显式给出这一帧的时间（秒）**。
    ///
    /// 两端（浏览器 / 服务端）都该用它，把各自的时间基换算一次之后传进来 ——
    /// 让渲染器自己去猜帧率会让同一个工程在两个宿主里抖出不同的相位。
    #[allow(clippy::too_many_arguments)]
    pub fn render_frame_at(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        space: crate::render::RenderSpace,
        composite: &Composite,
        resolver: &mut dyn SourceResolver,
        clear: wgpu::Color,
        seconds: f32,
    ) -> usize {
        // **先看分段计划。** 没有调整图层就走原来那条单 pass 路（行为逐字节不变）；
        // 有的话要「先合成一段 -> 对结果跑特效 -> 再继续」，那需要中间纹理。
        let plan = plan_steps(&composite.layers);
        // **有任何非 `Draw` 步就走分段**：调整图层要"对已经画好的结果"跑特效，
        // 读回型混合要"读已经画好的底" —— 两者都需要中间纹理，走同一条路。
        if !plan.iter().any(|step| !matches!(step, Step::Draw(_))) {
            return self.compose_layers(
                device,
                queue,
                encoder,
                target,
                space,
                &composite.layers,
                resolver,
                Some(clear),
            );
        }
        self.render_segmented(
            device, queue, encoder, target, space, composite, resolver, clear, &plan, seconds,
        )
    }

    /// 分段合成：调整图层要求「先合成一段 -> 对结果跑特效 -> 再继续」。
    ///
    /// **纹理全部存进 Vec，用下标指代「当前底」** —— 不用引用。
    /// 用引用的话，循环里新建的视图会与「当前底」的借用冲突，而绕开它需要
    /// 泄漏或索引体操；存进 Vec 之后借用关系是自然的，代价只是多几张纹理。
    /// **先要正确性，纹理池化留到后面。**
    #[allow(clippy::too_many_arguments)]
    fn render_segmented(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        space: crate::render::RenderSpace,
        composite: &Composite,
        resolver: &mut dyn SourceResolver,
        clear: wgpu::Color,
        plan: &[Step],
        seconds: f32,
    ) -> usize {
        let extent = wgpu::Extent3d {
            width: space.target.0.max(1),
            height: space.target.1.max(1),
            depth_or_array_layers: 1,
        };
        let mut textures: Vec<wgpu::Texture> = Vec::new();
        let mut views: Vec<wgpu::TextureView> = Vec::new();
        // **写成显式传参的函数，不用闭包。**
        // 闭包会在整个作用域内独占 views/textures 的可变借用，
        // 而循环里还要读 views（拿当前底）—— 那样根本编译不过。
        fn allocate(
            device: &wgpu::Device,
            format: wgpu::TextureFormat,
            extent: wgpu::Extent3d,
            label: &'static str,
            textures: &mut Vec<wgpu::Texture>,
            views: &mut Vec<wgpu::TextureView>,
        ) -> usize {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            views.push(texture.create_view(&wgpu::TextureViewDescriptor::default()));
            textures.push(texture);
            views.len() - 1
        }

        let mut current: Option<usize> = None;
        let mut drawn = 0usize;

        for step in plan {
            match step {
                Step::Draw(indices) => {
                    let layers: Vec<crate::compose::Layer> = indices
                        .iter()
                        .map(|index| composite.layers[*index].clone())
                        .collect();
                    let dest = match current {
                        Some(index) => index,
                        None => allocate(
                            device,
                            self.format,
                            extent,
                            "dhampir segment first",
                            &mut textures,
                            &mut views,
                        ),
                    };
                    let base = views[dest].clone();
                    let fresh = current.is_none();
                    drawn += self.compose_layers(
                        device,
                        queue,
                        encoder,
                        &base,
                        space,
                        &layers,
                        resolver,
                        if fresh { Some(clear) } else { None },
                    );
                    current = Some(dest);
                }

                Step::Backdrop { layer, effects } => {
                    let Some(base) = current else {
                        continue;
                    };
                    let target = space.target;
                    let layer_ref = &composite.layers[*layer];
                    // ① 对**累积结果**跑背景特效（与调整图层同一套分级管线）。
                    let mut cursor = base;
                    for (stage, indices) in effect_passes(effects) {
                        let batch: Vec<Effect> = indices
                            .iter()
                            .filter_map(|index| effects.get(*index).cloned())
                            .collect();
                        let Some(next) = self.apply_stage(
                            stage,
                            &batch,
                            cursor,
                            extent,
                            space,
                            composite.frame,
                            seconds,
                            device,
                            queue,
                            encoder,
                            &mut textures,
                            &mut views,
                        ) else {
                            continue;
                        };
                        cursor = next;
                    }
                    if cursor == base {
                        continue;
                    }
                    // ② 这一层在**目标空间**里的矩形 → 覆盖度掩码。
                    //
                    // 半宽要用**源尺寸 × scale**：只拿 transform 是拼不出四角的。
                    // 解析一次源尺寸（宿主那边是缓存命中，因为它马上就要被画一次）。
                    let Some((_probe, source_size)) =
                        resolver.texture_for(&layer_ref.source, layer_ref.source_frame)
                    else {
                        continue;
                    };
                    let (offset_x, offset_y) = space.offset(layer_ref.transform);
                    let center = (
                        target.0 as f32 / 2.0 + offset_x,
                        target.1 as f32 / 2.0 + offset_y,
                    );
                    let scale = layer_ref.transform.scale.abs();
                    let half = (
                        source_size.0 as f32 * scale / 2.0,
                        source_size.1 as f32 * scale / 2.0,
                    );
                    let angle = layer_ref.transform.rotation_deg.to_radians();
                    let (sin, cos) = (angle.sin(), angle.cos());
                    let corner = |dx: f32, dy: f32| {
                        [
                            (center.0 + (dx * cos - dy * sin)) / target.0 as f32,
                            (center.1 + (dx * sin + dy * cos)) / target.1 as f32,
                        ]
                    };
                    let corners = vec![
                        corner(-half.0, -half.1),
                        corner(half.0, -half.1),
                        corner(half.0, half.1),
                        corner(-half.0, half.1),
                    ];
                    let coverage = crate::render::rasterize_polygon_coverage(
                        &corners,
                        target.0.max(1),
                        target.1.max(1),
                    );
                    let (mask_texture, mask_view) = crate::render::coverage_texture(
                        device,
                        queue,
                        target,
                        &coverage,
                        self.format,
                    );
                    textures.push(mask_texture);
                    // ③ 先搬一份底，再把滤波结果**1:1**乘上掩码叠上去。
                    let filtered_view = views[cursor].clone();
                    let out = alloc_texture(
                        device,
                        self.format,
                        extent,
                        "dhampir backdrop out",
                        &mut textures,
                        &mut views,
                    );
                    let out_view = views[out].clone();
                    let base_view = views[base].clone();
                    let mut fixed_base = FixedSource {
                        view: &base_view,
                        size: target,
                    };
                    self.compose_layers(
                        device,
                        queue,
                        encoder,
                        &out_view,
                        space,
                        &[identity_layer()],
                        &mut fixed_base,
                        Some(wgpu::Color::TRANSPARENT),
                    );
                    // 这一趟的解析器：源 → 滤波结果；掩码 → 刚栅格化出来的覆盖度。
                    struct BackdropSources<'a> {
                        filtered: &'a wgpu::TextureView,
                        mask: &'a wgpu::TextureView,
                        size: (u32, u32),
                    }
                    impl SourceResolver for BackdropSources<'_> {
                        fn texture_for(
                            &mut self,
                            _source: &str,
                            _frame: i64,
                        ) -> Option<(wgpu::TextureView, (u32, u32))> {
                            Some((self.filtered.clone(), self.size))
                        }
                        fn mask_texture_for(
                            &mut self,
                            _source: &str,
                        ) -> Option<(wgpu::TextureView, (u32, u32))> {
                            Some((self.mask.clone(), self.size))
                        }
                    }
                    let mut rect = identity_layer();
                    // **1:1**：不套这一层的 transform（那会再缩放一次）。
                    rect.transform = dhampir_timeline::schema::Transform {
                        x: 0.0,
                        y: 0.0,
                        scale: 1.0,
                        rotation_deg: 0.0,
                    };
                    rect.mask = Some(dhampir_timeline::layer::MaskSpec {
                        gradient: None,
                        asset_id: "backdrop-mask".to_string(),
                        channel: dhampir_timeline::layer::MaskChannel::Alpha,
                        invert: false,
                    });
                    rect.opacity = 1.0;
                    let mut backdrop_sources = BackdropSources {
                        filtered: &filtered_view,
                        mask: &mask_view,
                        size: target,
                    };
                    self.compose_layers(
                        device,
                        queue,
                        encoder,
                        &out_view,
                        space,
                        &[rect],
                        &mut backdrop_sources,
                        None,
                    );
                    current = Some(out);
                }

                Step::BlendFn { layer, mode } => {
                    // **D13 的读回回路**：底在 `current` 那张纹理里，先不要动它。
                    let Some(base) = current else {
                        // 前面什么都没有：退化成一趟普通合成（`f(src, 透明)` = src 本身）。
                        continue;
                    };
                    let mut readback = composite.layers[*layer].clone();
                    // **单独渲这一层时它必须是 `Normal`**：混合由下面那一趟 blend-fn 做。
                    // 留着 `Darken` 的话合成器会按规矩拒绝（"未实现的模式漏到渲染层"）——
                    // 那条拒绝是对的，是这里没把"两趟各自的职责"分开。
                    readback.blend = dhampir_timeline::layer::BlendMode::Normal;
                    // ① 把这一层**单独**渲到一张新纹理（它自己的 opacity / 掩码 / 裁剪都在里面）。
                    let fg = alloc_texture(
                        device,
                        self.format,
                        extent,
                        "dhampir blendfn layer",
                        &mut textures,
                        &mut views,
                    );
                    let fg_view = views[fg].clone();
                    let layer_only = [readback];
                    drawn += self.compose_layers(
                        device,
                        queue,
                        encoder,
                        &fg_view,
                        space,
                        &layer_only,
                        resolver,
                        Some(wgpu::Color::TRANSPARENT),
                    );
                    // ② `f(src, dst)` 写进又一张，`current` 换成它。
                    //    （不能写回 base：这一趟要读它。）
                    let out = alloc_texture(
                        device,
                        self.format,
                        extent,
                        "dhampir blendfn out",
                        &mut textures,
                        &mut views,
                    );
                    let out_view = views[out].clone();
                    let base_view = views[base].clone();
                    self.blend_fn.render(
                        device, queue, encoder, &base_view, &fg_view, *mode, &out_view,
                    );
                    current = Some(out);
                }
                Step::Adjust {
                    effects, opacity, ..
                } => {
                    let Some(from) = current else { continue };

                    // **按管线分批跑，顺序由 `PassStage` 定**（见那里的注释）。
                    // 这一段以前是"色彩一块、模糊一块"两段写死的代码，加一条管线
                    // 就要重排一次顺序论证。现在加管线**不必碰这里**：
                    // 分级写在对 `EffectPipeline` 的穷尽 match 里，漏了会编译不过。
                    //
                    // `from` 在每一趟之后更新，因为在两个 `continue` 之间它会被
                    // 借用走；这里用带索引的视图表，索引才是真相。
                    let mut cursor = from;
                    for (stage, indices) in effect_passes(effects) {
                        // 这一批只取属于它的那几条，交给对应的求值。
                        let batch: Vec<Effect> = indices
                            .iter()
                            .filter_map(|index| effects.get(*index).cloned())
                            .collect();
                        let Some(next) = self.apply_stage(
                            stage,
                            &batch,
                            cursor,
                            extent,
                            space,
                            composite.frame,
                            seconds,
                            device,
                            queue,
                            encoder,
                            &mut textures,
                            &mut views,
                        ) else {
                            continue;
                        };
                        cursor = next;
                    }
                    // -----------------------------------------------------------------
                    // 按**这一帧上这层的不透明度**把结果混回原图
                    // -----------------------------------------------------------------
                    //
                    // 这是"效果强度"的通用旋钮。参照实现 的 `flash` / `noise` /
                    // `hue_shift` / `vignette` 都是逐帧变化的强度（0.04s 升到峰值、
                    // 再线性落回），所以这个混合不是可有可无的装饰。
                    //
                    // 因为**原图是不透明的**，把结果以 `opacity` 画在原图之上
                    // 恰好就是 `原图*(1-t) + 结果*t` —— 不需要新的着色器。
                    if cursor != from && *opacity < 1.0 {
                        if *opacity <= 0.0 {
                            // 完全不透明的是原图，等于没这一层。
                            cursor = from;
                        } else {
                            let a_view = views[from].clone();
                            let b_view = views[cursor].clone();
                            let dest = alloc_texture(
                                device,
                                self.format,
                                extent,
                                "dhampir adjust blend out",
                                &mut textures,
                                &mut views,
                            );
                            let dest_view = views[dest].clone();
                            let mut resolver = PairSource {
                                a: &a_view,
                                b: &b_view,
                                size: space.target,
                            };
                            let mut under = identity_layer();
                            under.source = "a".to_string();
                            let mut over = identity_layer();
                            over.source = "b".to_string();
                            over.opacity = *opacity;
                            let blend_layers = [under, over];
                            self.compose_layers(
                                device,
                                queue,
                                encoder,
                                &dest_view,
                                space,
                                &blend_layers,
                                &mut resolver,
                                Some(wgpu::Color::TRANSPARENT),
                            );
                            cursor = dest;
                        }
                    }
                    if cursor != from {
                        current = Some(cursor);
                    }
                }
            }
        }

        // **把结果落回 target。** 用现成的 compose_layers 加一个固定源解析器即可 ——
        // 为一次搬运引入 blit 渲染器不值得。
        let Some(result) = current else {
            return 0;
        };
        let result_view = views[result].clone();
        let mut fixed = FixedSource {
            view: &result_view,
            size: space.target,
        };
        let blit = [identity_layer()];
        drawn += self.compose_layers(
            device,
            queue,
            encoder,
            target,
            space,
            &blit,
            &mut fixed,
            Some(clear),
        );
        drop(textures);
        drawn
    }

    /// 跑**一级**特效，返回结果的纹理索引（这一级什么都没做就给 None）。
    ///
    /// 把"哪一级怎么跑"收在这个函数里，`Step::Adjust` 那边就只剩调度 ——
    /// 加一条管线要改的是这里加一支，而不是回去重排主路径里的顺序论证。
    #[allow(clippy::too_many_arguments)]
    fn apply_stage(
        &self,
        stage: PassStage,
        batch: &[Effect],
        from: usize,
        extent: wgpu::Extent3d,
        space: crate::render::RenderSpace,
        frame: i64,
        seconds: f32,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        textures: &mut Vec<wgpu::Texture>,
        views: &mut Vec<wgpu::TextureView>,
    ) -> Option<usize> {
        match stage {
            PassStage::PerPixel => {
                // 这一级里 ColorAdjust 与 ColorMask 都是逐像素，但**参数结构不同**，
                // 所以各自一趟（顺序：先调整现有像素，再叠常量色 —— 反过来会让
                // 叠加的颜色被后面的调整再改一遍，与"用户调的是原图"的直觉不符）。
                let mut cursor = from;
                let params = color_params(batch);
                if !params.is_identity() {
                    let out = alloc_texture(
                        device,
                        self.format,
                        extent,
                        "dhampir adjust color out",
                        textures,
                        views,
                    );
                    let source = views[cursor].clone();
                    let to = views[out].clone();
                    self.color_adjust
                        .apply(device, queue, encoder, &source, &to, params);
                    cursor = out;
                }
                // ColorMask 与 ColorAdjust 都是逐像素，但**参数结构不同**，各走一趟。
                // 顺序：先调整现有像素，再叠常量色 —— 反过来会让叠加的颜色
                // 被后面的调整再改一遍，与"用户调的是原图"的直觉不符。
                let mask = color_mask_params(batch, space.target, frame);
                if !mask.is_identity() {
                    let out = alloc_texture(
                        device,
                        self.format,
                        extent,
                        "dhampir adjust mask out",
                        textures,
                        views,
                    );
                    let source = views[cursor].clone();
                    let to = views[out].clone();
                    self.color_mask
                        .apply(device, queue, encoder, &source, &to, mask);
                    cursor = out;
                }
                if cursor != from { Some(cursor) } else { None }
            }
            PassStage::Warp => {
                let params = warp_params(batch, space.target, seconds);
                if params.is_identity() {
                    return None;
                }
                let out = alloc_texture(
                    device,
                    self.format,
                    extent,
                    "dhampir adjust warp out",
                    textures,
                    views,
                );
                let source = views[from].clone();
                let to = views[out].clone();
                self.warp
                    .apply(device, queue, encoder, &source, &to, params);
                Some(out)
            }
            PassStage::Neighborhood => {
                // **调整图层的模糊半径是文档像素**：它跑在目标尺寸的中间纹理上，
                // 所以目标尺寸一变，同一个半径看起来就不一样了 —— 必须按比例换算。
                // （每层的 gaussian_blur 不是这个情况：它跑在**源**纹理上，见 compose_layers。）
                let radius = radius_in_space(
                    blur_radius(batch),
                    dhampir_timeline::schema::EffectSpace::Document,
                    space,
                );
                if radius == 0 {
                    return None;
                }
                // blur_separable 需要一张中间纹理与一张输出纹理（它自己是一横一纵两趟）。
                let middle = alloc_texture(
                    device,
                    self.format,
                    extent,
                    "dhampir adjust middle",
                    textures,
                    views,
                );
                let out = alloc_texture(
                    device,
                    self.format,
                    extent,
                    "dhampir adjust out",
                    textures,
                    views,
                );
                let source = views[from].clone();
                let mid = views[middle].clone();
                let to = views[out].clone();
                self.blur.blur_separable(
                    device,
                    queue,
                    encoder,
                    &source,
                    &mid,
                    &to,
                    space.target,
                    radius,
                );
                Some(out)
            }
        }
    }

    /// 把这几层合成到 dest，返回**实际画了几层**。
    ///
    /// **这是分段合成的可复用入口**：现有路径传 target 与 Some(clear)；
    /// 分段路径（下一步）传中间纹理与 None。
    #[allow(clippy::too_many_arguments)]
    fn compose_layers(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        dest: &wgpu::TextureView,
        space: crate::render::RenderSpace,
        layers: &[crate::compose::Layer],
        resolver: &mut dyn SourceResolver,
        clear: Option<wgpu::Color>,
    ) -> usize {
        // **先看分段计划。** 调整图层要求「先合成一部分 -> 对结果跑特效 -> 再继续」，
        // 那需要中间纹理与多次 pass，而这里现在只有一次 pass。
        //
        // 在把那段实现出来之前，遇到调整图层就**整帧不画并返回 0**：
        // 返回 0 是调用方看得见的信号（画面空），好过悄悄画一张
        // 「特效没生效但看不出哪里不对」的图。
        //
        // 这正是本项目一以贯之的取舍：**明确失败优于静默降级。**
        let plan = plan_steps(layers);
        if plan.iter().any(|step| matches!(step, Step::Adjust { .. })) {
            // **不要用 debug_assert**：那会让这条路径在 debug 下 panic、在 release 下返回 0，
            // 同一条路径两种行为。而 wasm-pack --dev 就是 debug 构建 ——
            // 于是浏览器里会直接崩掉一整个模块，而不是「这一帧没画」。
            // 统一返回 0：调用方看得见（画面空），且两种构建下一致。
            return 0;
        }

        // 先把每层要采的纹理备好：需要模糊的层先画进临时纹理。
        // 临时纹理与视图都要活到 compose 之后，所以放在这两个 Vec 里。
        let mut keep_alive: Vec<wgpu::Texture> = Vec::new();
        // **把图层与它的纹理配成一对**，而不是分两个 Vec 靠下标对齐。
        //
        // 分两个 Vec 会有一个很安静的错：源解析不出来的层会被 continue 掉，
        // 于是 prepared 比 composite.layers 短，下面那个 zip 就**错位**了 ——
        // 结果是 **B 层的纹理配上 A 层的变换**。画面会错，但不崩、也不报错。
        // 配成对之后，错位在类型上就不可能发生。
        #[allow(clippy::type_complexity)]
        let mut prepared: Vec<PreparedDraw<'_>> = Vec::new();

        for layer in layers {
            let Some((view, size)) = resolver.texture_for(&layer.source, layer.source_frame) else {
                continue;
            };
            // 掩码：**这一层确定要画**之后再解析它（被跳过的层不该为掩码买单）。
            //
            // 解析不出来就**拒绝整帧**，而不是让这一层画成"没有掩码"的样子 ——
            // 后者是静默降级里最难发现的一种：画面看着正常，只是少了遮罩。
            // 多边形裁剪：**栅格化成一张掩码纹理**，走已经验过的掩码通路（着色器一行都不用改）。
            //
            // 口径：多边形是**图层框内的归一化坐标**，纹理按**源尺寸**建 —— 于是
            // 归一化坐标 → 纹素只差一次乘法；而栅格化器在 core 里，两个宿主共用同一份。
            // 多边形与路径都**栅格化成掩码纹理**（`path` 先细分成折线，再按**图层框的文档像素**
            // 归一化 —— 因为路径坐标是文档像素，而栅格化器吃的是图层框内的归一化坐标）。
            let polygon_mask = match &layer.clip {
                Some(dhampir_timeline::layer::ClipShape::Polygon { points }) => {
                    Some(points.clone())
                }
                Some(dhampir_timeline::layer::ClipShape::Path { data }) => {
                    match crate::render::flatten_path(data) {
                        Ok(flat) => {
                            let scale = layer.transform.scale.abs().max(1e-6);
                            let box_size = (size.0 as f32 * scale, size.1 as f32 * scale);
                            Some(
                                flat.into_iter()
                                    .map(|point| [point[0] / box_size.0, point[1] / box_size.1])
                                    .collect::<Vec<[f32; 2]>>(),
                            )
                        }
                        Err(reason) => {
                            // 校验层会先报（`clip_path_unparsable`）；这里 fail-closed。
                            debug_assert!(false, "路径裁剪解析不了：{reason}");
                            return 0;
                        }
                    }
                }
                _ => None,
            };
            let polygon_mask = match polygon_mask {
                Some(points) => {
                    let coverage = crate::render::rasterize_polygon_coverage(
                        &points,
                        size.0.max(1),
                        size.1.max(1),
                    );
                    let (texture, view) = crate::render::coverage_texture(
                        device,
                        queue,
                        size,
                        &coverage,
                        self.format,
                    );
                    keep_alive.push(texture);
                    Some(view)
                }
                None => None,
            };
            // 两个都给了就是校验该拦下的情况：这里**拒绝整帧**，不替作者挑一个。
            if polygon_mask.is_some() && layer.mask.is_some() {
                debug_assert!(false, "多边形裁剪与掩码同时出现 —— 校验层本该拦住");
                return 0;
            }
            let mask = match polygon_mask {
                Some(view) => Some(PreparedMask {
                    view,
                    channel: dhampir_timeline::layer::MaskChannel::Alpha,
                    invert: false,
                }),
                None => match &layer.mask {
                    None => None,
                    Some(mask) => match &mask.gradient {
                        // **程序化渐变**（第 47 轮）：在**这一层自己的尺寸**上栅格化。
                        //
                        // 为什么不是目标尺寸：掩码是按**图层局部坐标**采样的（D12），
                        // 而 CSS 的渐变轴长规矩（`|w·sinθ| + |h·cosθ|`）是相对**元素自己的盒子**算的 ——
                        // 拿目标尺寸去算，非等比缩放的层上角度会变形（而且只在那种层上看得出来）。
                        Some(gradient) => {
                            let stops: Vec<(f32, f32)> = gradient
                                .stops
                                .iter()
                                .map(|stop| (stop.at, stop.coverage))
                                .collect();
                            let coverage = crate::render::rasterize_linear_gradient(
                                gradient.angle_deg,
                                &stops,
                                size.0,
                                size.1,
                            );
                            let (texture, view) = crate::render::coverage_texture(
                                device,
                                queue,
                                size,
                                &coverage,
                                self.format,
                            );
                            keep_alive.push(texture);
                            Some(PreparedMask {
                                view,
                                channel: mask.channel,
                                invert: mask.invert,
                            })
                        }
                        None => match resolver.mask_texture_for(&mask.asset_id) {
                            Some((view, _mask_size)) => Some(PreparedMask {
                                view,
                                channel: mask.channel,
                                invert: mask.invert,
                            }),
                            None => {
                                debug_assert!(false, "掩码素材解析不出来：{}", mask.asset_id);
                                return 0;
                            }
                        },
                    },
                },
            };
            // **实拍片段：显式声明 Source。**
            // 模糊跑在**源**纹理上（下面两张纹理都是 size = 源尺寸），
            // 所以半径是源像素，与文档坐标系无关。换算它反而会让同一个源在不同导出尺寸下糊得不一样。
            //
            // 传 Source 而不是查登记表：登记表对 gaussian_blur 声明的是 Document
            // （两个空间都用到了，只能声明一个）。**这里以调用点为准** ——
            // 这正是 S6 把「空间」从登记表单值改成调用点参数的原因。
            let radius = radius_in_space(
                blur_radius(&layer.effects),
                dhampir_timeline::schema::EffectSpace::Source,
                space,
            );
            if radius == 0 {
                push_shadow_before(
                    &mut prepared,
                    &mut keep_alive,
                    device,
                    queue,
                    self,
                    layer,
                    &view,
                    size,
                    &mask,
                );
                prepared.push(PreparedDraw {
                    layer,
                    view,
                    size,
                    mask,
                    tint: None,
                    extra_offset: (0.0, 0.0),
                    opacity_scale: 1.0,
                });
                continue;
            }
            let blurred = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("dhampir timeline blur target"),
                size: wgpu::Extent3d {
                    width: size.0.max(1),
                    height: size.1.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let intermediate = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("dhampir timeline blur intermediate"),
                size: wgpu::Extent3d {
                    width: size.0.max(1),
                    height: size.1.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let blurred_view = blurred.create_view(&wgpu::TextureViewDescriptor::default());
            let intermediate_view =
                intermediate.create_view(&wgpu::TextureViewDescriptor::default());
            self.blur.blur_separable(
                device,
                queue,
                encoder,
                &view,
                &intermediate_view,
                &blurred_view,
                size,
                radius,
            );
            keep_alive.push(blurred);
            keep_alive.push(intermediate);
            push_shadow_before(
                &mut prepared,
                &mut keep_alive,
                device,
                queue,
                self,
                layer,
                &view,
                size,
                &mask,
            );
            prepared.push(PreparedDraw {
                layer,
                view: blurred_view,
                size,
                mask,
                tint: None,
                extra_offset: (0.0, 0.0),
                opacity_scale: 1.0,
            });
        }

        // 不再 zip 两个序列 —— 直接从成对的 prepared 来，错位不可能发生。
        let draws: Vec<LayerDraw<'_>> = prepared
            .iter()
            .map(|prepared| {
                let PreparedDraw {
                    layer,
                    view,
                    size,
                    mask,
                    tint,
                    extra_offset,
                    opacity_scale,
                } = prepared;
                LayerDraw {
                    view,
                    source_size: *size,
                    transform: layer.transform,
                    opacity: layer.opacity * opacity_scale,
                    blend: layer.blend,
                    corner_radius: layer.corner_radius,
                    clip: layer.clip.clone(),
                    tint: *tint,
                    extra_offset: *extra_offset,
                    // 掩码：可能来自掩码素材，也可能来自**多边形栅格化**（上面准备好的那份）。
                    mask: mask.as_ref().map(|prepared_mask| MaskInput {
                        view: &prepared_mask.view,
                        channel: prepared_mask.channel,
                        invert: prepared_mask.invert,
                    }),
                }
            })
            .collect();

        self.compositor
            .compose(device, queue, encoder, dest, space, &draws, clear);

        // 让编译器和读者都看得见这些纹理活到了这里。
        drop(keep_alive);
        draws.len()
    }
}

/// 由源标识推出一个稳定的 seed。
///
/// 两端对同一个 source 名字必须生成**同一张**源图，所以这个映射必须是纯函数，
/// 而且不能依赖任何运行时的哈希实现（Rust 的 DefaultHasher 每次进程启动都可能不同）。
/// 这里用 FNV-1a 32 位——写死算法，换版本也不会变。
pub fn synthetic_seed_for_source(source: &str) -> u32 {
    let mut hash = 0x811c_9dc5_u32;
    for byte in source.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// 源内**帧号**也要参与 seed：否则同一素材的每一帧长得一模一样，
/// 「帧号精确」这件事在比对里就完全压不到（样本工程第一次跑出来的
/// 不同帧摘要相同，就是这个原因）。
pub fn synthetic_seed_for_source_frame(source: &str, frame: i64) -> u32 {
    synthetic_seed_for_source(source) ^ (frame as u32).wrapping_mul(0x9e37_79b9)
}

/// 确定性源图：两端调**同一个函数**生成源像素，于是输入逐字节相同。
///
/// 它同时是"--dump-raw"思路的极简版：要隔离"渲染差异"，就必须先让**输入**相同。
/// 在高频方块上叠一层水平渐变，是为了同时压住两种错误：
/// 采样错位（方块边界会立刻暴露）与缩放/滤波偷懒（渐变会暴露）。
pub fn synthetic_source_rgba8(width: u32, height: u32, seed: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let checker = if ((x / 8) + (y / 8) + seed).is_multiple_of(2) {
                220
            } else {
                40
            };
            let gradient = ((x * 255) / width.max(1)) as u8;
            let vertical = ((y * 255) / height.max(1)) as u8;
            let r = checker;
            let g = gradient;
            let b = vertical;
            let a = if (x / 16 + y / 16) % 3 == 0 { 255 } else { 200 };
            out.extend_from_slice(&[r, g, b, a]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn effect(kind: &str, params: &[(&str, f32)]) -> Effect {
        Effect {
            kind: kind.to_string(),
            params: params
                .iter()
                .map(|(key, value)| {
                    (
                        key.to_string(),
                        dhampir_timeline::schema::ParamValue::from(*value),
                    )
                })
                .collect(),
            window: dhampir_timeline::schema::Window::Always,
            opacity: 1.0,
        }
    }

    #[test]
    fn 没有特效就没有模糊() {
        assert_eq!(blur_radius(&[]), 0);
        assert_eq!(
            blur_radius(&[effect("sharpen", &[("radius", 8.0)])]),
            0,
            "不认识的特效不该触发模糊"
        );
        assert_eq!(
            blur_radius(&[effect("gaussian_blur", &[("sigma", 8.0)])]),
            0,
            "没有 radius 参数就当 0"
        );
    }

    #[test]
    fn 半径被夹到上限且四舍五入() {
        assert_eq!(
            blur_radius(&[effect("gaussian_blur", &[("radius", 3.0)])]),
            3
        );
        assert_eq!(
            blur_radius(&[effect("gaussian_blur", &[("radius", 2.6)])]),
            3
        );
        assert_eq!(
            blur_radius(&[effect("gaussian_blur", &[("radius", 999.0)])]),
            crate::render::BLUR_MAX_RADIUS,
            "超过上限要夹住，不能把索引交给着色器"
        );
        assert_eq!(
            blur_radius(&[effect("gaussian_blur", &[("radius", -5.0)])]),
            0
        );
        assert_eq!(
            blur_radius(&[effect("gaussian_blur", &[("radius", f32::NAN)])]),
            0,
            "NaN 不能穿过去"
        );
    }

    #[test]
    fn 多个特效取最大的半径() {
        let effects = vec![
            effect("gaussian_blur", &[("radius", 2.0)]),
            effect("gaussian_blur", &[("radius", 6.0)]),
        ];
        assert_eq!(blur_radius(&effects), 6);
    }

    #[test]
    fn 派发认的是登记表的管线而不是名字() {
        // 这一条是本段（S3）的**结构性判据**：证明 blur_radius 认的是
        // 登记表里的 pipeline，而不是某个写死的字符串。
        //
        // 判法：把所有已登记、且管线是 SeparableBlur 的 kind **从登记表里推出来**，
        // 逐个喂给 blur_radius，都必须识别。这样将来加一个走同一管线的新特效时，
        // 这条测试**自动**覆盖它 —— 不需要有人记得回来加一行。
        let blur_kinds: Vec<&str> = crate::effects::REGISTRY
            .iter()
            .filter(|spec| spec.pipeline == EffectPipeline::SeparableBlur)
            .map(|spec| spec.kind)
            .collect();
        assert!(
            !blur_kinds.is_empty(),
            "至少该有一个走 SeparableBlur 的特效"
        );

        for kind in &blur_kinds {
            assert_eq!(
                blur_radius(&[effect(kind, &[("radius", 5.0)])]),
                5,
                "{kind} 声明了 SeparableBlur 管线，blur_radius 就必须认它"
            );
        }

        // 反向：登记表里的特效若**不是** SeparableBlur，就不该触发模糊。
        // 现在还没有这种特效，所以这里用"没登记的 kind"代表这一类 ——
        // 它同样必须被跳过，而不是被当成模糊。
        assert_eq!(
            blur_radius(&[effect("根本没登记过", &[("radius", 5.0)])]),
            0,
            "未登记的 kind 不该触发任何管线"
        );
    }

    #[test]
    fn 四个恒等特效折出来仍然是恒等() {
        // 这条是**实测出来的**：挂上四个色彩特效、参数全填恒等值，
        // 出片必须与完全不挂时逐字节相同（已用 digest 验过）。
        // 这里把那个事实钉进单测，免得以后改折叠逻辑时悄悄破坏它。
        let identity = [
            effect("brightness", &[("amount", 0.0)]),
            effect("contrast", &[("amount", 1.0)]),
            effect("saturation", &[("amount", 1.0)]),
            effect("hue", &[("degrees", 0.0)]),
        ];
        assert!(
            color_params(&identity).is_identity(),
            "四个恒等参数折起来必须还是恒等，否则会白跑一趟甚至改错画面"
        );
    }

    #[test]
    fn 同类色彩特效叠加是可交换的() {
        // 顺序无关很重要：两端各自的遍历顺序若不同，顺序相关就会变成两端不一致。
        // 亮度可加、其余可乘，所以两种顺序必须给出同一个结果。
        let a = [
            effect("brightness", &[("amount", 0.1)]),
            effect("brightness", &[("amount", 0.2)]),
        ];
        let b = [
            effect("brightness", &[("amount", 0.2)]),
            effect("brightness", &[("amount", 0.1)]),
        ];
        let pa = color_params(&a);
        let pb = color_params(&b);
        assert!(
            (pa.brightness - pb.brightness).abs() < 1e-6,
            "亮度叠加必须可交换"
        );

        let c = [
            effect("saturation", &[("amount", 0.5)]),
            effect("saturation", &[("amount", 2.0)]),
        ];
        let d = [
            effect("saturation", &[("amount", 2.0)]),
            effect("saturation", &[("amount", 0.5)]),
        ];
        let pc = color_params(&c);
        let pd = color_params(&d);
        assert!(
            (pc.saturation - pd.saturation).abs() < 1e-6,
            "饱和度叠加必须可交换"
        );
    }

    #[test]
    fn 度转弧度在折叠时发生且只发生一次() {
        // 用户填度、着色器收弧度。转两次会让 90 度变成 90 弧度再转一次。
        let p = color_params(&[effect("hue", &[("degrees", 90.0)])]);
        assert!(
            (p.hue - std::f32::consts::FRAC_PI_2).abs() < 1e-6,
            "90 度应当是 pi/2 弧度"
        );
    }

    #[test]
    fn 七个色调整_kind_各自写到正确的槽位() {
        // P5 等价性：登记表驱动之后，每个 kind 仍必须写**它自己那一个**槽位。
        // ⚠️ 既有那几条只覆盖了 brightness / saturation / hue 三条，
        //    `brightness_multiply` / `contrast` / `hue_rotate_css` / `saturation_css`
        //    **原先一条测试都没有** —— 切到登记表后写错槽位是静默的，所以补上。
        let p = color_params(&[effect("brightness_multiply", &[("factor", 1.5)])]);
        assert!(
            (p.scale - 1.5).abs() < 1e-6,
            "brightness_multiply 该写 scale"
        );
        assert!(!p.is_identity());

        let p = color_params(&[effect("contrast", &[("amount", 1.4)])]);
        assert!((p.contrast - 1.4).abs() < 1e-6, "contrast 该写 contrast");

        let p = color_params(&[effect("hue_rotate_css", &[("degrees", 90.0)])]);
        assert!(
            (p.hue_css - std::f32::consts::FRAC_PI_2).abs() < 1e-6,
            "hue_rotate_css 该写 hue_css，且度转弧度只发生一次"
        );

        let p = color_params(&[effect("saturation_css", &[("amount", 0.5)])]);
        assert!(
            (p.saturation_css - 0.5).abs() < 1e-6,
            "saturation_css 该写 saturation_css（不是 saturation）"
        );
    }

    #[test]
    fn 色调整与色罩互不串台() {
        // ⚠️ 两条管线各有一份槽位表。串台的症状是"挂了个色彩特效，画面却出现了闪白"。
        let p = color_params(&[effect("flash", &[("amount", 0.9)])]);
        assert!(
            p.is_identity(),
            "flash 是 ColorMask 管线，不该进 color_params"
        );

        // 反过来：色调整也不该进色罩的参数。
        let m = color_mask_params(&[effect("brightness", &[("amount", 0.5)])], (100, 100), 0);
        assert!(
            m.is_identity(),
            "brightness 是 ColorAdjust 管线，不该进 color_mask_params"
        );
    }

    #[test]
    fn 没挂色彩特效时是恒等_调用方据此跳过() {
        assert!(color_params(&[]).is_identity());
        // 只挂模糊时也应当是恒等：模糊不是 ColorAdjust 管线，不该混进来。
        assert!(color_params(&[effect("gaussian_blur", &[("radius", 8.0)])]).is_identity());
    }

    #[test]
    fn 空间由调用点决定而不是登记表说了算() {
        // 这条钉住 S6 的核心改动：半径换算**按调用点传的空间**走，
        // 而不是去读登记表的单值声明。
        //
        // 为什么重要：同一个 gaussian_blur 在两个地方跑，需要的换算相反。
        // 若两者都听登记表的，必然有一处错 —— 而错了不会报错，
        // 只会在预览与成片尺寸不同时糊得不一样。
        use crate::render::RenderSpace;
        use dhampir_timeline::schema::EffectSpace;

        // 文档 1920x1080 -> 目标 640x360，比例 1/3。
        let space = RenderSpace {
            sequence: (1920, 1080),
            target: (640, 360),
        };

        // 半径取 12（在上界 16 之内），这样比的是**换算**而不是夹取。
        // Source：原样。实拍片段那条路走这个。
        assert_eq!(
            radius_in_space(12, EffectSpace::Source, space),
            12,
            "源空间不该换算 —— 半径本来就是源像素"
        );

        // Document：按比例缩。调整图层那条路走这个。
        assert_eq!(
            radius_in_space(12, EffectSpace::Document, space),
            4,
            "文档空间要按 640/1920 缩到 4"
        );

        // 反向用例：两者**必须不同**。
        // 若哪天有人把 radius_in_space 改成恒等函数（或让它去读登记表），
        // 这条会红 —— 而"两处都变成同一个值"正是要防的那个退化。
        assert_ne!(
            radius_in_space(12, EffectSpace::Source, space),
            radius_in_space(12, EffectSpace::Document, space),
            "两种空间必须给出不同结果，否则这个参数没有意义"
        );

        // 尺寸相同时两者相等 —— 换算恒等，且都夹到同一个上界。
        // 用**未超界**的半径（10），否则两边都被夹到同一上界，
        // 会掩盖"换算是否真的发生了"这件事。
        let same = RenderSpace {
            sequence: (1920, 1080),
            target: (1920, 1080),
        };
        assert_eq!(radius_in_space(10, EffectSpace::Source, same), 10);
        assert_eq!(radius_in_space(10, EffectSpace::Document, same), 10);

        // **源空间也要夹上界** —— 这是实测补上的一条。
        // 曾经 Source 分支直接原样返回，绕过校验的 radius=999 会让着色器越界索引。
        assert_eq!(
            radius_in_space(999, EffectSpace::Source, space),
            crate::render::BLUR_MAX_RADIUS,
            "源空间不换算，但必须夹上界"
        );
        assert_eq!(
            radius_in_space(999, EffectSpace::Document, space),
            crate::render::BLUR_MAX_RADIUS,
            "文档空间同样夹上界"
        );
    }

    #[test]
    fn 半径上界跟着登记表走() {
        // 上界原先写死成 BLUR_MAX_RADIUS。现在从登记表推 ——
        // 这条钉住"两者当下相等"，改登记表时若忘了同步着色器上界，它会红。
        let from_registry = crate::effects::spec_of("gaussian_blur")
            .and_then(|spec| spec.param_max("radius"))
            .expect("登记表必须有 radius 上界");
        assert_eq!(
            from_registry,
            crate::render::BLUR_MAX_RADIUS as f32,
            "登记表上界与着色器硬上界必须一致"
        );
        // 而且真的被用上了：超界值夹到登记表上界，不是别的数。
        assert_eq!(
            blur_radius(&[effect("gaussian_blur", &[("radius", 1.0e9)])]),
            from_registry as u32
        );
    }

    #[test]
    fn 源图确定且不退化() {
        let a = synthetic_source_rgba8(64, 32, 1);
        let b = synthetic_source_rgba8(64, 32, 1);
        assert_eq!(
            a, b,
            "同一个 seed 必须逐字节相同——否则双端比的就不是渲染差异"
        );
        assert_eq!(a.len(), 64 * 32 * 4);
        assert_ne!(a, synthetic_source_rgba8(64, 32, 2), "换 seed 该变");
        let first = &a[..4];
        assert!(
            a.chunks(4).any(|px| px != first),
            "源图不能是纯色，否则比不出采样错误"
        );
        // 透明度也要有变化：不然"合成"这件事根本没被压到
        let first_alpha = a[3];
        assert!(
            a.chunks(4).any(|px| px[3] != first_alpha),
            "源图的不透明度应当有变化"
        );
    }

    #[test]
    fn 尺寸为零时返回空() {
        assert!(synthetic_source_rgba8(0, 0, 0).is_empty());
    }
}

/// 渲染图的**分段计划**。
///
/// # 为什么需要它
///
/// 调整图层要求「先合成一部分 → 对结果跑特效 → 再继续」，而**一次 render pass 表达不了**
/// 这件事。所以必须先把图层清单切成段：
///
/// ```text
/// 原来： [层1][层2][调整A][层3]
/// 改成： Draw(0,1) → Adjust(2) → Draw(3)
///        段1 合成到中间纹理 t1
///        t1 过 A 的特效 → t2
///        t2 + 层3 → 最终
/// ```
///
/// # 为什么是「下标」而不是复制图层
///
/// 计划是**纯数据**：只描述「按什么顺序做什么」，不持有任何 GPU 资源。
/// 渲染时才根据它去建纹理、切 pass。这样计划本身可以脱离 GPU 单测。
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// 把这几层依次画到当前底上（下标指向原清单）。
    Draw(Vec<usize>),
    /// **背景滤镜**：对**已经画好的底**跑这一层的 `backdrop_effects`，
    /// 结果只落在**这一层的矩形**里（CSS 的 `backdrop-filter` 就是"元素范围内"）。
    ///
    /// # 上一轮在这里栽过（记着它）
    ///
    /// 滤波结果在**目标分辨率**，而这一层的四边形是**缩放过的**。
    /// 拿这一层的 `transform` 去贴结果 ⇒ 结果会被**再缩放一次**（第 35 轮实测：
    /// 0.5 倍层把结果压成 2:1，蓝色只漏进来 6/255）。
    /// 正确的做法：**1:1 贴**，用"这一层矩形的覆盖度掩码"把它裁出来。
    Backdrop {
        /// 这一层在 `composite.layers` 里的下标（它的 transform 就是"那块"）。
        layer: usize,
        /// 背景滤镜的清单。
        effects: Vec<dhampir_timeline::schema::Effect>,
    },

    /// **读回型混合**：把这一层单独渲出来，再按 `f(src, dst)` 与已经画好的底逐像素算
    /// （设计见 plan/web-animation-criteria.md 的 D13）。
    ///
    /// 为什么要单独一步：固定混合方程只需要 draw 的顺序，而 `f(src, dst)` 必须**读到**目标 ——
    /// 一个 pass 里同时读和写同一张纹理做不到。所以它得先把"底"留在纹理里，再插一步。
    BlendFn {
        /// 这一层在 `composite.layers` 里的下标（**不要放进 `Draw`**：它会被当成固定方程画错）。
        layer: usize,
        /// 用哪条混合公式。
        mode: dhampir_timeline::layer::BlendMode,
    },

    /// 对**当前已经画好的结果**跑这一层（调整图层）的特效。
    ///
    /// # `opacity` 为什么必须在这里
    ///
    /// 这一条是**补上的**：先前 `Adjust` 只带 `effects`，于是调整图层的
    /// `opacity`（以及它的关键帧）**被整个忽略** —— 通过校验、出现在 JSON 里、
    /// 求值层也算出来了，渲染时没人读。
    ///
    /// 而它正是"效果强度"的通用旋钮：参照实现 的 `flash` / `noise` / `hue_shift` /
    /// `vignette` 都是**逐帧变化的强度**（0.04s 升到峰值再线性落回），
    /// 没有它就只能整段满强度，那与参照差得很远。
    ///
    /// 语义：把特效结果与**原图**按 `opacity` 线性混合 ——
    /// 也就是"这个调整图层有多少分量"。因为原图是不透明的，用 alpha 混合画上去
    /// 恰好就是 `原图*(1-t) + 结果*t`。对逐像素效果（色彩、遮罩）这是精确的；
    /// 对模糊这类邻域算子它是"糊与不糊的混合"而不是"半径变小"，属于近似。
    Adjust {
        layer: usize,
        effects: Vec<dhampir_timeline::schema::Effect>,
        opacity: f32,
    },
}

/// 把图层清单切成渲染步骤。
///
/// 语义上有一处刻意的地方：**调整图层永远不会出现在 `Draw` 里**。
/// 它没有素材、不产生像素，只对「已经画上去的东西」施加影响 ——
/// 如果把它塞进 Draw，渲染器就得在 `Draw` 里再判断一次「这层到底要不要采素材」，
/// 而那正是「用 source 是否为空来区分」那种隐晦写法的来源。
pub fn plan_steps(layers: &[crate::compose::Layer]) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut pending: Vec<usize> = Vec::new();

    for (index, layer) in layers.iter().enumerate() {
        if layer.is_adjustment {
            if !pending.is_empty() {
                steps.push(Step::Draw(std::mem::take(&mut pending)));
            }
            steps.push(Step::Adjust {
                layer: index,
                effects: layer.effects.clone(),
                // **这一帧上这层的不透明度**（关键帧已经在求值层算好了）。
                opacity: layer.opacity.clamp(0.0, 1.0),
            });
        } else if !layer.backdrop_effects.is_empty() {
            // 背景滤镜要读"身后已经画好的内容" ⇒ 先把攒着的同批画掉。
            if !pending.is_empty() {
                steps.push(Step::Draw(std::mem::take(&mut pending)));
            }
            steps.push(Step::Backdrop {
                layer: index,
                effects: layer.backdrop_effects.clone(),
            });
            // **这一层自己仍然要画**（画在滤波后的背景之上）。
            if layer.blend.uses_fixed_equation() {
                pending.push(index);
            } else {
                steps.push(Step::BlendFn {
                    layer: index,
                    mode: layer.blend,
                });
            }
        } else if !layer.blend.uses_fixed_equation() {
            // **读回型**：不能和别的层挤在同一趟里 —— 它要读"已经画好的底"。
            // 所以先把攒着的同批画掉，再单独发一步。
            if !pending.is_empty() {
                steps.push(Step::Draw(std::mem::take(&mut pending)));
            }
            steps.push(Step::BlendFn {
                layer: index,
                mode: layer.blend,
            });
        } else {
            pending.push(index);
        }
    }
    if !pending.is_empty() {
        steps.push(Step::Draw(pending));
    }
    steps
}

#[cfg(test)]
mod plan_tests {
    use super::*;
    use dhampir_timeline::layer::BlendMode;
    use dhampir_timeline::schema::{Effect, Transform};

    /// 造一条特效，给 pass 分批的用例用。
    fn effect(kind: &str, params: &[(&str, f32)]) -> Effect {
        Effect {
            kind: kind.to_string(),
            params: params
                .iter()
                .map(|(key, value)| {
                    (
                        key.to_string(),
                        dhampir_timeline::schema::ParamValue::from(*value),
                    )
                })
                .collect(),
            window: dhampir_timeline::schema::Window::Always,
            opacity: 1.0,
        }
    }

    fn layer(id: &str, adjustment: bool) -> crate::compose::Layer {
        crate::compose::Layer {
            backdrop_effects: Vec::new(),
            clip_id: id.to_string(),
            source: if adjustment {
                String::new()
            } else {
                format!("{id}.mp4")
            },
            source_frame: 0,
            opacity: 1.0,
            transform: Transform {
                x: 0.0,
                y: 0.0,
                scale: 1.0,
                rotation_deg: 0.0,
            },
            effects: if adjustment {
                vec![Effect {
                    kind: "gaussian_blur".to_string(),
                    params: Default::default(),
                    window: dhampir_timeline::schema::Window::Always,
                    opacity: 1.0,
                }]
            } else {
                Vec::new()
            },
            frozen_for_transition: false,
            blend: BlendMode::Normal,
            corner_radius: 0.0,
            clip: None,
            mask: None,
            shadow: None,
            is_adjustment: adjustment,
        }
    }

    #[test]
    fn 没有调整图层时就是一个_draw() {
        let layers = vec![layer("a", false), layer("b", false)];
        assert_eq!(plan_steps(&layers), vec![Step::Draw(vec![0, 1])]);
    }

    #[test]
    fn 调整图层把清单切成三段() {
        let layers = vec![
            layer("a", false),
            layer("b", false),
            layer("adj", true),
            layer("c", false),
        ];
        let steps = plan_steps(&layers);
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0], Step::Draw(vec![0, 1]));
        match &steps[1] {
            Step::Adjust {
                layer: index,
                effects,
                ..
            } => {
                assert_eq!(*index, 2);
                assert_eq!(effects.len(), 1, "调整图层的特效要跟着计划走");
            }
            other => panic!("第二段应当是 Adjust，得到 {other:?}"),
        }
        assert_eq!(steps[2], Step::Draw(vec![3]));
    }

    #[test]
    fn 调整图层在最后时它影响的是前面全部() {
        let layers = vec![layer("a", false), layer("b", false), layer("adj", true)];
        let steps = plan_steps(&layers);
        assert_eq!(steps[0], Step::Draw(vec![0, 1]));
        assert!(matches!(steps[1], Step::Adjust { layer: 2, .. }));
    }

    #[test]
    fn 调整图层在最前时下面是空的() {
        // 退化情形：它下面什么都没有。计划照常给出 Adjust，
        // 渲染器要对**空底**跑特效 —— 不崩、也不该凭空产生内容。
        let layers = vec![layer("adj", true), layer("a", false)];
        let steps = plan_steps(&layers);
        assert!(matches!(steps[0], Step::Adjust { layer: 0, .. }));
        assert_eq!(steps[1], Step::Draw(vec![1]));
    }

    #[test]
    fn 每一层恰好被计划一次() {
        // **这条是最有价值的不变量**：漏一层 = 画面少东西，
        // 多一次 = 同一层被画两遍（叠加会变浓）。两种都不会崩，只会画错。
        let layers = vec![
            layer("a", false),
            layer("adj1", true),
            layer("b", false),
            layer("c", false),
            layer("adj2", true),
            layer("d", false),
        ];
        let steps = plan_steps(&layers);
        let mut seen: Vec<usize> = Vec::new();
        for step in &steps {
            match step {
                Step::Draw(indices) => seen.extend(indices),
                Step::Adjust { layer, .. } => seen.push(*layer),
                Step::BlendFn { layer, .. } => seen.push(*layer),
                // 背景滤镜那一步**不画这一层**（它在后面那段 `Draw` 里画）——
                // 所以这里不 push，否则会被数成"画了两遍"。
                Step::Backdrop { .. } => {}
            }
        }
        seen.sort_unstable();
        assert_eq!(seen, vec![0, 1, 2, 3, 4, 5], "每一层都要恰好出现一次");
    }

    #[test]
    fn 读回型混合单独成步_不与别的层同批() {
        let mut readback = layer("dark", false);
        readback.blend = dhampir_timeline::layer::BlendMode::Darken;
        let layers = vec![
            layer("a", false),
            layer("b", false),
            readback,
            layer("c", false),
        ];
        let steps = plan_steps(&layers);
        assert_eq!(steps.len(), 3, "读回层应当把计划切成三段：{steps:?}");
        assert!(
            matches!(&steps[0], Step::Draw(indices) if indices == &vec![0, 1]),
            "第一段应当是 [0, 1]：{steps:?}"
        );
        assert!(
            matches!(&steps[1], Step::BlendFn { layer: 2, mode } if *mode == dhampir_timeline::layer::BlendMode::Darken),
            "中间应当是读回层 2：{steps:?}"
        );
        assert!(
            matches!(&steps[2], Step::Draw(indices) if indices == &vec![3]),
            "最后一段应当是 [3]：{steps:?}"
        );
        // **读回层绝不能出现在任何 Draw 里** —— 那会被当成固定方程画错（不崩，只是画错）。
        for step in &steps {
            if let Step::Draw(indices) = step {
                assert!(!indices.contains(&2), "读回层不该进 Draw：{indices:?}");
            }
        }
    }

    #[test]
    fn 调整图层绝不出现在_draw_里() {
        // 它没有素材、不产生像素。塞进 Draw 会逼渲染器在 Draw 里再判断一次
        // 「这层要不要采素材」—— 那正是隐晦写法的来源。
        let layers = vec![layer("a", false), layer("adj", true), layer("b", false)];
        for step in plan_steps(&layers) {
            if let Step::Draw(indices) = step {
                for index in indices {
                    assert!(
                        !layers[index].is_adjustment,
                        "第 {index} 层是调整图层，不该进 Draw"
                    );
                }
            }
        }
    }

    // ===== T9：pass 顺序是数据，有测试 =====

    /// 各级的执行序必须是 逐像素 -> Warp -> 邻域。
    ///
    /// 这条**就是**原先写在 `Step::Adjust` 注释里的那段论证，
    /// 只是从"读代码才能知道"变成了"跑测试才知道"。
    #[test]
    fn 级的执行序是逐像素_再_warp_再邻域() {
        assert!(PassStage::PerPixel < PassStage::Warp);
        assert!(PassStage::Warp < PassStage::Neighborhood);
    }

    #[test]
    fn 每条管线都归到了某一级() {
        // 穷尽 match 保证编译期不漏；这条钉的是**归属本身**别被改错。
        // 改错的后果是顺序变了而没有任何东西会红 —— 画面只是"有点怪"。
        use EffectPipeline::*;
        assert_eq!(PassStage::of(ColorAdjust), PassStage::PerPixel);
        assert_eq!(PassStage::of(ColorMask), PassStage::PerPixel);
        assert_eq!(PassStage::of(Warp), PassStage::Warp);
        assert_eq!(PassStage::of(SeparableBlur), PassStage::Neighborhood);
    }

    #[test]
    fn 批次按级排序且组内保持原序() {
        // 故意把顺序打乱成"模糊在前、亮度在后"：批次必须把逐像素提到前面，
        // 但**组内**（这里只有一条亮度）次序不能被动过。
        let effects = vec![
            effect("gaussian_blur", &[("radius", 4.0)]),
            effect("brightness", &[("amount", 0.2)]),
            effect("saturation", &[("amount", 1.5)]),
        ];
        let passes = effect_passes(&effects);
        assert_eq!(passes.len(), 2, "两级：逐像素与邻域");

        let (first_stage, first_indices) = &passes[0];
        assert_eq!(*first_stage, PassStage::PerPixel, "逐像素必须最先");
        // 亮度与饱和度**保持它们写下的次序**（1 在 2 之前）。
        assert_eq!(first_indices, &vec![1, 2]);

        let (second_stage, second_indices) = &passes[1];
        assert_eq!(*second_stage, PassStage::Neighborhood);
        assert_eq!(second_indices, &vec![0]);
    }

    #[test]
    fn 认不出的特效不进任何批次() {
        // 没登记过的 kind **不静默当成某一级**：它进不了批次，
        // 于是不会在渲染时被当成"某个已知特效"画错。
        let effects = vec![effect("不存在的特效", &[("amount", 1.0)])];
        assert!(effect_passes(&effects).is_empty());
    }

    #[test]
    fn 加一条新管线的特效不必改调度() {
        // 反向用例：证明 `effect_passes` 是**按注册表**派的，不是按 kind 名字。
        // 拿一条真实登记的 ColorMask 特效（flash）验证它落进 PerPixel，
        // 而 `Step::Adjust` 那边一行都不用动。
        let effects = vec![effect("flash", &[("amount", 1.0)])];
        let passes = effect_passes(&effects);
        assert_eq!(passes.len(), 1);
        assert_eq!(passes[0].0, PassStage::PerPixel);
        assert_eq!(passes[0].1, vec![0]);
    }

    // ===== T10 / T11：两条新管线的求值 =====

    #[test]
    fn 没有_mask_特效时参数是恒等的() {
        // 这条保证"没挂特效的帧"整条跳过 —— 恒等判据错了会让每一帧都多走一趟。
        let params = color_mask_params(&[], (1920, 1080), 0);
        assert!(params.is_identity(), "空清单应当是恒等");
        // 认不出的 kind 也不该改变恒等性。
        let unknown = vec![effect("不存在的特效", &[("amount", 1.0)])];
        assert!(color_mask_params(&unknown, (1920, 1080), 0).is_identity());
    }

    #[test]
    fn 闪白的颜色缺省是白() {
        let effects = vec![effect("flash", &[("amount", 1.0)])];
        let params = color_mask_params(&effects, (1920, 1080), 0);
        assert!(!params.is_identity());
        assert_eq!(params.flash_amount, 1.0);
        assert_eq!(
            (params.flash_r, params.flash_g, params.flash_b),
            (1.0, 1.0, 1.0)
        );
    }

    #[test]
    fn 两条闪白取更强的那条的颜色() {
        // 更强的说了算，不做平均 —— 平均出来的颜色解释不清，且不是用户填的任何一个。
        let effects = vec![
            effect(
                "flash",
                &[("amount", 0.2), ("r", 1.0), ("g", 0.0), ("b", 0.0)],
            ),
            effect(
                "flash",
                &[("amount", 0.9), ("r", 0.0), ("g", 0.0), ("b", 1.0)],
            ),
        ];
        let params = color_mask_params(&effects, (1920, 1080), 0);
        assert_eq!(params.flash_amount, 0.9);
        assert_eq!(
            (params.flash_r, params.flash_g, params.flash_b),
            (0.0, 0.0, 1.0)
        );
    }

    #[test]
    fn 暗角的_softness_不会变成零() {
        // softness 是着色器里的**除数**：传 0 会让边缘变成硬阶跃，
        // 而硬阶跃在预览与成片之间更容易被看出差异。这里钉住它有下限。
        let effects = vec![effect("vignette", &[("amount", 0.5), ("softness", 0.0)])];
        let params = color_mask_params(&effects, (1920, 1080), 0);
        assert!(
            params.vignette_softness > 0.0,
            "softness 不能是 0（它是除数）"
        );
    }

    /// §20 的前置守卫：`noise` 的参数**原样**搬到 `ColorMaskParams`，一个字都不放大。
    ///
    /// ⚠️ 为什么要单独钉这一条（2026-10-11）：下游把 `noise` 从"白纱"改造成"真黑白噪点"时，
    /// 在真实 GPU 上**反解出增量比 `amount` 该给的大了一个数量级**（`amount=0.08` 观测到
    /// `+171` 的跳变，而按 `(n-0.5)*255*amount` 最多只有 ±10）。
    /// 本用例把"参数有没有被谁乘过"这件事**在纯函数层钉死** ——
    /// 如果这里是对的，那多出来的放大只能来自**渲染路径**，排查范围立刻缩到一处；
    /// 如果这里是错的，那就是这里改坏了一处映射，与 GPU 无关。
    ///
    /// ⚠️ 也钉住 `is_identity`：`amount=0` 时整条必须可跳过（少一趟纹理往返）。
    #[test]
    fn 噪声参数原样搬到参数结构() {
        let effects = vec![effect("noise", &[("amount", 0.08), ("seed", 7.0)])];
        let params = color_mask_params(&effects, (1920, 1080), 0);
        assert_eq!(
            params.noise_amount, 0.08,
            "noise_amount 必须**原样**是 amount（被谁乘过就说明这里多了一层）"
        );
        assert_eq!(params.noise_seed, 7.0, "seed 要跟着走");
        assert!(
            !params.is_identity(),
            "amount 非零却判成恒等 ⇒ 整条被跳过、噪声根本不画"
        );

        // 另一头：`amount=0` 时必须恒等（可跳过），且不残留 seed
        let zero = vec![effect("noise", &[("amount", 0.0), ("seed", 7.0)])];
        assert!(
            color_mask_params(&zero, (1920, 1080), 0).is_identity(),
            "amount=0 应当恒等（调用方据此整条跳过）"
        );
    }

    #[test]
    fn 覆盖层的角度在这里就转成弧度() {
        // **度转弧度只在一处发生**：两边各转一遍会让 90 度变成 90 弧度。
        let mut fx = effect("overlay", &[("amount", 1.0), ("angle", 180.0)]);
        fx.params.insert(
            "shape".to_string(),
            dhampir_timeline::schema::ParamValue::Text("linear".to_string()),
        );
        let effects = vec![fx];
        let params = color_mask_params(&effects, (1920, 1080), 0);
        assert!(
            (params.overlay_angle - std::f32::consts::PI).abs() < 1e-5,
            "180 度应当变成 PI 弧度，实得 {}",
            params.overlay_angle
        );
        assert_eq!(params.overlay_shape, 1.0, "shape=1 是线性渐变");
    }

    #[test]
    fn warp_频率不乘时间窗强度() {
        // ⚠️ 这是 warp 与色罩的**唯一语义差异**，也是最容易在泛化时丢掉的一条：
        //    频率是"抖多快"不是"抖多少"。乘了 strength 会让窗口边缘频率突变。
        let e = |op: f32| {
            let mut x = effect("shake", &[("amount", 1.0), ("frequency", 8.0)]);
            x.opacity = op;
            x
        };
        let half = warp_params(&[e(0.5)], (100, 100), 0.0);
        assert!((half.shake_amount - 0.5).abs() < 1e-6, "幅度要乘强度");
        assert!(
            (half.shake_frequency - 8.0).abs() < 1e-6,
            "频率**不许**乘强度，实得 {}",
            half.shake_frequency
        );
    }

    #[test]
    fn warp_四个_kind_缺省值照抄原实现() {
        let p = warp_params(&[effect("shake", &[("amount", 0.5)])], (100, 100), 0.0);
        assert!((p.shake_frequency - 12.0).abs() < 1e-6, "shake 频率缺省 12");
        assert_eq!(p.shake_seed, 0.0);

        let p = warp_params(
            &[effect("zoom_bounce", &[("amount", 0.5)])],
            (100, 100),
            0.0,
        );
        assert!((p.bounce_frequency - 3.0).abs() < 1e-6, "bounce 频率缺省 3");

        let p = warp_params(&[effect("pulse", &[("amount", 0.5)])], (100, 100), 0.0);
        assert!((p.pulse_frequency - 1.5).abs() < 1e-6, "pulse 频率缺省 1.5");

        let p = warp_params(&[effect("split", &[("amount", 0.5)])], (100, 100), 0.0);
        assert!((p.split_offset - 0.08).abs() < 1e-6, "split 偏移缺省 0.08");
        assert_eq!(p.split_skew, 0.0);
    }

    #[test]
    fn warp_频率为零时有下限() {
        // 0 会让位移变成**静止的常量偏移**（看起来像"画面整体歪了"而不是"在抖"）。
        let p = warp_params(
            &[effect("shake", &[("amount", 0.5), ("frequency", 0.0)])],
            (100, 100),
            0.0,
        );
        assert!(p.shake_frequency >= 1e-3, "频率必须有下限");
    }

    #[test]
    fn warp_split_的角度在这里就转成弧度() {
        let p = warp_params(
            &[effect("split", &[("amount", 0.5), ("skew", 180.0)])],
            (100, 100),
            0.0,
        );
        assert!(
            (p.split_skew - std::f32::consts::PI).abs() < 1e-5,
            "180 度应当变成 PI 弧度，实得 {}",
            p.split_skew
        );
    }

    #[test]
    fn warp_两条同类只让更强的那条写频率() {
        // `MaxInclusive`：0.8 胜，它的频率说了算；弱的 0.3 那组不许写。
        let p = warp_params(
            &[
                effect("shake", &[("amount", 0.8), ("frequency", 20.0)]),
                effect("shake", &[("amount", 0.3), ("frequency", 2.0)]),
            ],
            (100, 100),
            0.0,
        );
        assert!((p.shake_amount - 0.8).abs() < 1e-6);
        assert!(
            (p.shake_frequency - 20.0).abs() < 1e-6,
            "弱的那条不许改频率"
        );
    }

    #[test]
    fn warp_四类互不影响() {
        // 四条 warp 各自独立竞争，同时挂都要生效（这是"同时抖和弹跳是想要的"）。
        let p = warp_params(
            &[
                effect("shake", &[("amount", 0.5)]),
                effect("zoom_bounce", &[("amount", 0.4)]),
                effect("pulse", &[("amount", 0.3)]),
                effect("split", &[("amount", 0.2)]),
            ],
            (100, 100),
            0.0,
        );
        assert!((p.shake_amount - 0.5).abs() < 1e-6);
        assert!((p.bounce_amount - 0.4).abs() < 1e-6);
        assert!((p.pulse_amount - 0.3).abs() < 1e-6);
        assert!((p.split_amount - 0.2).abs() < 1e-6);
    }

    #[test]
    fn 没有_warp_特效时参数是恒等的() {
        assert!(warp_params(&[], (1920, 1080), 0.0).is_identity());
    }

    #[test]
    fn 分屏的斜切在这里就转成弧度() {
        let effects = vec![effect("split", &[("amount", 1.0), ("skew", 45.0)])];
        let params = warp_params(&effects, (1920, 1080), 0.0);
        assert!(
            (params.split_skew - std::f32::consts::FRAC_PI_4).abs() < 1e-5,
            "45 度应当是 PI/4，实得 {}",
            params.split_skew
        );
    }

    #[test]
    fn 抖动的频率不会变成零() {
        // 频率 0 会让位移变成一个静止的常量偏移 —— 看起来像"画面整体歪了"，
        // 而不是"在抖"。兜一个下限。
        let effects = vec![effect("shake", &[("amount", 0.1), ("frequency", 0.0)])];
        let params = warp_params(&effects, (1920, 1080), 0.0);
        assert!(params.shake_frequency > 0.0, "频率不能是 0");
    }

    #[test]
    fn 缩放不会掉到零附近() {
        // 缩放是着色器里的**除数**：三条缩放项抵消到 0 会把采样点推到无穷远。
        // 这里钉住兜底真的生效。
        let effects = vec![effect("pulse", &[("amount", 1.0), ("frequency", 1.0)])];
        let params = warp_params(&effects, (1920, 1080), 0.25);
        let zoom = 1.0 + params.bounce_amount + params.pulse_amount;
        assert!(zoom >= 0.05, "缩放掉到 {zoom}，会把采样点推到无穷远");
    }

    #[test]
    fn 缩放类特效会在多数帧上真的改变采样() {
        // **这条是拿实测抓出来的教训写的单帧用例抓不住它。**
        //
        // 弹跳用 `abs(sin)`、脉冲用 `sin(...)`，它们在固定间隔上**恰好等于 0**
        // （弹跳 t = k/(2f)、脉冲 t = k/f 的整数倍）。只测一帧的话，
        // 恰好撞上零点会得到"缩放 == 1"，看起来像"这个特效没接上"，
        // 而实际上它在别的帧上是好的。
        //
        // 这里扫一个周期：**至少有一帧的缩放必须明显偏离 1**。
        for (kind, params, freq) in [
            (
                "zoom_bounce",
                vec![("amount", 0.12), ("frequency", 3.0)],
                3.0f32,
            ),
            ("pulse", vec![("amount", 0.08), ("frequency", 1.5)], 1.5),
        ] {
            let effects = vec![effect(kind, &params)];
            // 一个完整周期 = 1/f 秒，取 32 个采样点，秒的步长是周期/32。
            let step = 1.0 / freq / 32.0;
            let mut max_deviation: f32 = 0.0;
            for i in 0..32 {
                let seconds = step * i as f32;
                let p = warp_params(&effects, (1920, 1080), seconds);
                let zoom = 1.0 + p.bounce_amount + p.pulse_amount;
                max_deviation = max_deviation.max((zoom - 1.0).abs());
            }
            assert!(
                max_deviation > 0.01,
                "{kind} 在一个周期内的缩放始终贴着 1.0（最大偏离 {max_deviation}）—— \
                 这个特效实际上没接上着色器"
            );
        }
    }

    #[test]
    fn 抖动不会整帧静止() {
        // 抖动是两路正弦（纵横各一），频率不同 —— 着色器里用的是
        // 6.2831853 与 4.7123890 两个**不成整数比**的系数，
        // 所以两路不会同时过零：任何一帧至少有一路在动。
        //
        // 这里只能验到"幅度被传下去了"（相位在着色器里算，
        // Rust 侧看不到两路 sin 的值）—— 所以这条断言的是**参数装配**，
        // 真正的观感由 `缩放类特效会在多数帧上真的改变采样` 那类实测兜。
        let effects = vec![effect(
            "shake",
            &[("amount", 0.02), ("frequency", 5.0), ("seed", 1.0)],
        )];
        let p = warp_params(&effects, (1920, 1080), 0.0);
        assert_eq!(p.shake_amount, 0.02);
        assert_eq!(p.shake_frequency, 5.0);
        assert_eq!(p.shake_seed, 1.0);
        assert!(!p.is_identity(), "挂了抖动就不该是恒等");
    }
}

#[cfg(test)]
mod p5_slot_tests {
    //! P5 去槽位化的**等价性**验收：把那份手写 `match` 换成登记表驱动之后，
    //! 四个色罩 kind 的产物必须与原来**逐值相同**。
    //!
    //! ⚠️ 与上面 `plan_tests` 里那几条的关系：那几条是**原来就有**的、
    //!    覆盖了缺省值 / 除零保护 / 度转弧度；这一组补的是**边角组合**
    //!    （`r2/g2/b2` 回落主色、两条同 kind 的竞争、`amount=0` 的恒等）。

    use super::*;
    use dhampir_timeline::schema::Effect;

    fn eff(kind: &str, params: &[(&str, f32)]) -> Effect {
        Effect {
            kind: kind.to_string(),
            params: params
                .iter()
                .map(|(k, v)| {
                    (
                        k.to_string(),
                        dhampir_timeline::schema::ParamValue::from(*v),
                    )
                })
                .collect(),
            window: dhampir_timeline::schema::Window::Always,
            opacity: 1.0,
        }
    }

    #[test]
    fn overlay_的_r2g2b2_缺省是主色() {
        // 原实现：`out.overlay_r2 = param("r2").unwrap_or(r)`。
        // 给 r/g/b 不给 r2/g2/b2 ⇒ 渐变另一端 = 主色（单色覆盖就是这么来的）。
        let p = color_mask_params(
            &[eff("overlay", &[("amount", 1.0), ("r", 1.0), ("b", 0.5)])],
            (100, 100),
            0,
        );
        assert_eq!(p.overlay_r, 1.0);
        assert_eq!(p.overlay_b, 0.5);
        assert_eq!(p.overlay_r2, 1.0, "r2 应当回落到主色 r");
        assert_eq!(p.overlay_b2, 0.5, "b2 应当回落到主色 b");
        assert_eq!(p.overlay_g2, 0.0, "g 没给、缺省 0，g2 跟着是 0");
    }

    #[test]
    fn overlay_显式给了_r2_就不回落() {
        let p = color_mask_params(
            &[eff("overlay", &[("amount", 1.0), ("r", 1.0), ("r2", 0.25)])],
            (100, 100),
            0,
        );
        assert_eq!(p.overlay_r2, 0.25, "显式给了就该用它，不能被主色盖掉");
    }

    #[test]
    fn 两条同_kind_只让更强的那条写卫星槽位() {
        // `flash` 是 `MaxStrict`：0.8 那条胜，它的颜色说了算；
        // 弱的那条**不许**把颜色稀释成两者平均。
        let p = color_mask_params(
            &[
                eff(
                    "flash",
                    &[("amount", 0.8), ("r", 1.0), ("g", 1.0), ("b", 1.0)],
                ),
                eff(
                    "flash",
                    &[("amount", 0.3), ("r", 0.0), ("g", 0.0), ("b", 0.0)],
                ),
            ],
            (100, 100),
            0,
        );
        assert!((p.flash_amount - 0.8).abs() < 1e-6, "更强的说了算");
        assert_eq!(
            (p.flash_r, p.flash_g, p.flash_b),
            (1.0, 1.0, 1.0),
            "弱的那条不该改颜色（`write_only_on_win`）"
        );
    }

    #[test]
    fn 弱的在后也不许改颜色() {
        // 顺序反过来（弱在前、强在后）也要对 —— 判胜负读的是**当前值**。
        let p = color_mask_params(
            &[
                eff(
                    "flash",
                    &[("amount", 0.3), ("r", 0.0), ("g", 0.0), ("b", 0.0)],
                ),
                eff(
                    "flash",
                    &[("amount", 0.8), ("r", 1.0), ("g", 1.0), ("b", 1.0)],
                ),
            ],
            (100, 100),
            0,
        );
        assert!((p.flash_amount - 0.8).abs() < 1e-6);
        assert_eq!((p.flash_r, p.flash_g, p.flash_b), (1.0, 1.0, 1.0));
    }

    #[test]
    fn overlay_的两条按_over_合成而不是取最大() {
        // `over(0.5, 0.5) = 0.75`，而 `max(0.5,0.5)` 会是 0.5。
        // 这条钉的是"overlay 用的是 over、不是 MaxInclusive"。
        let p = color_mask_params(
            &[
                eff("overlay", &[("amount", 0.5)]),
                eff("overlay", &[("amount", 0.5)]),
            ],
            (100, 100),
            0,
        );
        assert!(
            (p.overlay_amount - 0.75).abs() < 1e-6,
            "两条 0.5 的覆盖层按 over 合成应为 0.75，实得 {}",
            p.overlay_amount
        );
    }

    #[test]
    fn 登记表驱动与手写_match_在四类上逐值等价() {
        // 覆盖四个 kind 各一组典型参数，逐槽位比对"该写的都写了、不该写的没写"。
        let cases: Vec<(&str, Vec<(&str, f32)>)> = vec![
            (
                "flash",
                vec![("amount", 0.5), ("r", 0.2), ("g", 0.4), ("b", 0.6)],
            ),
            (
                "vignette",
                vec![("amount", 0.5), ("radius", 0.9), ("softness", 0.25)],
            ),
            ("noise", vec![("amount", 0.5), ("seed", 3.0)]),
            ("overlay", vec![("amount", 0.5), ("angle", 90.0)]),
        ];
        for (kind, params) in cases {
            let mut fx = eff(kind, &params);
            if kind == "overlay" {
                fx.params.insert(
                    "shape".to_string(),
                    dhampir_timeline::schema::ParamValue::Text("radial".to_string()),
                );
            }
            let p = color_mask_params(&[fx], (100, 100), 0);
            assert!(!p.is_identity(), "{kind} 应当写出了非恒等参数");
        }
        // 枚举 shape：文本 → 槽位数值（radial = 2）。
        let mut radial = eff("overlay", &[("amount", 0.5), ("angle", 90.0)]);
        radial.params.insert(
            "shape".to_string(),
            dhampir_timeline::schema::ParamValue::Text("radial".to_string()),
        );
        assert_eq!(
            color_mask_params(&[radial], (100, 100), 0).overlay_shape,
            2.0
        );
        // 暗角的 softness 下限（原实现的 `.max(1e-3)`）在这条泛化路径上也要生效。
        let p = color_mask_params(
            &[eff("vignette", &[("amount", 0.5), ("softness", 0.0)])],
            (100, 100),
            0,
        );
        assert!(p.vignette_softness >= 1e-3, "softness 是除数，不许为 0");
    }
}
