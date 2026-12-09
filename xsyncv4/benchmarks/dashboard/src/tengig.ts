// The existing link-throughput report, with its lab selection, copy and labels supplied by site configuration.
import { alpha, Plot, type ChartTheme } from './charts';
import { esc } from './format';
import { armColor, directionColor, hostName, metricConfig, site, viewMetric } from './site';
import { fetchRun, forgetRun } from './runs';
import type { RunDetail, RunIndex, Cell as ModelCell } from '../schema/model';

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

const options = () => site.report!;
const reportMetric = () => metricConfig(viewMetric('tengig') ?? 'throughput', { label: 'Delivered rate', unit: 'Gb/s', scale: 1 });
const baselineRate = () => options().baselineRate * reportMetric().scale;
const referenceRate = () => options().referenceRate * reportMetric().scale;
const direction = (toReceiver: boolean) => toReceiver
  ? `${hostName(options().peer)} → ${hostName(options().receiver)}`
  : `${hostName(options().receiver)} → ${hostName(options().peer)}`;
const directionKey = (toReceiver: boolean) => toReceiver
  ? `${options().peer}>${options().receiver}` : `${options().receiver}>${options().peer}`;
const directionPaint = (toReceiver: boolean) => directionColor(directionKey(toReceiver), toReceiver ? 0 : 1);
const armLabel = (arm: string) => Object.hasOwn(options().armLabels, arm) ? options().armLabels[arm] : arm;
const matchesHosts = (cell: ModelCell) =>
  (cell.factors.sender === options().peer && cell.factors.receiver === options().receiver)
  || (cell.factors.sender === options().receiver && cell.factors.receiver === options().peer);

interface Cell {
  corpus: string;
  scenario: string;
  toReceiver: boolean;
  arm: string;
  files: number;
  bytes: number;
  gbps: number[];
  fps: number[];
}

const seen = new Map<string, number>(); // run key -> samples when fetched
let spread: Plot | null = null;
let codecs: Plot | null = null;
let rates: Plot | null = null;
let drawn: string | null = null;

export function resetTenGig(): void {
  drawn = null;
  spread?.destroy(); codecs?.destroy(); rates?.destroy();
  spread = codecs = rates = null;
}

export function tenGigRuns(all: RunIndex[] | undefined): RunIndex[] {
  return site.report ? (all || []).filter((r) => r.group === options().group && (r.linkRate.value ?? -Infinity) >= options().minLinkMbps) : [];
}

export async function renderTenGig(all: RunIndex[] | undefined): Promise<void> {
  if (!site.report) return;
  const runs = tenGigRuns(all);
  const stamp = JSON.stringify(site.report) + runs.map((r) => `${r.key}:${r.sampleCount}`).join('|');
  if (stamp === drawn) return;
  drawn = stamp;
  for (const r of runs) {
    if (seen.has(r.key) && seen.get(r.key) !== r.sampleCount) forgetRun(r.key);
    seen.set(r.key, r.sampleCount);
  }
  $('tengig-runs').innerHTML = runs.length
    ? runs.map((r) => `<li><a class="hcss-link" href="#runs/${esc(r.key)}">${esc(r.experiment)}</a> <span class="dash-muted">${esc(r.run.slice(0, 8))} · ${r.valid} samples${r.state === 'running' ? ' · still running' : ''}</span></li>`).join('')
    : '<li class="dash-muted">No matching runs have reached the dashboard yet.</li>';
  const details = (await Promise.all(runs.map((r) => fetchRun(r.key)))).filter((d): d is RunDetail => !!d);
  if (drawn !== stamp) return;
  const cells = aggregate(details);
  spread ??= new Plot($('tengig-spread'));
  codecs ??= new Plot($('tengig-codecs'));
  drawSpread(cells);
  drawCodecs(cells);
  renderTable(cells);
  drawRates(details.filter((d) => d.experiment === options().rateExperiment));
}

// --- the most data each compression level delivered, measured ---------------------------------

interface Rate { toReceiver: boolean; label: string; data: number[]; wire: number[]; ratio: number[] }

function rateRows(details: RunDetail[]): Rate[] {
  const rows: Rate[] = [];
  for (const toReceiver of [true, false]) {
    for (const step of options().levels) {
      const row: Rate = { toReceiver, label: step.label, data: [], wire: [], ratio: [] };
      for (const run of details) for (const sample of run.samples) {
        const cell = run.cells.find((c) => c.id === sample.cell)!;
        if (!sample.valid || !matchesHosts(cell) || sample.arm !== step.arm || (cell.factors.receiver === options().receiver) !== toReceiver) continue;
        const m = sample.metrics;
        if (m.throughput?.value !== null && m.throughput?.value !== undefined) row.data.push(m.throughput.value * reportMetric().scale);
        if (m.wireRate?.value !== null && m.wireRate?.value !== undefined) row.wire.push(m.wireRate.value * reportMetric().scale);
        if (m.compressionRatio?.value !== null && m.compressionRatio?.value !== undefined) row.ratio.push(m.compressionRatio.value);
      }
      rows.push(row);
    }
  }
  return rows;
}

