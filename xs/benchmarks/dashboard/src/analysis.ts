import { researchCharts, type EvidenceRun, type ResearchChart } from './analysis-data';
import { researchFigure } from './analysis-charts';
import { windowDate, windowsForDate, selectedWindow, type AnalysisWindow } from './analysis-windows';
import { Plot, measurementFigure } from './charts';
import { esc } from './format';
interface Insight { title: string; finding: string; evidence: string; caveat: string; runKeys: string[] }
interface AnalysisChart { runKey?: string; factors?: {corpus?: string}; id: string; title: string; unit: string; metric: string; note: string; values: {arm: string; value: number; samples: number; blocks: number}[] }
interface Tuning { experiment: string; recommendation: string; settings: string[]; tradeoffs: string; evidenceStrength: string; nextTest: string; runKeys: string[] }
interface Commentary { headline: string; paragraphs: string[] }
interface DevelopmentChange { date: string; title: string; why: string; evidence: string; status: string; runKeys: string[] }
interface Development { summary: string; changes: DevelopmentChange[] }
interface Report { id: string; start: number; end: number; generatedAt: number; model: string | null; commentary?: Commentary | null; development?: Development | null; overview: string;
  insights: Insight[]; limitations: string[]; nextSteps: string[]; samples: number; invalid: number; runCount: number; charts: AnalysisChart[]; tuningImplications?: Tuning[]; evidenceRuns?: EvidenceRun[] }
