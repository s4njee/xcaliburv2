// The question each experiment asks, and what a run's own samples answer, for the runner cards
// ("What is the question", "Last experiment"). Questions are written by hand in
// benchmarks/experiments/questions.toml; answers are computed, never written, so they cannot
// claim more than the data: for each arm against the control, in how many cells it was faster,
// slower or about the same (within the spec's delta) by the median primary time, and by how much.
import { readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';

let questionsCache = { path: '', stamp: '', map: {} };

// "experiment" = "question", one per line (the TOML subset questions.toml uses).
export function readQuestions(results) {
  const path = join(results, '..', 'experiments', 'questions.toml');
  let stamp;
  try { stamp = String(statSync(path).mtimeMs); } catch { return {}; }
  if (path === questionsCache.path && stamp === questionsCache.stamp) return questionsCache.map;
  const map = {};
  for (const line of readFileSync(path, 'utf8').split('\n')) {
    const found = line.match(/^\s*"?([A-Za-z0-9_.-]+)"?\s*=\s*(".*")\s*$/);
    if (!found) continue;
    try { map[found[1]] = JSON.parse(found[2]); } catch {}
  }
  questionsCache = { path, stamp, map };
  return map;
}

const median = (values) => {
  const s = [...values].sort((a, b) => a - b);
  return s.length ? (s[Math.floor((s.length - 1) / 2)] + s[Math.ceil((s.length - 1) / 2)]) / 2 : NaN;
};
const times = (x) => `${x >= 10 ? x.toFixed(1) : x.toFixed(2)}×`;

// Short names for a run's cells: only the factors that differ between them ("mac→mars",
// "small-deep", "congress, cold"), so a two-cell answer can say which way each went.
function cellNames(cells) {
  const fields = [
    ['corpus', (c) => c.corpus], ['scenario', (c) => c.scenario], ['direction', (c) => `${c.sender}→${c.receiver}`], ['cache', (c) => c.cache],
  ].filter(([, f]) => new Set(cells.map(f)).size > 1);
  return cells.map((c) => (fields.length ? fields.map(([, f]) => f(c)).join(', ') : c.corpus));
}

// detail: a run as runDetail returns it (columns, arms, cells, control, primary, delta, valid).
export function answerOf(detail, state) {
  const c = detail.columns, control = detail.arms.findIndex((a) => a.name === detail.control);
  if (control < 0) return null;
  const time = c[detail.primary] || c.wall_s, delta = detail.delta ?? 0.03;
  const names = cellNames(detail.cells);
  const by = new Map(); // `${cell}|${arm}` -> times
  for (let i = 0; i < c.cell.length; i++) {
    if (!c.valid[i] || time[i] == null) continue;
    const key = `${c.cell[i]}|${c.arm[i]}`;
    if (!by.has(key)) by.set(key, []);
    by.get(key).push(time[i]);
  }
  const parts = [];
  for (const [arm, { name }] of detail.arms.entries()) {
    if (arm === control) continue;
    const speeds = []; // [cell, speed relative to the control]
    for (let cell = 0; cell < detail.cells.length; cell++) {
      const a = by.get(`${cell}|${arm}`), b = by.get(`${cell}|${control}`);
      if (a?.length && b?.length) speeds.push([cell, median(b) / median(a)]);
    }
    if (!speeds.length) continue;
    const n = speeds.length, values = speeds.map(([, x]) => x);
    const faster = values.filter((x) => x > 1 + delta).length, slower = values.filter((x) => x < 1 / (1 + delta)).length;
    const same = n - faster - slower;
    const lo = Math.min(...values), hi = Math.max(...values);
    const range = hi - lo < 0.005 ? times(lo) : `${times(lo)}–${times(hi)}`;
    let text;
    if (n <= 3 && (faster && slower)) {
      // Few cells that disagree: say which way each went.
      text = `${name} ran ${speeds.map(([cell, x]) => `${times(x)} the speed of ${detail.control} for ${names[cell]}`).join(', ')}`;
    } else if (faster === n) text = `${name} was faster than ${detail.control}${n > 2 ? ` in all ${n} cells` : n === 2 ? ' in both cells' : ''}, at ${range} the speed`;
    else if (slower === n) text = `${name} was slower than ${detail.control}${n > 2 ? ` in all ${n} cells` : n === 2 ? ' in both cells' : ''}, at ${range} the speed`;
    else if (same === n) text = `${name} matched ${detail.control} within ${Math.round(delta * 100)}%${n > 2 ? ` in all ${n} cells` : n === 2 ? ' in both cells' : ''}`;
    else {
      const counts = [faster && `faster in ${faster}`, slower && `slower in ${slower}`, same && `about the same in ${same}`].filter(Boolean);
      text = `${name} was ${counts.join(', ')} of ${n} cells against ${detail.control} (${range} the speed)`;
    }
    parts.push({ text, score: Math.log(median(values)) });
  }
  if (!parts.length) return null;
  parts.sort((a, b) => b.score - a.score);
  const shown = parts.slice(0, 3).map((p) => p.text);
  if (parts.length > 3) shown.push(`${parts.length - 3} more arm${parts.length > 4 ? 's' : ''} in the Runs view`);
  const early = state && state !== 'complete' ? `Stopped early, on ${detail.valid} valid samples. ` : '';
  return `${early}${shown.join('; ')}.`;  // arm names lead, as written: they are identifiers
}
