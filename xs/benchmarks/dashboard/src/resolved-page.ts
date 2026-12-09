// The Resolved Questions page: the generated entries (resolved.ts) drawn as the record's flat
// typographic cards. The last sentence of each entry is the change it argues for, so it is lifted
// out of the paragraph and given the accent rule.
import { esc, runName } from './format';
import { resolvedQuestions } from './resolved';
import { linkName } from './site';
import type { ResolvedQuestion, State } from '../schema/model';

const day = (utc: number | null): string => (utc === null ? 'no date recorded'
  : new Date(utc * 1000).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' }));

const listing = (items: string[]): string => (items.length <= 1 ? items[0] ?? '' : `${items.slice(0, -1).join(', ')} and ${items[items.length - 1]}`);

// A run id is "<utc>-<experiment>", so the link shows the timestamp and the line shows the name once.
const runLabel = (entry: ResolvedQuestion): string => entry.run.endsWith(`-${entry.experiment}`)
  ? entry.run.slice(0, entry.run.length - entry.experiment.length - 1) : runName(entry.run);

function card(entry: ResolvedQuestion): string {
  const badges = Object.keys(entry.verdicts ?? {}).length
    ? `<p class="hcss-cluster dash-tight dash-resolved-verdicts">${['faster', 'slower', 'equivalent', 'inconclusive', 'too few blocks']
      .filter((verdict) => entry.verdicts?.[verdict])
      .map((verdict) => `<span class="hcss-badge" data-status="${({ faster: 'success', slower: 'danger', equivalent: 'info' } as Record<string, string>)[verdict] ?? 'neutral'}">${entry.verdicts![verdict]} ${esc(verdict)}</span>`)
      .join('')}</p>` : '';
  const prose = entry.sentences.map((sentence, i) => i === entry.sentences.length - 1
    ? `<span class="dash-resolved-change">${esc(sentence)}</span>` : `${esc(sentence)} `).join('');
  return `<article class="dash-resolved hcss-stack">
    <header class="hcss-stack dash-tight dash-resolved-head">
      <p class="hcss-eyebrow">${esc(day(entry.ended))} · ${esc(linkName(entry.group))} · ${esc(entry.kind || 'experiment')}</p>
      <h2 class="dash-resolved-question">${esc(entry.question)}</h2>
      <p class="dash-muted dash-resolved-subject"><a class="hcss-link" href="#experiment/${encodeURIComponent(entry.experiment)}">${esc(entry.experiment)}</a>
        · <a class="hcss-link" href="#runs/${esc(entry.key)}">${esc(runLabel(entry))}</a>
        ${entry.links.length ? `· ${esc(listing(entry.links))}` : ''}
        · ${entry.cells} cells · ${entry.valid} valid, ${entry.voided} voided</p>
    </header>
    <p class="dash-resolved-prose">${prose}</p>
    ${badges}
  </article>`;
}

// Kept across updates: re-rendering the whole list on every feed tick would lose a reader's place.
let rendered = '';
export function renderResolved(host: HTMLElement, state: State): void {
  const entries = resolvedQuestions(state, linkName);
  const stamp = JSON.stringify(entries);
  if (stamp === rendered) return;
  rendered = stamp;
  host.innerHTML = entries.length
    ? entries.map(card).join('')
    : `<div class="hcss-empty-state"><p>No experiment has finished with an answer yet. Resolved questions appear here as runs complete.</p></div>`;
}