function drawRates(details: RunDetail[]): void {
  const rows = rateRows(details);
  const measured = rows.some((r) => r.data.length);
  $('tengig-rates-figure').hidden = !measured;
  $('tengig-rates-pending').hidden = measured;
  if (!measured) return;
  rates ??= new Plot($('tengig-rates-chart'));
  const directions = [
    { toReceiver: true, name: direction(true), color: directionPaint(true) },
    { toReceiver: false, name: direction(false), color: directionPaint(false) },
  ];
  rates.show((theme) => {
    const { muted, layout } = base(theme);
    return {
      data: directions.map((dir) => {
        const mine = rows.filter((r) => r.toReceiver === dir.toReceiver);
        return {
          type: 'bar', name: dir.name, x: mine.map((r) => r.label),
          y: mine.map((r) => (r.data.length ? median(r.data) : null)), marker: { color: dir.color },
          customdata: mine.map((r) => [r.data.length ? Math.max(...r.data) : null, r.wire.length ? `${median(r.wire).toFixed(1)} ${reportMetric().unit} on the wire` : 'wire rate unavailable', r.data.length]),
          hovertemplate: `${dir.name}<br>%{x}: %{y:.1f} ${esc(reportMetric().unit)} of data (best %{customdata[0]:.1f})<br>%{customdata[1]} · %{customdata[2]} samples<extra></extra>`,
        };
      }),
      layout: {
        ...layout,
        barmode: 'group',
        margin: { l: 56, r: 16, t: 12, b: 72 },
        legend: { orientation: 'h', x: 0, y: -0.18, yanchor: 'top' },
        xaxis: { tickfont: { color: muted } },
        yaxis: { title: { text: `${reportMetric().unit} of data delivered` }, rangemode: 'tozero', tickfont: { color: muted } },
        shapes: [{ type: 'line', xref: 'paper', x0: 0, x1: 1, y0: referenceRate(), y1: referenceRate(), line: { color: muted, width: 1, dash: 'dash' } }],
        annotations: [{ xref: 'paper', x: 1, xanchor: 'right', y: referenceRate(), yanchor: 'bottom', text: options().referenceLabel, showarrow: false,
          font: { size: 10, color: muted } }],
      },
    };
  });
  const g = (values: number[], pick: (v: number[]) => number) => (values.length ? pick(values).toFixed(1) : '—');
  $('tengig-rates-table').innerHTML = `<thead><tr><th>Direction</th><th>Compression</th><th data-numeric>Data delivered, median</th>
      <th data-numeric>Best sample</th><th data-numeric>On the wire</th><th data-numeric>Compressed</th><th data-numeric>Samples</th></tr></thead><tbody>${rows.map((r) =>
    `<tr><th scope="row">${esc(direction(r.toReceiver))}</th><td>${esc(r.label)}</td>
      <td data-numeric><strong>${g(r.data, median)}</strong></td><td data-numeric>${g(r.data, (v) => Math.max(...v))}</td>
      <td data-numeric>${g(r.wire, median)}</td><td data-numeric>${r.ratio.length ? `${median(r.ratio).toFixed(2)}×` : '—'}</td>
      <td data-numeric>${r.data.length}</td></tr>`).join('')}</tbody>`;
}

// Every valid sample's delivered rate (corpus bytes over the run's primary time), grouped by
// corpus, scenario, direction and arm. Cold and warm caches are pooled.
function aggregate(details: RunDetail[]): Map<string, Cell> {
  const cells = new Map<string, Cell>();
  for (const run of details) for (const sample of run.samples) {
    if (!sample.valid) continue;
    const cell = run.cells.find((c) => c.id === sample.cell)!;
    const bytes = cell.metrics.bytes?.value, files = cell.metrics.files?.value;
    const rate = sample.metrics.throughput?.value, fps = sample.metrics.fileRate?.value;
    if (!matchesHosts(cell) || bytes == null || files == null || files <= 0 || rate == null || fps == null) continue;
    const arm = sample.arm, corpus = cell.factors.corpus, scenario = cell.factors.scenario;
    const toReceiver = cell.factors.receiver === options().receiver;
    const key = `${corpus}|${scenario}|${toReceiver}|${arm}`;
    let entry = cells.get(key);
    if (!entry) cells.set(key, (entry = { corpus, scenario, toReceiver, arm, files, bytes, gbps: [], fps: [] }));
    entry.gbps.push(rate * reportMetric().scale); entry.fps.push(fps);
  }
  return cells;
}

