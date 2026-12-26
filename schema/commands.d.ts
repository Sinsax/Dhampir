// 本文件由 scripts/timeline-contract.mjs 生成——**不要手改**。
// 上游是 Rust 命令层：crates/dhampir-timeline/src/commands.rs（command_specs）。

export type CommandId = "timeline.insert" | "timeline.trim" | "timeline.split" | "timeline.move" | "timeline.remove" | "timeline.set_sequence" | "timeline.ripple_trim" | "timeline.roll" | "timeline.slip" | "timeline.slide" | "timeline.setProps" | "timeline.setKeyframes" | "clipboard.paste" | "clipboard.duplicate" | "timeline.removeMany";
export type CommandScope = "doc";
export type CommandCoalesce = "none" | "gesture";

export interface CommandSpec {
  id: CommandId;
  title: string;
  scope: CommandScope;
  coalesce: CommandCoalesce;
  args_schema: Record<string, unknown>;
}

export interface CommandArgsMap {
  "timeline.insert": {
    asset: string;
    at: number;
    id?: string;
    length: number;
    source_in: number;
    track: string;
  };
  "timeline.trim": {
    edge: "in" | "out";
    layer: string;
    to: number;
  };
  "timeline.split": {
    at: number;
    layer: string;
  };
  "timeline.move": {
    layer: string;
    to: number;
    track?: string;
  };
  "timeline.remove": {
    layer: string;
    ripple?: boolean;
  };
  "timeline.set_sequence": {
    height: number;
    timebase: Record<string, unknown>;
    width: number;
  };
  "timeline.ripple_trim": {
    edge: "in" | "out";
    layer: string;
    to: number;
  };
  "timeline.roll": {
    layer: string;
    to: number;
  };
  "timeline.slip": {
    by: number;
    layer: string;
  };
  "timeline.slide": {
    by: number;
    layer: string;
  };
  "timeline.setProps": {
    layer: string;
    path: string;
    value: number | boolean | string;
  };
  "timeline.setKeyframes": {
    keyframes: Record<string, unknown>[];
    layer: string;
    target: string;
  };
  "clipboard.paste": {
    at: number;
    layers: Record<string, unknown>[];
    timebase: Record<string, unknown>;
    track: string;
  };
  "clipboard.duplicate": {
    layers: string[];
  };
  "timeline.removeMany": {
    layers: string[];
  };
}

export type CommandArgs<K extends CommandId> = CommandArgsMap[K];
