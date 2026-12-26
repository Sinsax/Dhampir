// 本文件由 scripts/host-api-contract.mjs 生成——**不要手改**。
// 上游是 Rust 类型：crates/dhampir-host-protocol/src/lib.rs（HOST_API_VERSION = 10）。
//
// wasm / worker 两个宿主共用的返回体形状。改形状 = 升 HOST_API_VERSION，再 --write。

export interface AnimInfoView {
  /** 传到显存后占多少字节（估算，不含驱动对齐）。宿主拿它记账。 */
  bytes: number;
  /** "gif" 或 "webp" —— **按 magic 认出来的**，不是按扩展名。 */
  format: string;
  frame_count: number;
  /** 逐帧延迟表 —— 就是 `frame_delays_ms` 的真值，长度等于 `frame_count`。 */
  frame_delays_ms: number[];
  /** 画布高。 */
  height: number;
  /** 文件里写的循环次数；**0 = 无限循环**（两个格式同语义）。 */
  loop_count: number;
  /** 一圈总时长（毫秒）。 */
  total_ms: number;
  /** 画布宽（动图每一帧都是整张画布）。 */
  width: number;
}

export interface AnimLoadResult {
  /** 失败原因（人读的）。**这一层不返回 issues 数组**：动图加载是「成或不成」 */
  error?: string | null;
  info?: AnimInfoView | null;
  /** 整张图解完并传上 GPU 了没有。false 时 `error` 一定有。 */
  ok: boolean;
  /** 容器认出来了没有（magic 对上）。**认出来但解不开**时它是 true、`ok` 是 false。 */
  parsed: boolean;
}

export interface AnimQueryResult {
  error?: string | null;
  info?: AnimInfoView | null;
  /** 引擎现在**手里有没有**这个动图（有 = 这一层由引擎供帧，宿主别再 set_bitmap）。 */
  loaded: boolean;
}

export interface AssetInfoView {
  /** 总帧数。**没有它就无法校验素材内越界**（见 project::validate_project_doc）。 */
  frame_count: number;
  /** 关键帧间隔（帧）。切片按它对齐；0 表示未知，此时**不能**按 GOP 切。 */
  gop_length: number;
  height: number;
  id: string;
  kind: string;
  /** 后端有没有可编辑用的低码率代理。 */
  proxy_available: boolean;
  timebase: TimebaseDto;
  width: number;
}

export interface BeginFrameResult {
  cache?: FrameCacheStatsView | null;
  cached?: boolean | null;
  dropped: number;
  error?: string | null;
  frame?: number | null;
  need: string[];
  ok: boolean;
  reuse: string[];
  uploads?: UploadStatsView | null;
}

export type BlendMode = "normal" | "add" | "multiply" | "screen" | "darken" | "lighten" | "overlay" | "soft_light" | "difference";

export interface CacheStatsView {
  ram_bytes: number;
  ram_len: number;
  ram_over: boolean;
  vram_bytes: number;
  vram_len: number;
  vram_over: boolean;
}

export interface Capabilities {
  /** **只列真正实现的**混合模式。 */
  blend_modes: BlendMode[];
  /** 支持的特效 kind。 */
  effects: string[];
  /** 有没有解码器。 */
  has_decoder: boolean;
  /** 能不能编码成片（浏览器只有 PNG 序列，所以这里是 false）。 */
  has_encoder: boolean;
  /** 能渲染的最大模糊半径（0 = 不支持模糊）。 */
  max_blur_radius: number;
  /** 对端支持的契约版本。 */
  timeline_versions: number[];
}

export interface CommandOutcome {
  history: HistoryView;
  issues?: Issue[];
  ok: boolean;
  rev: number;
  summary: string;
}

export interface DanmakuFrameItemView {
  cells: TextCellView[];
  color: number[];
  dx_px: number;
  dy_px: number;
  enter: number;
  exit: number;
  font_ratio: number;
  lane: number;
  opacity: number;
  parts: TextPartView[];
  rect: RectView;
  scale: number;
  style?: TextFrameStyleView | null;
  text: string;
  travel_frames: number;
}

