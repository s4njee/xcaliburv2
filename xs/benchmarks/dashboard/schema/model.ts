export type { MetricConfig, ReportConfig, SiteConfig } from './site';
import type { SiteConfig } from './site';

export type Json = null | boolean | number | string | Json[] | { [key: string]: Json };
export interface Measurement { value: number | null; reason: string | null }
export interface MetricDefinition { label: string; unit: string | null; higherIsBetter: boolean | null; reason: string | null }
export type MetricDefinitions = Record<string, MetricDefinition>;
export type Measurements = Record<string, Measurement>;
export interface Cell { id: string; factors: Record<string, string>; metrics: Measurements }
export interface Arm { name: string; tool: string | null; parameters: Record<string, Json> }
export interface Design { primaryMetric: string; controlArm: string | null; delta: number | null; parameters: Record<string, Json> }
export interface Sample {
  id: string; cell: string; arm: string; block: number | null; attempt: number | null; position: number | null;
  utc: number | null; valid: boolean; voidReason: string | null; control: boolean; revision: string | null;
  metrics: Measurements;
}
export interface RunIndex {
  schemaVersion: 1; key: string; group: string; experiment: string; run: string;
  kind: string | null; hypothesis: string | null; design: Design; driver: string | null;
  /** The plain-language question the experiment asks (experiments/questions.toml), and what this run's samples answer. */
  question?: string | null; answer?: string | null;
  hosts: string[]; links: string[]; linkRate: Measurement;
  started: number | null; ended: number | null; sampleCount: number; valid: number; voided: number;
  planned: number | null; state: string | null; arms: string[]; factors: Record<string, string[]>; cells: number; stamp: string;
}
export interface RunDetail extends Omit<RunIndex, 'arms' | 'cells'> {
  metrics: MetricDefinitions; arms: Arm[]; cells: Cell[]; configuration: Record<string, Json>;
  samples: Sample[]; diagnostics: string[];
}
export interface Comparison {
  cell: string; arm: string; control: string; metric: string; primary: boolean; blocks: number | null;
  ratio: Measurement; interval: { low: Measurement; high: Measurement }; verdict: string; kind: string | null;
}
export interface Absolute {
  cell: string; arm: string; metric: string; blocks: number | null; value: Measurement;
  interval: { low: Measurement; high: Measurement };
}
export interface ExperimentIndex {
  group: string; experiment: string; kind: string; metric: string; comparisons: number;
  verdicts: Record<string, number>; cells: number; arms: string[]; runs: number; lastRun: string | null; mtime: number;
}
export interface ExperimentDetail {
  schemaVersion: 1; group: string; name: string; metrics: MetricDefinitions; cells: Cell[];
  comparisons: Comparison[]; absolutes: Absolute[]; report: string | null;
}
/** A finished experiment written up as the question it resolved (the Resolved Questions view). */
export interface ResolvedQuestion {
  experiment: string; group: string; key: string; run: string; kind: string | null;
  question: string; hypothesis: string | null; answer: string;
  ended: number | null; started: number | null;
  links: string[]; cells: number; arms: string[]; control: string | null;
  valid: number; voided: number; planned: number | null; sampleCount: number; runs: number;
  verdicts: Record<string, number> | null; comparisons: number | null;
  /** Four or five sentences: what ran, what the samples said, the verdicts, the limits, and the
   * development change the result argues for in xsync itself. */
  sentences: string[];
}
export interface Host {
  id: string; utc: number; reachable: boolean; definitions: MetricDefinitions; metrics: Measurements;
}
export interface QueueItem {
  id: string; experiment: string; kind: string; lane: string; samples: Measurement; hours: [number, number] | null;
}
export interface CurrentJob {
  id: string; experiment: string; kind: string; lane: string; hypothesis: string | null; link: string | null;
  question?: string | null;
  /** The latest finished block: its numbers, and a summary of them by Claude when one was written. */
  latestBlock?: { cell: string; block: number | null; numbers: string; summary: string | null; by: string | null; utc: number | null;
    arms?: { arm: string; control: boolean; valid: boolean; speed: number | null }[]; soFar?: { arm: string; speed: number; blocks: number }[] } | null;
  started: number | null; state: string; detail: string | null; design: Design;
  progress: { done: Measurement; planned: Measurement; valid: Measurement; voided: Measurement };
  metrics: MetricDefinitions; cells: Cell[]; samples: Sample[]; comparisons: Comparison[];
}
export interface Runner {
  id: string; utc: number; links: string[]; reachable: boolean; state: string; detail: string | null;
  description?: string | null; descriptionBy?: string | null; // written by Claude from the runner's link and run
  host: Host | null; current: CurrentJob | null; queue: QueueItem[]; queueCount: Measurement; standingCount: Measurement;
  recent: { id: string; state: string; detail: string | null; ended: number | null }[];
  budgets: { host: string; used: Measurement; allowance: Measurement }[];
}
export interface DashEvent { utc: number; kind: string; driver: string | null; text: string; run: string | null }
export type AxisPolicy = { mode: 'fixed'; min: number; max: number }
  | { mode: 'stepped'; steps: number[]; min?: number } | { mode: 'auto'; min?: number };
