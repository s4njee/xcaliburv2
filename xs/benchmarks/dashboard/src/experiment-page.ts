import type { State } from '../schema/model';
import { esc } from './format';
import { describeFlags } from './experiment-context';
import { experimentBrief, type ExperimentBrief } from './experiment-brief';
import { hostName, linkName } from './site';
import { renderTrees } from './tree';
import savedBriefs from './content/experiment-briefs.json';

const briefs = savedBriefs as Record<string, ExperimentBrief>;
const stamps = new WeakMap<HTMLElement, string>();
const CORPORA: Record<string, string> = {
  'real-psample': 'A sample of real project files', 'real-congress': 'A real congressional document tree',
  'small-flat': 'Small files in a shallow directory tree', 'small-deep': 'Small files in deeply nested directories',
  'mixed-bimodal': 'A mix of small and large files', 'large-mixed': 'Large, mostly incompressible files',
};
const scenario = (name: string) => name === 'noop' ? 'No changes: check files already in sync'
  : name === 'fresh' ? 'Fresh copy: populate a new destination'
  : name.startsWith('update-') ? `${name.slice(7).replace('pct', '').replace('p', '.')}% of files changed` : name;
const direction = (name: string) => name.split('>').map(hostName).join(' → ');
const runUrl = (key: string) => `#runs/${key.split('/').map(encodeURIComponent).join('/')}`;

