import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { annotateRun, readArchive, readRun, runSources, summarize } from './xs-lab/index.mjs';
import { validateRun } from '../schema/validate.mjs';

export function createCatalog(root, importedFile) {
  let sources = new Map(), imported = new Map();
  return {
    index(activeRuns = []) {
      if (importedFile) {
        const data = JSON.parse(readFileSync(importedFile, 'utf8'));
        const runs = (Array.isArray(data) ? data : [data]).map((r, i) => ({ ...validateRun(r, `import[${i}]`),
          stamp: createHash('sha256').update(JSON.stringify(r)).digest('hex') }));
        if (new Set(runs.map((r) => r.key)).size !== runs.length) throw new Error('imported run keys must be unique');
        imported = new Map(runs.map((r) => [r.key, r]));
        return runs.map(summarize);
      }
      const next = new Map(), index = [], active = new Set(activeRuns);
      for (const source of runSources(root)) {
        next.set(source.key, source);
        const run = source.kind === 'archive' ? readArchive(source.path, source.key) : readRun(source.path, source.key);
        if (run.sampleCount || active.has(run.run)) index.push(summarize(annotateRun(run, root)));
      }
      sources = next;
      return index.sort((a, b) => (b.started ?? 0) - (a.started ?? 0) || b.key.localeCompare(a.key));
    },
    run(key) {
      if (importedFile) return imported.get(key) || null;
      const source = sources.get(key);
      return source ? source.kind === 'archive' ? readArchive(source.path, source.key) : readRun(source.path, source.key) : null;
    },
  };
}
