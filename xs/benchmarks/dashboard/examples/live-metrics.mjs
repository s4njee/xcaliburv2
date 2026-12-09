// Synthetic telemetry for trying new metric declarations without contacting hosts.
// Run via XSDASH_COLLECTOR_ARGV='["node","examples/live-metrics.mjs"]'.
const runner = 'example';
console.log(JSON.stringify({ type: 'runner', driver: runner, utc: Date.now() / 1000, ok: true, links: [], snapshot: {
  runner: { alive: true, state: 'idle', queue_pending: 0, standing_pending: 0, recent: [] },
} }));
const definitions = {
  packagePower: { label: 'Package power', unit: 'W', higherIsBetter: null, reason: 'synthetic workload activity' },
  cpuBusy: { label: 'CPU busy', unit: '%', higherIsBetter: null, reason: 'synthetic utilization' },
  temperature: { label: 'Temperature', unit: '°C', higherIsBetter: false, reason: null },
  dirtyBytes: { label: 'Dirty memory', unit: 'bytes', higherIsBetter: null, reason: 'synthetic buffered write activity' },
};
const measured = (value) => ({ value, reason: value === null ? 'synthetic sensor gap' : null });
const point = (utc) => ({ utc, metrics: {
  packagePower: measured(22 + 12 * Math.sin(utc / 8)), cpuBusy: measured(45 + 35 * Math.sin(utc / 5)),
  temperature: measured(44 + 4 * Math.cos(utc / 12)), dirtyBytes: measured(Math.floor(utc) % 11 === 0 ? null : (32 + 30 * Math.sin(utc / 6)) * 2 ** 20),
} });
function publish(history = false) {
  const utc = Math.floor(Date.now() / 1000);
  const series = { runner, source: 'synthetic-sensors', host: runner, label: 'Synthetic sensors', staleAfter: 5, definitions,
    linkRate: measured(null), charts: [
      { metric: 'packagePower', series: ['packagePower'], axis: { mode: 'auto', min: 0 } },
      { metric: 'cpuBusy', series: ['cpuBusy'], axis: { mode: 'fixed', min: 0, max: 100 } },
      { metric: 'temperature', series: ['temperature'], axis: { mode: 'auto' } },
      { metric: 'dirtyBytes', series: ['dirtyBytes'], axis: { mode: 'stepped', min: 0, steps: [16, 32, 64, 128].map((n) => n * 2 ** 20) } },
    ], points: history ? Array.from({ length: 90 }, (_, i) => point(utc - 89 + i)) : [point(utc)] };
  console.log(JSON.stringify({ type: 'telemetry', series }));
}
publish(true); setInterval(() => publish(), 1000);
