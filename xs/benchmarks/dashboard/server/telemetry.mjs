import { adaptHostTelemetry } from '../adapters/xs-lab/telemetry.mjs';

export function createHostTelemetry(publish) {
  const previous = new Map();
  function observe(runner, host, snapshot, utc) {
    const key = JSON.stringify([runner, host]);
    for (const series of adaptHostTelemetry(runner, host, snapshot, previous.get(key), utc)) publish({ type: 'telemetry', series });
    previous.set(key, snapshot);
  }
  return { observe, known: (runner, host) => previous.has(JSON.stringify([runner, host])) };
}

// Attach a physical endpoint's readings to every runner whose links use it.
export function telemetryTargets(config, host) {
  const physical = (id) => config?.hosts?.[id]?.telemetry_host ?? id;
  if (physical(host) !== host) return [];
  return Object.entries(config?.drivers || {}).filter(([runner, links]) => physical(runner) === host
    || links.some((link) => config.links?.[link]?.hosts?.some((id) => physical(id) === host))).map(([runner]) => runner);
}
