// HoloChart, themed from HoloCSS. One small chart type the dashboard needs: a
// "forest" of ratios to the control, one row per cell and arm, with the 95%
// interval where there is one and a reference line at 1 (no difference).
import { composeTemplates, createChart, holochartTemplate, type Chart, type FigureInput } from '@mk7s/holochart';
import { chartTheme, watchChartTheme, type ChartTheme } from '@mk7s/holocss/holochart';
import { site } from './site';
import { esc } from './format';
import { comparisonColor } from './performance-colors';

export interface ForestRow {
  arm?: string;
  label: string;
  ratio: number;
  lo: number | null;
  hi: number | null;
  status: string; // HoloCSS status: success, danger, info, warning, neutral
  n: number | null;
}

// HoloChart typesets text with its own font, which covers Latin-1 and common punctuation. A
// character outside it (an arrow, a geometric shape) makes the text engine fetch a fallback font
// from a CDN, which the site's Content Security Policy refuses; that chart's labels then never
// finish typesetting and all of them go missing. So every string in a figure is kept to what the
// font has, with plain stand-ins for the symbols the dashboard uses.
const STAND_INS: Record<string, string> = {
  '→': '>', '←': '<', '↔': '<>', '⇄': '<>', '≥': '>=', '≤': '<=', '≈': '~', '●': '•', '○': 'o', '◇': '◊',
  '◆': '◊', '■': '•', '□': 'o', '▲': '^', '▼': 'v', '✓': 'ok', '✗': 'x', '−': '-',
};
const SAFE = /[\u0000-\u00ff\u2013\u2014\u2018\u2019\u201c\u201d\u2022\u2026\u25ca]/u;
export function fontSafe(text: string): string {
  let out = '';
  for (const ch of text) out += SAFE.test(ch) ? ch : STAND_INS[ch] ?? '?';
  return out;
}
function safeFigure<T>(value: T): T {
  if (typeof value === 'string') return fontSafe(value) as T;
  if (Array.isArray(value)) return value.map(safeFigure) as T;
  if (value && typeof value === 'object' && Object.getPrototypeOf(value) === Object.prototype)
    return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, safeFigure(v)])) as T;
  return value;
}

// Every chart shares one WebGL context with the others, and keeps the same config,
// which would otherwise re-create its renderer on each update.
const CONFIG = { responsive: true, displayModeBar: false, sharedRenderer: true, antialias: true, powerPreference: 'default' } as const;

export class ForestChart {
  private chart: Chart | null = null;
  private stop: (() => void) | null = null;
  private rows: ForestRow[] = [];
  private control = 'control';
  private theme: ChartTheme;
  private failed = false;

  constructor(private host: HTMLElement, private performanceColors = false) {
    this.theme = chartTheme(host);
  }

  update(rows: ForestRow[], control?: string | null): void {
    this.rows = rows;
    this.control = control || 'control';
    this.host.style.setProperty('--dash-rows', String(Math.max(3, rows.length)));
    if (this.failed) return;
    const figure = this.figure();
    if (!this.chart) {
      try {
        this.chart = createChart(this.host, safeFigure(figure));
      } catch {
        // No WebGL2: HoloChart leaves its own note in the element; the table beside it still has the numbers.
        this.failed = true;
        return;
      }
      this.stop = watchChartTheme(this.host, (theme) => {
        this.theme = theme;
        void this.chart?.react(safeFigure(this.figure()));
      });
    } else void this.chart.react(safeFigure(figure));
  }

  destroy(): void {
    this.stop?.();
    this.chart?.destroy();
    this.chart = null;
    this.stop = null;
  }

