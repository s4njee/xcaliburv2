import type { AxisPolicy, Telemetry, TelemetryChart } from './model';
export function validateAxis(axis: unknown, path?: string): AxisPolicy;
export function axisRange(values: (number | null)[], axis?: AxisPolicy): [number, number];
export function axisTicks(axis: AxisPolicy, min: number, max: number): number[];
export const STEPPED_HEADROOM: number;
export function telemetryCharts(series: Telemetry): TelemetryChart[];
export function mergeTelemetry(before: Telemetry | undefined, incoming: Telemetry, seconds?: number): Telemetry;
