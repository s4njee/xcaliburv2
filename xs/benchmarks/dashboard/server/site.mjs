import { readFileSync, realpathSync } from 'node:fs';
import { validateAxis } from '../schema/telemetry.mjs';
import { dirname, isAbsolute, relative, resolve } from 'node:path';

const VIEW_METRICS = {
  live: null, results: null,
  analysis: [], resolved: [], runs: null, tree: [], tengig: ['throughput'], threejs: [], events: [], methodology: [],
};
function check(ok, path, reason) { if (!ok) throw new Error(`${path}: ${reason}`); }
function object(value, path) { check(value && typeof value === 'object' && !Array.isArray(value), path, 'expected an object'); }
function text(value, path, empty = false) { check(typeof value === 'string' && (empty || value.trim().length > 0), path, 'expected text'); }
function positive(value, path) { check(Number.isFinite(value) && value > 0, path, 'expected a positive number'); }
function strings(value, path, empty = true) {
  check(Array.isArray(value) && (empty || value.length > 0), path, 'expected an array');
  value.forEach((v, i) => text(v, `${path}[${i}]`));
}
function names(value, path) {
  object(value, path);
  for (const [key, name] of Object.entries(value)) { text(key, path); text(name, `${path}.${key}`); }
}
function color(value, path) { check(typeof value === 'string' && /^#[\da-f]{6}$/i.test(value), path, 'expected a #rrggbb colour'); }

// Validate before publishing. Bad edits leave the previous configuration in service.
export function validateSite(site) {
  object(site, 'site');
  check(site.version === 1, 'version', 'supported version is 1');
  text(site.title, 'title');
  object(site.brand, 'brand');
  text(site.brand.text, 'brand.text'); text(site.brand.mark, 'brand.mark');
  check(typeof site.ink === 'boolean', 'ink', 'expected true or false');
  check(Array.isArray(site.runners), 'runners', 'expected an array');
  const runnerIds = new Set();
  for (const [i, runner] of site.runners.entries()) {
    object(runner, `runners[${i}]`);
    text(runner.id, `runners[${i}].id`); text(runner.title, `runners[${i}].title`);
    if (runner.description !== undefined) text(runner.description, `runners[${i}].description`, true);
    check(!runnerIds.has(runner.id), `runners[${i}].id`, 'duplicate runner'); runnerIds.add(runner.id);
  }
  names(site.hosts, 'hosts'); names(site.links, 'links');
  object(site.metrics, 'metrics');
  for (const [key, metric] of Object.entries(site.metrics)) {
    check(/^[A-Za-z][A-Za-z0-9_.:-]{0,63}$/.test(key), `metrics.${key}`, 'invalid metric id');
    object(metric, `metrics.${key}`); text(metric.label, `metrics.${key}.label`); text(metric.unit, `metrics.${key}.unit`);
    positive(metric.scale, `metrics.${key}.scale`);
    if (metric.axis !== undefined) validateAxis(metric.axis, `metrics.${key}.axis`);
  }
  check(Array.isArray(site.views) && site.views.length > 0, 'views', 'enable at least one view');
  const viewIds = new Set();
  for (const [i, view] of site.views.entries()) {
    object(view, `views[${i}]`);
    check(Object.hasOwn(VIEW_METRICS, view.id), `views[${i}].id`, 'unknown view');
    check(!viewIds.has(view.id), `views[${i}].id`, 'duplicate view'); viewIds.add(view.id);
    text(view.label, `views[${i}].label`);
    if (!['events', 'tree', 'analysis', 'resolved', 'threejs', 'methodology'].includes(view.id)) {  // views without a metric
      check(VIEW_METRICS[view.id] === null || VIEW_METRICS[view.id].includes(view.metric), `views[${i}].metric`, 'unsupported metric for this view');
      check(Object.hasOwn(site.metrics, view.metric), `views[${i}].metric`, 'unsupported metric: metadata is missing');
    }
  }
  object(site.colors, 'colors');
  for (const key of ['accent', 'accentDark', 'secondary', 'control']) color(site.colors[key], `colors.${key}`);
  strings(site.colors.palette, 'colors.palette', false);
  site.colors.palette.forEach((value, i) => color(value, `colors.palette[${i}]`));
  for (const key of ['arms', 'directions']) {
    object(site.colors[key], `colors.${key}`);
    for (const [name, value] of Object.entries(site.colors[key])) color(value, `colors.${key}.${name}`);
  }
  if (viewIds.has('tengig') || site.report) {
    const r = site.report;
    object(r, 'report');
    for (const key of ['group', 'receiver', 'peer', 'referenceLabel', 'baselineLabel', 'rateExperiment', 'fastVerdict', 'baselineVerdict', 'slowVerdict']) text(r[key], `report.${key}`);
    for (const key of ['minLinkMbps', 'referenceRate', 'baselineRate']) positive(r[key], `report.${key}`);
    check(r.receiver !== r.peer, 'report.peer', 'must differ from receiver');
    check(r.baselineRate < r.referenceRate, 'report.baselineRate', 'must be below referenceRate');
    strings(r.comparisonArms, 'report.comparisonArms', false);
    check(r.comparisonArms.length === 2, 'report.comparisonArms', 'this report compares two arms');
    strings(r.compressionArms, 'report.compressionArms', false); strings(r.compressionCorpora, 'report.compressionCorpora', false);
    names(r.armLabels, 'report.armLabels');
    check(Array.isArray(r.levels) && r.levels.length > 0, 'report.levels', 'expected compression levels');
    r.levels.forEach((step, i) => { object(step, `report.levels[${i}]`); text(step.arm, `report.levels[${i}].arm`); text(step.label, `report.levels[${i}].label`); });
    text(r.contentFile, 'report.contentFile');
  }
  return site;
}

export function loadSite(file) {
  const site = validateSite(JSON.parse(readFileSync(file, 'utf8')));
  if (!site.report) return site;
  const { contentFile, ...report } = site.report;
  const root = realpathSync(dirname(resolve(file)));
  check(!isAbsolute(contentFile) && contentFile.endsWith('.html'), 'report.contentFile', 'expected a relative .html file');
  const contentPath = realpathSync(resolve(root, contentFile));
  const rel = relative(root, contentPath);
  check(rel && rel !== '..' && !rel.startsWith('../') && !isAbsolute(rel), 'report.contentFile', 'must stay within the configuration directory');
  const content = readFileSync(contentPath, 'utf8');
  for (const id of ['title', 'runs', 'spread', 'codecs', 'codecs-figure', 'rates-figure', 'rates-pending', 'rates-chart', 'rates-table', 'table']) {
    check(new RegExp(`\\bid=["']tengig-${id}["']`).test(content), 'report.contentFile', `missing report mount tengig-${id}`);
  }
  return { ...site, report: { ...report, content } };
}

export function watchSite(file, publish, { interval = 2000, onError = console.error } = {}) {
  let shown = '', lastError = '';
  function reload() {
    try {
      const site = loadSite(file), stamp = JSON.stringify(site);
      if (stamp !== shown) { publish(site); shown = stamp; }
      lastError = '';
    } catch (error) {
      if (!shown) throw error;
      if (error.message !== lastError) onError(`site config: ${error.message}; keeping the previous configuration`);
      lastError = error.message;
    }
  }
  reload();
  const timer = setInterval(reload, interval);
  return () => clearInterval(timer);
}
