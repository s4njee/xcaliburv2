// The Tree view: each decision tree (benchmarks/experiments/trees, run by lab/conduct.py) drawn as
// a diagram. Nodes sit in levels from the tree's start; an edge runs from a node to each node a
// branch of it can queue, captioned with the branch's condition. Taken branches are solid, branches
// not taken are dashed, and branches still undecided are faint. A node's card says what it runs,
// how far its run has got, and the decision it led to. Cards are kept across updates, so a change
// of state eases rather than blinks; the edges are re-drawn from the cards' positions.
import { ago, esc } from './format';
import type { DecisionTree, Runner, RunIndex, State, TreeNode } from '../schema/model';

const STATUS: Record<string, string> = {
  'not taken': 'danger', waiting: 'neutral', queued: 'info', running: 'info', decided: 'success', skipped: 'neutral', failed: 'danger', held: 'warning',
};
const STATE_LABEL: Record<string, string> = { held: 'decision needed', running: 'in progress' };

interface Drawn { root: HTMLElement; canvas: HTMLElement; svg: SVGSVGElement; structure: string; content: string; tree: DecisionTree }
const drawn = new Map<string, Drawn>();
let observer: ResizeObserver | null = null;

// The run a node is on now, if a runner is running it: its progress for the card.
function liveRun(node: TreeNode, runners: Record<string, Runner>) {
  const last = node.runs[node.runs.length - 1];
  if (!last) return null;
  for (const runner of Object.values(runners)) {
    const current = runner.current;
    if (current?.id === last.id) return { done: current.progress.done.value, planned: current.progress.planned.value };
  }
  return null;
}

function stateOf(node: TreeNode, runners: Record<string, Runner>): string {
  if (node.state === 'queued' && liveRun(node, runners)) return 'running';
  return node.state;
}

// Levels from the start nodes, breadth first; within a level, in the order their parents reach them.
function levels(tree: DecisionTree): TreeNode[][] {
  const byId = new Map(tree.nodes.map((n) => [n.id, n]));
  const depth = new Map<string, number>();
  const order: string[] = [];
  const queue = tree.start.filter((id) => byId.has(id));
  queue.forEach((id) => depth.set(id, 0));
  while (queue.length) {
    const id = queue.shift()!;
    order.push(id);
    for (const edge of tree.edges) {
      if (edge.from !== id || depth.has(edge.to)) continue;
      depth.set(edge.to, depth.get(id)! + 1);
      queue.push(edge.to);
    }
  }
  const rows: TreeNode[][] = [];
  for (const id of order) (rows[depth.get(id)!] ??= []).push(byId.get(id)!);
  return rows.filter(Boolean);
}

// One edge per pair of nodes: two branches into the same node share it, captions joined.
function mergedEdges(tree: DecisionTree) {
  const edges = new Map<string, { from: string; to: string; labels: string[]; taken: boolean | null }>();
  for (const edge of tree.edges) {
    const key = `${edge.from}→${edge.to}`;
    const known = edges.get(key);
    if (!known) { edges.set(key, { from: edge.from, to: edge.to, labels: [edge.label], taken: edge.taken }); continue; }
    if (!known.labels.includes(edge.label)) known.labels.push(edge.label);
    known.taken = known.taken || edge.taken ? true : known.taken === false && edge.taken === false ? false : null;
  }
  return [...edges.values()];
}

// Nodes on a failed path: every way in is a branch whose rule did not hold, or comes from a node
// that is itself cut off or whose run failed. Their edges and cards are drawn red.
function deadNodes(tree: DecisionTree): Set<string> {
  const dead = new Set<string>(tree.nodes.filter((n) => n.state === 'failed').map((n) => n.id));
  const failedRun = new Set(dead);
  const incoming = new Map<string, { from: string; taken: boolean | null }[]>();
  for (const edge of mergedEdges(tree)) (incoming.get(edge.to) ?? incoming.set(edge.to, []).get(edge.to)!).push(edge);
  for (let changed = true; changed;) {
    changed = false;
    for (const node of tree.nodes) {
      const ways = incoming.get(node.id);
      if (dead.has(node.id) || !ways?.length || node.state !== 'waiting') continue;
      if (ways.every((w) => w.taken === false || (dead.has(w.from) && !failedRun.has(node.id)))) { dead.add(node.id); changed = true; }
    }
  }
  return dead;
}

