import { renderAnalysis } from './analysis';
import './style.css';
import './research.css';
import './text';
import { LiveMetricPanel } from './telemetry';
import { createTheme } from '@mk7s/holocss/theme';
import { createToastQueue } from '@mk7s/holocss/components/controllers';
import { enter } from '@mk7s/holocss/runtime';
import { Live } from './live';
import { excludedNodes } from './constellation-data';
import { validateExperiment, validateRun } from '../schema/validate.mjs';
import { bindCounts, count } from './count';
import { ago, cellLabel, clock, duration, esc, gib, observation, rate, runName, seconds, VERDICT_STATUS } from './format';
import { ForestChart, type ForestRow } from './charts';
import { BlockSection } from './block';
import { experimentContext } from './experiment-context';
import { startInk } from './ink';
import { configureRuns, renderRunList, runsUpdated, setupRuns, showRuns } from './runs';
import { renderTenGig, resetTenGig } from './tengig';
import notesContent from '../content/tonight.html?raw';
import methodologyContent from '../content/methodology.html?raw';
import methodologyLoop from '../content/methodology-loop.mmd?raw';
import { renderMermaid } from './mermaid-diagram';
import { renderResolved } from './resolved-page';
import { resolvedCount } from './resolved';
import { renderTrees } from './tree';
import { renderExperiment as renderExperimentBriefPage } from './experiment-page';
import { hostName, linkName, metricConfig, reportContent, runnerOrder, setSite, site, viewMetric, } from './site';
import type { DashEvent, Comparison, ExperimentDetail, ExperimentIndex, Host, Runner, RunDetail, SiteConfig, State } from '../schema/model';

const live = new Live();
const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
let lab: import('./threejs-page').ThreeJsPage | null = null;
let labLoading: Promise<void> | null = null;
function showLab(visible: boolean): void {
  if (lab) { lab.connection(live.status === 'live'); lab.update(live.state); lab.show(visible); return; }
  if (!visible || labLoading) return;
  $('threejs-content').textContent = 'Loading the living lab…';
  labLoading = import('./threejs-page').then(({ ThreeJsPage }) => {
    lab = new ThreeJsPage($('threejs-content'));
    lab.connection(live.status === 'live'); lab.update(live.state); lab.show(!$('view-threejs').hidden);
  }).catch((error) => {
    $('threejs-content').textContent = 'The living lab could not load. Reopen this view to retry.';
    console.error('Living lab:', error);
  }).finally(() => { labLoading = null; });
}

// --- theme, toasts, views -------------------------------------------------------
const theme = createTheme(document.documentElement);
const themeSelect = $<HTMLSelectElement>('theme');
theme.subscribe(({ theme: value }: { theme: string }) => (themeSelect.value = value));
themeSelect.addEventListener('change', () => theme.set(themeSelect.value as never));
let inkEnabled = localStorage.getItem('xsdash-ink-enabled') !== 'false';
const inkToggle = $('ink-toggle');
inkToggle.setAttribute('aria-pressed', String(inkEnabled));
inkToggle.addEventListener('click', () => {
  inkEnabled = !inkEnabled;
  inkToggle.setAttribute('aria-pressed', String(inkEnabled));
  localStorage.setItem('xsdash-ink-enabled', String(inkEnabled));
  document.dispatchEvent(new Event('dash-site-change'));
});
const toasts = createToastQueue($('toast'), { maxPending: 5, duration: 8000 });

