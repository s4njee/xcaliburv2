// The Resolved Questions view, as data: one entry per experiment whose latest run finished, with
// the four or five sentences the record supports. Every sentence is built from data the feed
// already carries — the run's own computed answer, the analysed verdicts, and the settings the
// spec put on trial — so an entry can never claim more than the numbers do. Newest first.
//
// The last sentence is about xsync itself: the development change the result puts on the table.
// This module holds the generation only, and takes the link naming as an argument, so it can be
// tested without the page's presentation layer (see resolved-page.ts).
import type { ExperimentSpec, ExperimentIndex, ResolvedQuestion, RunIndex, State } from '../schema/model';

export type NameLookup = (id: string) => string;

const VERDICT_ORDER = ['faster', 'slower', 'equivalent', 'inconclusive', 'too few blocks'];
const VERDICT_WORD: Record<string, string> = {
  faster: 'faster', slower: 'slower', equivalent: 'equivalent', inconclusive: 'inconclusive', 'too few blocks': 'with too few blocks',
};
const SCENARIO_WORD: Record<string, string> = {
  fresh: 'fresh copies', noop: 'warm no-op copies',
  'update-0p1pct': '0.1% updates', 'update-1pct': '1% updates', 'update-10pct': '10% updates',
};
// The archive flags every xsync arm carries; anything else is a setting an experiment is trying.
const SHIPPED_FLAG = /^-[aHz]+$/;

const listing = (items: string[]): string => (items.length <= 1 ? items[0] ?? '' : `${items.slice(0, -1).join(', ')} and ${items[items.length - 1]}`);
const count = (n: number, one: string): string => `${n} ${n === 1 ? one : `${one}s`}`;
const isXs = (arm: ExperimentSpec['arms'][number]): boolean => arm.tool === 'xs' || arm.name.startsWith('xs');

// What limits the reading: voided samples, cells still short of their planned blocks, or neither.
function limits(run: RunIndex, verdicts: Record<string, number> | null, analysed: boolean): string {
  const voided = run.voided ?? 0, tooFew = verdicts?.['too few blocks'] ?? 0;
  if (!analysed) return `The analysis has not been written for it yet, so the ratios above are the run's own and nothing here is a claim.`;
  if (voided && tooFew) return `${count(voided, 'sample')} were voided and ${tooFew} comparisons still lack their planned blocks, so those cells are estimates rather than results.`;
  if (voided) return `${count(voided, 'sample')} ${voided === 1 ? 'was' : 'were'} voided, so the cells they belong to are estimates rather than results.`;
  if (tooFew) return `${count(tooFew, 'comparison')} still lack${tooFew === 1 ? 's' : ''} its planned blocks, so that ratio is an estimate with an unadjusted p-value.`;
  return `Every comparison had its planned blocks, so the direction each one reports is not in doubt.`;
}

// What the analysis made of the comparisons: "records 4 comparisons: 2 faster and 2 slower", or
// "records 4 comparisons, all with too few blocks" when one verdict covers them.
function record(analysis: ExperimentIndex, verdicts: Record<string, number>): string {
  const parts = VERDICT_ORDER.filter((verdict) => verdicts[verdict])
    .map((verdict) => `${verdicts[verdict]} ${VERDICT_WORD[verdict] ?? verdict}`);
  const total = count(analysis.comparisons, 'comparison');
  return parts.length === 1
    ? `The analysis records ${total}, all ${parts[0].replace(/^\d+\s+/, '')}.`
    : `The analysis records ${total}: ${listing(parts)}.`;
}

// The conditions the experiment covers, from the spec's matrix.
function conditions(spec: ExperimentSpec | null): string {
  const scenarios = (spec?.matrix.scenario ?? []).map((scenario) => SCENARIO_WORD[scenario] ?? scenario);
  const corpora = spec?.matrix.corpus ?? [];
  return scenarios.length ? `${listing(scenarios)}${corpora.length === 1 ? ` of ${corpora[0]}` : ''}` : `the work this experiment covers`;
}

// "-az" is the archive base "-a" with compression added: the superset is the setting on trial, not
// the base it extends.
const subsumed = (flag: string, others: string[]): boolean =>
  /^-[A-Za-z]+$/.test(flag) && others.some((other) => other !== flag && /^-[A-Za-z]+$/.test(other)
    && other.length > flag.length && [...flag.slice(1)].every((letter) => other.includes(letter)));

// The settings an experiment put on trial: the flags its xsync arms do not all share. The shipped
// settings are the ones they do; a lone xsync arm contributes whatever it carries beyond them.
function onTrial(spec: ExperimentSpec | null): { candidates: string[]; shipped: string[] } {
  const arms = (spec?.arms ?? []).filter(isXs);
  if (!arms.length) return { candidates: [], shipped: [] };
  if (arms.length === 1) {
    const flags = arms[0].flags;
    return { candidates: flags.filter((flag) => !SHIPPED_FLAG.test(flag)), shipped: flags.filter((flag) => SHIPPED_FLAG.test(flag)) };
  }
  const sets = arms.map((arm) => new Set(arm.flags));
  const shared = sets.reduce((common, flags) => new Set([...common].filter((flag) => flags.has(flag))));
  const all = [...new Set(sets.flatMap((flags) => [...flags]))];
  const trial = all.filter((flag) => !shared.has(flag));
  return { candidates: trial.filter((flag) => !subsumed(flag, trial)), shipped: all.filter((flag) => shared.has(flag)) };
}

