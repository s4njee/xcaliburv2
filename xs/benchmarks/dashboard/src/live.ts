// The live feed: one WebSocket to server/index.mjs, reconnecting with backoff,
// holding the latest state and telling subscribers when it changes.
import type { DashEvent, State } from '../schema/model';
import { validateEnvelope } from '../schema/validate.mjs';

type Listener = (state: State, changed: { kind: string; key?: string }) => void;
type Status = 'connecting' | 'live' | 'reconnecting' | 'invalid data';

// A healthy feed sends several messages a second. This much silence means the socket is
// half-open (the peer vanished without a close frame, which the browser cannot detect), so
// the watchdog drops it and reconnects rather than leaving the charts frozen.
const STALE_MS = 25_000;

export class Live {
  state: State = { schemaVersion: 1, site: null, runners: {}, hosts: {}, results: [], runs: [], events: [], telemetry: {}, started: 0 };
  status: Status = 'connecting';
  lastMessage = 0;
  private listeners = new Set<Listener>();
  private statusListeners = new Set<(status: Status) => void>();
  private eventListeners = new Set<(event: DashEvent) => void>();
  private socket: WebSocket | null = null;
  private retry = 0;
  private closed = false;
  private watchdog: number | null = null;

  connect(): void {
    const url = `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/ws/v1`;
    const socket = new WebSocket(url);
    this.socket = socket;
    socket.addEventListener('open', () => {
      this.retry = 0;
      this.lastMessage = Date.now();
      this.setStatus('live');
      this.armWatchdog();
    });
    socket.addEventListener('message', (message) => {
      try { this.receive(JSON.parse(message.data)); }
      catch (error) { this.setStatus('invalid data'); console.error('Dashboard feed rejected:', error); }
    });
    socket.addEventListener('close', () => {
      this.disarmWatchdog();
      if (this.closed) return;
      this.setStatus('reconnecting');
      const delay = Math.min(15000, 500 * 2 ** this.retry++);
      setTimeout(() => this.connect(), delay);
    });
  }

  close(): void {
    this.closed = true;
    this.socket?.close();
  }

  onChange(listener: Listener): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  onStatus(listener: (status: Status) => void): () => void {
    this.statusListeners.add(listener);
    listener(this.status);
    return () => this.statusListeners.delete(listener);
  }

  onEvent(listener: (event: DashEvent) => void): () => void {
    this.eventListeners.add(listener);
    return () => this.eventListeners.delete(listener);
  }

  private armWatchdog(): void {
    this.disarmWatchdog();
    this.watchdog = window.setInterval(() => {
      if (Date.now() - this.lastMessage > STALE_MS) this.socket?.close();
    }, 5000);
  }

  private disarmWatchdog(): void {
    if (this.watchdog !== null) { window.clearInterval(this.watchdog); this.watchdog = null; }
  }

  private setStatus(status: Status): void {
    this.status = status;
    for (const listener of this.statusListeners) listener(status);
  }

  private notify(kind: string, key?: string): void {
    this.lastMessage = Date.now();
    for (const listener of this.listeners) listener(this.state, { kind, key });
  }

  private receive(value: unknown): void {
    const payload = validateEnvelope(value);
    this.setStatus('live');
    if (payload.type === 'state') {
      this.state = payload.state;
      this.notify('all');
    } else if (payload.type === 'event') {
      this.state.events.unshift(payload.event);
      this.state.events.length = Math.min(this.state.events.length, 200);
      for (const listener of this.eventListeners) listener(payload.event);
      this.notify('event');
    } else if (payload.type === 'update') {
      const message = payload.message;
      if (message.type === 'site') this.state.site = message.site;
      else if (message.type === 'runner') this.state.runners[message.runner.id] = message.runner;
      else if (message.type === 'host') this.state.hosts[message.host.id] = message.host;
      else if (message.type === 'results') this.state.results = message.experiments;
      else if (message.type === 'runs') this.state.runs = message.runs;
      else if (message.type === 'telemetry') (this.state.telemetry[message.series.runner] ??= {})[message.series.source] = message.series;
      else if (message.type === 'trees') this.state.trees = message.trees;
      const key = message.type === 'runner' ? message.runner.id : message.type === 'host' ? message.host.id : message.type === 'telemetry' ? message.series.runner : undefined;
      this.notify(message.type, key);
    }
  }
}