export function renderExperiment(host: HTMLElement, state: State, name: string): void {
  const spec = state.specs?.[name];
  const question = state.questions?.[name] ?? null;
  const trees = (state.trees ?? []).filter(t => t.nodes.some(n => n.experiment === name));
  const node = trees.flatMap(t => t.nodes).find(n => n.experiment === name);
  const researchQuestion = question ?? node?.question ?? spec?.hypothesis ?? node?.hypothesis ?? null;
  if (!spec && !researchQuestion) {
    stamps.delete(host);
    host.innerHTML = `<div class="hcss-empty-state"><p>No experiment named <code>${esc(name)}</code>.</p></div>`;
    return;
  }
  const brief = experimentBrief(spec, spec ? question : researchQuestion, briefs[name]);
  const stamp = JSON.stringify([name, spec, researchQuestion, brief]);
  if (stamp !== stamps.get(host)) {
    stamps.set(host, stamp);
    const matrix = spec?.matrix;
    const metric = spec?.primary === 'wall_s' ? 'Total elapsed time'
      : spec?.primary === 'durable_s' ? 'Time until durable completion' : spec?.primary ?? 'Recorded transfer measurements';
    host.innerHTML = `<article class="dash-experiment-page hcss-stack" data-wt-obstacle data-wt-orbit="cw">
      <header class="dash-experiment-hero"><div><p class="hcss-eyebrow">${esc(name)}${spec?.kind ? ` · ${esc(spec.kind)}` : ''}</p><h2>${esc(brief.title)}</h2><p class="dash-experiment-summary">${esc(brief.summary)}</p></div><aside class="dash-experiment-purpose"><p class="hcss-eyebrow">Why this matters</p><p>${esc(brief.why)}</p></aside></header>
      <div class="dash-experiment-status" data-experiment-status aria-live="polite"></div>
      <section class="dash-experiment-question"><p class="hcss-eyebrow">The research question</p><p>${esc(researchQuestion ?? 'Compare the recorded transfer settings on this workload.')}</p></section>
      <section class="dash-experiment-method"><div><p class="hcss-eyebrow">01 / The approach</p><h3>How the test works</h3><p>${esc(brief.method)}</p></div><dl><div><dt>Measured by</dt><dd>${esc(metric)}</dd></div>${spec?.control ? `<div><dt>Compared against</dt><dd>${esc(spec.control)}</dd></div>` : ''}</dl></section>
      ${matrix ? `<section class="dash-experiment-setup"><header><p class="hcss-eyebrow">02 / The conditions</p><h3>The setup</h3></header><dl>
        <div><dt>Workload</dt><dd>${matrix.corpus.map(c => `<span><strong>${esc(c)}</strong>${CORPORA[c] ? `<small>${esc(CORPORA[c])}</small>` : ''}</span>`).join('') || 'Not recorded'}</dd></div>
        <div><dt>Transfer scenarios</dt><dd>${matrix.scenario.map(s => `<span>${esc(scenario(s))}</span>`).join('') || 'Not recorded'}</dd></div>
        <div><dt>Connection & direction</dt><dd>${matrix.link ? `<span>${esc(linkName(matrix.link))}</span>` : ''}${matrix.direction.map(d => `<span>${esc(direction(d))}</span>`).join('') || 'Not recorded'}</dd></div>
        <div><dt>Cache conditions</dt><dd>${matrix.cache.map(c => `<span>${c === 'warm' ? 'Warm: recently accessed files' : c === 'cold' ? 'Cold: cached file data is cleared' : esc(c)}</span>`).join('') || 'Not recorded'}</dd></div>
      </dl></section>` : ''}
      ${spec?.arms.length ? `<section class="dash-experiment-comparison"><header><p class="hcss-eyebrow">03 / What changes</p><h3>The alternatives</h3><p>Each alternative is compared within the same workload and direction.</p></header><div class="dash-experiment-arms">${spec.arms.map(arm => `<article><div class="dash-experiment-arm-head"><h4>${esc(arm.name)}</h4><span>${arm.name === spec.control ? 'Control' : 'Alternative'}</span></div><code>${esc([arm.tool, ...arm.flags].filter(Boolean).join(' ') || 'Options not recorded')}</code><p>${esc(describeFlags(arm.flags))}</p></article>`).join('')}</div></section>` : ''}
      <section class="dash-experiment-evidence" data-experiment-evidence hidden></section>
      <section class="dash-experiment-research-path"><header><div><p class="hcss-eyebrow">The research path</p><h3>Where this experiment fits</h3></div><a class="hcss-link" href="#tree">All decision trees →</a></header><p class="dash-muted" data-experiment-tree-context>The highlighted node is this experiment. Follow the branches to see what the evidence will decide next.</p><div id="experiment-tree" class="hcss-stack"></div></section>
      <details class="dash-experiment-technical"><summary>Technical record</summary><dl>${[
        ['Experiment', name], ['Study design', spec?.kind], ['Primary metric', spec?.primary],
        ['Planned blocks', spec?.blocks], ['Decision margin', spec?.delta == null ? null : `${Number((spec.delta * 100).toFixed(3))}%`],
        ['Hypothesis', spec?.hypothesis], ['Client role', matrix?.client.join(', ')],
        ['Explanation', brief.model ? 'Drafted by Claude Sonnet 5.5 from the recorded plan' : 'From the recorded experiment plan'],
      ].filter(([, value]) => value != null && value !== '').map(([label, value]) => `<div><dt>${label}</dt><dd>${esc(value)}</dd></div>`).join('')}${spec?.arms.filter(a => a.rev).map(arm => `<div><dt>${esc(arm.name)} revision</dt><dd><code>${esc(arm.rev)}</code></dd></div>`).join('') ?? ''}</dl></details>
    </article>`;
  }
  // Update live evidence and the existing diagram without replacing the page or
  // resetting its scroll position every time the runner reports progress.
  const runner = Object.values(state.runners).find(r => r.current?.experiment === name);
  const latest = state.runs.filter(r => r.experiment === name).sort((a, b) => (b.started ?? 0) - (a.started ?? 0))[0];
  const status = host.querySelector<HTMLElement>('[data-experiment-status]')!;
  const label = runner ? `${hostName(runner.id)} · ${runner.reachable ? runner.state : 'unreachable'}` : latest?.state ?? 'Planned';
  const statusHtml = `<span class="dash-experiment-state" data-running="${!!runner && runner.reachable && runner.state === 'running'}">${esc(label)}</span>${runner ? '<a href="#live">Follow live activity →</a>' : latest ? `<a href="${runUrl(latest.key)}">Explore the latest run →</a>` : '<span>Waiting for measurements</span>'}`;
  if (status.innerHTML !== statusHtml) status.innerHTML = statusHtml;
  const evidence = host.querySelector<HTMLElement>('[data-experiment-evidence]')!;
  const answered = state.runs.filter(r => r.experiment === name && r.answer).sort((a, b) => (b.started ?? 0) - (a.started ?? 0))[0];
  evidence.hidden = !answered;
  const evidenceHtml = answered ? `<p class="hcss-eyebrow">The latest recorded evidence</p><h3>What the run found</h3><p>${esc(answered.answer)}</p><a href="${runUrl(answered.key)}">Read the measurements →</a>` : '';
  if (evidence.innerHTML !== evidenceHtml) evidence.innerHTML = evidenceHtml;
  const treeHost = host.querySelector<HTMLElement>('#experiment-tree')!;
  host.querySelector<HTMLElement>('[data-experiment-tree-context]')!.hidden = !trees.length;
  if (trees.length) renderTrees(treeHost, { ...state, trees }, name);
  else if (!treeHost.querySelector('.dash-experiment-no-tree')) treeHost.innerHTML = '<p class="dash-muted dash-experiment-no-tree">This is a standalone experiment; no decision tree is recorded.</p>';
}