const views = ['live', 'analysis', 'resolved', 'results', 'runs', 'tree', 'tengig', 'methodology', 'threejs', 'events'];
const pageCopy: Record<string, [string, string, string]> = {
  live: ['Live experiments.', 'Transfers, paired comparisons, and the machines behind them.', 'Live observations'],
  analysis: ['Experiment analysis.', 'Findings, uncertainty, and the next questions worth asking.', 'The evidence'],
  resolved: ['Resolved questions.', 'What finished experiments found, and what should change because of it.', 'Answers in hand'],
  results: ['Recorded results.', 'Comparisons against the control, with confidence intervals intact.', 'The archive'],
  runs: ['Transfer runs.', 'Explore every sample, setting, and direction in the record.', 'Sample by sample'],
  tree: ['Decision trees.', 'Follow the questions, the evidence, and the paths still ahead.', 'Research in progress'],
  tengig: ['The 10 GbE report.', 'What the direct links reveal about transfer performance.', 'Research notes'],
  threejs: ['The living laboratory.', 'Explore the network and the experiments in three dimensions.', 'Spatial observations'],
  events: ['Activity log.', 'A chronological record of starts, stops, and decisions.', 'The laboratory log'],
  experiment: ['Experiment design.', 'The recorded question, settings, and measurements for this test.', 'Research protocol'],
  methodology: ['Methodology.', 'How the lab plans, runs, checks and publishes its experiments by itself.', 'How it works'],
  notes: ['Tonight, Tonight.', 'The experiments queued for the night on neo and on the Mac and mars, and why.', 'Research notes'],
};
function updatePageIntro(view?: string): void {
  const key = view ?? (location.hash.slice(1).split('/')[0] || site.views[0]?.id || 'live');
  const [title, description, section] = pageCopy[key] ?? pageCopy.live;
  $('page-title').textContent = title;
  $('page-description').textContent = description;
  $('page-section').textContent = section;
  const runners = Object.values(live.state.runners);
  const active = runners.filter((r) => r.current && !['paused', 'stopped', 'unreachable'].includes(r.state)).length;
  $('page-summary').textContent = key === 'tree' ? `${(live.state.trees ?? []).filter((t) => t.active).length} active campaigns`
    : key === 'resolved' ? `${resolvedCount(live.state).toLocaleString()} resolved questions`
    : key === 'runs' ? `${live.state.runs.length.toLocaleString()} recorded runs`
    : key === 'results' ? `${live.state.results.length.toLocaleString()} analysed experiments`
    : `${active} active ${active === 1 ? 'runner' : 'runners'} · ${runners.length} in the laboratory`;
}
function showView(): void {
  // #runs/<group>/<experiment>/<run> opens one run; #experiment/<name> opens one experiment's plan.
  const [name, ...rest] = location.hash.slice(1).split('/');
  const enabled = site.views.map((v) => v.id);
  const experiment = name === 'experiment';
  // #notes: the research notes behind the Scheduled panel, reached from its "More info" link, not the nav.
  const notes = name === 'notes';
  const view = experiment || notes ? '' : enabled.includes(name) ? name : enabled[0];
  updatePageIntro(experiment ? 'experiment' : notes ? 'notes' : view);
  for (const name of views) {
    $(`view-${name}`).hidden = name !== view;
    const link = document.querySelector(`[data-view="${name}"]`);
    if (link) { link.toggleAttribute('aria-current', name === view); if (name === view) link.setAttribute('aria-current', 'page'); }
  }
  $('view-experiment').hidden = !experiment;
  $('view-notes').hidden = !notes;
  if (notes && !$('view-notes').childElementCount) $('view-notes').replaceChildren(reportContent(notesContent));
  if (view === 'analysis') void renderAnalysis($('analysis-content'));
  if (view === 'resolved') renderResolvedPage();
  if (view === 'results') renderResults();
  if (view === 'runs') showRuns(live.state.runs, name === 'runs' ? rest.join('/') : '');
  if (view === 'tengig') void renderTenGig(live.state.runs);
  if (view === 'tree') renderTrees($('trees'), live.state);
  if (view === 'methodology' && !$('view-methodology').childElementCount) {
    $('view-methodology').replaceChildren(reportContent(methodologyContent));
    const diagram = $('view-methodology').querySelector<HTMLElement>('.dash-mermaid');
    if (diagram) void renderMermaid(diagram, methodologyLoop);
  }
  if (experiment) renderExperimentPage(decodeURIComponent(rest.join('/')));
  showLab(view === 'threejs');
  document.dispatchEvent(new Event('dash-view-change'));
}
setInterval(() => { if (!$('view-analysis').hidden) void renderAnalysis($('analysis-content')); }, 60000);
setupRuns(() => live.state.runs);
addEventListener('hashchange', showView);

let siteStamp = '';
function configureSite(value: SiteConfig): void {
  const stamp = JSON.stringify(value);
  if (stamp === siteStamp) return;
  siteStamp = stamp;
  // Presentation stays in the client: local design work never changes the shared feed.
  setSite({ ...value, colors: { ...value.colors, accent: '#51bd60', accentDark: '#51bd60', secondary: '#8da88a',
    control: '#91988d', palette: ['#51bd60', '#80a3bc', '#c3ac73', '#ad8b9d', '#859b76'],
    arms: Object.fromEntries(Object.keys(value.colors.arms).map((key, i) => [key, ['#51bd60', '#80a3bc', '#c3ac73', '#ad8b9d'][i % 4]])) } });
  document.title = site.title;
  const brand = document.querySelector<HTMLAnchorElement>('.hcss-brand')!;
  brand.textContent = site.brand.text;
  brand.href = `#${site.views[0].id}`;
  const colors = site.colors, style = document.documentElement.style;
  style.setProperty('--dash-accent', colors.accent);
  style.setProperty('--dash-accent-dark', colors.accentDark);
  style.setProperty('--dash-cyan', colors.secondary);
  for (const name of views) document.querySelector<HTMLElement>(`[data-view="${name}"]`)!.hidden = name === 'threejs' || !site.views.some((v) => v.id === name);
  const nav = document.querySelector('nav[aria-label="Views"]')!;
  for (const view of site.views) {
    const link = nav.querySelector<HTMLElement>(`[data-view="${view.id}"]`)!;
    link.textContent = view.label;
    nav.append(link);
  }
  resetTenGig();
  $('view-tengig').replaceChildren(...(site.report ? [reportContent(site.report.content)] : []));
  configureRuns();
  document.dispatchEvent(new Event('dash-site-change'));
}

// --- connection status ------------------------------------------------------------
live.onStatus((status) => {
  lab?.connection(status === 'live');
  const badge = $('connection');
  badge.textContent = status === 'live' ? 'live' : status;
  badge.dataset.status = status === 'live' ? 'success' : status === 'reconnecting' ? 'warning' : status === 'invalid data' ? 'danger' : 'neutral';
});
setInterval(() => {
  const updated = $('updated');
  const text = live.lastMessage ? `updated ${ago(live.lastMessage / 1000)}` : '';
  if (updated.textContent !== text) updated.textContent = text;
  tickClocks(document);
  for (const card of cards.values()) { card.metric.refresh(); card.cpu.refresh(); }
}, 1000);