// Nodes the edges never reach: the fill replicates (and anything else outside the branches).
function loose(tree: DecisionTree): TreeNode[] {
  const placed = new Set(levels(tree).flat().map((n) => n.id));
  return tree.nodes.filter((n) => !placed.has(n.id));
}

const hours = (h: number) => (h < 1 ? `~${Math.max(5, Math.round(h * 12) * 5)} min` : `~${h.toFixed(1)} h`);
const localTime = (utc: number) => new Date(utc * 1000).toLocaleString(undefined, { weekday: 'short', hour: 'numeric', minute: '2-digit' });

function nodeCard(node: TreeNode, state: string, runners: Record<string, Runner>, runs: RunIndex[], inProgress: boolean): string {
  if (node.kind === 'end') {
    return `<p class="dash-tree-end-text"><span aria-hidden="true">■</span> ${esc(node.hypothesis || 'end of this branch')}</p>`;
  }
  const progress = state === 'running' ? liveRun(node, runners) : null;
  const known = new Set(runs.map((r) => r.key));
  const last = node.runs[node.runs.length - 1];
  const explore = last?.key && known.has(last.key) ? ` · <a class="hcss-link" href="#runs/${esc(last.key)}">explore the run</a>` : '';
  const runLine = progress && progress.done !== null && progress.planned !== null
    ? `<p class="dash-small">sample ${progress.done} of ${progress.planned}${explore}</p>
       <progress class="hcss-progress" max="${progress.planned || 1}" value="${progress.done}" aria-label="Samples done">${progress.done} of ${progress.planned}</progress>`
    : node.runs.length ? `<p class="dash-small dash-muted">${node.runs.length > 1 ? `${node.runs.length} runs` : last.state || 'queued'}${explore}</p>` : '';
  const label = inProgress ? 'in progress' : STATE_LABEL[state] || state;
  return `<div class="dash-tree-node-head"><span class="dash-tree-id">${esc(node.id)}</span>
      ${node.start ? '<span class="hcss-badge" data-status="neutral">start</span>' : ''}${node.kind === 'confirm' ? '<span class="hcss-badge" data-status="neutral">confirm</span>' : ''}${node.kind === 'fill' ? '<span class="hcss-badge" data-status="neutral">replicate</span>' : ''}
      <span class="hcss-badge dash-push" data-status="${inProgress ? 'running' : STATUS[state] || 'neutral'}">${esc(label)}</span></div>
    ${node.question ? `<p class="dash-tree-question">${esc(node.question)}</p>` : ''}
    ${node.experiment ? `<p class="dash-small dash-tree-exp" title="${esc(node.hypothesis || '')}">${esc(node.experiment)}${node.estimateHours != null ? ` <span class="dash-muted">· ${hours(node.estimateHours)}</span>` : ''}</p>` : ''}
    ${node.hypothesis && !node.question ? `<p class="dash-muted dash-small dash-tree-clamp" title="${esc(node.hypothesis)}">${esc(node.hypothesis)}</p>` : ''}
    ${runLine}
    ${node.decision ? `<p class="dash-small dash-tree-decision dash-tree-clamp" title="${esc(node.decision)}">${esc(node.decision.replace(/^[^:]+:\s*/, ''))}</p>` : ''}`;
}

function build(tree: DecisionTree): Drawn {
  const root = document.createElement('article');
  root.className = 'hcss-card hcss-stack dash-tree';
  root.dataset.tree = tree.id;
  root.setAttribute('data-wt-obstacle', '');
  const fill = loose(tree);
  root.innerHTML = `<header class="hcss-stack dash-tight"><p class="hcss-eyebrow">decision tree</p><h2>${esc(tree.id)}</h2>
      ${tree.question ? `<p class="dash-muted dash-hypothesis">${esc(tree.question)}</p>` : ''}<p class="dash-small dash-muted dash-tree-until"></p></header>
    <div class="dash-tree-scroll" role="region" tabindex="0" aria-label="${esc(tree.id)} diagram"><div class="dash-tree-canvas"><svg class="dash-tree-edges" aria-hidden="true"></svg>
      ${levels(tree).map((row) => `<div class="dash-tree-level">${row.map((node) =>
        `<div class="dash-tree-node" data-node="${esc(node.id)}" data-kind="${node.kind}"></div>`).join('')}</div>`).join('')}
      ${fill.length ? `<div class="dash-tree-level dash-tree-fill"><p class="dash-tree-fill-caption dash-small dash-muted">when every branch has ended, until the tree's end time, these repeat in turn</p>
        ${fill.map((node) => `<div class="dash-tree-node" data-node="${esc(node.id)}" data-kind="${node.kind}"></div>`).join('')}</div>` : ''}</div></div>
    <details class="hcss-disclosure dash-tree-log"><summary>Decisions</summary><ol class="dash-list"></ol></details>`;
  const drawnTree = { root, canvas: root.querySelector<HTMLElement>('.dash-tree-canvas')!, svg: root.querySelector('svg')!, structure: '', content: '', tree };
  observer?.observe(drawnTree.canvas);
  return drawnTree;
}