// How well the run's comparisons support the change it was testing.
function support(verdicts: Record<string, number> | null, analysed: boolean): string {
  if (!analysed) return 'the run has not been analysed yet';
  const faster = verdicts?.faster ?? 0, slower = verdicts?.slower ?? 0;
  const undecided = Object.entries(verdicts ?? {}).filter(([verdict]) => verdict !== 'faster' && verdict !== 'slower')
    .reduce((total, [, n]) => total + n, 0);
  if (!faster && !slower) return 'the comparisons do not settle it yet';
  if (faster && slower) return 'the comparisons are mixed';
  const side = faster ? 'favour it' : 'argue against it';
  return undecided ? `the comparisons ${side}, but not all of them are decided` : `the comparisons ${side}`;
}

// How the settings xsync ships with stood up, when no trial setting was in play.
function standing(verdicts: Record<string, number> | null, analysed: boolean): string {
  if (!analysed) return 'it has not been analysed yet';
  const faster = verdicts?.faster ?? 0, slower = verdicts?.slower ?? 0;
  if (faster && slower) return 'the comparisons are mixed';
  if (faster) return 'the shipped settings came out ahead';
  if (slower) return 'the shipped settings fell short in some comparisons, which is where a change would go';
  return 'the comparisons do not settle it yet';
}

// The development change this result puts on the table for xsync itself: a setting an experiment
// tried as a possible new default, or — when only the shipped settings ran — the news that the
// tool's own defaults are what was measured.
function development(spec: ExperimentSpec | null, verdicts: Record<string, number> | null, analysed: boolean): string {
  const { candidates, shipped } = onTrial(spec);
  const where = conditions(spec);
  if (candidates.length) {
    // Several trial settings are alternatives tried in different arms, not one change.
    const trial = candidates.length === 1 ? `whether ${candidates[0]} should become the default` : `which of ${listing(candidates)} should become the default`;
    return `Development change considered for xsync: ${trial} for ${where} — ${support(verdicts, analysed)}.`;
  }
  const ran = shipped.length ? `the settings it ships with (${shipped.join(' ')})` : 'the settings it ships with';
  return `Development change considered for xsync: none from this run — it measured ${ran} on ${where}, and ${standing(verdicts, analysed)}.`;
}

function entry(run: RunIndex, analysis: ExperimentIndex | null, runs: number, spec: ExperimentSpec | null, name: NameLookup): ResolvedQuestion | null {
  const question = run.question || run.hypothesis;
  if (!question) return null;
  const control = run.design.controlArm, arms = run.arms ?? [], links = (run.links ?? []).map(name);
  const verdicts = analysis?.verdicts ?? null;
  const sentences = [
    // 1. What ran.
    `Tested as a ${run.kind || 'recorded'} experiment on ${links.length ? listing(links) : 'the laboratory'}`
    + `${control ? ` with ${count(arms.length, 'arm')} against the ${control} control` : ''}, `
    + `${run.valid} of ${run.planned ?? run.sampleCount} planned samples came out valid`
    + `${runs > 1 ? `, and this is the latest of ${runs} finished runs` : ''}.`,
    // 2. What the samples say, in the answer the server already computed from them.
    `Its own samples say: ${run.answer}`,
    // 3. What the analysis made of them.
    ...(analysis && verdicts ? [record(analysis, verdicts)] : []),
    // 4. What limits the reading.
    limits(run, verdicts, !!analysis),
    // 5. What it argues for in xsync.
    development(spec, verdicts, !!analysis),
  ];
  return {
    experiment: run.experiment, group: run.group, key: run.key, run: run.run, kind: run.kind,
    question, hypothesis: run.hypothesis, answer: run.answer!,
    ended: run.ended, started: run.started, links, cells: run.cells, arms, control,
    valid: run.valid, voided: run.voided, planned: run.planned, sampleCount: run.sampleCount, runs,
    verdicts, comparisons: analysis?.comparisons ?? null, sentences,
  };
}

// One entry per experiment with a finished run that has an answer; the latest run speaks for it.
function select(state: State): { run: RunIndex; analysis: ExperimentIndex | null; runs: number }[] {
  const analyses = new Map((state.results || []).map((e) => [`${e.group}/${e.experiment}`, e]));
  const finished = (state.runs || []).filter((run) => run.state === 'complete' && run.answer);
  const latest = new Map<string, RunIndex>(), runs = new Map<string, number>();
  for (const run of finished) {
    runs.set(run.experiment, (runs.get(run.experiment) ?? 0) + 1);
    const known = latest.get(run.experiment);
    if (!known || (run.ended ?? 0) > (known.ended ?? 0)) latest.set(run.experiment, run);
  }
  return [...latest.values()].map((run) => ({ run, analysis: analyses.get(`${run.group}/${run.experiment}`) ?? null, runs: runs.get(run.experiment) ?? 1 }));
}

export function resolvedQuestions(state: State, name: NameLookup = (id) => id): ResolvedQuestion[] {
  const specs = state.specs ?? {};
  return select(state)
    .map(({ run, analysis, runs }) => entry(run, analysis, runs, specs[run.experiment] ?? null, name))
    .filter((value): value is ResolvedQuestion => value !== null)
    .sort((a, b) => (b.ended ?? 0) - (a.ended ?? 0) || a.experiment.localeCompare(b.experiment));
}

// The count the page summary shows, without building the sentences.
export const resolvedCount = (state: State): number =>
  select(state).filter(({ run }) => run.question || run.hypothesis).length;
