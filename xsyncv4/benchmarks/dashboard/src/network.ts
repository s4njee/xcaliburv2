import type { TelemetryPoint } from "../schema/model";

export const IDLE_MBPS = 1; // below this a network link is idle (SSH keepalives and probes)

// The window the live charts draw: the last ninety seconds, with fixed tick positions and a
// reference — the right edge — that every sample is measured against. The ticks never move, so a
// line scrolls left underneath them as time passes; only the reference advances, from the newest
// sample while a transfer is live to now while a retained transfer ages towards the left.
// A tick every 30 s with short labels: on a narrow card the chart thins out labels that would
// overlap, and with one every 15 s it dropped "now", the right edge's label.
export function timeWindow(endUtc: number, referenceUtc: number, step = 30) {
  const ticks: number[] = [], labels: string[] = [];
  for (let age = Math.floor(90 / step) * step; age >= 0; age -= step) {
    ticks.push(age === 0 ? 0 : -age);  // 0, not -0
    labels.push(age === 0 ? 'now' : age < 60 ? `${age} s ago` : `${age / 60} min ago`);
  }
  return { range: [-90, 1], ticks, labels, reference: Math.max(endUtc, referenceUtc) };
}

// For a rate in Mbps that is idle now: the average of the most recent burst in the window, with
// a caption saying how long it lasted and how long ago it ended; null while the link is busy.
export function idleSummary(values: (number | null)[], now: number | null, unit: string, latestUtc: number, utcs: number[]) {
  if (!/^Mb(ps|\/s)$/i.test(unit) || now === null || now >= IDLE_MBPS) return null;
  const busy = (v: number | null) => v !== null && v >= IDLE_MBPS;
  let end = values.length - 1;
  while (end >= 0 && !busy(values[end])) end--;
  if (end < 0) return { value: null, caption: 'idle now · waiting for a transfer' };
  let start = end;
  while (start > 0 && busy(values[start - 1])) start--;
  const burst = values.slice(start, end + 1) as number[];
  const seconds = Math.round(latestUtc - utcs[end]);
  return { value: burst.reduce((a, b) => a + b, 0) / burst.length,
    caption: `idle now · last transfer averaged this over ${burst.length} s, ${seconds} s ago` };
}

// Preserve the most recent active window rather than replacing it with idle traffic.
export function transferWindow(points: TelemetryPoint[], metric: string, previous?: TelemetryPoint[]): TelemetryPoint[] {
  let end = points.length - 1;
  while (end >= 0 && (points[end].metrics[metric]?.value ?? 0) < IDLE_MBPS) end--;
  return end >= 0 && (!previous?.length || points[end].utc > previous[previous.length - 1].utc)
    ? points.slice(0, end + 1) : previous ?? [];
}