// Run clocks count locally between feed updates. They are times, not counts, so they show plain
// text in tabular figures rather than a counter.
const stopwatch = (total: number) => {
  const t = Math.max(0, Math.floor(total)), h = Math.floor(t / 3600), m = Math.floor((t % 3600) / 60), s = t % 60;
  return `${h ? `${h}:${String(m).padStart(2, '0')}` : m}:${String(s).padStart(2, '0')}`;
};
function tickClocks(root: ParentNode): void {
  const now = Date.now() / 1000;
  for (const el of root.querySelectorAll<HTMLElement>('[data-since], [data-until], [data-ago]')) {
    const text = el.dataset.since !== undefined ? stopwatch(now - Number(el.dataset.since))
      : el.dataset.ago !== undefined ? ago(Number(el.dataset.ago))
      : el.dataset.until ? duration(Math.max(0, Number(el.dataset.until) - now)) : '—';
    if (el.textContent !== text) {
      el.textContent = text;
      el.setAttribute('aria-label', text);
    }
  }
}

// --- runner cards -----------------------------------------------------------------
interface Card { root: HTMLElement; body: HTMLElement; metric: LiveMetricPanel; cpu: LiveMetricPanel; chart: ForestChart | null; chartHost: HTMLElement; chartKey: string;
  // Keep live plots and the animated block section mounted while the text and sample rows update.
  activity: HTMLElement; top: HTMLElement; block: BlockSection; rest: HTMLElement;
  // The sample rows the last render showed, and whether that window has been primed: a sample new
  // to the window enters with HoloCSS's fade-and-slide, while the first render does not animate.
  samples: Set<string>; samplesPrimed: boolean }
const cards = new Map<string, Card>();
const currentRunDetails = new Map<string, RunDetail | null>();
const loadingRunDetails = new Set<string>();
const runDetailsRetryAt = new Map<string, number>();

function runSettings(runner: Runner): RunDetail | null {
  const current = runner.current;
  const index = current && live.state.runs.find(run => run.run === current.id && run.driver === runner.id);
  if (!index) return null;
  const retry = currentRunDetails.get(index.key) === null && Date.now() >= (runDetailsRetryAt.get(index.key) ?? 0);
  if ((!currentRunDetails.has(index.key) || retry) && !loadingRunDetails.has(index.key)) {
    loadingRunDetails.add(index.key);
    void fetch(`/api/v1/run?key=${encodeURIComponent(index.key)}`).then(async response => {
      if (!response.ok) throw new Error('Run settings are unavailable');
      const run = validateRun(await response.json()) as RunDetail;
      if (run.run !== current!.id) throw new Error('Run settings do not match the active run');
      currentRunDetails.set(index.key, run);
      runDetailsRetryAt.delete(index.key);
    }).catch(() => {
      currentRunDetails.set(index.key, null);
      runDetailsRetryAt.set(index.key, Date.now() + 30_000);
    }).finally(() => {
      loadingRunDetails.delete(index.key);
      const latest = live.state.runners[runner.id];
      if (latest?.current?.id === current!.id) renderRunner(latest);
    });
  }
  return currentRunDetails.get(index.key) ?? null;
}

function stateBadge(runner: Runner): [string, string] {
  if (!runner.reachable) return ['unreachable', 'danger'];
  const status: Record<string, [string, string]> = { uninitialized: ['no runner', 'neutral'], stopped: ['not running', 'danger'], paused: ['paused', 'warning'], halted: ['halted', 'danger'], running: ['running', 'success'] };
  return status[runner.state] || [runner.state, 'info'];
}

function ensureCard(driver: string): Card {
  let card = cards.get(driver);
  if (card) return card;
  const root = document.createElement('article');
  root.className = 'hcss-card hcss-stack dash-runner';
  root.innerHTML = `<header class="hcss-cluster dash-runner-head"></header>
    <div class="dash-runner-body hcss-stack"><div class="dash-speed"></div><div class="dash-speed dash-speed-cpu" hidden></div>
    <figure class="dash-chart-figure dash-run-trend"><figcaption><h3>Across completed blocks</h3><p class="dash-muted">Time relative to <span data-control-name>the control</span>, by cell. Below 1× is faster.</p></figcaption><div class="dash-chart-frame"><div class="dash-chart"></div><div class="dash-chart-caption"><span>ratio to <span data-control-name>control</span> (log)</span><span class="dash-chart-direction">lower is better</span></div></div></figure></div>`;
  root.dataset.driver = driver;
  // Solid to the ink orbit behind the page; neighbouring cards turn it opposite ways.
  root.setAttribute('data-wt-obstacle', '');
  root.dataset.wtOrbit = cards.size % 2 ? 'ccw' : 'cw';
  root.style.order = String(runnerOrder(driver));
  $('runners').append(root);
  card = { root, body: root.querySelector('.dash-runner-body')!, metric: new LiveMetricPanel(root.querySelector('.dash-speed')!, driver, ['diskRate']),
    cpu: new LiveMetricPanel(root.querySelector('.dash-speed-cpu')!, driver, ['cpuBusy']), chart: null, chartHost: root.querySelector('.dash-chart')!, chartKey: '',
    activity: document.createElement('div'), top: document.createElement('div'), block: new BlockSection(), rest: document.createElement('div'), samples: new Set(), samplesPrimed: false };
  card.activity.className = 'dash-run-activity';
  card.activity.hidden = true;
  card.top.className = 'hcss-stack dash-run-overview';
  card.rest.className = 'hcss-stack dash-run-details';
  card.body.replaceChildren(card.activity, root.querySelector('.dash-speed')!, root.querySelector('.dash-speed-cpu')!, card.top, card.block.root, card.chartHost.closest('figure')!, card.rest);
  cards.set(driver, card);
  return card;
}

