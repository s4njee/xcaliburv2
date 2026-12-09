import { readFileSync } from 'node:fs';

// development.md is the hand-kept log of changes the measurements called for: a status table,
// dated "### YYYY-MM-DD · title" engine entries, and dated "- **YYYY-MM-DD · title.**" lab bullets.
export function parseDevelopment(text) {
  const table = [], entries = [];
  let current = null;
  const close = () => { if (current) { current.text = current.text.join('\n').trim(); entries.push(current); current = null; } };
  for (const line of text.split('\n')) {
    const row = line.match(/^\|\s*(\d{4}-\d{2}-\d{2})\s*\|\s*(.+?)\s*\|\s*(.+?)\s*\|\s*(.+?)\s*\|\s*$/);
    if (row) { table.push({ date: row[1], change: row[2], commit: row[3].replace(/`/g, ''), status: row[4] }); continue; }
    const heading = line.match(/^### (\d{4}-\d{2}-\d{2}) · (.+)$/);
    const bullet = line.match(/^- \*\*(\d{4}-\d{2}-\d{2}) · (.+?)\*\*\s*(.*)$/);
    if (heading) { close(); current = { date: heading[1], kind: 'engine', title: heading[2].trim(), text: [] }; }
    else if (bullet) { close(); current = { date: bullet[1], kind: 'lab', title: bullet[2].replace(/\.$/, '').trim(), text: [bullet[3]] }; }
    else if (/^#{1,3} /.test(line) || (current?.kind === 'lab' && line.trim() && !/^\s/.test(line))) close();
    else current?.text.push(line.replace(/^ {2}/, ''));
  }
  close();
  return { table, entries };
}

const day = (utc) => { const d = new Date(utc * 1000); return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`; };

// Entries are dated by day on the lab server's clock, so a window takes every entry dated from
// its start day to its end day. The status table is short and always included for context.
export function developmentFor(file, start, end) {
  let text;
  try { text = readFileSync(file, 'utf8'); } catch { return null; }
  const { table, entries } = parseDevelopment(text);
  const first = day(start), last = day(end);
  return { file: 'development.md', from: first, to: last, status: table, entries: entries.filter(e => e.date >= first && e.date <= last) };
}
