import { IDLE_MBPS, idleSummary, timeWindow, transferWindow } from './network';
import type { Telemetry, TelemetryChart } from '../schema/model';
import { axisRange, axisTicks, STEPPED_HEADROOM, telemetryCharts } from '../schema/telemetry.mjs';
import { alpha, Plot } from './charts';
import { esc, observation } from './format';
import { hostName, metricConfig, site, viewMetric } from './site';

interface Choice { key: string; source: Telemetry; chart: TelemetryChart }
const number = (n: number) => n.toLocaleString(undefined, { maximumFractionDigits: 2 });
const keyOf = (source: string, metric: string) => JSON.stringify([source, metric]);
const trim = (n: number) => String(Number(n.toPrecision(3)));
// Axis labels show network link tiers in Gb/s; other metrics keep their native units.
function tickLabel(value: number, unit: string): string {
  if (value === 0) return '0';
  if (/^Mb(ps|\/s)$/i.test(unit)) return Math.abs(value) >= 1000 ? `${Number((value / 1000).toFixed(3))} Gb/s` : `${trim(value)} Mb/s`;
  return Math.abs(value) >= 1000 ? `${trim(value / 1000)}k` : trim(value);
}

// All quantities, traces and axes come from the adapter/config. The same widget
// displays a network interface, CPU utilization, a temperature, or an unknown metric.
export class LiveMetricPanel {
  private plot: Plot;
  private choices: Choice[] = [];
  private selected = '';
  private stamp = '';
  private presentation = '';
  private shown: number | null = null;
  private runSum = 0;
  private runCount = 0;
  private runKey = '';
  private lastUtc = 0;
  private transfers = new Map<string, Telemetry['points']>();
  private revision = 0;
  private value: HTMLElement;
  private caption: HTMLElement;
  private unit: HTMLElement;
  private detail: HTMLElement;
  private spark: HTMLElement;
  private reduced = matchMedia('(prefers-reduced-motion: reduce)');

  // `prefer`: metrics to show when the site's live metric is not offered, in order.
  constructor(private host: HTMLElement, runner: string, private prefer: string[] = []) {
    host.innerHTML = `<div class="dash-speed-figure"><span class="dash-speed-label">Link speed</span><span class="dash-speed-value">—</span><span class="dash-speed-unit"></span></div>
      <div class="dash-speed-detail"></div><div class="dash-spark"></div>`;
    this.value = host.querySelector('.dash-speed-value')!;
    this.caption = host.querySelector('.dash-speed-label')!;
    this.unit = host.querySelector('.dash-speed-unit')!;
    this.detail = host.querySelector('.dash-speed-detail')!;
    this.spark = host.querySelector('.dash-spark')!;
    this.plot = new Plot(this.spark);
    host.setAttribute('aria-label', `Live metric on ${hostName(runner)}`);
  }

  update(sources: Telemetry[], runId = ''): void {
    this.choices = sources.flatMap((source) => telemetryCharts(source).map((chart) => ({ key: keyOf(source.source, chart.metric), source, chart })));
    const wanted = [viewMetric('live'), ...this.prefer].find((metric) => this.choices.some((c) => c.chart.metric === metric));
    const preferred = this.choices.filter((c) => c.chart.metric === wanted);
    // The site's live metric, from the busiest interface that offers it (else the first source).
    const score = (c: Choice) => c.source.points.slice(-10).reduce((sum, p) => sum + Math.abs(p.metrics[c.chart.metric]?.value ?? 0), 0);
    const chosen = preferred.sort((a, b) => score(b) - score(a))[0] ?? this.choices[0];
    if (chosen?.key !== this.selected) { this.shown = null; this.stamp = ''; }
    this.selected = chosen?.key ?? '';
    // The run's average: accumulate the chosen metric's latest sample once per new timestamp,
    // starting over when the metric or the experiment run changes.
    const runKey = `${this.selected}|${runId}`;
    if (runKey !== this.runKey) { this.runKey = runKey; this.runSum = 0; this.runCount = 0; this.lastUtc = 0; }
    const latest = chosen?.source.points.at(-1);
    const network = chosen ? /^Mb(ps|\/s)$/i.test(chosen.source.definitions[chosen.chart.metric]?.unit ?? '') : false;
    const value = latest ? latest.metrics[chosen!.chart.metric]?.value : undefined;
    if (latest && latest.utc > this.lastUtc && typeof value === 'number' && (!network || value >= IDLE_MBPS)) { this.lastUtc = latest.utc; this.runSum += value; this.runCount += 1; }
    this.render();
  }

