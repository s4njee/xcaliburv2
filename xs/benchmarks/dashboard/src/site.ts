// Public presentation settings arrive with state; this module has no lab-specific defaults.
import type { MetricConfig, SiteConfig } from '../schema/model';

export let site: SiteConfig = {
  version: 1, title: 'xsync research', brand: { text: 'xsync research', mark: '■' }, ink: false,
  runners: [], hosts: {}, links: {},
  views: [{ id: 'live', label: 'Live', metric: 'networkRate' }, { id: 'results', label: 'Results', metric: 'settledDuration' }, { id: 'runs', label: 'Runs', metric: 'throughput' }],
  metrics: {}, colors: { accent: '#0055ff', accentDark: '#0055ff', secondary: '#22d3ee', control: '#94a3b8', palette: ['#0055ff', '#22d3ee', '#f59e0b'], arms: {}, directions: {} },
};
export function setSite(value: SiteConfig): void { site = value; }
export const hostName = (id: string) => Object.hasOwn(site.hosts, id) ? site.hosts[id] : id;
export const linkName = (id: string) => Object.hasOwn(site.links, id) ? site.links[id] : id;
export function directionLabel(direction: string): string {
  // Host ids may themselves contain hyphens. Match a configured sender before splitting.
  const sender = Object.keys(site.hosts).sort((a, b) => b.length - a.length)
    .find((id) => direction.startsWith(`${id}-`) && Object.hasOwn(site.hosts, direction.slice(id.length + 1)));
  return sender ? `${hostName(sender)}→${hostName(direction.slice(sender.length + 1))}` : direction.split('-').map(hostName).join('→');
}
export const runnerOrder = (id: string) => {
  const at = site.runners.findIndex((r) => r.id === id);
  return at < 0 ? site.runners.length : at;
};
export const viewMetric = (id: string) => site.views.find((v) => v.id === id)?.metric;
export const metricConfig = (key: string, fallback: MetricConfig): MetricConfig => Object.hasOwn(site.metrics, key) ? site.metrics[key] : fallback;
export const armColor = (arm: string, index = 0, control = false) => Object.hasOwn(site.colors.arms, arm) ? site.colors.arms[arm]
  : control ? site.colors.control : site.colors.palette[index % site.colors.palette.length];
export const directionColor = (key: string, index = 0) => Object.hasOwn(site.colors.directions, key) ? site.colors.directions[key] : site.colors.palette[index % site.colors.palette.length];

// Existing report copy is operator-authored HTML, delivered as data. Keep only inert markup;
// scripts, styles, handlers, arbitrary URLs and active embeds never enter the document.
export function reportContent(content: string): DocumentFragment {
  const template = document.createElement('template');
  template.innerHTML = content;
  const tags = new Set(['ARTICLE', 'SECTION', 'DIV', 'P', 'SPAN', 'STRONG', 'EM', 'CODE', 'H1', 'H2', 'H3', 'FIGURE', 'FIGCAPTION', 'TABLE',
    'THEAD', 'TBODY', 'TR', 'TH', 'TD', 'UL', 'OL', 'LI', 'A', 'BR']);
  const attrs = new Set(['class', 'id', 'hidden', 'role', 'tabindex', 'aria-labelledby', 'aria-label', 'data-wt-obstacle', 'data-wt-orbit']);
  for (const el of [...template.content.querySelectorAll('*')]) {
    if (!tags.has(el.tagName)) { el.remove(); continue; }
    for (const attr of [...el.attributes]) {
      if (el.tagName === 'A' && attr.name === 'href' && /^#[a-zA-Z0-9/_-]*$/.test(attr.value)) continue;
      if (!attrs.has(attr.name)) el.removeAttribute(attr.name);
    }
    // A report cannot shadow application controls outside its own view.
    for (const attr of ['id', 'aria-labelledby']) if (el.hasAttribute(attr) && !/^(tengig|notes|methodology)-[\w-]+$/.test(el.getAttribute(attr)!)) el.removeAttribute(attr);
  }
  return template.content;
}
