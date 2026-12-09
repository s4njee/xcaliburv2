import type { ExperimentSpec } from '../schema/model';

export interface ExperimentBrief {
  title: string;
  summary: string;
  why: string;
  method: string;
  sourceKey: string;
  model: string;
}

function stable(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(stable).join(',')}]`;
  if (value && typeof value === 'object') return `{${Object.entries(value).sort(([a], [b]) => a.localeCompare(b)).map(([key, item]) => `${JSON.stringify(key)}:${stable(item)}`).join(',')}}`;
  return JSON.stringify(value) ?? 'null';
}

// Ignore object key order, but invalidate a cached explanation when any recorded
// setting, revision, or research question changes.
export function briefSourceKey(spec: ExperimentSpec | undefined, question: string | null): string {
  const source = stable({ spec: spec ?? null, question });
  let hash = 2166136261;
  for (let i = 0; i < source.length; i++) hash = Math.imul(hash ^ source.charCodeAt(i), 16777619);
  return (hash >>> 0).toString(16).padStart(8, '0');
}

export function experimentBrief(spec: ExperimentSpec | undefined, question: string | null, saved?: ExperimentBrief): ExperimentBrief {
  const sourceKey = briefSourceKey(spec, question);
  if (saved?.sourceKey === sourceKey) return saved;
  const metric = spec?.primary === 'wall_s' ? 'total elapsed time'
    : spec?.primary === 'durable_s' ? 'the time until the transferred files are durably written'
    : spec?.primary ? `the recorded ${spec.primary} measurement` : 'the recorded transfer measurements';
  const scenarios = spec?.matrix.scenario ?? [];
  const repeat = scenarios.some(s => s === 'noop' || s.startsWith('update-'));
  return {
    sourceKey, model: '', title: repeat ? 'Making repeat transfers more efficient' : 'Finding a better way to transfer files',
    summary: question ?? spec?.hypothesis ?? 'This experiment compares the recorded transfer settings on the selected workloads.',
    why: repeat ? 'Repeat backups often change only a small part of a file tree. This test asks which approach handles that everyday work more efficiently.'
      : 'The same transfer settings can behave differently across file trees and machines. This test helps identify a useful choice for the recorded setup.',
    method: spec ? `The experiment compares ${spec.control ? `each alternative with ${spec.control}` : 'the recorded alternatives'} using ${metric}. It holds the workload and direction together within each comparison, so the result applies to the tested conditions.`
      : 'The research question is recorded, but the full transfer settings and measurement plan have not been recorded yet.',
  };
}