  private figure(): FigureInput {
    const rows = this.rows;
    const muted = this.theme.colors?.muted ?? '#888';
    const colors = rows.map((r) => comparisonColor(r.ratio, 1, false, muted));
    const intervals = rows.some((r) => r.lo != null && r.hi != null);
    const lows = rows.map((r) => r.lo ?? r.ratio), highs = rows.map((r) => r.hi ?? r.ratio);
    const span = Math.max(1.25, ...highs, ...rows.map((r) => 1 / Math.min(r.ratio, r.lo ?? r.ratio)));
    return {
      data: [{
        type: 'scatter', mode: 'markers', name: 'ratio',
        x: rows.map((r) => r.ratio),
        y: rows.map((r) => r.label),
        marker: { color: colors, size: 9 },
        ...(intervals ? { error_x: { type: 'data', symmetric: false, array: rows.map((r, i) => highs[i] - r.ratio),
          arrayminus: rows.map((r, i) => r.ratio - lows[i]), color: muted, thickness: 1.5, width: 4 } } : {}),
        customdata: rows.map((r) => [r.n ?? 'unknown', r.lo ?? '', r.hi ?? '']),
        hovertemplate: intervals ? `%{y}<br>ratio to ${esc(this.control)} %{x:.3f} [%{customdata[1]:.3f}, %{customdata[2]:.3f}]<br>%{customdata[0]} blocks<extra></extra>`
          : `%{y}<br>ratio to ${esc(this.control)} %{x:.3f} over %{customdata[0]} blocks<extra></extra>`,
      }],
      layout: {
        template: composeTemplates(holochartTemplate, this.theme.template),
        // A fifth beyond the outermost ratio on each side, so the extreme points and their
        // intervals sit inside the plot rather than half off its edge.
        xaxis: { type: 'log', range: [Math.log10(1 / (span * 1.2)), Math.log10(span * 1.2)], title: { text: this.performanceColors ? '' : `ratio to ${this.control} (log)` }, zeroline: false },
        yaxis: { autorange: 'reversed', automargin: true },
        shapes: [{ type: 'line', xref: 'x', yref: 'paper', x0: 1, x1: 1, y0: 0, y1: 1, line: { dash: 'dash', width: 1, color: muted } }],
        margin: { l: 16, r: 16, t: 8, b: this.performanceColors ? 28 : 44 },
        showlegend: false,
      },
      config: CONFIG,
    } as unknown as FigureInput;
  }
}

