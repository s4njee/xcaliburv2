// Linux snapshot fields are from lab/probe.py; unsupported platforms stay explicit.
import { definitions, measured } from '../../schema/metrics.mjs';
import { validateTelemetry } from '../../schema/validate.mjs';

const known = (value) => typeof value === 'number' && Number.isFinite(value) && value >= 0;
const reading = (value, reason) => measured(known(value) ? value : null, reason);
const hostDefinitions = {
  ...definitions(['load']),
  cpuBusy: { label: 'CPU busy', unit: '%', higherIsBetter: null, reason: 'utilization is descriptive' },
  temperature: { label: 'Peak temperature', unit: '°C', higherIsBetter: false, reason: null },
  dirtyBytes: { label: 'Dirty memory', unit: 'bytes', higherIsBetter: null, reason: 'buffered write state is descriptive' },
};
const diskDefinitions = { diskWriteRate: { label: 'Disk write rate', unit: 'MiB/s', higherIsBetter: null, reason: 'observed device activity is descriptive' } };
export function cpuBusy(now, before) {
  const counters = (s) => {
    const line = s?.cpu_jiffies?.[0];
    if (typeof line !== 'string' || !/^cpu\s/.test(line)) return null;
    const values = line.trim().split(/\s+/).slice(1, 9).map(Number);
    return values.length === 8 && values.every(known) ? values : null;
  };
  const a = counters(before), b = counters(now);
  if (!b) return measured(null, 'aggregate CPU counters are unavailable on this host');
  if (!a) return measured(null, 'two CPU snapshots are required');
  const delta = b.map((v, i) => v - a[i]), total = delta.reduce((a, b) => a + b, 0);
  if (delta.some((n) => n < 0) || total <= 0) return measured(null, 'CPU counters reset or did not advance');
  return measured((total - delta[3] - delta[4]) * 100 / total);
}

export function adaptHostTelemetry(runner, host, snapshot, before, utc) {
  const temperatures = Object.values(snapshot?.temp_millic || {}).filter((v) => typeof v === 'number' && Number.isFinite(v));
  const point = { utc, metrics: {
    load: reading(snapshot?.loadavg?.[0], 'host load is unavailable'),
    cpuBusy: snapshot ? cpuBusy(snapshot, before) : measured(null, 'host is unreachable or its snapshot is unavailable'),
    temperature: measured(temperatures.length ? Math.max(...temperatures) / 1000 : null, 'temperature sensors are unavailable on this host'),
    dirtyBytes: reading(snapshot?.memory?.Dirty, 'dirty-memory counters are unavailable on this host'),
  } };
  const result = [{ runner, source: `host:${host}`, host, label: 'Host', staleAfter: 20, definitions: hostDefinitions,
    linkRate: measured(null, 'not a network measurement'), charts: [
      { metric: 'cpuBusy', series: ['cpuBusy'], axis: { mode: 'fixed', min: 0, max: 100 } },
      { metric: 'temperature', series: ['temperature'], axis: { mode: 'auto' } },
      { metric: 'dirtyBytes', series: ['dirtyBytes'], axis: { mode: 'auto', min: 0 } },
      { metric: 'load', series: ['load'], axis: { mode: 'auto', min: 0 } },
    ], points: [point] }];
  const dt = snapshot?.monotonic - before?.monotonic;
  for (const device of new Set([...Object.keys(snapshot?.disks || {}), ...Object.keys(before?.disks || {})])) {
    const a = before?.disks?.[device]?.write_sectors, b = snapshot?.disks?.[device]?.write_sectors;
    const value = known(a) && known(b) && b >= a && Number.isFinite(dt) && dt > 0 ? (b - a) * 512 / dt / 2 ** 20 : null;
    result.push({ runner, source: `disk:${host}:${device}`, host, label: device, staleAfter: 20, definitions: diskDefinitions,
      linkRate: measured(null, 'not a network measurement'), charts: [{ metric: 'diskWriteRate', series: ['diskWriteRate'], axis: { mode: 'auto', min: 0 } }],
      points: [{ utc, metrics: { diskWriteRate: measured(value, snapshot ? 'two increasing device counters and a positive elapsed interval are required' : 'host snapshot is unavailable') } }] });
  }
  return result.map((series) => validateTelemetry(series));
}