function renderRunner(runner: Runner): void {
  const card = ensureCard(runner.id), current = runner.current;
  const [label, status] = stateBadge(runner);
  const settings = site.runners.find((r) => r.id === runner.id);
  const description = settings?.description || runner.description;
  const title = settings?.title || runner.links.map(linkName).join(', ') || hostName(runner.id);
  card.activity.hidden = !current || !runner.reachable || runner.state === 'uninitialized';
  card.activity.innerHTML = current ? `<span>Current activity</span><p>${esc(current.detail || current.state)}</p>` : '';
  card.root.style.order = String(runnerOrder(runner.id));
  card.root.querySelector('header')!.innerHTML = `<div class="hcss-stack dash-tight"><p class="hcss-eyebrow">runner on ${esc(hostName(runner.id))}</p>
    <h2>${esc(title)}</h2>${current?.link ? `<p class="dash-muted dash-run-link">${esc(linkName(current.link))}</p>` : ''}</div>
    <span class="hcss-badge dash-push" data-status="${status}">${esc(label)}</span>`;
  if (!runner.reachable || runner.state === 'uninitialized') {
    card.block.update(null); card.rest.innerHTML = '';
    card.top.innerHTML = `<div class="hcss-inline-alert" data-status="${runner.reachable ? 'warning' : 'danger'}"><p>${esc(runner.detail || (runner.reachable ? 'No runner has run on this host.' : `Cannot reach ${hostName(runner.id)}.`))}</p></div>`;
    card.chartHost.closest<HTMLElement>('figure')!.hidden = true;
    return;
  }
  const parts: string[] = [];
  let above = 0; // parts[0..above) go above the latest block, the rest below it
  if (current) {
    const setup = experimentContext(current, runSettings(runner));
    const setupHtml = `<div class="dash-test-setup"><p class="dash-setup-description">${esc(setup.description)}</p><dl>
      <div><dt>Transfer flags</dt><dd>${setup.arms.length ? `<ul class="dash-flag-list">${setup.arms.map(arm => `<li><div><code>${esc(arm.tool)} ${esc(arm.flags.join(' ') || '(no flags)')}</code><span class="dash-muted">${esc(arm.name)}</span></div><p>${esc(arm.description)}</p></li>`).join('')}</ul>` : '<span class="dash-muted">Recorded settings are loading or unavailable.</span>'}</dd></div>
      <div><dt>Corpus</dt><dd>${setup.corpora.length ? setup.corpora.map(corpus => `<p><strong>${esc(corpus.name)}</strong>${corpus.bytes === null ? '' : ` · ${esc(gib(corpus.bytes))}`}${corpus.files === null ? '' : ` · ${corpus.files.toLocaleString()} files`}${corpus.description ? `<span class="dash-corpus-note">${esc(corpus.description)}</span>` : ''}</p>`).join('') : '<span class="dash-muted">No corpus metadata recorded yet.</span>'}</dd></div>
    </dl><p class="dash-test-importance"><strong>Why it matters</strong> ${esc(setup.importance)}</p></div>`;
    const done = current.progress.done.value, planned = current.progress.planned.value, started = current.started;
    const last = current.samples[current.samples.length - 1];
    const lastUtc = last?.utc ?? Date.now() / 1000;
    const finish = done !== null && planned !== null && started !== null && done > 3 && planned > done
      ? lastUtc + ((lastUtc - started) / done) * (planned - done) : NaN;
    const counter = (kind: 'done' | 'voided') => current.progress[kind].value !== null
      ? count(`${kind}:${runner.id}:${current.id}`, current.progress[kind].value!) : observation(current.progress[kind]);
    parts.push(`<div class="hcss-stack dash-tight"><p class="hcss-eyebrow">Current experiment</p><p class="dash-current dash-experiment-line"><strong><a class="hcss-link" href="#experiment/${encodeURIComponent(current.experiment)}">${esc(current.experiment)}</a></strong>
      <span class="hcss-badge" data-status="neutral">${esc(current.kind)}</span>${current.lane === 'standing' ? '<span class="hcss-badge" data-status="info">sentinel</span>' : ''}</p>
      ${current.question ? `<h3 class="dash-run-question">${esc(current.question)}</h3>` : ''}</div>${setupHtml}
      <div class="dash-stats">
        <dl class="hcss-stat"><dt>Samples</dt><dd aria-label="${done ?? 'unknown'} of ${planned ?? 'unknown'} samples">${counter('done')} / ${observation(current.progress.planned)}</dd></dl>
        <dl class="hcss-stat"><dt>Voided</dt><dd aria-label="${current.progress.voided.value ?? 'unknown'} voided samples">${counter('voided')}</dd></dl>
        <dl class="hcss-stat"><dt>Elapsed</dt><dd class="dash-clock" ${started !== null ? `data-since="${started}"` : 'title="start time was not recorded"'}>${started === null ? '—' : ''}</dd></dl>
        <dl class="hcss-stat"><dt>Est. remaining</dt><dd class="dash-clock" data-until="${Number.isNaN(finish) ? '' : finish}"></dd></dl>
      </div>
      ${done !== null && planned !== null ? `<progress class="hcss-progress" max="${planned || 1}" value="${done}" aria-label="Samples done">${done} of ${planned}</progress>` : '<p class="dash-muted">Sample progress is unavailable.</p>'}`);
    above = parts.length;
    if (current.samples.length) {
      const visible = current.samples.slice(-10).reverse();
      const keyOf = (sample: (typeof visible)[number]) => `${current.id}:${sample.id}`;
      const rows = visible.map((sample) => {
        // A sample the last render did not show enters with HoloCSS's fade-and-slide; the rest are
        // already in place, so only the new row moves.
        const fresh = card.samplesPrimed && !card.samples.has(keyOf(sample)) && !$('view-live').hidden && !document.hidden;
        return `<tr class="dash-sample${fresh ? ' hcss-transition hcss-fade hcss-slide-up' : ''}"${fresh ? ' data-hcss-state="closed"' : ''}>
        <td>${esc(clock(sample.utc))}</td><td class="dash-sample-cell">${esc(cellLabel(current.cells.find((c) => c.id === sample.cell), sample.cell))}</td><td>${esc(sample.arm)}${sample.control ? ' <span class="dash-muted">(control)</span>' : ''}</td>
        <td data-numeric>${observation(sample.metrics[current.design.primaryMetric], seconds)}</td><td data-numeric>${observation(sample.metrics.throughput, rate)}</td>
        <td>${sample.valid ? '<span class="hcss-badge" data-status="success">valid</span>' : `<span class="hcss-badge" data-status="danger" title="${esc(sample.voidReason)}">void</span>`}</td></tr>`;
      }).join('');
      card.samples = new Set(visible.map(keyOf));
      parts.push(`<section class="hcss-stack dash-tight dash-samples"><div class="dash-section-head"><h3>Latest samples</h3>${last?.utc !== null && last?.utc !== undefined ? `<span class="dash-muted">Last <span data-ago="${last.utc}"></span></span>` : ''}</div>
        <div class="hcss-table-scroll" role="region" tabindex="0" aria-label="Latest samples"><table class="hcss-table dash-table"><thead><tr><th>Recorded</th><th>Cell</th><th>Arm</th><th data-numeric>Duration</th><th data-numeric>Rate</th><th>Status</th></tr></thead><tbody>${rows}</tbody></table></div></section>`);
    }
    card.samplesPrimed = true;
  } else parts.push(`<p class="dash-muted">${esc(runner.detail || runner.state)}</p>`);
  if (current?.hypothesis || description) parts.push(`<section class="dash-run-context"><h3>Experiment context</h3><dl>
    ${current?.hypothesis ? `<div><dt>Hypothesis</dt><dd>${esc(current.hypothesis)}</dd></div>` : ''}
    ${description ? `<div><dt>Connection</dt><dd>${esc(description)}</dd></div>` : ''}</dl></section>`);
  const next = runner.queue.slice(0, 6).map((q) => `<li><span><a class="hcss-link" href="#experiment/${encodeURIComponent(q.experiment)}">${esc(q.experiment)}</a></span><span class="dash-muted">${q.kind === 'job' ? 'maintenance' : `${observation(q.samples)} samples`}${q.hours ? ` · ${q.hours[0]}:00–${q.hours[1]}:00` : ''}</span></li>`).join('');
  const budgets = runner.budgets.map((b) => `<li><span>${esc(hostName(b.host))}</span><span class="dash-muted">${observation(b.used, gib)} written in 24 h${b.allowance.value !== null ? ` of ${observation(b.allowance, gib)}` : ''}</span></li>`).join('');
  // The runner lists a run once per attempt, and tries a run again when it failed before its
  // first sample. Show each run once: still "retrying" while it runs again, else its last state,
  // with the failed attempts before it counted.
  const failures = new Map<string, number>(), last = new Map<string, Runner['recent'][number]>();
  for (const r of runner.recent) {
    if (r.state === 'failed') failures.set(r.id, (failures.get(r.id) ?? 0) + 1);
    last.delete(r.id); last.set(r.id, r);
  }
  const recent = [...last.values()].slice(-5).reverse().map((r) => {
    const retrying = current?.id === r.id;
    const failed = (failures.get(r.id) ?? 0) - (!retrying && r.state === 'failed' ? 1 : 0);
    const state = retrying ? 'retrying' : r.state;
    const note = failed ? `after ${failed} failed attempt${failed === 1 ? '' : 's'}` : '';
    // While it runs again, the last attempt's error is kept on hover rather than shown.
    const detail = retrying ? note : [note, r.detail].filter(Boolean).join(' · ');
    const title = retrying && r.detail ? ` title="${esc('Last attempt: ' + r.detail)}"` : '';
    return `<li><span>${esc(runName(r.id))}</span><span class="hcss-badge" data-status="${state === 'complete' ? 'success' : state === 'failed' ? 'danger' : 'warning'}">${esc(state)}</span><span class="dash-muted"${title}>${esc(detail)}</span></li>`;
  }).join('');
  const latest = runner.recent.slice().reverse().map((recent) => live.state.runs.find((run) => run.driver === runner.id && run.run === recent.id)).find((run) => run?.answer);
  // Laid out like the current experiment above it: a bold line, then muted text.
  if (latest) parts.push(`<section class="hcss-stack dash-tight dash-last"><h3>Last experiment</h3>
    <p class="dash-current"><strong><a class="hcss-link" href="#experiment/${encodeURIComponent(latest.experiment)}">${esc(latest.experiment)}</a></strong></p>
    <p class="dash-muted dash-hypothesis">${esc(latest.question || latest.hypothesis || '—')}</p>
    <p class="dash-hypothesis">${esc(latest.answer)} <a class="hcss-link" href="#runs/${esc(latest.key)}">Explore the run</a></p></section>`);
  parts.push(`<div class="dash-lists"><section><h3>Up next</h3><p class="dash-muted dash-queue-count">${observation(runner.queueCount)} waiting${runner.standingCount.value ? ` · ${observation(runner.standingCount)} sentinels` : ''}</p><ol class="dash-list">${next || `<li class="dash-muted">${runner.queueCount.value === null ? 'queue is unavailable' : 'nothing queued'}</li>`}</ol></section>
    <section><h3>Finished</h3><ul class="dash-list">${recent || '<li class="dash-muted">none since the runner started</li>'}</ul></section>${budgets ? `<section><h3>Drive writes</h3><ul class="dash-list">${budgets}</ul></section>` : ''}</div>`);
  if (!current) above = 1;
  card.top.innerHTML = parts.slice(0, above).join(''); card.rest.innerHTML = parts.slice(above).join(''); tickClocks(card.body); bindCounts(card.body);
  // New sample rows were inserted closed so they can enter; open them now (no-op under reduced motion).
  for (const row of card.body.querySelectorAll<HTMLElement>('.dash-sample[data-hcss-state="closed"]')) void enter(row);
  card.block.update(current?.latestBlock ?? null);
  const rows: ForestRow[] = (current?.comparisons || []).flatMap((c) => c.ratio.value === null ? [] : [{ arm: c.arm,
    label: `${cellLabel(current!.cells.find((cell) => cell.id === c.cell), c.cell)} · ${c.arm}`, ratio: c.ratio.value,
    lo: c.interval.low.value, hi: c.interval.high.value, status: 'neutral', n: c.blocks }]);
  const figure = card.chartHost.closest<HTMLElement>('figure')!, control = current?.comparisons?.[0]?.control;
  figure.hidden = rows.length === 0;
  if (control) for (const name of figure.querySelectorAll('[data-control-name]')) name.textContent = control;
  if (rows.length) { card.chart ??= new ForestChart(card.chartHost, true); card.chart.update(rows, control); }
}