export interface DanmakuItemView {
  /** **这一条的颜色**（已解析：cue 自带覆盖轨道默认）。 */
  color: number[];
  /** 这一帧的纵向偏移（文档像素）。 */
  dy_px: number;
  /** 第一次出现的帧（闭区间起点）。 */
  enter: number;
  /** 最后一次出现的帧（**闭**区间终点）。 */
  exit: number;
  /** 第几泳道。0 是**最上面**那条。 */
  lane: number;
  /** 这一帧的不透明度（**已含弹幕的基础不透明度**）。 */
  opacity: number;
  rect: RectView;
  text: string;
}

export interface EditResultView {
  issues?: Issue[];
  ok: boolean;
  summary: string;
}

export interface EditorStateView {
  history: HistoryView;
  rev: number;
}

export interface EffectView {
  kind: string;
  params: Record<string, ParamValue>;
}

export interface ExportAcceptedView {
  job_id: string;
}

export type ExportState = "queued" | "running" | "succeeded" | "failed" | "cancelled";

export interface ExportStatusView {
  download_url?: string | null;
  /** 失败原因。**复用同一套 Issue**，不新造一种错误格式 —— */
  error?: Issue | null;
  job_id: string;
  /** 0.0..=1.0。**未知时为 None，不要用 0.0 冒充** —— */
  progress?: number | null;
  state: ExportState;
}

export interface FrameCacheStatsView {
  back_seconds: number;
  capacity: number;
  enabled: boolean;
  format: string;
  forward_seconds: number;
  hits: number;
  misses: number;
  requested: boolean;
  size: number[];
  stored: number;
}

export interface FrameResult {
  error?: string | null;
  frame: number;
  layers: LayerView[];
  /** 这一帧的文字覆盖层。 */
  overlay?: OverlayView | null;
}

export interface GopSliceView {
  byte_length: number;
  /** 这一段在文件里的字节范围。 */
  byte_offset: number;
  /** 这一段在样本表里的起点下标。 */
  first_sample: number;
  /** 第几个 GOP（从 0 起）。 */
  index: number;
  sample_count: number;
}

export interface HistoryView {
  canRedo: boolean;
  canUndo: boolean;
  redoLabel?: string | null;
  undoLabel?: string | null;
}

export interface Issue {
  /** 机器可读的错误码。 */
  code: string;
  /** 人话。 */
  message: string;
  /** 出错位置，如 tracks[0].clips[1].duration。 */
  path: string;
}

export interface LayerView {
  clip_id: string;
  effects: EffectView[];
  /** 是不是「为了转场把前一片段冻在末帧」造出来的那一层。 */
  frozen_for_transition: boolean;
  opacity: number;
  source: string;
  source_frame: number;
  transform: TransformView;
}

export interface OpenResult {
  error?: string | null;
  issues?: Issue[] | null;
  ok: boolean;
  parsed: boolean;
  /** **warnings**：不阻断载入（例如「登记了但没被引用」）。 */
  warnings?: Issue[] | null;
}

export interface OverlayView {
  /** 同一帧里活着的弹幕条，按轨道顺序、轨内按分配顺序。 */
  danmaku: DanmakuItemView[];
  /** **弹幕**的画法。 */
  danmaku_style: TextStyleView;
  /** 因为泳道排不下被丢弃的**弹幕条数**（所有弹幕轨加起来）。 */
  dropped_danmaku: number;
  /** 因为超过 `max_lines` 被丢弃的**行数**（所有字幕轨加起来）。 */
  dropped_lines: number;
  /** 按轨道顺序（先画的在前），轨内按行。 */
  items: TextItemView[];
  /** **字幕**的画法。 */
  subtitle_style: TextStyleView;
}

export type ParamValue = number | boolean | string;

export interface ProbeResult {
  bytes: number;
  /** 像素的 FNV-1a 64，十六进制。 */
  digest: string;
  frame: number;
  height: number;
  /** 这一帧实际画了几层。 */
  layers: number;
  width: number;
}

export interface RectView {
  height: number;
  width: number;
  x: number;
  y: number;
}

export interface SampleView {
  d: number;
  k: boolean;
  o: number;
  s: number;
  u: number;
}

export interface SetSubtitlesResult {
  asset: string;
  cues: number;
  issues?: Issue[];
  ok: boolean;
  skipped: number;
}

