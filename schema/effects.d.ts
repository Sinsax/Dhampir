// 本文件由 scripts/timeline-contract.mjs 生成——**不要手改**。
// 上游是 Rust 注册表：crates/dhampir-effects/src/lib.rs（REGISTRY）。
//
// 属性面板与关键帧菱形只读这张表；加一个特效 = 加一条 EffectSpec + REGISTRY + fixture。

export type EffectKind = "brightness" | "brightness_multiply" | "contrast" | "flash" | "gaussian_blur" | "hue" | "hue_rotate_css" | "noise" | "overlay" | "pulse" | "saturation" | "saturation_css" | "shake" | "split" | "vignette" | "zoom_bounce";
export type ParamType = "float" | "int" | "bool" | "enum" | "color" | "asset_ref" | "text";

export interface ParamSpec {
  id: string;
  label: string;
  type: ParamType;
  min: number | null;
  max: number | null;
  default: number | boolean | string;
  step: number;
  group: string;
  animatable: boolean;
  unit: string | null;
  options: string[];
}

export interface EffectSpec {
  kind: EffectKind;
  title: string;
  menu_group: string;
  pipeline: string;
  space: string;
  window_default: { attack: number; hold: number; release: number } | null;
  params: ParamSpec[];
}

export interface EffectParamsMap {
  "gaussian_blur": {
    "radius": number;
  };
  "brightness": {
    "amount": number;
  };
  "brightness_multiply": {
    "factor": number;
  };
  "contrast": {
    "amount": number;
  };
  "saturation": {
    "amount": number;
  };
  "hue": {
    "degrees": number;
  };
  "hue_rotate_css": {
    "degrees": number;
  };
  "saturation_css": {
    "amount": number;
  };
  "flash": {
    "amount": number;
    "r": number;
    "g": number;
    "b": number;
  };
  "vignette": {
    "amount": number;
    "radius": number;
    "softness": number;
  };
  "noise": {
    "amount": number;
    "seed": number;
  };
  "overlay": {
    "amount": number;
    "r": number;
    "g": number;
    "b": number;
    "r2": number;
    "g2": number;
    "b2": number;
    "shape": "solid" | "linear" | "radial";
    "angle": number;
  };
  "shake": {
    "amount": number;
    "frequency": number;
    "seed": number;
  };
  "zoom_bounce": {
    "amount": number;
    "frequency": number;
  };
  "pulse": {
    "amount": number;
    "frequency": number;
  };
  "split": {
    "offset": number;
    "skew": number;
    "amount": number;
  };
}

export type EffectParams<K extends EffectKind> = EffectParamsMap[K];
