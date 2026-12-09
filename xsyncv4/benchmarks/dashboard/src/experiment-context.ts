import type { CurrentJob, RunDetail } from '../schema/model';

const DESCRIPTIONS: Record<string, string> = {
  'IB1-incremental-map': 'Updates existing backups after deterministic edits to 0.1%, 1%, or 10% of files; compares compressed xs, whole-file xs, and compressed rsync in both directions.',
  'IB2-incremental-scan': 'Tests sender scanning settings on no-op backups and 0.1% updates to a real document tree.',
  'IB3-incremental-compression': 'Tests compression overhead on 0.1% updates only after scanning settings fail to help.',
  'MA3-psample-bidir': 'Compares xs and rsync, with and without compression, copying a real project sample in both directions.',
  'N1g-compress-cost': 'Compares plain and compressed xs copies of incompressible files over a gigabit link.',
  'MA1-mac-noop': 'Compares how quickly xs and rsync check files that are already up to date.',
};
const IMPORTANCE: Record<string, string> = {
  'IB1-incremental-map': 'Finds what slows everyday repeat backups when most files are unchanged; the pinned source and atomic writes are preserved.',
  'IB2-incremental-scan': 'Separates the cost of finding changed files from the cost of sending them.',
  'IB3-incremental-compression': 'Checks for a small-update exception without repeating the full uncompressed sweep.',
  'MA3-psample-bidir': 'Finds the fastest way to copy a real project tree in either direction while preserving its file metadata.',
  'N1g-compress-cost': 'Checks whether compression wastes CPU or slows transfers when the data cannot shrink on a gigabit link.',
  'MA1-mac-noop': 'Checks how efficiently xs skips unchanged files compared with rsync before tuning its scanner.',
};
const CORPORA: Record<string, string> = {
  'real-psample': 'A stratified sample of real project files',
  'large-mixed': 'Large, mostly incompressible files',
  'real-congress': 'A real congressional document tree',
  'small-flat': 'Small files spread across a shallow directory tree',
};

export function describeFlags(flags: string[]): string {
  const short = flags.filter(flag => /^-[^-]/.test(flag)).join('');
  const notes = [
    ...(short.includes('a') ? ['archive mode preserves the directory tree and file metadata'] : []),
    ...(short.includes('H') ? ['preserves hard links'] : []),
    ...(short.includes('z') ? ['compresses transferred data'] : []),
    ...(short.includes('W') || flags.includes('--whole-file') ? ['sends changed files whole instead of reusing existing file data'] : []),
  ];
  const level = flags.find(flag => flag.startsWith('--compress-level='))?.split('=')[1];
  if (level) notes.push(`uses compression level ${level}`);
  return notes.length ? notes.join('; ') + '.' : 'Uses the recorded options for this arm.';
}

// Read settings from the exact run's plan; arm names never stand in for missing flags.
export function experimentContext(current: Pick<CurrentJob, 'experiment' | 'cells'> & Partial<Pick<CurrentJob, 'hypothesis'>>, run?: Pick<RunDetail, 'arms' | 'cells'> | null) {
  const arms = (run?.arms ?? []).filter(arm => arm.tool === 'xs' || arm.tool === 'rsync').map(arm => {
    const flags = Array.isArray(arm.parameters.flags) ? arm.parameters.flags.filter((flag): flag is string => typeof flag === 'string') : [];
    return { name: arm.name, tool: arm.tool!, flags, description: describeFlags(flags) };
  });
  const cells = run?.cells.length ? run.cells : current.cells;
  const corpusNames = [...new Set(cells.map(cell => cell.factors.corpus).filter(Boolean))];
  const corpora = corpusNames.map(name => {
    const matches = cells.filter(cell => cell.factors.corpus === name);
    const value = (metric: string) => matches.map(cell => cell.metrics[metric]?.value).find(value => value != null) ?? null;
    return { name, description: CORPORA[name] ?? null, bytes: value('bytes'), files: value('files') };
  });
  const noop = cells.length > 0 && cells.every(cell => cell.factors.scenario === 'noop');
  const compression = arms.some(arm => arm.flags.some(flag => /^-[^-]*z/.test(flag) || flag.startsWith('--compress-level=')));
  const importance = IMPORTANCE[current.experiment] ?? (noop
    ? 'Measures the cost of checking files that are already up to date, a common case in repeated syncs.'
    : compression ? 'Shows whether compression improves transfer speed enough to justify its CPU cost on this dataset.'
    : 'Compares the tested settings with the control to guide faster transfers on this connection.');
  const description = DESCRIPTIONS[current.experiment] ?? current.hypothesis ?? 'Measures the recorded transfer settings on the selected corpus.';
  return { arms, corpora, importance, description };
}
