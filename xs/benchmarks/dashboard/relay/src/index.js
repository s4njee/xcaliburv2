// xs bench dashboard relay, at dashboard.mk7s.dev.
//
// The Mac's dashboard server pushes state to POST /ingest, signed with a shared
// secret; nothing here can reach the Mac or any lab host. Browsers get the built
// page and a WebSocket fed from one Durable Object, and only with a valid
// Cloudflare Access login, which this Worker verifies itself as well: if Access
// is not configured, every browser request is refused.
import { pack, storageDocument, unpack } from '../../schema/codec.mjs';
import { validateEnvelope, validateExperiment, validateRun, validateState } from '../../schema/validate.mjs';

const MAX_BODY = 4 << 20;          // bytes accepted per push
const MAX_SKEW_MS = 120_000;       // a signed push older or newer than this is refused
const SPEED_HISTORY = 90;
const MAX_VIEWERS = 200;           // open WebSockets at once; more are turned away
const ANALYSIS_ID = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/;
const RUN_KEY = /^[A-Za-z0-9_-]+\/[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/;

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (url.pathname === '/ingest') return ingest(request, env);
    // PUBLIC_READ makes the page and its feed readable by anyone; pushes stay signed either way.
    if (env.PUBLIC_READ !== 'true') {
      const denied = await checkAccess(request, env);
      if (denied) return denied;
    } else if (!['GET', 'HEAD'].includes(request.method)) return text(405, 'read-only');
    // A connected Durable Object can retain its previous API code across a
    // deployment. Read the report from its existing snapshot endpoint as well.
    if (url.pathname === '/api/analysis') {
      const hub = env.HUB.get(env.HUB.idFromName('lab'));
      const response = await hub.fetch(new Request(new URL('/api/state', request.url), { method: 'GET' }));
      if (!response.ok) return response;
      const state = await response.json();
      const id = url.searchParams.get('window');
      if (id) {
        if (!ANALYSIS_ID.test(id)) return json(400, { error: 'Invalid analysis window.' });
        const inline = state.analysis?.reports?.find(report => report.id === id);
        if (inline) return json(200, inline);
        const archive = env.HUB.get(env.HUB.idFromName('analysis-archive'));
        return archive.fetch(new Request(new URL(`/api/analysis/report?window=${encodeURIComponent(id)}`, request.url)));
      }
      return json(200, state.analysis || { model: 'claude-fable-5-1', intervalHours: 24, reports: [], error: null, nextAt: null });
    }
    if (['/ws', '/ws/v1'].includes(url.pathname) || url.pathname.startsWith('/api/')) {
      const hub = env.HUB.get(env.HUB.idFromName('lab'));
      return hub.fetch(request);
    }
    const response = await env.ASSETS.fetch(request);
    return secure(response);
  },
};

// --- the Mac's pushes --------------------------------------------------------------

async function ingest(request, env) {
  if (request.method !== 'POST') return text(405, 'POST only');
  if (!env.INGEST_SECRET) return text(503, 'ingest secret not configured');
  const length = Number(request.headers.get('content-length') || 0);
  if (length > MAX_BODY) return text(413, 'too large');
  const stamp = request.headers.get('x-timestamp') || '';
  const signature = request.headers.get('x-signature') || '';
  if (!/^\d{13}$/.test(stamp) || Math.abs(Date.now() - Number(stamp)) > MAX_SKEW_MS) return text(401, 'stale');
  const body = await request.text();
  if (body.length > MAX_BODY) return text(413, 'too large');
  const expected = await hmac(env.INGEST_SECRET, `${stamp}.${body}`);
  if (!timingSafeEqual(expected, signature)) return text(401, 'bad signature');
  let archiveOnly = false;
  try {
    const messages = JSON.parse(body).messages;
    archiveOnly = Array.isArray(messages) && messages.length > 0 && messages.every(message => message.type === 'analysis-report');
  } catch { /* the hub rejects malformed JSON */ }
  // Archive documents live separately from the long-lived live-feed object.
  const hub = env.HUB.get(env.HUB.idFromName(archiveOnly ? 'analysis-archive' : 'lab'));
  return hub.fetch('https://hub/ingest', { method: 'POST', body });
}