// --- adapter-declared live measurements -------------------------------------------
function renderTelemetry(driver: string): void {
  const card = cards.get(driver), sources = Object.values(live.state.telemetry[driver] || {});
  const run = live.state.runners[driver]?.current?.id ?? '';
  card?.metric.update(sources, run);
  // A local link's card charts its drives first; CPU busy, the fallback elsewhere, gets its own panel beside it.
  const disk = sources.some((source) => source.definitions.diskRate);
  const panel = card?.root.querySelector<HTMLElement>('.dash-speed-cpu');
  if (card && panel) {
    panel.hidden = !disk;
    if (disk) card.cpu.update(sources.filter((source) => source.definitions.cpuBusy), run);
  }
}
// The queue: every experiment a runner still has to run, in the order it will take them, each a
// link to that experiment's own page. It replaces the old host/load scoreboard.
function renderQueue(state: State): void {
  const runners = Object.values(state.runners).sort((a, b) => runnerOrder(a.id) - runnerOrder(b.id) || a.id.localeCompare(b.id));
  const total = runners.reduce((n, r) => n + (r.queueCount.value ?? r.queue.length), 0);
  const item = (name: string, where: string, note: string, current = false) =>
    `<li class="dash-queue-item"${current ? ' data-current="true"' : ''}><a class="hcss-link dash-queue-name" href="#experiment/${encodeURIComponent(name)}">${esc(name)}</a>
      <span class="dash-muted dash-queue-note">${esc(where)} · ${esc(note)}</span></li>`;
  const items: string[] = [];
  const seen = new Set<string>();
  for (const r of runners) {
    if (r.current?.experiment) { items.push(item(r.current.experiment, hostName(r.id), 'running now', true)); seen.add(r.current.experiment); }
    for (const q of r.queue) {
      items.push(item(q.experiment, hostName(r.id), q.kind === 'job' ? 'maintenance'
        : `${observation(q.samples)} samples${q.hours ? ` · ${q.hours[0]}:00–${q.hours[1]}:00` : ''}`));
      seen.add(q.experiment);
    }
  }
  // The decision trees' upcoming experiments, so the whole pipeline is visible, not only the
  // runner's immediate backlog. A node that has not been reached yet shows as "planned";
  // one on a branch that was not taken is left out.
  const upcoming = ['queued', 'waiting', 'running', 'held'];
  for (const tree of [...(state.trees || [])].filter((t) => t.active).sort((a, b) => a.id.localeCompare(b.id))) {
    const excluded = excludedNodes(tree);
    for (const node of tree.nodes) {
      if (!node.experiment || seen.has(node.experiment) || !upcoming.includes(node.state) || excluded.has(node.id)) continue;
      items.push(item(node.experiment, tree.id, node.state === 'queued' ? 'queued' : 'planned'));
      seen.add(node.experiment);
    }
  }
  // Update in place, so a horizontal scroll through the columns survives the feed's ticks.
  const host = $('queue');
  let list = host.querySelector<HTMLElement>('.dash-queue-list');
  if (!list) {
    host.innerHTML = '<div class="dash-section-head"><h2>Scheduled</h2><span class="dash-muted"></span></div><ol class="dash-list dash-queue-list"></ol>'
      + '<p class="dash-queue-more"><a class="hcss-link" href="#notes">more info</a></p>';
    list = host.querySelector<HTMLElement>('.dash-queue-list');
  }
  host.querySelector('.dash-section-head .dash-muted')!.textContent = `${total} waiting`;
  const left = list!.scrollLeft;
  list!.innerHTML = items.join('') || '<li class="dash-muted">nothing scheduled</li>';
  list!.scrollLeft = left;
}

