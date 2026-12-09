export const FASTER_BLUE = '#0055ff';
export const SLOWER_RED = '#e53935';

// A control or an unmeasured comparison stays neutral. Throughput and speed
// increase with performance; duration and CPU cost decrease.
export function comparisonColor(value: number, control: number | undefined, higherIsBetter: boolean, neutral: string): string {
  if (control === undefined || !Number.isFinite(control) || !Number.isFinite(value) || value === control) return neutral;
  return (higherIsBetter ? value > control : value < control) ? FASTER_BLUE : SLOWER_RED;
}
