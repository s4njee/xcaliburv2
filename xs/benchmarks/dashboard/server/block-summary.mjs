// The latest finished block of each runner's current experiment, in numbers and in words.
//
// A block is one ordering of every arm on one cell; it is finished when each arm has a sample.
// Its numbers come straight from the runner's snapshot and are always shown. When an Anthropic
// API key is configured, Claude writes two or three plain sentences from those numbers (and only
// those) for the runner card; without one, or if a call fails, the numbers stand alone. Every
// result is also kept in experiment-results.md at the repository root, newest experiment first,
// one section per experiment holding its latest block.
//
// Credentials: ~/.config/xsdash/anthropic.json, {"api_key": "sk-ant-...", "model": "..."} (mode
// 600; "model" is optional), else whatever the SDK finds itself (ANTHROPIC_API_KEY, or an
// `ant auth login` profile). The key never leaves this machine and is never logged.
import Anthropic from '@anthropic-ai/sdk';
import { mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join } from 'node:path';

const DEFAULT_MODEL = 'claude-sonnet-5-5';
const MIN_INTERVAL_MS = 90_000; // at most one summary per runner this often; the latest block wins
const FALLBACK_MODELS = new Set(['claude-opus-5-5', 'claude-opus-5', 'claude-fable-5-1', 'claude-sonnet-5-5']);
const MODEL_NAMES = { 'claude-opus-5-5': 'Claude Opus 5.5', 'claude-sonnet-5-5': 'Claude Sonnet 5.5', 'claude-haiku-5-5': 'Claude Haiku 5.5',
  'claude-fable-5-1': 'Claude Fable 5.1', 'claude-opus-5': 'Claude Opus 5' };

const SYSTEM = `You summarize one block of a file-transfer benchmark for a public research dashboard.
A block runs every arm (a tool or a setting) once on one cell (a corpus copied in one direction).
The control arm is the baseline; "speed" is the control's time divided by the arm's time, so 1.50x
means 50% faster than the control and 0.80x means slower.

Write at most three plain sentences, under 80 words in all; no markdown, no lists, no headings:
- what this block showed: which arm was fastest and by how much against the control, in numbers;
- how it fits the running picture for this cell (the cumulative ratios and how many blocks they
  rest on), saying plainly when the evidence is still thin (fewer than three blocks);
- if it bears on the experiment's question, say how, without overstating it.
Use only the numbers given. Do not guess at causes the numbers do not show. Round sensibly.`;

function readJson(path) {
  try { return JSON.parse(readFileSync(path, 'utf8')); } catch { return null; }
}

function writeAtomic(path, text) {
  mkdirSync(dirname(path), { recursive: true });
  const temporary = `${path}.tmp`;
  writeFileSync(temporary, text);
  renameSync(temporary, path);
}

const fixed = (x, places = 2) => (x == null || !isFinite(x) ? null : Number(x.toFixed(places)));
const times = (x) => `${x >= 10 ? x.toFixed(1) : x.toFixed(2)}×`;
const secondsText = (s) => (s < 1 ? `${(s * 1000).toFixed(0)} ms` : `${s.toFixed(s < 10 ? 2 : 1)} s`);

