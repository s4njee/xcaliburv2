export interface AnalysisWindow { id: string; start: number; end: number }
// Calendar days are local to the reader, rather than accidentally using UTC dates.
export function windowDate(utc: number): string {
  const date = new Date(utc * 1000);
  return `${date.getFullYear()}-${String(date.getMonth()+1).padStart(2,'0')}-${String(date.getDate()).padStart(2,'0')}`;
}
export function windowsForDate<T extends AnalysisWindow>(windows: T[], date: string): T[] {
  // Newest first by end: a manual 24-hour report can start before a shorter window that ended earlier.
  return windows.filter(window=>!date || windowDate(window.start)===date).sort((a,b)=>b.end-a.end || b.start-a.start);
}
export function selectedWindow<T extends AnalysisWindow>(windows: T[], requested: string): T | null {
  return windows.find(window=>window.id===requested) ?? windows[0] ?? null;
}
