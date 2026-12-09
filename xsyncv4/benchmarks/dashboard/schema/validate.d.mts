import type { Telemetry, Envelope, ExperimentDetail, Measurement, RunDetail, RunIndex, State } from './model';
export class SchemaError extends Error { constructor(path: string, message: string) }
export function validateMeasurement(value: unknown, path?: string): Measurement;
export function validateRunIndex(value: unknown, path?: string): RunIndex;
export function validateRun(value: unknown, path?: string): RunDetail;
export function validateExperiment(value: unknown, path?: string): ExperimentDetail;
export function validateState(value: unknown, path?: string): State;
export function validateEnvelope(value: unknown, path?: string): Envelope;

export function validateTelemetry(value: unknown, path?: string): Telemetry;