function median(values: number[]): number {
  const s = [...values].sort((a, b) => a - b);
  if (!s.length) return NaN;
  const m = (s.length - 1) / 2;
  return (s[Math.floor(m)] + s[Math.ceil(m)]) / 2;
}

const size = (bytes: number) => (bytes >= 2 ** 30 ? `${(bytes / 2 ** 30).toFixed(1)} GiB` : bytes >= 2 ** 20 ? `${(bytes / 2 ** 20).toFixed(1)} MiB` : `${(bytes / 1024).toFixed(1)} KiB`);
const rateText = (v: number) => (!isFinite(v) ? '—' : v >= 1 ? v.toFixed(2) : v.toFixed(3));

function base(theme: ChartTheme) {
  const muted = theme.colors?.muted ?? '#888';
  return {
    muted,
    layout: { paper_bgcolor: 'rgba(0,0,0,0)', plot_bgcolor: 'rgba(0,0,0,0)', font: { size: 11 } },
  };
}

function referenceLines(muted: string) {
  return [
    { type: 'line', xref: 'paper', x0: 0, x1: 1, y0: referenceRate(), y1: referenceRate(), line: { color: directionPaint(true), width: 1, dash: 'dash' } },
    { type: 'line', xref: 'paper', x0: 0, x1: 1, y0: baselineRate(), y1: baselineRate(), line: { color: muted, width: 1, dash: 'dash' } },
  ];
}

function referenceNotes(muted: string) {
  return [
    { xref: 'paper', x: 0.01, xanchor: 'left', y: Math.log10(referenceRate()), yanchor: 'bottom', text: options().referenceLabel, showarrow: false, font: { size: 10, color: directionPaint(true) } },
    { xref: 'paper', x: 0.01, xanchor: 'left', y: Math.log10(baselineRate()), yanchor: 'bottom', text: options().baselineLabel, showarrow: false, font: { size: 10, color: muted } },
  ];
}

// Fresh copies only: delivered rate against the corpus's average file size, per tool and direction.
function drawSpread(cells: Map<string, Cell>): void {
  const fresh = [...cells.values()].filter((c) => c.scenario === 'fresh' && options().comparisonArms.includes(c.arm) && c.bytes / c.files >= 1024);
  const series = options().comparisonArms.flatMap((arm, i) => [false, true].map((toReceiver) => ({
    arm, toReceiver, name: `${armLabel(arm)}, onto ${hostName(toReceiver ? options().receiver : options().peer)}`,
    color: i === 0 ? directionPaint(toReceiver) : armColor(arm, i, true),
    symbol: `${toReceiver ? 'diamond' : 'circle'}${i === 0 ? '' : '-open'}`,
  })));
  spread!.show((theme) => {
    const { muted, layout } = base(theme);
    return {
      data: series.map((s) => {
        const mine = fresh.filter((c) => c.arm === s.arm && c.toReceiver === s.toReceiver).sort((a, b) => a.bytes / a.files - b.bytes / b.files);
        return {
          type: 'scatter', mode: 'markers', name: s.name,
          x: mine.map((c) => c.bytes / c.files), y: mine.map((c) => median(c.gbps)),
          marker: { color: s.color, size: s.arm === options().comparisonArms[0] ? 10 : 8, symbol: s.symbol, line: { color: s.color, width: 1.5 } },
          customdata: mine.map((c) => [c.corpus, c.files.toLocaleString(), size(c.bytes / c.files), Math.round(median(c.fps)).toLocaleString(), c.gbps.length]),
          hovertemplate: `%{customdata[0]}<br>${s.name}<br>%{y:.2f} ${esc(reportMetric().unit)}, %{customdata[3]} files/s<br>%{customdata[1]} files, %{customdata[2]} on average · %{customdata[4]} samples<extra></extra>`,
        };
      }),
      layout: {
        ...layout,
        margin: { l: 56, r: 16, t: 12, b: 96 },
        legend: { orientation: 'h', x: 0, y: -0.3, yanchor: 'top' },
        xaxis: { type: 'log', title: { text: 'average file size (bytes)' }, tickvals: [1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9], ticktext: ['1 KB', '10 KB', '100 KB', '1 MB', '10 MB', '100 MB', '1 GB'], tickfont: { color: muted } },
        yaxis: { type: 'log', title: { text: `delivered ${reportMetric().unit}` }, range: [Math.log10(0.03 * reportMetric().scale), Math.log10(14 * reportMetric().scale)], tickvals: [0.05, 0.1, 0.25, 0.5, 1, 2.5, 5, 10].map((v) => v * reportMetric().scale), tickfont: { color: muted } },
        shapes: [
          { type: 'rect', xref: 'paper', x0: 0, x1: 1, y0: 0.03 * reportMetric().scale, y1: baselineRate(), fillcolor: alpha(muted, 0.07), line: { width: 0 }, layer: 'below' },
          ...referenceLines(muted),
        ],
        // Where the corpora fall, named once rather than per point (hover names each point).
        annotations: [
          ...referenceNotes(muted),
          ...[[3e3, 'small files'], [2.5e5, 'mixed trees'], [4e8, 'large files']].map(([x, text]) => ({
            x: Math.log10(x as number), y: Math.log10(0.035 * reportMetric().scale), yanchor: 'bottom', text, showarrow: false, font: { size: 11, color: muted },
          })),
        ],
      },
    };
  });
}