// Edges between the cards as they now sit, each with its caption just above the node it leads to.
function drawEdges(d: Drawn): void {
  const box = d.canvas.getBoundingClientRect();
  if (!box.width) return;
  d.svg.setAttribute('viewBox', `0 0 ${box.width} ${box.height}`);
  d.canvas.querySelectorAll('.dash-tree-label').forEach((label) => label.remove());
  const at = (id: string) => d.canvas.querySelector<HTMLElement>(`.dash-tree-node[data-node="${CSS.escape(id)}"]`)?.getBoundingClientRect();
  const paths: string[] = [];
  const dead = deadNodes(d.tree);
  for (const edge of mergedEdges(d.tree)) {
    const from = at(edge.from), to = at(edge.to);
    if (!from || !to) continue;
    const x1 = from.left + from.width / 2 - box.left, y1 = from.bottom - box.top;
    const x2 = to.left + to.width / 2 - box.left, y2 = to.top - box.top;
    const bend = Math.max(24, (y2 - y1) / 2);
    // Taken into a run that failed: the rule held, the run did not; red, but solid and not struck out.
    const failedRun = d.tree.nodes.find((n) => n.id === edge.to)?.state === 'failed';
    const state = edge.taken === true && failedRun ? 'failed' : edge.taken === true && !dead.has(edge.to) ? 'taken'
      : edge.taken === false || dead.has(edge.from) || dead.has(edge.to) ? 'not-taken' : 'open';
    paths.push(`<path class="dash-tree-edge" data-state="${state}" d="M ${x1} ${y1} C ${x1} ${y1 + bend}, ${x2} ${y2 - bend}, ${x2} ${y2 - 2}" marker-end="url(#dash-tree-arrow-${state})"><title>${esc(edge.labels.join(' or '))}</title></path>`);
    const label = document.createElement('span');
    label.className = 'dash-tree-label';
    label.dataset.state = state;
    label.textContent = edge.labels.join(' · or · ');
    label.style.left = `${x2}px`;
    label.style.top = `${y2}px`;
    d.canvas.append(label);
  }
  const marker = (state: string) => `<marker id="dash-tree-arrow-${state}" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M 0 0 L 10 5 L 0 10 z" class="dash-tree-arrow" data-state="${state}"/></marker>`;
  d.svg.innerHTML = `<defs>${['taken', 'not-taken', 'failed', 'open'].map(marker).join('')}</defs>${paths.join('')}`;
}