  refresh(): void { this.render(); }
  destroy(): void { this.revision++; this.plot.destroy(); }

  private render(): void {
    const choice = this.choices.find((c) => c.key === this.selected);
    if (!choice) { this.revision++; this.value.textContent = '—'; this.value.title = 'waiting for telemetry'; this.spark.hidden = true; return; }
    const { source, chart } = choice, definition = source.definitions[chart.metric];
    const metric = metricConfig(chart.metric, { label: definition.label, unit: definition.unit ?? 'unknown unit', scale: 1 });
    this.caption.textContent = metric.label;
    const policy = metric.axis ?? chart.axis, latest = source.points.at(-1);
    const network = /^Mb(ps|\/s)$/i.test(definition.unit ?? '');
    const axis = network && policy.mode === 'stepped'
      ? { ...policy, steps: [...new Set([200, 500, ...policy.steps])].sort((a, b) => a - b) }
      : policy;
    const stale = !latest || Date.now() / 1000 - latest.utc > (source.staleAfter ?? 30);
    const reading = stale ? { value: null, reason: 'no recent reading from this source' } : latest.metrics[chart.metric];
    const stamp = JSON.stringify([choice.key, source.points, source.definitions, source.label, source.linkRate, metric, chart, stale, site.colors]);
    if (stamp === this.stamp) return;
    this.stamp = stamp;
    const revision = ++this.revision;
    const presentation = JSON.stringify([choice.key, metric.unit, metric.scale, chart.series, definition.unit]);
    if (presentation !== this.presentation) {
      this.plot.destroy(); this.plot = new Plot(this.spark); this.shown = null; this.presentation = presentation;
    }
    this.host.dataset.stale = String(stale);
    this.unit.textContent = metric.unit;
    // A run moves data in bursts, a copy of a few seconds between long stretches of syncing,
    // verifying and cleaning up with the link idle. Showing only the latest second would read 0
    // most of the time, so while a network link is idle the figure holds the average of its most
    // recent burst in the window, and says so.
    // Retain the last transfer window when only keepalives remain, including
    // after that transfer has rolled out of the incoming 90-second window.
    if (network && !stale) {
      this.transfers.set(choice.key, transferWindow(source.points, chart.metric, this.transfers.get(choice.key)));
    }
    const points = network ? this.transfers.get(choice.key) ?? [] : source.points;
    // Under the figure: the run's average and the rolling last-30-seconds average, in grey.
    const recent = source.points.filter((p) => latest && p.utc >= latest.utc - 30).map((p) => p.metrics[chart.metric]?.value)
      .filter((v): v is number => typeof v === 'number' && (!network || v >= IDLE_MBPS));
    const roll30 = recent.length ? recent.reduce((a, b) => a + b, 0) / recent.length : null;
    const runAvg = this.runCount ? this.runSum / this.runCount : null;
    const averages = (runAvg === null ? '' : `<span class="dash-muted dash-speed-avg">avg ${number(runAvg * metric.scale)} ${esc(metric.unit)}</span>`)
      + (roll30 === null ? '' : `<span class="dash-muted dash-speed-roll">30s ${number(roll30 * metric.scale)} ${esc(metric.unit)}</span>`);
    const idle = idleSummary(points.map((p) => p.metrics[chart.metric]?.value ?? null), reading.value, definition.unit ?? '', latest?.utc ?? 0, points.map((p) => p.utc));
    const figure = idle ? idle.value : reading.value;
    this.host.dataset.idle = String(!!idle);
    this.host.setAttribute('aria-label', `${metric.label}: ${figure === null ? reading.reason : `${number(figure * metric.scale)} ${metric.unit}`}${idle ? ` (${idle.caption})` : ''}`);
    const readings = (idle ? `<span class="dash-muted dash-speed-idle">${esc(idle.caption)}</span>` : '') + chart.series.map((id, i) => {
      const d = source.definitions[id], value = stale ? reading : latest.metrics[id];
      return `<span class="dash-live-reading" style="color:${this.color(id, i)}">${esc(d.label)} ${network && value?.value !== null && value?.value < IDLE_MBPS ? 'idle' : observation(value, (v) => number(v * metric.scale))}</span>`;
    }).join('') + (source.linkRate.value === null ? '' : `<span class="dash-muted">${esc(source.label ?? source.source)} · ${source.linkRate.value / 1000} Gb/s link</span>`);
    // The averages sit on their own line; the per-direction readings and the link note below.
    this.detail.innerHTML = `<div class="dash-speed-averages">${averages}</div><div class="dash-speed-readings">${readings}</div>`;
    const plotted = (value: number | null) => network && value !== null && value < IDLE_MBPS ? null : value;
    const values = points.flatMap((p) => chart.series.map((id) => plotted(p.metrics[id].value)));
    this.spark.hidden = !values.some((v) => v !== null);
    if (!this.spark.hidden) this.plot.show((theme) => {
      const range = axisRange(values, axis);
      const [min, max] = range;
      // The renderer drops tick labels sitting exactly on the range bounds, so a link axis is drawn
      // a little above its ceiling tier: that tier's label then lands just inside the chart.
      const top = axis.mode === 'stepped' ? max + (max - min) * STEPPED_HEADROOM : max;
      const tickVals = axisTicks(axis, range[0], range[1]).map((v) => v * metric.scale);
      const muted = theme.colors?.muted ?? '#888', last = points.at(-1)!.utc;
      const time = timeWindow(last, stale ? Date.now() / 1000 : latest?.utc ?? last);
      return {
        data: chart.series.map((id, i) => ({ type: 'scatter', mode: 'lines', name: source.definitions[id].label,
          // Match history by timestamp as the rolling window drops its oldest point;
          // matching array indices makes the whole trace morph between unrelated samples.
          ids: points.map((p) => String(p.utc)),
          // Measure every sample against the window's right edge, so the axis stays put and the
          // lines scroll left under it — a retained transfer ages leftwards instead of dragging
          // the axis rightwards with it.
          x: points.map((p) => p.utc - time.reference), y: points.map((p) => { const value = plotted(p.metrics[id].value); return value === null ? null : value * metric.scale; }),
          connectgaps: false, line: { color: this.color(id, i), width: i ? 1.5 : 2 },
          ...(i === 0 ? { fill: 'tozeroy', fillcolor: alpha(this.color(id, i), 0.2) } : {}),
          hovertemplate: `%{y:.2f} ${esc(metric.unit)}<extra>${esc(source.definitions[id].label)}</extra>` })),
        layout: { showlegend: false,
          ...(idle?.value != null ? { annotations: [{ xref: 'paper', x: 1, y: idle.value * metric.scale, xanchor: 'right', yanchor: 'bottom',
            text: `last transfer avg ${number(idle.value * metric.scale)} ${esc(metric.unit)}`, showarrow: false,
            font: { size: 10, color: muted }, bgcolor: 'rgba(0,0,0,0)' }] } : {}),
          margin: { l: 58, r: 10, t: 12, b: 28 }, paper_bgcolor: 'rgba(0,0,0,0)', plot_bgcolor: 'rgba(0,0,0,0)', hovermode: 'x unified',
          xaxis: { range: time.range, showticklabels: true, tickmode: 'array', tickvals: time.ticks,
            ticktext: time.labels.map((label, i) => i === 0 ? '' : label),
            tickangle: 0, ticklabelposition: 'outside left', ticklabeloverflow: 'allow', tickfont: { size: 10, color: muted },
            ticks: '', showgrid: true, gridcolor: alpha(muted, 0.18), gridwidth: 1, zeroline: false, fixedrange: true },
          yaxis: { range: [min * metric.scale, top * metric.scale], fixedrange: true, ticks: '', tickmode: 'array', showticklabels: true,
            ticklabelposition: 'outside', ticklabeloverflow: 'allow', tickvals: tickVals,
            ticktext: tickVals.map((v, i) => axis.mode === 'stepped' && (i === 0 || i === 2) ? '' : tickLabel(v, metric.unit)),
            tickfont: { size: 10, color: muted }, gridcolor: alpha(muted, 0.22), zeroline: false },
          ...(!this.reduced.matches ? { transition: { duration: 1000, easing: 'linear' } } : {}) },
      };
    }, !this.reduced.matches);
    if (figure === null) { this.shown = null; this.value.textContent = '—'; this.value.title = reading.reason ?? 'not collected'; return; }
    const target = figure * metric.scale, from = this.shown ?? target, start = performance.now();
    this.value.removeAttribute('title');
    const step = (now: number) => {
      if (revision !== this.revision) return;
      const t = this.reduced.matches ? 1 : Math.min(1, (now - start) / 800);
      this.shown = from + (target - from) * (1 - (1 - t) ** 3); this.value.textContent = number(this.shown);
      if (t < 1) requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
  }

  private color(id: string, index: number): string {
    return Object.hasOwn(site.colors.directions, id) ? site.colors.directions[id] : site.colors.palette[index % site.colors.palette.length];
  }
}
