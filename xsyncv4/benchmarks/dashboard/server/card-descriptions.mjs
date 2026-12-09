// A short description under each runner card's title, written by Claude from what the runner is
// doing: the machines on its link, the experiment it is running, and the question that experiment
// answers in its decision tree. It is written again only when the run (or the runner's state)
// changes, kept in results/card-descriptions.json across restarts, and left out without an API
// key. Credentials as for block summaries: ~/.config/xsdash/anthropic.json, never logged.
import Anthropic from '@anthropic-ai/sdk';
import { mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join } from 'node:path';

const DEFAULT_MODEL = 'claude-sonnet-5-5';
const MIN_INTERVAL_MS = 60_000;
const FALLBACK_MODELS = new Set(['claude-opus-5-5', 'claude-opus-5', 'claude-fable-5-1', 'claude-sonnet-5-5']);
const MODEL_NAMES = { 'claude-opus-5-5': 'Claude Opus 5.5', 'claude-sonnet-5-5': 'Claude Sonnet 5.5', 'claude-haiku-5-5': 'Claude Haiku 5.5',
  'claude-fable-5-1': 'Claude Fable 5.1', 'claude-opus-5': 'Claude Opus 5' };

const SYSTEM = `You write the one-line description under a card on a public dashboard for a file-transfer
benchmark lab. Each card is one pair of machines joined by one network link, running one experiment at a time.
Write two plain sentences, 45 words at most in all; no markdown, no lists:
- first, the pair and the link in everyday words (which machines, what kind of connection and how fast);
- second, what it is testing right now and why, from the experiment's question; or, if it is idle or paused, say so.
Use only the facts given. Do not invent numbers, results or hardware.`;

function readJson(path) {
  try { return JSON.parse(readFileSync(path, 'utf8')); } catch { return null; }
}

function writeAtomic(path, text) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(`${path}.tmp`, text);
  renameSync(`${path}.tmp`, path);
}

export function createCardDescriptions({ stateFile, context, onChange, log = console }) {
  const settings = readJson(join(homedir(), '.config', 'xsdash', 'anthropic.json')) || {};
  const model = typeof settings.model === 'string' && settings.model ? settings.model : DEFAULT_MODEL;
  let client = null, disabled = false;
  try { client = settings.api_key ? new Anthropic({ apiKey: settings.api_key }) : new Anthropic(); }
  catch { disabled = true; }
  const saved = readJson(stateFile) || { cards: {} }; // driver -> { key, text, model }
  const pending = new Map(), timers = new Map(), lastCall = new Map();

  async function write(driver) {
    timers.delete(driver);
    const job = pending.get(driver);
    if (!job || disabled || !client) return;
    pending.delete(driver);
    lastCall.set(driver, Date.now());
    try {
      const response = await client.beta.messages.create({
        model,
        max_tokens: 2000,
        output_config: { effort: 'low' },
        ...(FALLBACK_MODELS.has(model) ? { betas: ['server-side-fallback-2026-07-01'], fallbacks: 'default' } : {}),
        system: SYSTEM,
        messages: [{ role: 'user', content: JSON.stringify(job.facts, null, 1) }],
      });
      if (response.stop_reason === 'refusal') return;
      const text = response.content.filter((b) => b.type === 'text').map((b) => b.text).join(' ').replace(/\s+/g, ' ').trim();
      if (!text) return;
      saved.cards[driver] = { key: job.key, text, model: response.model || model };
      writeAtomic(stateFile, `${JSON.stringify(saved, null, 1)}\n`);
      onChange(driver);
    } catch (error) {
      if (error instanceof Anthropic.AuthenticationError || error instanceof Anthropic.PermissionDeniedError) {
        disabled = true;
        log.error('card descriptions: the Anthropic API rejected the credentials; cards keep their titles only');
      } else if (error instanceof Anthropic.RateLimitError) {
        pending.set(driver, job);
        schedule(driver, MIN_INTERVAL_MS);
      } else {
        log.error(`card descriptions: ${error instanceof Anthropic.APIError ? `API error ${error.status}` : error?.name || 'error'}`);
      }
    }
  }

  function schedule(driver, delay) {
    if (timers.has(driver)) return;
    timers.set(driver, setTimeout(() => void write(driver), delay));
  }

  return {
    // Each runner message: if what the card should say has changed, queue a new description.
    observe(driver, raw) {
      const facts = context(driver, raw);
      if (!facts) return;
      const key = JSON.stringify([facts.state, facts.link, facts.experiment?.id]);
      if (saved.cards[driver]?.key === key || pending.get(driver)?.key === key) return;
      pending.set(driver, { key, facts });
      if (!disabled && client) schedule(driver, Math.max(2_000, (lastCall.get(driver) || 0) + MIN_INTERVAL_MS - Date.now()));
    },
    forDriver(driver) {
      const card = saved.cards[driver];
      return card ? { text: card.text, by: MODEL_NAMES[card.model] || card.model } : null;
    },
  };
}