// The most recent block of `current` (a runner snapshot's current run) with a sample from every arm.
export function latestBlock(current) {
  const arms = current?.plan?.arms || [];
  if (!arms.length || !current.samples?.length) return null;
  const groups = new Map();
  for (const sample of current.samples) {
    const key = `${sample.cell}|${sample.block}|${sample.attempt}`;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(sample);
  }
  let found = null;
  for (const [key, samples] of groups) {
    const present = new Set(samples.map((s) => s.arm));
    if (!arms.every((arm) => present.has(arm))) continue;
    const utc = Math.max(...samples.map((s) => Date.parse(s.utc) || 0));
    if (!found || utc > found.utc) found = { key, samples, utc };
  }
  if (!found) return null;
  const control = current.plan.control;
  const [first] = found.samples;
  const byArm = new Map(found.samples.map((s) => [s.arm, s]));
  const base = byArm.get(control);
  const arm = (name) => {
    const s = byArm.get(name);
    return { arm: name, control: name === control, valid: !!s.valid, void: s.valid ? null : s.void,
      seconds: fixed(s.seconds, 3), gbps: fixed(s.gbps, 3), files_per_s: s.seconds && s.corpus_files ? Math.round(s.corpus_files / s.seconds) : null,
      speed: base?.valid && s.valid && s.seconds ? fixed(base.seconds / s.seconds) : null };
  };
  const cumulative = (current.progress || []).find((c) => c.cell === first.cell);
  return {
    run: current.run, experiment: current.plan.experiment, key: found.key, utc: found.utc / 1000,
    cell: first.cell, factors: first.factors || {}, block: first.block, attempt: first.attempt, control,
    primary: current.plan.primary || 'durable_s',
    arms: current.plan.arms.map(arm),
    soFar: cumulative ? Object.entries(cumulative.arms).filter(([name, v]) => name !== control && v.ratio)
      .map(([name, v]) => ({ arm: name, speed: fixed(1 / v.ratio), blocks: v.pairs })) : [],
  };
}

// One line of numbers: the measurement itself, shown with or without a summary.
export function numbersLine(block) {
  return block.arms.map((a) => !a.valid ? `${a.arm} void`
    : `${a.arm} ${secondsText(a.seconds)}${a.control ? ' (control)' : a.speed ? `, ${times(a.speed)}` : ''}`).join(' · ');
}

function cellText(block) {
  const f = block.factors;
  return [f.corpus, f.scenario, f.sender && f.receiver ? `${f.sender}→${f.receiver}` : null, f.cache && f.cache !== 'warm' ? `${f.cache} cache` : null]
    .filter(Boolean).join(', ') || block.cell;
}