interface Analysis { windows?: AnalysisWindow[]; reports: Report[]; error: string | null; generating: boolean; nextAt: number | null }
const when = (utc: number) => new Date(utc * 1000).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });
// claude-fable-5-1 → Claude Fable 5.1; older reports keep the model that wrote them.
const modelName = (id: string) => { const [family = '', ...version] = id.replace(/^claude-/, '').split('-'); return `Claude ${family.charAt(0).toUpperCase()}${family.slice(1)} ${version.join('.')}`.trim(); };
const list = (items: string[]) => `<ul>${items.map(s=>`<li>${esc(s)}</li>`).join('')}</ul>`;
let busy = false;
let stamp = '';
let selectedDate = '';
let selectedId = '';
let manualSelection = false;
let rerender = false;
const plots: Plot[] = [];
// Place each measured chart once, with the most relevant insight from its source run.
function placements(report: Report, charts: AnalysisChart[]): number[] {
  return charts.map(chart => {
    const tokens = new Set(`${chart.title} ${chart.values.map(v=>v.arm).join(' ')}`.toLowerCase().match(/[a-z0-9-]{3,}/g) || []);
    let best = -1, score = -1;
    report.insights.forEach((insight,index) => {
      if (chart.runKey && !insight.runKeys.includes(chart.runKey)) return;
      const text = `${insight.title} ${insight.finding} ${insight.evidence}`.toLowerCase();
      const words = new Set(text.match(/[a-z0-9-]{3,}/g) || []);
      const overlap = [...tokens].filter(t=>words.has(t)).length;
      const corpus = chart.factors?.corpus;
      const title = insight.title.toLowerCase();
      const titleWords = new Set(title.match(/[a-z0-9-]{3,}/g) || []);
      const value = overlap + 3 * [...tokens].filter(t=>titleWords.has(t)).length
        + (corpus && text.includes(corpus.toLowerCase()) ? 10 : 0)
        + (corpus && title.includes(corpus.toLowerCase()) ? 20 : 0);
      if (value > score) { score = value; best = index; }
    });
    return best;
  });
}
const derivedCharts = new WeakMap<Report,ReturnType<typeof researchCharts>>();
function derived(report:Report){let charts=derivedCharts.get(report);if(!charts){charts=researchCharts(report.evidenceRuns??[]);derivedCharts.set(report,charts);}return charts;}
const controlOf=(report:Report,chart:AnalysisChart)=>report.evidenceRuns?.find(run=>run.key===chart.runKey)?.control;
const named=(report:Report,chart:AnalysisChart,text:string)=>{const control=controlOf(report,chart);return control?text.replace(/\bcontrol\b/,control):text;};
const chartPlacements=(report:Report)=>placements(report,report.charts??[]);
function detailPlacements(report:Report){return placements(report,derived(report).details.map(c=>({id:c.id,runKey:c.runKey,title:c.title,factors:{corpus:c.corpus},unit:'',metric:'',note:c.note,values:c.arms.map(arm=>({arm,value:0,samples:0,blocks:0}))})));}
const evidenceId=(report:Report,index:number,key:string)=>`analysis-evidence-${index}-${(report.evidenceRuns??[]).findIndex(run=>run.key===key)}`;
function researchFigures(report:Report,index:number,charts:ResearchChart[]):string {
  return `<div class="dash-analysis-charts">${charts.map(chart=>`<figure class="dash-analysis-research" data-chart-kind="${chart.kind}"><h4>${esc(chart.title)}</h4><p>${esc(chart.takeaway)}</p><p class="dash-muted"><span class="hcss-badge" data-status="${chart.preliminary?'warning':'neutral'}">${chart.preliminary?'Preliminary':'Measured comparison'}</span> · minimum ${chart.minBlocks} ${chart.kind==='heatmap'?'matched ':''}blocks</p><div class="dash-analysis-plot-scroll"><div class="dash-analysis-chart" data-research-chart="${index}-${esc(chart.id)}" role="img" aria-label="${esc(chart.title)}"></div></div><figcaption class="dash-muted">${esc(chart.note)} <a href="#analysis" data-analysis-evidence="${evidenceId(report,index,chart.runKey)}">Source evidence table</a></figcaption></figure>`).join('')}</div>`;
}
function chartFigures(report: Report, reportIndex: number, insightIndex: number): string {
  const placements = chartPlacements(report);
  const details=derived(report).details.filter((c,j)=>detailPlacements(report)[j]===insightIndex);
  return researchFigures(report,reportIndex,details)+`<div class="dash-analysis-charts">${(report.charts || []).map((c,j)=>placements[j] === insightIndex
    ? `<figure class="dash-analysis-research"><h4>${esc(named(report,c,c.title))}</h4><p class="dash-muted">${c.values.some(v=>v.blocks<5)?'<span class="hcss-badge" data-status="warning">Preliminary</span> · ':''}minimum ${Math.min(...c.values.map(v=>v.blocks))} blocks</p><div class="dash-analysis-chart" data-analysis-chart="${reportIndex}-${j}" role="img" aria-label="${esc(named(report,c,c.title))}"></div><figcaption class="dash-muted">${esc(c.note)} <a href="#analysis" data-analysis-evidence="${evidenceId(report,reportIndex,c.runKey??'')}">Source evidence table</a></figcaption></figure>` : '').join('')}</div>`;
}
const measured = (value: number | null | undefined, suffix = '') => value == null ? '—' : `${value.toLocaleString(undefined,{maximumFractionDigits:3})}${suffix}`;
function evidenceTables(report: Report, insight: Insight, reportIndex = 0): string {
  const text = `${insight.title} ${insight.finding} ${insight.evidence}`.toLowerCase();
  return (report.evidenceRuns || []).filter(run=>insight.runKeys.includes(run.key)).map(run=>{
    const named = [...new Set(run.cells.map(c=>c.factors.corpus))].filter(c=>c && text.includes(c.toLowerCase()));
    const rows = run.cells.filter(c=>!named.length || named.includes(c.factors.corpus));
    if (!rows.length) return '';
    return `<div id="${evidenceId(report,reportIndex,run.key)}" class="hcss-table-scroll" role="region" tabindex="0" aria-label="${esc(run.experiment)} evidence"><table class="hcss-table dash-table dash-analysis-evidence">
      <caption>${esc(run.experiment)} · window-only medians · duration metric: ${esc(run.primary)}</caption>
      <thead><tr><th>Corpus</th><th>Direction</th><th>Arm</th><th>Duration (s)</th><th>Gb/s</th><th>Speed vs ${esc(run.control ?? 'control')}</th><th>Client CPU (s)</th><th>Valid samples</th><th>Paired blocks</th></tr></thead>
      <tbody>${rows.map(c=>`<tr><td>${esc(c.factors.corpus)}</td><td>${esc(c.factors.sender)} → ${esc(c.factors.receiver)}</td><td>${esc(c.arm)}</td><td>${measured(c.medianSeconds)}</td><td>${measured(c.medianGbps)}</td><td>${measured(c.medianPairedSpeedVsControl,'×')}</td><td>${measured(c.medianClientCpuSeconds)}</td><td>${c.validSamples}</td><td>${c.pairedBlocks}</td></tr>`).join('')}</tbody></table></div>`;
  }).join('');
}
function reportMarkup(r: Report, i: number, latestId?: string): string {
  const signals = derived(r).overview;
  const jump = (section: string, label: string) => `<a href="#analysis" data-analysis-jump="analysis-${section}-${i}">${label}</a>`;
  const sectionHead = (number: string, title: string, detail = '') => `<header class="dash-analysis-section-head"><div><p class="hcss-eyebrow">${number}</p><h3>${title}</h3></div>${detail}</header>`;
  return `<article class="hcss-card dash-analysis-report hcss-stack">
    <header class="dash-analysis-hero">
      <div><p class="hcss-eyebrow">${r.id === latestId ? 'Latest research brief' : 'From the archive'}</p><h2>${esc(when(r.start))}</h2><p class="dash-analysis-period">Through ${esc(when(r.end))}</p><p class="dash-analysis-byline">${r.model ? esc(modelName(r.model)) : 'No new measurements'} · generated ${esc(when(r.generatedAt))}</p></div>
      <dl class="dash-analysis-metrics">${[['Samples', r.samples], ['Runs', r.runCount], ['Findings', r.insights.length], ['Invalid samples', r.invalid]].map(([label, value]) => `<div><dt>${label}</dt><dd>${Number(value).toLocaleString()}</dd></div>`).join('')}</dl>
    </header>
    ${r.commentary ? `<section class="dash-analysis-commentary" aria-labelledby="analysis-commentary-${i}"><p class="hcss-eyebrow">The day in review</p><h3 id="analysis-commentary-${i}">${esc(r.commentary.headline)}</h3>${r.commentary.paragraphs.map(p => `<p>${esc(p)}</p>`).join('')}</section>` : ''}
    <div class="dash-analysis-lead"><p class="hcss-eyebrow">The readout</p><p class="dash-analysis-overview">${esc(r.overview)}</p></div>
    ${r.development ? `<section id="analysis-development-${i}" class="dash-analysis-development" aria-labelledby="analysis-development-title-${i}"><p class="hcss-eyebrow">From the development log</p><h3 id="analysis-development-title-${i}">What we changed and why</h3><p>${esc(r.development.summary)}</p>${r.development.changes.length ? `<ol class="dash-analysis-changes">${r.development.changes.map(c => `<li><header><span class="dash-analysis-change-date">${esc(c.date)}</span><h4>${esc(c.title)}</h4>${c.status ? `<span class="hcss-badge" data-status="neutral">${esc(c.status)}</span>` : ''}</header>${c.why ? `<p><span>Why</span>${esc(c.why)}</p>` : ''}${c.evidence ? `<p><span>This window</span>${esc(c.evidence)}</p>` : ''}${c.runKeys.length ? `<p class="dash-analysis-sources"><span>Source runs</span> ${c.runKeys.map(k => `<a href="#runs/${k.split('/').map(encodeURIComponent).join('/')}">${esc(k.split('/').slice(1).join(' · '))}</a>`).join(' · ')}</p>` : ''}</li>`).join('')}</ol>` : ''}</section>` : ''}
    <nav class="dash-analysis-toc" aria-label="Report sections">${r.development?.changes.length ? jump('development', 'Development') : ''}${signals.length ? jump('signals', 'Comparisons') : ''}${r.insights.length ? jump('findings', 'Key findings') : ''}${r.evidenceRuns?.length ? jump('evidence', 'Measurements') : ''}${r.nextSteps.length || r.limitations.length ? jump('next', 'Limits & next steps') : ''}</nav>
    ${r.insights.length ? `<ol class="dash-analysis-index" aria-label="Findings in this report">${r.insights.map((v, j) => `<li><span>${String(j + 1).padStart(2, '0')}</span><a href="#analysis" data-analysis-jump="analysis-finding-${i}-${j}">${esc(v.title)}</a></li>`).join('')}</ol>` : ''}
    ${signals.length ? `<section id="analysis-signals-${i}" class="dash-analysis-section dash-analysis-comparisons hcss-stack">${sectionHead('01 / The comparisons', 'Tuning at a glance', `<div class="dash-performance-key"><span data-performance="faster">Faster</span><span data-performance="slower">Slower</span><span>vs ${esc([...new Set(signals.map(chart => chart.control))].join(' / '))}</span></div>`)}<p class="dash-analysis-section-note">Matched comparisons within each workload and direction. * Fewer than five blocks; blank cells have no matched comparison.</p>${researchFigures(r, i, signals)}</section>` : ''}
    ${r.insights.length ? `<section id="analysis-findings-${i}" class="dash-analysis-section hcss-stack">${sectionHead('02 / What we learned', 'Key findings')}${chartFigures(r, i, -1)}
      ${r.insights.map((v, insightIndex) => `<section id="analysis-finding-${i}-${insightIndex}" class="dash-analysis-finding"><div class="dash-analysis-finding-number">${String(insightIndex + 1).padStart(2, '0')}</div><div class="dash-analysis-finding-body hcss-stack"><h4>${esc(v.title)}</h4><p>${esc(v.finding)}</p>${chartFigures(r, i, insightIndex)}${v.caveat ? `<p class="dash-analysis-caveat"><span>Context</span>${esc(v.caveat)}</p>` : ''}<p class="dash-analysis-sources"><span>Source runs</span> ${v.runKeys.map(k => `<a href="#runs/${k.split('/').map(encodeURIComponent).join('/')}">${esc(k.split('/').slice(1).join(' · '))}</a>`).join(' · ')}</p></div></section>`).join('')}</section>` : ''}
    ${r.evidenceRuns?.length ? `<section id="analysis-evidence-${i}" class="dash-analysis-section hcss-stack">${sectionHead('03 / The record', 'Supporting measurements')}<p class="dash-analysis-section-note">Window-only medians and recorded settings, grouped by experiment.</p>${[...new Set(r.evidenceRuns.map(run => run.experiment))].map(experiment => {
      const runs = r.evidenceRuns!.filter(run => run.experiment === experiment);
      const tuning = r.tuningImplications?.find(t => t.experiment === experiment);
      return `<section class="dash-analysis-evidence-group hcss-stack"><header><p class="hcss-eyebrow">${runs.length} ${runs.length === 1 ? 'run' : 'runs'}</p><h4>${esc(experiment)}</h4>${runs[0]?.question ? `<p class="dash-muted">${esc(runs[0].question)}</p>` : ''}</header>${evidenceTables(r, {title:'', finding:'', evidence:'', caveat:'', runKeys:runs.map(run => run.key)}, i)}${tuning ? `<div class="dash-analysis-tuning"><h5>Tuning implications</h5><p>${esc(tuning.recommendation)}</p>${tuning.settings.length ? list(tuning.settings) : ''}<dl>${[['Tradeoffs', tuning.tradeoffs], ['Evidence strength', tuning.evidenceStrength], ['Next validation', tuning.nextTest]].map(([label, text]) => `<div><dt>${label}</dt><dd>${esc(text)}</dd></div>`).join('')}</dl></div>` : ''}</section>`;
    }).join('')}</section>` : ''}
    ${r.limitations.length || r.nextSteps.length ? `<section id="analysis-next-${i}" class="dash-analysis-section dash-analysis-outlook">${r.limitations.length ? `<div>${sectionHead('04 / Perspective', 'Limits of the evidence')}${list(r.limitations)}</div>` : ''}${r.nextSteps.length ? `<div>${sectionHead('05 / Up next', 'What to investigate next')}${list(r.nextSteps)}</div>` : ''}</section>` : ''}
  </article>`;
}
export async function renderAnalysis(host: HTMLElement): Promise<void> {
  if (busy) { rerender = true; return; }
  busy = true;
  if (!host.childElementCount) host.textContent = 'Loading analysis…';
  try {
    const response = await fetch('/api/analysis', { cache: 'no-store' });
    if (!response.ok) throw new Error('Analysis is temporarily unavailable.');
    const value: Analysis = await response.json();
    const windows = windowsForDate(value.windows ?? value.reports, '');
    const available = windowsForDate(windows, selectedDate);
    const chosen = selectedWindow(available, manualSelection ? selectedId : '');
    selectedId = chosen?.id ?? '';
    const latestId = windows[0]?.id;
    if (chosen) {
      let report = value.reports.find(report=>report.id===chosen.id);
      if (!report) {
        const response = await fetch(`/api/analysis?window=${encodeURIComponent(chosen.id)}`, {cache:'no-store'});
        if (!response.ok) throw new Error('This analysis window is not available yet. Please try again shortly.');
        report = await response.json();
      }
      value.reports = report ? [report] : [];
    } else value.reports = [];
    const nextStamp = JSON.stringify([value,windows,selectedDate,selectedId]);
    if (nextStamp === stamp && host.childElementCount) return;
    stamp = nextStamp;
    const status = value.generating ? 'A new report is being generated.' : value.nextAt ? `Next report after ${when(value.nextAt)}.` : 'The first report is being prepared.';
    const dates = windows.map(window=>windowDate(window.start)).sort();
    const controls = `<div class="dash-analysis-picker" role="group" aria-label="Choose an analysis window">
      <label class="dash-control">Window start date<input class="hcss-input" type="date" data-analysis-date value="${esc(selectedDate)}" ${dates.length?`min="${dates[0]}" max="${dates.at(-1)}"`:''} aria-describedby="analysis-timezone"></label>
      <label class="dash-control">Analysis window<select class="hcss-select" data-analysis-window ${available.length?'':'disabled'}>${available.length?available.map(window=>`<option value="${esc(window.id)}" ${window.id===selectedId?'selected':''}>${esc(when(window.start))} – ${esc(when(window.end))}${window.id===latestId?' (latest)':''}</option>`).join(''):'<option>No analysis windows for this date</option>'}</select></label>
      <button class="hcss-button" type="button" data-analysis-latest>Latest</button><button class="hcss-button" type="button" data-analysis-all>All dates</button>
      <p id="analysis-timezone" class="dash-muted">Dates and times use ${esc(Intl.DateTimeFormat().resolvedOptions().timeZone)}. The calendar filters by the window’s start date.</p>
      <p role="alert" data-analysis-error hidden></p>
    </div>`;
    const html = controls + `<p class="dash-analysis-status">${esc(status)}${value.error ? ` ${esc(value.error)}` : ''}</p>` +
      (!value.reports.length ? (selectedDate ? '<p>No analysis was recorded for this date. Choose another date or select All dates.</p>' : '<p>No report yet. This view will update automatically.</p>') : value.reports.map((r,i)=>reportMarkup(r,i,latestId)).join(''));
    for (const plot of plots) plot.destroy();
    plots.length = 0;
    host.innerHTML = html;
    const redraw = () => { stamp = ''; void renderAnalysis(host); };
    host.querySelector<HTMLInputElement>('[data-analysis-date]')!.addEventListener('change', event=>{
      selectedDate=(event.target as HTMLInputElement).value;selectedId='';manualSelection=true;redraw();
    });
    host.querySelector<HTMLSelectElement>('[data-analysis-window]')!.addEventListener('change',event=>{
      selectedId=(event.target as HTMLSelectElement).value;manualSelection=true;redraw();
    });
    host.querySelector('[data-analysis-latest]')!.addEventListener('click',()=>{selectedDate='';selectedId='';manualSelection=false;redraw();});
    host.querySelector('[data-analysis-all]')!.addEventListener('click',()=>{selectedDate='';redraw();});
    host.querySelectorAll<HTMLAnchorElement>('[data-analysis-jump]').forEach(link=>link.addEventListener('click',event=>{event.preventDefault();document.getElementById(link.dataset.analysisJump!)?.scrollIntoView({behavior:matchMedia('(prefers-reduced-motion: reduce)').matches?'instant':'smooth',block:'start'});}));
    host.querySelectorAll<HTMLAnchorElement>('[data-analysis-evidence]').forEach(link=>link.addEventListener('click',event=>{
      event.preventDefault();const target=document.getElementById(link.dataset.analysisEvidence!);target?.scrollIntoView({behavior:matchMedia('(prefers-reduced-motion: reduce)').matches?'instant':'smooth',block:'start'});target?.focus({preventScroll:true});
    }));
    value.reports.forEach((report,i)=>{
      for(const chart of [...derived(report).overview,...derived(report).details]){
        const element=host.querySelector<HTMLElement>(`[data-research-chart="${i}-${chart.id}"]`)!;
        const plot=new Plot(element);plots.push(plot);plot.show(researchFigure(element,chart));
      }
      for (const [j,c] of (report.charts || []).entries()) {
        const element = host.querySelector<HTMLElement>(`[data-analysis-chart="${i}-${j}"]`)!;
        const plot = new Plot(element); plots.push(plot);
        const control=controlOf(report,c);
        plot.show(measurementFigure(element,c.values,named(report,c,c.unit),control,c.metric==='medianPairedSpeedVsControl', /speed|gbps|throughput/i.test(c.metric)));

      }
    });
  } catch(error) {
    const alert = host.querySelector<HTMLElement>('[data-analysis-error]');
    if (alert) { alert.hidden=false;alert.textContent=(error as Error).message; }
    else if (!host.querySelector('article')) host.textContent=(error as Error).message;
  }
  finally { busy = false; if (rerender) { rerender = false; void renderAnalysis(host); } }
}