export interface SourceView {
  /** 由**整数帧号**经时间基算出的秒数（frame * den / num）。 */
  seconds: number;
  source: string;
  source_frame: number;
}

export interface SourcesResult {
  error?: string | null;
  frame: number;
  sources: SourceView[];
}

export interface TextCellView {
  advance_em: number;
  ch: string;
  offset_em: number;
  offset_x_em: number;
  offset_y_em: number;
  rotation_deg: number;
  scale: number;
}

export interface TextFrameErrorView {
  color?: number[] | null;
  danmaku: DanmakuFrameItemView[];
  danmaku_placements: TextPlacementView[];
  dropped_danmaku: number;
  dropped_lines: number;
  error: string;
  frame: number;
  issues: Issue[];
  items: TextFrameItemView[];
  outline?: boolean | null;
  placements: TextPlacementView[];
  subtitle_assets: number;
  unplaced_danmaku: number;
  unplaced_lines: number;
}

export interface TextFrameItemView {
  cells: TextCellView[];
  color: number[];
  dx_px: number;
  dy_px: number;
  font_ratio: number;
  opacity: number;
  parts: TextPartView[];
  rect: RectView;
  scale: number;
  style?: TextFrameStyleView | null;
  text: string;
}

export interface TextFrameResult {
  danmaku: DanmakuFrameItemView[];
  danmaku_placements: TextPlacementView[];
  danmaku_style?: TextFrameStyleView | null;
  dropped_danmaku: number;
  dropped_lines: number;
  frame: number;
  issues: Issue[];
  items: TextFrameItemView[];
  placements: TextPlacementView[];
  sequence: number[];
  subtitle_assets: number;
  subtitle_style?: TextFrameStyleView | null;
  target: number[];
  unplaced_danmaku: number;
  unplaced_lines: number;
}

export interface TextFrameStyleView {
  color: number[];
  family?: string | null;
  outer_stroke_color?: number[] | null;
  outer_stroke_px?: number | null;
  outline: boolean;
  shadow_blur_px: number;
  shadow_color?: number[] | null;
  shadow_dx_px: number;
  shadow_dy_px: number;
  stroke_color: number[];
  stroke_px: number;
  weight?: number | null;
}

export interface TextItemView {
  /** **这一条的颜色**（已解析：cue 自带覆盖轨道默认）。 */
  color: number[];
  /** 这一帧的纵向偏移（文档像素，正为向下）。 */
  dy_px: number;
  /** 这一帧的不透明度（淡入淡出）。**契约层算好的**，宿主只照用。 */
  opacity: number;
  rect: RectView;
  text: string;
}

export interface TextPartView {
  color: number[];
  text: string;
}

export interface TextPlacementView {
  bitmap_height: number;
  bitmap_width: number;
  border_px: number;
  color: number[];
  enter?: number | null;
  exit?: number | null;
  font_px: number;
  lane?: number | null;
  opacity: number;
  rect: RectView;
  scale: number;
  style: TextFrameStyleView;
  text: string;
  visible: boolean;
  x: number;
  y: number;
}

export interface TextStyleView {
  /** **文字块底边的归一化 y**（1.0 = 贴底）。 */
  anchor_bottom?: number;
  color: number[];
  outline: boolean;
  /** **阴影的模糊半径**（像素；0 = 硬阴影）。 */
  shadow_blur_px?: number;
  /** **文字阴影的颜色**（`None` = 不画阴影，默认）。 */
  shadow_color?: number[] | null;
  /** 阴影的水平偏移（**文档像素**，与 `transform.x/y` 同一坐标系）。 */
  shadow_dx_px?: number;
  /** 阴影的垂直偏移（文档像素，**正数向下**）。 */
  shadow_dy_px?: number;
  stroke_color: number[];
  /** 描边宽度（**目标像素**）。0 = "从字号推"（老行为）。 */
  stroke_px: number;
}

export interface TimebaseDto {
  den: number;
  num: number;
}

export interface TransformView {
  rotation_deg: number;
  scale: number;
  x: number;
  y: number;
}

export interface UploadStatsView {
  copied: number;
  reused: number;
  skipped: number;
  submits: number;
}
