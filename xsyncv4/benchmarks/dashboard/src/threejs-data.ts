import type { Cell, CurrentJob, Measurement, Runner, State, Telemetry } from '../schema/model';

export interface LabReading extends Measurement { utc: number | null }
export interface LabHost {
  id: string; endpoints: string[]; reachable: boolean;
  cpu: LabReading; temperature: LabReading; dirty: LabReading;
  disks: { id: string; label: string; reading: LabReading }[];
}
export interface LabLink {
  id: string; runner: Runner; job: CurrentJob; cell: Cell | null;
  sender: string; receiver: string; from: string; to: string;
  interface: string | null; capacity: number | null;
  forward: LabReading; reverse: LabReading; traffic: LabReading;
  active: boolean; arm: string | null;
}
export interface LabModel { hosts: LabHost[]; links: LabLink[]; physical: Record<string, string> }

// Relative to each interface's own nominal rate: gigabit and 10 GbE share the
// same scale. Missing capacity/readings have no inferred utilization.
export function speedColor(mbps: number | null, capacity: number | null): string {
  if (mbps === null || capacity === null || !Number.isFinite(mbps) || !Number.isFinite(capacity) || capacity <= 0) return '#64748b';
  const t = Math.max(0, Math.min(1, mbps / capacity));
  const stops = [[239, 101, 121], [244, 173, 101], [53, 223, 131]];
  const left = t < .5 ? 0 : 1, fraction = t < .5 ? t * 2 : (t - .5) * 2;
  return '#' + stops[left].map((channel, i) => Math.round(channel + (stops[left + 1][i] - channel) * fraction).toString(16).padStart(2, '0')).join('');
}

const missing = (reason: string): LabReading => ({ value: null, reason, utc: null });
export function liveReading(source: Telemetry | undefined, metric: string, now: number): LabReading {
  const point = source?.points.at(-1);
  if (!point) return missing('Waiting for telemetry');
  if (now - point.utc > (source?.staleAfter ?? 30)) return { ...missing('Reading is stale'), utc: point.utc };
  const reading = point.metrics[metric];
  return reading ? { ...reading, utc: point.utc } : missing('Not measured');
}

// The runner writes the active cell into detail. A previous completed sample is
// deliberately never used to infer the direction of a new transfer.
export function activeCell(job: CurrentJob): Cell | null {
  return [...job.cells].sort((a, b) => b.id.length - a.id.length)
    .find((c) => job.detail === c.id || job.detail?.startsWith(`${c.id} block `)) ?? null;
}

export function labModel(state: State, now: number, connected: boolean): LabModel {
  const sources = Object.values(state.telemetry).flatMap((s) => Object.values(s));
  const ids = new Set(Object.keys(state.hosts));
  const physicalIds = new Set(sources.flatMap((s) => s.host ? [s.host] : []));
  for (const runner of Object.values(state.runners)) {
    ids.add(runner.id); physicalIds.add(runner.id);
    for (const cell of runner.current?.cells ?? []) {
      if (cell.factors.sender) ids.add(cell.factors.sender);
      if (cell.factors.receiver) ids.add(cell.factors.receiver);
    }
  }
  // Storage aliases in this adapter use physical-host + suffix. Prefer an exact
  // telemetry host, so a separately measured machine is never merged by prefix.
  const physical = Object.fromEntries([...ids].map((id) => [id, physicalIds.has(id) ? id
    : [...physicalIds].sort((a, b) => b.length - a.length).find((h) => id.startsWith(`${h}-`)) ?? id]));
  const read = (source: Telemetry | undefined, metric: string) => connected ? liveReading(source, metric, now) : missing('Feed disconnected');
  const hosts = [...new Set(Object.values(physical))].sort().map((id): LabHost => {
    const sensors = sources.filter((s) => s.host === id && s.definitions.cpuBusy)
      .sort((a, b) => (b.points.at(-1)?.utc ?? 0) - (a.points.at(-1)?.utc ?? 0))[0];
    const diskSources = new Map<string, Telemetry>();
    for (const s of sources.filter((s) => s.host === id && s.definitions.diskWriteRate)) {
      const old = diskSources.get(s.source);
      if (!old || (s.points.at(-1)?.utc ?? 0) > (old.points.at(-1)?.utc ?? 0)) diskSources.set(s.source, s);
    }
    const host = state.hosts[id] ?? Object.values(state.runners).find((r) => r.host?.id === id)?.host;
    return { id, endpoints: [...ids].filter((key) => physical[key] === id),
      reachable: connected && !!host?.reachable && now - host.utc < 30,
      cpu: read(sensors, 'cpuBusy'), temperature: read(sensors, 'temperature'), dirty: read(sensors, 'dirtyBytes'),
      disks: [...diskSources.values()].map((s) => ({ id: s.source, label: s.label ?? s.source, reading: read(s, 'diskWriteRate') })) };
  });
  const links: LabLink[] = [];
  for (const runner of Object.values(state.runners)) {
    const job = runner.current;
    if (!job) continue;
    const cell = activeCell(job);
    const pairs = job.cells.filter((c) => c.factors.sender && c.factors.receiver);
    const topology = cell ?? pairs[0];
    if (!topology) continue;
    const sender = topology.factors.sender, receiver = topology.factors.receiver;
    const network = Object.values(state.telemetry[runner.id] ?? {}).filter((s) => s.definitions.networkRate)
      .sort((a, b) => (read(b, 'networkRate').value ?? -1) - (read(a, 'networkRate').value ?? -1))[0];
    const driver = physical[network?.host ?? runner.id];
    const from = physical[sender], to = physical[receiver];
    const active = connected && runner.reachable && now - runner.utc < 30 && runner.state === 'running' && job.state === 'running' && !!cell;
    const directional = driver === from || driver === to;
    const forward = read(network, driver === from ? 'sendRate' : 'receiveRate');
    const reverse = read(network, driver === from ? 'receiveRate' : 'sendRate');
    const inactive = missing(!active ? 'Waiting for an active transfer cell' : 'Interface endpoint is unknown');
    const tail = cell && job.detail?.slice(cell.id.length).match(/^ block \d+ attempt \d+ (.+)$/)?.[1];
    links.push({ id: runner.id, runner, job, cell, sender, receiver, from, to,
      interface: network?.label ?? network?.source ?? null, capacity: network?.linkRate.value ?? null,
      forward: active && directional ? forward : inactive, reverse: active && directional ? reverse : inactive,
      traffic: read(network, 'networkRate'), active, arm: tail || null });
  }
  return { hosts, links, physical };
}