// A CSS colour (#rgb, #rrggbb or rgb()) at the given opacity, as rgba() the renderer reads.
function alpha(color: string, opacity: number): string {
  let rgb: number[] | undefined;
  const hex = color.match(/^#([0-9a-f]{3}|[0-9a-f]{6})$/i);
  if (hex) {
    const h = hex[1].length === 3 ? [...hex[1]].map((c) => c + c).join('') : hex[1];
    rgb = [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16));
  } else {
    const m = color.match(/rgba?\(\s*(\d+)[ ,]+(\d+)[ ,]+(\d+)/);
    if (m) rgb = [m[1], m[2], m[3]].map(Number);
  }
  return rgb ? `rgba(${rgb.join(',')},${opacity})` : color;
}

// The chart beside a runner card's latest-block summary: one row per arm, a stem from 1× (the
// control) out to the arm's speed in that block, and a hollow diamond at its average so far in
// the cell, so one block can be read against the blocks before it. Log axis: 2× and 0.5× sit
// the same distance from the control.
export interface BlockArm { arm: string; control: boolean; valid: boolean; speed: number | null }
export interface BlockSoFar { arm: string; speed: number; blocks: number }

export function blockFigure(host: HTMLElement, arms: BlockArm[], soFar: BlockSoFar[]) {
  return (theme: ChartTheme): FigureInput => {
    const muted = theme.colors?.muted ?? '#888';
    const shown = arms.filter((a) => a.control || (a.valid && a.speed != null));
    const labels = shown.map((a) => a.control ? `${a.arm} (control)` : a.arm);
    const speeds = shown.map((a) => (a.control ? 1 : a.speed!));
    const colors = shown.map((a) => a.control ? site.colors.control || muted
      : comparisonColor(a.speed!, 1, true, muted));
    const before = shown.map((a) => soFar.find((s) => s.arm === a.arm) ?? null);
    const values = [...speeds, ...before.flatMap((s) => (s ? [s.speed] : []))];
    const span = Math.max(1.25, ...values, ...values.map((v) => 1 / v));
    return {
      data: [
        ...shown.map((arm, i) => ({ type: 'scatter', mode: 'markers', name: arm.arm, x: [speeds[i]], y: [labels[i]],
          marker: { color: colors[i], size: 10 },
          // The stem: an error bar running back from the point to 1×.
          error_x: { type: 'data', symmetric: false, array: [Math.max(0, 1 - speeds[i])],
            arrayminus: [Math.max(0, speeds[i] - 1)], color: colors[i], thickness: 3, width: 0 },
          hovertemplate: '%{y}: %{x:.2f}× in this block<extra></extra>' })),
        { type: 'scatter', mode: 'markers', name: 'so far', x: before.map((s) => s?.speed ?? null), y: labels,
          marker: { symbol: 'diamond-open', color: muted, size: 11, line: { width: 1.5, color: muted } },
          customdata: before.map((s) => s?.blocks ?? 0),
          hovertemplate: '%{y}: %{x:.2f}× over %{customdata} blocks<extra></extra>' },
      ],
      layout: {
        template: composeTemplates(holochartTemplate, theme.template),
        paper_bgcolor: 'rgba(0,0,0,0)', plot_bgcolor: 'rgba(0,0,0,0)',
        xaxis: { type: 'log', range: [Math.log10(1 / (span * 1.25)), Math.log10(span * 1.25)], fixedrange: true, zeroline: false,
          title: { text: '' }, tickfont: { size: 9, color: muted } },
        yaxis: { autorange: 'reversed', categoryorder: 'array', categoryarray: labels, automargin: true, fixedrange: true, tickfont: { size: 10 } },
        shapes: [{ type: 'line', xref: 'x', yref: 'paper', x0: 1, x1: 1, y0: 0, y1: 1, line: { dash: 'dash', width: 1, color: muted } }],
        margin: { l: 12, r: 12, t: 6, b: 28 },
        showlegend: false,
      },
    } as unknown as FigureInput;
  };
}

// Any chart drawn from a figure function, re-drawn when the theme changes. `draw` makes the
// figure from the current HoloChart theme; later draws animate when `transition` is set.
export class Plot {
  private chart: Chart | null = null;
  private stop: (() => void) | null = null;
  private theme: ChartTheme;
  private draw: ((theme: ChartTheme) => FigureInput) | null = null;
  private failed = false;

  constructor(private host: HTMLElement) {
    this.theme = chartTheme(host);
  }

  show(draw: (theme: ChartTheme) => FigureInput, transition = true): void {
    this.draw = draw;
    if (this.failed) return;
    const figure = withConfig(draw(this.theme));
    if (!this.chart) {
      try {
        this.chart = createChart(this.host, figure);
      } catch {
        this.failed = true;
        return;
      }
      this.stop = watchChartTheme(this.host, (theme) => {
        this.theme = theme;
        if (this.draw) void this.chart?.react(withConfig(this.draw(theme)));
      });
      return;
    }
    const animate = transition && !matchMedia('(prefers-reduced-motion: reduce)').matches;
    void this.chart.react({ ...figure, layout: { ...figure.layout, transition: animate
      ? { duration: 450, easing: 'cubic-in-out', ...figure.layout?.transition }
      : { duration: 0 } } });
  }

  destroy(): void {
    this.stop?.();
    this.chart?.destroy();
    this.chart = null;
    this.stop = null;
  }
}

function withConfig(figure: FigureInput): FigureInput {
  return { ...safeFigure(figure), config: CONFIG };
}

export { alpha, composeTemplates, holochartTemplate };
export type { ChartTheme };

// The Live comparison chart's dots and stems, applied to window medians.
// Stems measure distance to the control; they are not confidence intervals.
export function measurementFigure(host: HTMLElement, rows: {arm: string; value: number; samples: number; blocks: number}[], unit: string, control?: string, speed = false, higherIsBetter = speed) {
  return (theme: ChartTheme): FigureInput => {
    const muted=theme.colors?.muted ?? '#888';
    const baseline=speed ? 1 : rows.find(r=>r.arm===control)?.value;
    const values=rows.map(r=>r.value);
    const extent=[...values,...(baseline==null?[]:[baseline])];
    const low=Math.min(...extent),high=Math.max(...extent);
    return {
      data:rows.map(r=>({type:'scatter',mode:'markers',name:r.arm,x:[r.value],y:[r.arm===control?`${r.arm} (control)`:r.arm],
        marker:{size:10,color:comparisonColor(r.value,baseline,higherIsBetter,site.colors.control||muted)},
        ...(baseline==null?{}:{error_x:{type:'data',symmetric:false,array:[Math.max(0,baseline-r.value)],arrayminus:[Math.max(0,r.value-baseline)],color:comparisonColor(r.value,baseline,higherIsBetter,muted),thickness:3,width:0}}),
        customdata:[[r.samples,r.blocks]],
        hovertemplate:`%{y}<br>%{x:.3f} ${esc(unit)} (window median)<br>%{customdata[0]} valid samples · %{customdata[1]} blocks<extra></extra>`})),
      layout:{template:composeTemplates(holochartTemplate,theme.template),height:Math.max(250,rows.length*32+90),
        paper_bgcolor:'rgba(0,0,0,0)',plot_bgcolor:'rgba(0,0,0,0)',
        xaxis:{type:'log',range:[Math.log10(low/1.25),Math.log10(high*1.25)],fixedrange:true,zeroline:false,title:{text:`${unit} (log) · dots: window medians`,font:{size:10,color:muted}},tickfont:{size:9,color:muted}},
        yaxis:{autorange:'reversed',automargin:true,fixedrange:true,tickfont:{size:10}},
        ...(baseline==null?{}:{shapes:[{type:'line',xref:'x',yref:'paper',x0:baseline,x1:baseline,y0:0,y1:1,line:{dash:'dash',width:1,color:muted}}]}),
        margin:{l:12,r:12,t:6,b:38},showlegend:false}
    } as unknown as FigureInput;
  };
}