async function hmac(secret, message) {
  const key = await crypto.subtle.importKey('raw', new TextEncoder().encode(secret), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
  const signature = await crypto.subtle.sign('HMAC', key, new TextEncoder().encode(message));
  return [...new Uint8Array(signature)].map((b) => b.toString(16).padStart(2, '0')).join('');
}

function timingSafeEqual(a, b) {
  if (typeof a !== 'string' || typeof b !== 'string' || a.length !== b.length) return false;
  let difference = 0;
  for (let i = 0; i < a.length; i++) difference |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return difference === 0;
}

// --- Cloudflare Access, checked here as well as at the edge ------------------------

let jwks = { keys: null, fetched: 0 };

async function checkAccess(request, env) {
  if (!env.ACCESS_TEAM_DOMAIN || !env.ACCESS_AUD) return text(503, 'Access is not configured for this dashboard.');
  const token = request.headers.get('cf-access-jwt-assertion') || cookie(request, 'CF_Authorization');
  if (!token) return text(403, 'Sign in through Cloudflare Access.');
  try {
    const claims = await verifyJwt(token, env);
    const audience = Array.isArray(claims.aud) ? claims.aud : [claims.aud];
    if (!audience.includes(env.ACCESS_AUD)) throw new Error('audience');
    if (claims.iss !== `https://${env.ACCESS_TEAM_DOMAIN}`) throw new Error('issuer');
    if (!claims.exp || claims.exp * 1000 < Date.now()) throw new Error('expired');
    return null;
  } catch {
    return text(403, 'Sign in through Cloudflare Access.');
  }
}

function cookie(request, name) {
  const header = request.headers.get('cookie') || '';
  const match = header.split(/;\s*/).find((part) => part.startsWith(`${name}=`));
  return match ? decodeURIComponent(match.slice(name.length + 1)) : null;
}

function base64url(input) {
  const padded = input.replace(/-/g, '+').replace(/_/g, '/') + '==='.slice((input.length + 3) % 4);
  return Uint8Array.from(atob(padded), (c) => c.charCodeAt(0));
}

async function verifyJwt(token, env) {
  const [headerPart, payloadPart, signaturePart] = token.split('.');
  if (!signaturePart) throw new Error('malformed');
  const header = JSON.parse(new TextDecoder().decode(base64url(headerPart)));
  if (header.alg !== 'RS256') throw new Error('algorithm');
  if (!jwks.keys || Date.now() - jwks.fetched > 3_600_000) {
    const response = await fetch(`https://${env.ACCESS_TEAM_DOMAIN}/cdn-cgi/access/certs`);
    jwks = { keys: (await response.json()).keys, fetched: Date.now() };
  }
  const jwk = jwks.keys.find((key) => key.kid === header.kid);
  if (!jwk) throw new Error('unknown key');
  const key = await crypto.subtle.importKey('jwk', jwk, { name: 'RSASSA-PKCS1-v1_5', hash: 'SHA-256' }, false, ['verify']);
  const valid = await crypto.subtle.verify('RSASSA-PKCS1-v1_5', key, base64url(signaturePart),
    new TextEncoder().encode(`${headerPart}.${payloadPart}`));
  if (!valid) throw new Error('signature');
  return JSON.parse(new TextDecoder().decode(base64url(payloadPart)));
}

function text(status, body) {
  return secure(new Response(body, { status, headers: { 'content-type': 'text/plain; charset=utf-8', 'cache-control': 'no-store' } }));
}

function secure(response) {
  const headers = new Headers(response.headers);
  headers.set('x-content-type-options', 'nosniff');
  headers.set('referrer-policy', 'no-referrer');
  headers.set('x-frame-options', 'DENY');
  headers.set('content-security-policy',
    "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; "
    + "font-src 'self' data: blob:; connect-src 'self' wss: data: blob:; worker-src 'self' blob:; frame-ancestors 'none'; base-uri 'none'");
  return new Response(response.body, { status: response.status, statusText: response.statusText, headers, webSocket: response.webSocket });
}

// --- the hub: latest state, fanned out to browsers ---------------------------------

export class Hub {
  constructor(ctx, env) {
    this.ctx = ctx;
    this.env = env;
    this.state = null;
    this.ready = ctx.blockConcurrencyWhile(async () => {
      const saved = await ctx.storage.get('state');
      this.state = (saved?.encoding ? await unpack(saved) : saved) || { site: null, config: null, runners: {}, hosts: {}, results: [], runs: [], events: [], speed: {}, link: {}, started: Date.now() / 1000 };
    });
    this.dirty = false;
    // A restarted hub serves its stored copy, which may be older than the source's site and trees.
    // Until a full snapshot arrives it asks for one on every acknowledgement.
    this.needsSnapshot = true;
    // The latest documents, also kept in memory: storage writes are a daily quota, and when it runs out
    // a put fails, but the page must still show what arrived since.
    this.docs = new Map();
  }

  // Store a document, and remember it here whether or not storage accepts the write.
  async keep(key, value) {
    this.docs.delete(key);
    this.docs.set(key, value);
    if (this.docs.size > 400) this.docs.delete(this.docs.keys().next().value);
    try { await this.ctx.storage.put(key, value); return true; }
    catch (error) { console.warn(`storage put ${key}: ${error.message}`); this.unsaved = true; return false; }
  }

  async recall(key) {
    if (this.docs.has(key)) return this.docs.get(key);
    try { return await this.ctx.storage.get(key); } catch { return null; }
  }

  async fetch(request) {
    await this.ready;
    const url = new URL(request.url);
    if (url.pathname === '/ingest') return this.ingest(await request.text());
    if (['/ws', '/ws/v1'].includes(url.pathname)) {
      if (request.headers.get('upgrade') !== 'websocket') return new Response('expected a WebSocket', { status: 426 });
      if (this.ctx.getWebSockets().length >= MAX_VIEWERS) return new Response('too many viewers', { status: 503 });
      const [client, server] = Object.values(new WebSocketPair());
      const canonical = url.pathname === '/ws/v1';
      if (canonical && !this.state.model) return json(503, { error: 'schema-v1 feed has not arrived from the lab' });
      this.ctx.acceptWebSocket(server);
      server.serializeAttachment({ canonical });
      server.send(JSON.stringify(canonical ? { schemaVersion: 1, type: 'state', state: validateState(this.state.model) } : { type: 'state', state: this.state }));
      return new Response(null, { status: 101, webSocket: client });
    }
    if (url.pathname === '/api/analysis/report') {
      const id = url.searchParams.get('window') || '';
      const report = ANALYSIS_ID.test(id) ? await this.recall(`analysis-report:${id}`) : null;
      return report ? json(200, await unpack(report)) : json(404, { error: 'No analysis for this window.' });
    }
    if (url.pathname === '/api/analysis') return json(200, this.state.analysis || { model: 'claude-fable-5-1', intervalHours: 24, reports: [], error: null, nextAt: null });
    if (url.pathname === '/api/state') return json(200, this.state);
    if (url.pathname === '/api/v1/state') return this.state.model ? json(200, validateState(this.state.model)) : json(503, { error: 'schema-v1 feed has not arrived from the lab' });
    if (url.pathname === '/api/v1/run' || url.pathname === '/api/v1/experiment') {
      const run = url.pathname.endsWith('/run');
      const key = run ? url.searchParams.get('key') || '' : `${url.searchParams.get('group')}/${url.searchParams.get('name')}`;
      const valid = run ? RUN_KEY.test(key) : /^[A-Za-z0-9_-]+\/[A-Za-z0-9_.-]+$/.test(key);
      const stored = valid ? await this.recall(`${run ? 'run-model' : 'experiment-model'}:${key}`) : null;
      if (!stored) return json(404, { error: 'schema document has not arrived from the lab' });
      try { const detail = await unpack(stored); return json(200, run ? validateRun(detail) : validateExperiment(detail)); }
      catch { return json(422, { error: 'stored document failed schema validation' }); }
    }
    if (url.pathname === '/api/run') {
      const key = url.searchParams.get('key') || '';
      const detail = RUN_KEY.test(key) ? await this.recall(`run:${key}`) : null;
      return detail ? json(200, detail) : json(404, { error: 'no such run' });
    }
    if (url.pathname === '/api/experiment') {
      const key = `experiment:${url.searchParams.get('group')}/${url.searchParams.get('name')}`;
      const detail = await this.recall(key);
      return detail ? json(200, detail) : json(404, { error: 'no such analysed experiment' });
    }
    return new Response('not found', { status: 404 });
  }

  // Browsers only listen; one that sends anything is disconnected.
  webSocketMessage(ws) { try { ws.close(1008, 'read-only'); } catch {} }
  webSocketClose(ws) { try { ws.close(); } catch {} }

  async ingest(body) {
    let batch;
    try { batch = JSON.parse(body); } catch { return new Response('bad json', { status: 400 }); }
    // Validate the whole incoming batch before applying any state or storage writes.
    try {
      if (!batch || !Array.isArray(batch.messages)) throw new Error('expected messages');
      for (const payload of batch.messages) {
        if (!payload || typeof payload !== 'object') throw new Error('expected payload');
        if (payload.type === 'state' && payload.state?.model) validateState(payload.state.model);
        if (payload.model) {
          validateEnvelope(payload.model);
          if (payload.model.type !== payload.type) throw new Error('envelope type disagrees with payload');
        }
        if (payload.type === 'analysis-report') {
          const report = await unpack(payload.detail);
          if (!ANALYSIS_ID.test(payload.key || '') || report?.id !== payload.key) throw new Error('Invalid analysis report');
        }
        if (['run-model', 'experiment-model'].includes(payload.type)) {
          const run = payload.type === 'run-model';
          if (typeof payload.key !== 'string' || !(run ? RUN_KEY : /^[A-Za-z0-9_-]+\/[A-Za-z0-9_.-]+$/).test(payload.key)) throw new Error('invalid document key');
          const detail = await unpack(payload.detail);
          if (run) validateRun(detail); else validateExperiment(detail);
          if ((run ? detail.key : `${detail.group}/${detail.name}`) !== payload.key) throw new Error('document key disagrees with content');
        }
      }
    } catch {
      return json(400, { error: 'invalid schema payload' });
    }
    const outgoing = [];
    for (const payload of batch.messages || []) {
      if (payload.type === 'state') {
        if (payload.state.model) validateState(payload.state.model);
        this.needsSnapshot = false;
        this.state = { ...payload.state, speed: payload.state.speed || this.state.speed || {}, link: payload.state.link || this.state.link || {} };
        outgoing.push(payload);
      } else if (payload.type === 'analysis-report') {
        await this.keep(`analysis-report:${payload.key}`, storageDocument(payload.detail));
      } else if (payload.type === 'analysis') {
        this.state.analysis = payload.detail;
      } else if (payload.type === 'update') {
        this.apply(payload.message);
        if (payload.model) this.applyModel(validateEnvelope(payload.model));
        outgoing.push(payload);
      } else if (payload.type === 'event') {
        this.state.events.unshift(payload.event);
        this.state.events.length = Math.min(this.state.events.length, 200);
        outgoing.push(payload);
        if (payload.model) this.applyModel(validateEnvelope(payload.model));
      } else if (payload.type === 'experiment' && typeof payload.key === 'string' && /^[A-Za-z0-9_-]+\/[A-Za-z0-9_.-]+$/.test(payload.key)) {
        await this.keep(`experiment:${payload.key}`, payload.detail);
      } else if (payload.type === 'run' && typeof payload.key === 'string' && RUN_KEY.test(payload.key)) {
        await this.keep(`run:${payload.key}`, payload.detail);
      } else if (['run-model', 'experiment-model'].includes(payload.type) && typeof payload.key === 'string') {
        const valid = payload.type === 'run-model' ? RUN_KEY.test(payload.key) : /^[A-Za-z0-9_-]+\/[A-Za-z0-9_.-]+$/.test(payload.key);
        if (!valid) return json(400, { error: 'invalid document key' });
        await this.keep(`${payload.type}:${payload.key}`, storageDocument(payload.detail));
      }
    }
    const sockets = this.ctx.getWebSockets();
    for (const payload of outgoing) {
      for (const socket of sockets) {
        try {
          const model = payload.type === 'state' && payload.state.model ? { schemaVersion: 1, type: 'state', state: payload.state.model } : payload.model;
          if (socket.deserializeAttachment?.()?.canonical) { if (model) socket.send(JSON.stringify(model)); }
          else socket.send(JSON.stringify(payload));
        } catch {}
      }
    }
    // Keep a copy for a fresh Durable Object, at most every half hour: storage writes are a daily quota,
    // and a restarted hub asks the source for a full snapshot anyway (x-dashboard-needs-snapshot).
    if (!this.dirty) {
      this.dirty = true;
      try { await this.ctx.storage.setAlarm(Date.now() + 30 * 60_000); } catch (error) { this.dirty = false; console.warn(`storage alarm: ${error.message}`); }
    }
    // A document that storage refused is held in memory only: the source keeps it as not yet pushed.
    const unsaved = this.unsaved;
    this.unsaved = false;
    return new Response('ok', { headers: { 'x-dashboard-schema': '1', 'x-dashboard-live-metrics': '1', 'x-dashboard-analysis-archive': '1',
      ...(this.needsSnapshot ? { 'x-dashboard-needs-snapshot': '1' } : {}), ...(unsaved ? { 'x-dashboard-unsaved': '1' } : {}) } });
  }

  applyModel(payload) {
    if (payload.type === 'state') { this.state.model = payload.state; return; }
    const state = this.state.model;
    if (!state) return;
    if (payload.type === 'event') { state.events.unshift(payload.event); state.events.length = Math.min(state.events.length, 200); return; }
    const m = payload.message;
    if (m.type === 'site') state.site = m.site;
    else if (m.type === 'runner') state.runners[m.runner.id] = m.runner;
    else if (m.type === 'host') state.hosts[m.host.id] = m.host;
    else if (m.type === 'results') state.results = m.experiments;
    else if (m.type === 'runs') state.runs = m.runs;
    else if (m.type === 'telemetry') (state.telemetry[m.series.runner] ??= {})[m.series.source] = m.series;
    else if (m.type === 'trees') state.trees = m.trees;
  }

  apply(message) {
    const state = this.state;
    if (message.type === 'site') state.site = message.site;
    else if (message.type === 'config') state.config = message;
    else if (message.type === 'runner') state.runners[message.driver] = message;
    else if (message.type === 'host') state.hosts[message.host] = message;
    else if (message.type === 'results') state.results = message.experiments;
    else if (message.type === 'runs') state.runs = message.runs;
    else if (message.type === 'telemetry') {
      const series = message.series;
      ((state.telemetry ??= {})[series.runner] ??= {})[series.source] = series;
    }
    else if (message.type === 'speed') {
      const driver = (state.speed[message.driver] ??= {});
      const series = (driver[message.iface] ??= []);
      series.push([message.utc, message.rx_bps, message.tx_bps]);
      if (series.length > SPEED_HISTORY) series.splice(0, series.length - SPEED_HISTORY);
      if (message.link_mbps) ((state.link ??= {})[message.driver] ??= {})[message.iface] = message.link_mbps;
    }
  }

  async alarm() {
    this.dirty = false;
    try { await this.ctx.storage.put('state', storageDocument(await pack(this.state))); }
    catch (error) { console.warn(`storage put state: ${error.message}`); }
  }
}

function json(status, body) {
  return new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json', 'cache-control': 'no-store' } });
}