export function renderTrees(host: HTMLElement, state: State, highlight = ''): void {
  observer ??= new ResizeObserver((entries) => {
    for (const entry of entries) {
      const d = [...drawn.values()].find((x) => x.canvas === entry.target);
      if (d) drawEdges(d);
    }
  });
  // Each host keeps its own cards, so the same tree can be drawn in the Tree view and on one
  // experiment's page without either stealing the other's.
  const scope = host.id || 'trees';
  const keyOf = (tree: DecisionTree) => `${scope}:${tree.id}`;
  // Trees with a run in progress first, then the other active trees, then retired ones; id orders within a group.
  const inProgress = (tree: DecisionTree) => tree.nodes.some((node) => stateOf(node, state.runners) === 'running');
  const trees = [...(state.trees || [])].sort((a, b) =>
    Number(inProgress(b)) - Number(inProgress(a)) || Number(!!b.active) - Number(!!a.active) || a.id.localeCompare(b.id));
  if (!trees.length) {
    host.innerHTML = `<div class="hcss-empty-state"><p>No decision trees yet. A tree in <code>benchmarks/experiments/trees</code> appears here once the conductor has run it.</p></div>`;
    for (const [key, d] of drawn) if (key.startsWith(`${scope}:`)) { observer.unobserve(d.canvas); d.root.remove(); drawn.delete(key); }
    return;
  }
  host.querySelector('.hcss-empty-state')?.remove();
  for (const [key, d] of drawn) if (key.startsWith(`${scope}:`) && !trees.some((t) => keyOf(t) === key)) { observer.unobserve(d.canvas); d.root.remove(); drawn.delete(key); }
  let previous: Element | null = null;
  for (const tree of trees) {
    const key = keyOf(tree);
    // The layout is rebuilt only when nodes or edges change; otherwise the cards update in place.
    const structure = JSON.stringify([tree.start, tree.nodes.map((n) => n.id), tree.edges.map((e) => [e.from, e.to, e.label])]);
    let d = drawn.get(key);
    let scrolled = 0;
    let created = false;
    if (d && d.structure !== structure) {
      scrolled = d.root.querySelector('.dash-tree-scroll')?.scrollLeft ?? 0;
      observer.unobserve(d.canvas); d.root.remove(); d = undefined;
    }
    if (!d) { d = build(tree); d.structure = structure; drawn.set(key, d); created = true; }
    // Moving a card resets its sideways scroll, so it is only put in place when it is not there already.
    const wanted: Element | null = previous ? previous.nextElementSibling : host.firstElementChild;
    if (wanted !== d.root) host.insertBefore(d.root, wanted);
    previous = d.root;
    if (scrolled) d.root.querySelector('.dash-tree-scroll')!.scrollLeft = scrolled;
    d.tree = tree;
    const dead = deadNodes(tree);
    const states = tree.nodes.map((node) => [node, dead.has(node.id) && node.state === 'waiting' ? 'not taken' : stateOf(node, state.runners)] as const);
    const content = JSON.stringify([tree, states.map(([, s]) => s), states.map(([n]) => liveRun(n, state.runners)), state.runs.length, highlight]);
    if (content === d.content) continue;
    d.content = content;
    for (const [node, nodeState] of states) {
      const card = d.canvas.querySelector<HTMLElement>(`.dash-tree-node[data-node="${CSS.escape(node.id)}"]`);
      if (!card) continue;
      card.dataset.state = nodeState;
      card.toggleAttribute('data-dead', dead.has(node.id));
      card.toggleAttribute('data-highlight', highlight !== '' && node.experiment === highlight);
      card.innerHTML = nodeCard(node, nodeState, state.runners, state.runs, nodeState === 'running');
    }
    const remaining = tree.nodes.filter((n) => n.state === 'waiting' && n.kind !== 'fill' && n.kind !== 'end').length;
    d.root.querySelector('.dash-tree-until')!.textContent = [
      tree.until ? `Keeps its runner busy until ${localTime(tree.until)} your time` : '',
      `${remaining} experiment${remaining === 1 ? '' : 's'} not yet reached`,
      tree.fills ? `${tree.fills} replicate${tree.fills === 1 ? '' : 's'} so far` : '',
    ].filter(Boolean).join(' · ');
    d.root.querySelector('.dash-tree-log ol')!.innerHTML = tree.decisions.map((entry) => `<li><span class="dash-muted">${esc(ago(entry.utc))}</span>
      <span class="hcss-badge" data-status="${entry.kind === 'warning' ? 'warning' : entry.kind === 'decision' ? 'info' : 'neutral'}">${esc(entry.kind)}</span>
      <span>${esc(entry.text)}</span></li>`).join('') || '<li class="dash-muted">No decisions yet.</li>';
    requestAnimationFrame(() => {
      drawEdges(d!);
      // Start wide diagrams at their active node, then preserve the user's position.
      if (!created || scrolled) return;
      const viewport = d!.root.querySelector<HTMLElement>('.dash-tree-scroll');
      const focus = states.find(([, status]) => status === 'running')?.[0]?.id ?? tree.start[0];
      const node = focus && d!.canvas.querySelector<HTMLElement>(`.dash-tree-node[data-node="${CSS.escape(focus)}"]`);
      if (!viewport?.clientWidth || !node) return;
      const card = node.getBoundingClientRect(), frame = viewport.getBoundingClientRect();
      viewport.scrollLeft += card.left + card.width / 2 - frame.left - frame.width / 2;
    });
  }
}