function renderExperimentPage(name: string): void {
  renderExperimentBriefPage($('experiment-content'), live.state, name);
}

// The Resolved Questions view is built from the runs, verdicts and trees the feed already carries.
function renderResolvedPage(): void {
  renderResolved($('resolved'), live.state);
}

// --- events -----------------------------------------------------------------------
const EVENT_STATUS: Record<string, string> = { decision: 'info', finished: 'success', started: 'info', warning: 'warning', danger: 'danger', unreachable: 'danger', reachable: 'success', state: 'neutral', results: 'info' };
function renderEvents(state: State): void {
  $('events').innerHTML = state.events.slice(0, 150).map((e: DashEvent) => `<li>
    <span class="dash-muted">${esc(clock(e.utc))}</span>
    <span class="hcss-badge" data-status="${EVENT_STATUS[e.kind] || 'neutral'}">${esc(e.kind)}</span>
    ${e.driver ? `<strong>${esc(hostName(e.driver))}</strong>` : ''} <span>${esc(e.text)}</span></li>`).join('') || '<li class="dash-muted">No events yet. They appear as runs start, finish or fail.</li>';
}
live.onEvent((e) => {
  if (['finished', 'warning', 'danger', 'unreachable'].includes(e.kind)) toasts.enqueue(`${e.driver ? `${hostName(e.driver)}: ` : ''}${e.text}`);
});

