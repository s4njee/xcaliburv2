import type { CurrentJob, DecisionTree, Runner, State, TreeNode } from '../schema/model';

export interface Star {
  id: string; node: TreeNode; state: string; live: boolean; runner: Runner | null; job: CurrentJob | null;
  position: [number, number, number]; rank: number; detached: boolean;
}
export interface Branch { from: string; to: string; labels: string[]; state: 'taken' | 'rejected' | 'open' | 'failed' }
export interface Constellation { tree: DecisionTree; stars: Star[]; branches: Branch[]; diagnostics: string[] }
export const STAR_COLORS: Record<string, string> = {
  running: '#6aa9ff', decided: '#55e0b3', queued: '#f4bf74', waiting: '#5c7597',
  'not taken': '#93616f', failed: '#f37891', skipped: '#7b7794', held: '#efb76c',
  stale: '#a3aab8', unreachable: '#f37891', paused: '#efb76c',
};
export const stateLabel = (state: string) => state === 'held' ? 'decision needed' : state === 'decided' ? 'decided' : state;

// Waiting nodes that can no longer run: every incoming path is closed. A merge
// with any open/chosen parent remains a possible future experiment.
export function excludedNodes(tree: DecisionTree): Set<string> {
  const ids = new Set(tree.nodes.map((n) => n.id));
  const incoming = new Map<string, { from: string; taken: boolean | null }[]>([...ids].map((id) => [id, []]));
  for (const edge of tree.edges) if (ids.has(edge.from) && ids.has(edge.to)) incoming.get(edge.to)!.push(edge);
  const dead = new Set(tree.nodes.filter((n) => n.state === 'failed').map((n) => n.id));
  for (let changed = true; changed;) {
    changed = false;
    for (const node of tree.nodes) {
      const parents = incoming.get(node.id)!;
      // A node reached by several branches of one parent is open while any of them is.
      const closed = (from: string) => dead.has(from) || parents.filter((e) => e.from === from).every((e) => e.taken === false);
      if (!dead.has(node.id) && node.state === 'waiting' && parents.length && parents.every((e) => closed(e.from))) {
        dead.add(node.id); changed = true;
      }
    }
  }
  return dead;
}

export function constellation(tree: DecisionTree, state: State, now: number, connected: boolean): Constellation {
  const ids = new Set(tree.nodes.map((n) => n.id));
  const diagnostics: string[] = [];
  const merged = new Map<string, { from: string; to: string; labels: string[]; taken: boolean | null }>();
  for (const edge of tree.edges) {
    if (!ids.has(edge.from) || !ids.has(edge.to)) { diagnostics.push(`Unknown branch endpoint: ${edge.from} → ${edge.to}`); continue; }
    const key = JSON.stringify([edge.from, edge.to]), previous = merged.get(key);
    if (!previous) merged.set(key, { ...edge, labels: [edge.label] });
    else {
      if (!previous.labels.includes(edge.label)) previous.labels.push(edge.label);
      previous.taken = previous.taken === true || edge.taken === true ? true : previous.taken === false && edge.taken === false ? false : null;
    }
  }
  const edges = [...merged.values()];
  const incoming = new Map<string, typeof edges>(), outgoing = new Map<string, typeof edges>();
  for (const id of ids) { incoming.set(id, []); outgoing.set(id, []); }
  for (const edge of edges) { incoming.get(edge.to)!.push(edge); outgoing.get(edge.from)!.push(edge); }

  const dead = excludedNodes(tree);

  const reached = new Set<string>(), queue = tree.start.filter((id) => ids.has(id));
  for (let i = 0; i < queue.length; i++) {
    const id = queue[i]; if (reached.has(id)) continue; reached.add(id);
    for (const edge of outgoing.get(id)!) if (!reached.has(edge.to)) queue.push(edge.to);
  }
  // Longest-path ranks keep merges beyond all their parents. Kahn's algorithm
  // terminates even with malformed cyclic input; those nodes get a separate row.
  const degrees = new Map([...ids].map((id) => [id, incoming.get(id)!.length]));
  const ranks = new Map([...ids].map((id) => [id, 0]));
  const ready = tree.nodes.filter((n) => degrees.get(n.id) === 0).map((n) => n.id), processed = new Set<string>();
  for (let i = 0; i < ready.length; i++) {
    const id = ready[i]; processed.add(id);
    for (const edge of outgoing.get(id)!) {
      ranks.set(edge.to, Math.max(ranks.get(edge.to)!, ranks.get(id)! + 1));
      degrees.set(edge.to, degrees.get(edge.to)! - 1);
      if (degrees.get(edge.to) === 0) ready.push(edge.to);
    }
  }
  const lastRank = Math.max(0, ...[...ranks.entries()].filter(([id]) => processed.has(id)).map(([, rank]) => rank));
  if (processed.size !== ids.size) diagnostics.push('Some branches form a cycle; shown in a separate row.');
  for (const node of tree.nodes) if (!processed.has(node.id) || (!reached.has(node.id) && node.kind === 'fill')) ranks.set(node.id, lastRank + 1);
  const rows = new Map<number, TreeNode[]>();
  for (const node of tree.nodes) { const rank = ranks.get(node.id)!; (rows.get(rank) ?? (rows.set(rank, []), rows.get(rank)!)).push(node); }
  const maxRank = Math.max(0, ...ranks.values());
  const stars = tree.nodes.map((node): Star => {
    const last = node.runs.at(-1);
    const runner = last ? Object.values(state.runners).find((r) => r.current?.id === last.id) ?? null : null;
    const job = runner?.current ?? null;
    const fresh = connected && !!runner?.reachable && now - runner.utc <= 30;
    const live = fresh && runner?.state === 'running' && job?.state === 'running';
    let status = node.state;
    if (['queued', 'running'].includes(status) && job) status = !connected || now - runner!.utc > 30 ? 'stale'
      : !runner!.reachable ? 'unreachable' : live ? 'running' : runner!.state === 'paused' ? 'paused' : node.state;
    else if (status === 'running' && !job) status = 'stale';
    if (dead.has(node.id) && status === 'waiting') status = 'not taken';
    const rank = ranks.get(node.id)!, row = rows.get(rank)!;
    const hash = [...node.id].reduce((a, c) => (a * 31 + c.charCodeAt(0)) >>> 0, 0);
    return { id: node.id, node, state: status, live: status === 'running' && live, runner, job, rank, detached: !reached.has(node.id),
      position: [(row.indexOf(node) - (row.length - 1) / 2) * 3.1, (maxRank / 2 - rank) * 2.8,
        node.kind === 'confirm' ? 1.1 : node.kind === 'fill' ? -1.1 : (hash % 100 / 100 - .5) * .8] };
  });
  const branches = edges.map((edge): Branch => ({ from: edge.from, to: edge.to, labels: edge.labels,
    state: edge.taken === true && tree.nodes.find((n) => n.id === edge.to)?.state === 'failed' ? 'failed'
      : edge.taken === false || dead.has(edge.from) || (dead.has(edge.to) && edge.taken !== true) ? 'rejected'
      : edge.taken === true ? 'taken' : 'open' }));
  return { tree, stars, branches, diagnostics };
}
