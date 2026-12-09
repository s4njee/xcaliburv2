// Axis policies use native metric units. Display scaling is applied after the range.
export function validateAxis(axis, path = 'axis') {
  const fail = (message) => { throw new Error(`${path}: ${message}`); };
  const finite = (n) => typeof n === 'number' && Number.isFinite(n);
  if (!axis || typeof axis !== 'object' || Array.isArray(axis)) fail('expected an axis policy');
  if (axis.mode === 'fixed') {
    if (!finite(axis.min) || !finite(axis.max) || axis.min >= axis.max) fail('fixed requires finite min < max');
  } else if (axis.mode === 'stepped') {
    if (!Array.isArray(axis.steps) || !axis.steps.length || axis.steps.some((n, i) => !finite(n) || n <= (i ? axis.steps[i - 1] : (axis.min ?? 0)))) fail('steps must be increasing finite ceilings above min');
    if (axis.min !== undefined && !finite(axis.min)) fail('min must be finite');
  } else if (axis.mode === 'auto') {
    if (axis.min !== undefined && !finite(axis.min)) fail('min must be finite');
  } else fail('expected fixed, stepped or auto');
  return axis;
}

export function axisRange(values, axis = { mode: 'auto' }) {
  validateAxis(axis);
  if (axis.mode === 'fixed') return [axis.min, axis.max];
  const known = values.filter((v) => typeof v === 'number' && Number.isFinite(v));
  const low = known.length ? Math.min(...known) : 0, high = known.length ? Math.max(...known) : 0;
  const min = axis.min ?? Math.min(0, low - Math.abs(low) * 0.05);
  const need = Math.max(0, min + (Math.abs(min) * 0.05 || 1), high + Math.abs(high) * 0.05);
  if (axis.mode === 'stepped') {
    // The smallest listed ceiling at or above the peak, so a 1 Gb/s link saturating just under
    // 1000 Mbps still shows the 1 g axis rather than jumping to 2.5 g on the 5% headroom. A peak
    // beyond every tier falls back to a plain range so it is never clipped.
    return [min, axis.steps.find((n) => n >= high) ?? need];
  }
  return [min, need];
}

// A little headroom above a stepped ceiling, as a fraction of the range: the renderer drops tick
// labels that land exactly on the axis bounds, so the ceiling tier needs to sit just inside.
export const STEPPED_HEADROOM = 0.04;

// Tick values in native units. Stepped ceilings set the scale, with quarter-scale
// labels beneath the maximum. Other axes keep origin, midpoint and top.
export function axisTicks(axis, min, max) {
  if (axis.mode !== 'stepped') return [min, (min + max) / 2, max];
  return [0.25, 0.5, 0.75, 1].map((fraction) => min + (max - min) * fraction);
}

export function telemetryCharts(series) {
  return series.charts ?? Object.keys(series.definitions).map((metric) => ({ metric, series: [metric], axis: { mode: 'auto' } }));
}

// Keep a time window, rather than ninety slow samples occupying much more than
// ninety seconds. Metadata/unit changes start a new window, never mix quantities.
export function mergeTelemetry(before, incoming, seconds = 90) {
  const compatible = before && JSON.stringify(Object.entries(before.definitions).map(([id, d]) => [id, d.unit]))
    === JSON.stringify(Object.entries(incoming.definitions).map(([id, d]) => [id, d.unit]));
  const points = new Map((compatible ? before.points : []).map((p) => [p.utc, p]));
  for (const point of incoming.points) points.set(point.utc, point);
  const sorted = [...points.values()].sort((a, b) => a.utc - b.utc), newest = sorted.at(-1)?.utc;
  return { ...incoming, points: sorted.filter((p) => p.utc > newest - seconds).slice(-180) };
}