// --- results ----------------------------------------------------------------------
let selected: { group: string; name: string } | null = null;
let resultChart: ForestChart | null = null;
let selectedDetail: ExperimentDetail | null = null;
function renderResults(): void {
  const filter = ($<HTMLInputElement>('results-filter').value || '').toLowerCase();
  const group = $<HTMLSelectElement>('results-group').value;
  const groups = [...new Set(live.state.results.map((e) => e.group))].sort();
  const groupSelect = $<HTMLSelectElement>('results-group');
  groupSelect.innerHTML = `<option value="">All links</option>${groups.map((g) => `<option value="${esc(g)}">${esc(linkName(g))}</option>`).join('')}`;
  groupSelect.value = group;
  const list = live.state.results
    .filter((e) => (!group || e.group === group) && (!filter || e.experiment.toLowerCase().includes(filter)))
    .sort((a, b) => b.mtime - a.mtime);
  $('experiments').innerHTML = list.map((e: ExperimentIndex) => {
    const counts = Object.entries(e.verdicts).map(([v, n]) => `<span class="hcss-badge" data-status="${VERDICT_STATUS[v] || 'neutral'}">${n} ${esc(v)}</span>`).join('');
    const primaryNote = viewMetric('results') !== e.metric ? `<span class="dash-muted">Verdicts for primary measure: ${esc(metricConfig(e.metric, { label: e.metric, unit: '', scale: 1 }).label)}</span>` : '';
    const current = selected?.group === e.group && selected?.name === e.experiment;
    return `<li><button class="hcss-button dash-exp" data-variant="ghost" type="button" data-group="${esc(e.group)}" data-name="${esc(e.experiment)}" ${current ? 'aria-current="true"' : ''}>
      <span class="dash-exp-name">${esc(e.experiment)}</span><span class="dash-muted">${esc(linkName(e.group))} · ${esc(e.kind)} · ${e.comparisons} comparisons</span>
      ${primaryNote}<span class="hcss-cluster dash-tight">${counts}</span></button></li>`;
  }).join('') || '<li class="dash-muted">No analysed experiments match.</li>';
}
$('results-filter').addEventListener('input', renderResults);
$('results-group').addEventListener('change', renderResults);
$('experiments').addEventListener('click', async (event) => {
  const button = (event.target as HTMLElement).closest<HTMLButtonElement>('button[data-name]');
  if (!button) return;
  selected = { group: button.dataset.group!, name: button.dataset.name! };
  renderResults();
  const host = $('experiment');
  host.setAttribute('aria-busy', 'true');
  const response = await fetch(`/api/v1/experiment?group=${encodeURIComponent(selected.group)}&name=${encodeURIComponent(selected.name)}`);
  host.removeAttribute('aria-busy');
  if (!response.ok) { host.innerHTML = `<div class="hcss-inline-alert" data-status="danger"><p>Could not load ${esc(selected.name)}.</p></div>`; return; }
  renderExperiment(validateExperiment(await response.json()));
});