export interface TelemetryChart { metric: string; series: string[]; axis: AxisPolicy }
export interface TelemetryPoint { utc: number; metrics: Measurements }
export interface Telemetry {
  runner: string; source: string; host?: string; label?: string; charts?: TelemetryChart[]; staleAfter?: number; definitions: MetricDefinitions; linkRate: Measurement; points: TelemetryPoint[];
}
export interface State {
  schemaVersion: 1; site: SiteConfig | null; runners: Record<string, Runner>; hosts: Record<string, Host>;
  results: ExperimentIndex[]; runs: RunIndex[]; events: DashEvent[];
  telemetry: Record<string, Record<string, Telemetry>>; started: number;
  trees?: DecisionTree[];
  questions?: Record<string, string>;
  specs?: Record<string, ExperimentSpec>;
}
export interface ExperimentSpec {
  id: string; kind: string | null; hypothesis: string | null; primary: string | null; delta: number | null;
  blocks: number | null; control: string | null;
  arms: { name: string; tool: string | null; flags: string[]; rev?: string | null }[];
  matrix: { link: string | null; corpus: string[]; scenario: string[]; direction: string[]; client: string[]; cache: string[] };
}
// Decision trees (benchmarks/experiments/trees): experiments queued by what earlier ones found.
export interface TreeRun { id: string; key: string | null; state: string | null }
export interface TreeNode {
  id: string; kind: 'experiment' | 'confirm' | 'fill' | 'end'; experiment: string | null; hypothesis: string | null;
  question?: string | null; estimateHours?: number | null;
  design: string | null; state: string; runs: TreeRun[]; decision: string | null; decidedUtc: number | null;
  start: boolean; promote: string | null;
}
export interface TreeEdge { from: string; to: string; label: string; taken: boolean | null }
export interface TreeDecision { utc: number; node: string | null; kind: string; text: string }
export interface DecisionTree {
  id: string; active: boolean; question: string | null; start: string[]; startedUtc: number | null;
  until?: number | null; fills?: number;
  nodes: TreeNode[]; edges: TreeEdge[]; decisions: TreeDecision[];
}
export type Update = { type: 'site'; site: SiteConfig }
  | { type: 'runner'; runner: Runner } | { type: 'host'; host: Host }
  | { type: 'results'; experiments: ExperimentIndex[] } | { type: 'runs'; runs: RunIndex[] }
  | { type: 'telemetry'; series: Telemetry } | { type: 'trees'; trees: DecisionTree[] };
export type Envelope = { schemaVersion: 1; type: 'state'; state: State }
  | { schemaVersion: 1; type: 'event'; event: DashEvent }
  | { schemaVersion: 1; type: 'update'; message: Update };
