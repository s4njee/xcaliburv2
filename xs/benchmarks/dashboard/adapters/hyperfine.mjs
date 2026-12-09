// Hyperfine JSON exports: stable 1.x format and the explicitly versioned v2 format.
// Aggregate-only 1.x CPU means are never presented as individual measurements.
import { definitions, measured } from '../schema/metrics.mjs';
import { validateRun } from '../schema/validate.mjs';

const V2_METRICS = {
  time_wall_clock: ['duration', 's', false, 1], time_cpu: ['clientCpu', 'CPU s', false, 1],
  time_user: ['userCpu', 'CPU s', false, 1], time_system: ['systemCpu', 'CPU s', false, 1],
  memory_peak_resident: ['clientMemory', 'MiB', false, 1 / 2 ** 20],
  cpu_cycles: ['cycles', 'cycles', false, 1], instructions: ['instructions', 'instructions', false, 1],
  cache_references: ['cacheReferences', 'references', false, 1], cache_misses: ['cacheMisses', 'misses', false, 1], branch_misses: ['branchMisses', 'misses', false, 1],
};
const error = (path, message) => { throw new Error(`hyperfine.${path}: ${message}`); };
export function adaptHyperfine(data, { key = 'hyperfine/commands/imported', armNames, controlArm = null } = {}) {
  const version = data.schema_version ?? 1;
  if (![1, 2].includes(version)) error('schema_version', `unsupported version ${version}`);
  if (!Array.isArray(data.results) || !data.results.length) error('results', 'expected command results');
  if (armNames && armNames.length !== data.results.length) error('armNames', 'provide one public label per result');
  const [group, experiment, run] = key.split('/');
  const metrics = definitions(['duration', 'clientCpu', 'clientMemory']);
  const arms = [], cells = [], samples = [], aggregates = {}, factorSets = {};
  const primary = version === 1 ? 'duration' : (V2_METRICS[data.primary_metric]?.[0] || `hyperfine.${data.primary_metric || 'unknown'}`);
  for (const [ri, result] of data.results.entries()) {
    const name = armNames?.[ri] || result.name || `command-${ri + 1}`;
    if (typeof name !== 'string' || !name.trim()) error(`results[${ri}].name`, 'expected a public command label');
    if (arms.some((a) => a.name === name)) error('armNames', 'command labels must be unique');
    const params = {};
    for (const [k, value] of Object.entries(result.parameters || {})) {
      const v = version === 2 ? value?.value : value;
      if (typeof v !== 'string') error(`results[${ri}].parameters.${k}`, 'expected text');
      params[k] = v; (factorSets[k] ??= new Set()).add(v);
    }
    arms.push({ name, tool: 'hyperfine', parameters: { ...params } });
    const id = JSON.stringify(Object.entries(params).sort(([a], [b]) => a.localeCompare(b)));
    if (!cells.some((c) => c.id === id)) cells.push({ id, factors: params, metrics: {} });
    let records;
    if (version === 1) {
      if (!Array.isArray(result.times)) error(`results[${ri}].times`, 'raw timing samples are required; summary-only exports cannot be expanded into samples');
      if (result.exit_codes !== undefined && (!Array.isArray(result.exit_codes) || result.exit_codes.length !== result.times.length)) error(`results[${ri}].exit_codes`, 'must align with times');
      records = result.times.map((value, i) => ({ time_wall_clock: { value, unit: 'second' }, exit_code: result.exit_codes?.[i] ?? null }));
      aggregates[name] = { userCpuMean: Number.isFinite(result.user) ? result.user : null, systemCpuMean: Number.isFinite(result.system) ? result.system : null };
    } else {
      if (!Array.isArray(result.measurements)) error(`results[${ri}].measurements`, 'raw measurements are required');
      records = result.measurements;
      for (const record of records) for (const field of Object.keys(record)) if (field !== 'exit_code') {
        const spec = V2_METRICS[field];
        const metric = spec?.[0] || `hyperfine.${field}`;
        metrics[metric] = spec ? { label: definitions([metric])[metric]?.label || metric, unit: spec[1], higherIsBetter: spec[2], reason: null }
          : { label: field, unit: typeof record[field]?.unit === 'string' ? record[field].unit : null, higherIsBetter: null, reason: 'export does not declare the direction of improvement for this metric' };
      }
    }
    for (const [i, record] of records.entries()) {
      const values = {};
      for (const [field, quantity] of Object.entries(record)) {
        if (field === 'exit_code') continue;
        const spec = V2_METRICS[field], metric = spec?.[0] || `hyperfine.${field}`;
        if (quantity === null || quantity === undefined) values[metric] = measured(null, 'not measured by hyperfine on this platform');
        else {
          if (!quantity || typeof quantity !== 'object' || !Number.isFinite(quantity.value)) error(`results[${ri}].measurements[${i}].${field}`, 'expected a finite measurement');
          if (spec && field.startsWith('time_') && quantity.unit !== 'second') error(field, 'expected seconds');
          if (field === 'memory_peak_resident' && quantity.unit !== 'byte') error(field, 'expected bytes');
          values[metric] = measured(quantity.value * (spec?.[3] ?? 1));
        }
      }
      const exit = record.exit_code;
      if (exit !== null && exit !== undefined && !Number.isInteger(exit)) error(`results[${ri}].exit_code`, 'expected an integer or null');
      samples.push({ id: `${key}#${ri}:${i}`, cell: id, arm: name, block: null, attempt: null, position: i, utc: null,
        valid: exit === 0, voidReason: exit === 0 ? null : exit == null ? 'exit status was not recorded' : `command exited ${exit}`,
        control: controlArm === name, revision: null, metrics: values });
    }
  }
  if (!Object.hasOwn(metrics, primary)) metrics[primary] = { label: primary, unit: null, higherIsBetter: null, reason: 'declared primary metric is not present in the export' };
  for (const s of samples) for (const metric of Object.keys(metrics)) if (!Object.hasOwn(s.metrics, metric)) s.metrics[metric] = measured(null,
    version === 1 && metric === 'clientCpu' ? 'export provides only aggregate CPU means, not per-sample CPU times' : 'metric was not collected for this command');
  const valid = samples.filter((s) => s.valid).length;
  return validateRun({ schemaVersion: 1, key, group, experiment, run, kind: 'command benchmark', hypothesis: null,
    design: { primaryMetric: primary, controlArm, delta: null, parameters: { paired: false } }, driver: null, hosts: [], links: [],
    linkRate: measured(null, 'command benchmarks do not measure a network link'), started: null, ended: null,
    sampleCount: samples.length, valid, voided: samples.length - valid, planned: samples.length, state: 'imported',
    arms, cells, factors: Object.fromEntries(Object.entries(factorSets).map(([id, values]) => [id, [...values]])), stamp: `hyperfine-${version}`,
    metrics, samples, configuration: { adapter: 'hyperfine', sourceSchema: version, aggregates }, diagnostics: [] });
}