function renderExperiment(detail: ExperimentDetail): void {
  selectedDetail = detail;
  resultChart?.destroy();
  resultChart = null;
  const host = $('experiment');
  const requested = viewMetric('results');
  const primary = detail.comparisons.filter((e) => requested ? e.metric === requested : e.primary);
  const metric = requested || primary[0]?.metric || 'duration';
  const definition = detail.metrics[metric];
  const measure = metricConfig(metric, { label: definition?.label || metric, unit: definition?.unit || 'unknown unit', scale: 1 });
  const measured = (m: { value: number | null; reason: string | null } | undefined) => observation(m, (v) => `${(v * measure.scale).toLocaleString(undefined, { maximumFractionDigits: 3 })} ${measure.unit}`);
  const absolute = new Map(detail.absolutes.filter((a) => a.metric === metric).map((a) => [`${a.cell}|${a.arm}`, a]));
  const rows = primary.map((e: Comparison) => {
    const mine = absolute.get(`${e.cell}|${e.arm}`), control = absolute.get(`${e.cell}|${e.control}`);
    return `<tr><td>${esc(cellLabel(detail.cells.find((c) => c.id === e.cell), e.cell))}</td><td>${esc(e.arm)}</td><td data-numeric>${measured(control?.value)}</td><td data-numeric>${measured(mine?.value)}</td>
      <td data-numeric>${observation(e.ratio, (v) => v.toFixed(3))} <span class="dash-muted">[${observation(e.interval.low, (v) => v.toFixed(3))}, ${observation(e.interval.high, (v) => v.toFixed(3))}]</span></td><td data-numeric>${e.blocks ?? '—'}</td>
      <td><span class="hcss-badge" data-status="${VERDICT_STATUS[e.verdict] || 'neutral'}">${esc(e.verdict)}</span></td></tr>`;
  }).join('');
  host.innerHTML = `<header class="hcss-stack dash-tight"><p class="hcss-eyebrow">${esc(linkName(detail.group))} · ${esc(primary[0]?.kind || '')} · ${esc(measure.label)} (${esc(measure.unit)})</p><h2>${esc(detail.name)}</h2></header>
    <figure class="dash-chart-figure"><figcaption class="dash-muted">Ratio to ${esc(primary[0]?.control ?? 'the control')} with its 95% interval</figcaption><div class="dash-chart dash-chart-tall"></div></figure>
    <div class="hcss-table-scroll" role="region" tabindex="0" aria-label="Comparisons"><table class="hcss-table dash-table"><thead><tr><th>Cell</th><th>Arm</th><th data-numeric>Control${primary[0]?.control ? ` (${esc(primary[0].control)})` : ''}</th><th data-numeric>Arm</th><th data-numeric>Ratio [95%]</th><th data-numeric>Blocks</th><th>Verdict</th></tr></thead>
    <tbody>${rows || '<tr><td colspan="7">No comparisons for this measure.</td></tr>'}</tbody></table></div>${detail.report ? `<details class="hcss-disclosure"><summary>Full report</summary><pre class="dash-report">${esc(detail.report)}</pre></details>` : ''}`;
  const chartHost = host.querySelector<HTMLElement>('.dash-chart')!;
  chartHost.style.setProperty('--dash-rows', String(Math.max(4, primary.length))); resultChart = new ForestChart(chartHost);
  resultChart.update(primary.flatMap((e) => e.ratio.value === null ? [] : [{ arm: e.arm, label: `${cellLabel(detail.cells.find((c) => c.id === e.cell), e.cell)} · ${e.arm}`, ratio: e.ratio.value, lo: e.interval.low.value, hi: e.interval.high.value, status: VERDICT_STATUS[e.verdict] || 'neutral', n: e.blocks }]), primary[0]?.control);
}

// --- wiring -----------------------------------------------------------------------
live.onChange((state, changed) => {
  updatePageIntro();
  lab?.update(state);
  if (changed.kind === 'all' || changed.kind === 'site') {
    configureSite(state.site ?? site);
    for (const [driver, card] of cards) if (!state.runners[driver]) {
      card.metric.destroy(); card.cpu.destroy(); card.chart?.destroy(); card.block.destroy(); card.root.remove(); cards.delete(driver);
    }
    for (const message of Object.values(state.runners)) renderRunner(message);
    renderQueue(state);
    renderEvents(state);
    renderResults();
    renderRunList(state.runs);
    for (const driver of Object.keys(state.runners)) renderTelemetry(driver);
    if (selectedDetail) renderExperiment(selectedDetail);
    showView();
  } else if (changed.kind === 'runner' && changed.key) {
    renderRunner(state.runners[changed.key]);
    renderQueue(state);
  } else if (changed.kind === 'host') renderQueue(state);
  else if (changed.kind === 'telemetry' && changed.key) renderTelemetry(changed.key);
  else if (changed.kind === 'event') renderEvents(state);
  else if (changed.kind === 'results') renderResults();
  else if (changed.kind === 'runs') {
    runsUpdated(state.runs);
    if (!$('view-tengig').hidden) void renderTenGig(state.runs);
    if (!$('view-tree').hidden) renderTrees($('trees'), state);
  }
  // The tree view follows the trees, and the runners for the progress of the node each one is running.
  if (['all', 'trees', 'runner'].includes(changed.kind) && !$('view-tree').hidden) renderTrees($('trees'), state);
  // The experiment page re-renders when its spec arrives with the state.
  if (['all', 'trees', 'runner', 'runs'].includes(changed.kind) && !$('view-experiment').hidden) renderExperimentPage(decodeURIComponent(location.hash.slice(1).split('/').slice(1).join('/')));
  // Resolved questions follow finished runs, new verdicts and the trees' decisions.
  if (['all', 'runs', 'results', 'trees'].includes(changed.kind) && !$('view-resolved').hidden) renderResolvedPage();
});
showView();
live.connect();
void startInk($('stage'), () => site.ink && inkEnabled);
