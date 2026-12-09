export function toCsv(detail) {
  const factors = [...new Set(detail.cells.flatMap((c) => Object.keys(c.factors)))].sort();
  const metrics = Object.keys(detail.metrics);
  const head = ['schemaVersion', 'experiment', 'run', 'sample', 'cell', 'arm', 'block', 'attempt', 'position', 'valid', 'voidReason', 'utc', 'revision',
    ...factors.map((key) => `factor.${key}`), ...metrics.flatMap((id) => [`${id} (${detail.metrics[id].unit ?? 'unknown unit'})`, `${id}.reason`])];
  const quote = (v) => { const text = v == null ? '' : String(v); return /[",\n]/.test(text) ? `"${text.replace(/"/g, '""')}"` : text; };
  const rows = detail.samples.map((sample) => {
    const cell = detail.cells.find((c) => c.id === sample.cell);
    return [detail.schemaVersion, detail.experiment, detail.run, sample.id, sample.cell, sample.arm, sample.block, sample.attempt, sample.position,
      sample.valid, sample.voidReason, sample.utc === null ? null : new Date(sample.utc * 1000).toISOString(), sample.revision,
      ...factors.map((key) => cell.factors[key]), ...metrics.flatMap((id) => [sample.metrics[id].value, sample.metrics[id].reason])].map(quote).join(',');
  });
  return `${head.map(quote).join(',')}\n${rows.join('\n')}\n`;
}