// Compression on data that compresses: delivered data rate per arm, per corpus and direction.
function drawCodecs(cells: Map<string, Cell>): void {
  const groups = options().compressionCorpora.flatMap((corpus) => [true, false].map((toReceiver) => ({
    corpus, toReceiver, name: `${corpus}, ${direction(toReceiver)}`, color: directionPaint(toReceiver),
  })));
  const present = groups.filter((g) => options().compressionArms.some((a) => cells.has(`${g.corpus}|fresh|${g.toReceiver}|${a}`)));
  $('tengig-codecs-figure').hidden = present.length === 0;
  if (!present.length) return;
  const arms = options().compressionArms.filter((a) => present.some((g) => cells.has(`${g.corpus}|fresh|${g.toReceiver}|${a}`)));
  codecs!.show((theme) => {
    const { muted, layout } = base(theme);
    return {
      data: present.map((g) => {
        const values = arms.map((a) => cells.get(`${g.corpus}|fresh|${g.toReceiver}|${a}`));
        return {
          type: 'bar', name: g.name, x: arms.map((a) => armLabel(a)), y: values.map((v) => (v ? median(v.gbps) : null)),
          marker: { color: g.color },
          customdata: values.map((v) => [v?.gbps.length ?? 0]),
          hovertemplate: `${g.name}<br>%{x}: %{y:.2f} ${esc(reportMetric().unit)} of data<br>%{customdata[0]} samples<extra></extra>`,
        };
      }),
      layout: {
        ...layout,
        barmode: 'group',
        margin: { l: 56, r: 16, t: 12, b: 84 },
        legend: { orientation: 'h', x: 0, y: -0.2, yanchor: 'top' },
        xaxis: { tickfont: { color: muted } },
        yaxis: { title: { text: `delivered ${reportMetric().unit} of data` }, range: [0, options().referenceRate * 1.12 * reportMetric().scale], tickfont: { color: muted } },
        shapes: referenceLines(muted).map((s) => ({ ...s })),
      },
    };
  });
}

function renderTable(cells: Map<string, Cell>): void {
  const corpora = [...new Set([...cells.values()].filter((c) => c.scenario === 'fresh' && c.bytes / c.files >= 1024).map((c) => c.corpus))];
  const info = (corpus: string) => [...cells.values()].find((c) => c.corpus === corpus)!;
  corpora.sort((a, b) => info(b).bytes / info(b).files - info(a).bytes / info(a).files);
  const get = (corpus: string, toReceiver: boolean, arm: string) => {
    const c = cells.get(`${corpus}|fresh|${toReceiver}|${arm}`);
    return c ? median(c.gbps) : NaN;
  };
  const rows = corpora.map((corpus) => {
    const c = info(corpus);
    const candidate = options().comparisonArms[0], control = options().comparisonArms[1];
    const values = [get(corpus, false, candidate), get(corpus, true, candidate)];
    const best = Math.max(...values.filter(isFinite));
    const [label, status] = best >= 2 * reportMetric().scale ? [options().fastVerdict, 'success'] : best >= baselineRate() ? [options().baselineVerdict, 'warning'] : [options().slowVerdict, 'neutral'];
    const cell = (v: number) => `<td data-numeric>${rateText(v)}</td>`;
    return `<tr><th scope="row">${esc(corpus)}</th><td data-numeric>${c.files.toLocaleString()}</td><td data-numeric>${esc(size(c.bytes / c.files))}</td>
      ${cell(values[0])}${cell(values[1])}${cell(get(corpus, false, control))}${cell(get(corpus, true, control))}
      <td>${isFinite(best) ? `<span class="hcss-badge" data-status="${status}">${esc(label)}</span>` : '—'}</td></tr>`;
  });
  $('tengig-table').innerHTML = `<thead><tr><th>Corpus</th><th data-numeric>Files</th><th data-numeric>Average file</th>
      ${options().comparisonArms.flatMap((arm) => [options().peer, options().receiver].map((host) => `<th data-numeric>${esc(armLabel(arm))} onto ${esc(hostName(host))}</th>`)).join('')}<th>Verdict</th></tr></thead>
    <tbody>${rows.join('') || '<tr><td colspan="8" class="dash-muted">No fresh copies yet.</td></tr>'}</tbody>`;
}

