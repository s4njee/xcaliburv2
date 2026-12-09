import type { Measurement, MetricDefinitions } from './model';
export const METRICS: Record<string, [string, string, boolean | null]>;
export function definitions(ids?: string[]): MetricDefinitions;
export function measured(value: unknown, reason?: string): Measurement;
export function derived(values: Measurement[], calculate: (...values: number[]) => number, reason?: string): Measurement;
