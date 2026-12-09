#!/usr/bin/env node
import { readFileSync, writeFileSync } from 'node:fs';
import { adaptHyperfine } from './hyperfine.mjs';
import { readArchive, readRun, runSources } from './xs-lab/index.mjs';
import { validateRun } from '../schema/validate.mjs';

const [command, input, ...args] = process.argv.slice(2);
function option(name, fallback) { const at = args.indexOf(name); return at < 0 ? fallback : args[at + 1]; }
try {
  if (command === 'audit') {
    let runs = 0, samples = 0, queued = 0, errors = 0;
    for (const source of runSources(input || new URL('../../results/', import.meta.url).pathname)) {
      try { const r = source.kind === 'archive' ? readArchive(source.path, source.key) : readRun(source.path, source.key); runs++; samples += r.sampleCount; if (!r.sampleCount) queued++; }
      catch (error) { errors++; console.error(`${source.key}: ${error.message}`); }
    }
    console.log(JSON.stringify({ schemaVersion: 1, runs, samples, queued, errors }));
    if (errors) process.exitCode = 1;
  } else if (command === 'hyperfine') {
    const run = adaptHyperfine(JSON.parse(readFileSync(input, 'utf8')), { key: option('--key', 'hyperfine/commands/imported'),
      armNames: option('--arms')?.split(','), controlArm: option('--control', null) });
    const output = JSON.stringify(run, null, 2) + '\n';
    if (option('--output')) writeFileSync(option('--output'), output); else process.stdout.write(output);
  } else if (command === 'validate') {
    const data = JSON.parse(readFileSync(input, 'utf8'));
    const runs = Array.isArray(data) ? data : [data]; runs.forEach((r) => validateRun(r));
    console.log(`${runs.length} schema-v1 run(s) valid`);
  } else throw new Error('Usage: node adapters/cli.mjs audit [RESULTS] | hyperfine FILE [--key GROUP/EXPERIMENT/RUN --arms LABEL,LABEL --control LABEL --output FILE] | validate FILE');
} catch (error) { console.error(error.message); process.exitCode = 1; }