export function createBlockSummaries({ markdownFile, stateFile, questionOf, onChange, log = console }) {
  const settings = readJson(join(homedir(), '.config', 'xsdash', 'anthropic.json')) || {};
  const model = typeof settings.model === 'string' && settings.model ? settings.model : DEFAULT_MODEL;
  let client = null, disabled = false;
  try { client = settings.api_key ? new Anthropic({ apiKey: settings.api_key }) : new Anthropic(); }
  catch { disabled = true; } // no credentials anywhere: numbers only
  const saved = readJson(stateFile) || { experiments: {} };
  const latest = new Map(); // driver -> block result for the runner's current run
  const timers = new Map(), lastCall = new Map();

  function writeMarkdown() {
    const entries = Object.values(saved.experiments).sort((a, b) => b.utc - a.utc);
    const sections = entries.map((e) => {
      const when = new Date(e.utc * 1000).toISOString().slice(0, 16).replace('T', ' ');
      const rows = e.arms.map((a) => `| ${a.arm}${a.control ? ' (control)' : ''} | ${a.valid ? secondsText(a.seconds) : `void: ${a.void ?? ''}`} | ${a.gbps ?? '—'} | ${a.files_per_s?.toLocaleString('en-US') ?? '—'} | ${a.control ? '1×' : a.speed ? times(a.speed) : '—'} |`);
      const soFar = e.soFar.length ? `\n**So far in this cell:** ${e.soFar.map((s) => `${s.arm} ${times(s.speed)} over ${s.blocks} block${s.blocks === 1 ? '' : 's'}`).join('; ')}.\n` : '';
      return `## ${e.experiment}

*${e.driver} · run ${e.run.slice(0, 16)} · block ${e.block} (attempt ${e.attempt}) · ${cellText(e)} · ${when} UTC*

${e.question ? `**Question:** ${e.question}\n\n` : ''}**Latest block:** ${e.summary || numbersLine(e)}${e.summary ? `\n\n*Summary by ${MODEL_NAMES[e.model] || e.model}, written from the numbers below.*` : ''}

| Arm | Time (${e.primary}) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
${rows.join('\n')}
${soFar}`;
    });
    writeAtomic(markdownFile, `# Experiment results

The latest finished block of each experiment, newest first, kept up to date by the dashboard server
(\`benchmarks/dashboard/server/block-summary.mjs\`) as blocks finish. The tables are the measurement;
the sentences above them are a summary written by Claude from those numbers alone.

${sections.join('\n')}`);
  }

  function remember(driver, result) {
    saved.experiments[result.experiment] = { ...result, driver };
    writeAtomic(stateFile, `${JSON.stringify(saved, null, 1)}\n`);
    writeMarkdown();
  }

  async function summarize(driver) {
    timers.delete(driver);
    const result = latest.get(driver);
    if (!result || result.summary || disabled || !client) return;
    lastCall.set(driver, Date.now());
    const payload = { experiment: result.experiment, question: result.question, cell: cellText(result), block: result.block,
      control: result.control, timeMetric: result.primary, arms: result.arms, soFarInThisCell: result.soFar };
    try {
      const response = await client.beta.messages.create({
        model,
        max_tokens: 4000,
        output_config: { effort: 'low' },
        ...(FALLBACK_MODELS.has(model) ? { betas: ['server-side-fallback-2026-07-01'], fallbacks: 'default' } : {}),
        system: SYSTEM,
        messages: [{ role: 'user', content: JSON.stringify(payload, null, 1) }],
      });
      if (response.stop_reason === 'refusal') return; // the numbers stand alone
      const text = response.content.filter((b) => b.type === 'text').map((b) => b.text).join(' ').replace(/\s+/g, ' ').trim();
      if (!text || latest.get(driver)?.key !== result.key || latest.get(driver)?.run !== result.run) return;
      const done = { ...result, summary: text, model: response.model || model };
      latest.set(driver, done);
      remember(driver, done);
      onChange(driver);
    } catch (error) {
      if (error instanceof Anthropic.AuthenticationError || error instanceof Anthropic.PermissionDeniedError) {
        disabled = true;
        log.error('block summaries: the Anthropic API rejected the credentials; showing numbers only');
      } else if (error instanceof Anthropic.RateLimitError) {
        schedule(driver, MIN_INTERVAL_MS); // try again with whatever block is latest then
      } else if (error instanceof Anthropic.APIError) {
        log.error(`block summaries: API error ${error.status}`);
      } else {
        log.error(`block summaries: ${error?.name || 'error'}`);
      }
    }
  }

  function schedule(driver, delay) {
    if (timers.has(driver)) return;
    timers.set(driver, setTimeout(() => void summarize(driver), delay));
  }

  return {
    // Each runner message: note a newly finished block and queue its summary.
    observe(driver, raw) {
      const block = latestBlock(raw?.snapshot?.current);
      if (!block) return;
      const known = latest.get(driver);
      if (known?.run === block.run && known?.key === block.key) return;
      const result = { ...block, question: questionOf(block.experiment), summary: null, model: null };
      latest.set(driver, result);
      remember(driver, result);
      if (!disabled && client) schedule(driver, Math.max(0, (lastCall.get(driver) || 0) + MIN_INTERVAL_MS - Date.now()));
    },
    // What the runner card shows for its current run.
    forRun(driver, run) {
      const result = latest.get(driver);
      if (!result || result.run !== run) return null;
      return { cell: cellText(result), block: result.block, attempt: result.attempt, utc: result.utc,
        numbers: numbersLine(result), summary: result.summary, by: result.summary ? MODEL_NAMES[result.model] || result.model : null,
        // For the card's chart: each arm's speed in this block, and its average so far in the cell.
        arms: result.arms.map((a) => ({ arm: a.arm, control: a.control, valid: a.valid, speed: a.control ? 1 : a.speed })),
        soFar: result.soFar };
    },
  };
}
