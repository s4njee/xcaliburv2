// Mermaid diagrams for long-form pages. Mermaid is large, so it loads only when a page with a diagram
// opens, and it is themed from the page's own colours so the diagram follows light and dark.
let ready: Promise<typeof import('mermaid')['default']> | null = null;
let count = 0;

// Mermaid parses only plain colours (hex, rgb), and the site's tokens can be color-mix(): painting one
// pixel and reading it back turns any CSS colour into rgba().
const canvas = Object.assign(document.createElement('canvas'), { width: 1, height: 1 }).getContext('2d', { willReadFrequently: true });
function plainColor(css: string, fallback: string): string {
  if (!canvas) return fallback;
  canvas.clearRect(0, 0, 1, 1);
  canvas.fillStyle = fallback;
  canvas.fillStyle = css;
  canvas.fillRect(0, 0, 1, 1);
  const [r, g, b, a] = canvas.getImageData(0, 0, 1, 1).data;
  return `rgba(${r}, ${g}, ${b}, ${Math.round((a / 255) * 100) / 100})`;
}

function themeVariables(host: HTMLElement) {
  const style = getComputedStyle(host);
  const value = (name: string, fallback: string) => plainColor(style.getPropertyValue(name).trim() || fallback, fallback);
  const none = 'rgba(0, 0, 0, 0)';
  const text = value('--hcss-text', '#e6e9e3'), muted = value('--hcss-text-muted', '#91988d');
  const surface = value('--hcss-surface', '#111311'), accent = value('--dash-accent', '#51bd60');
  // Nodes a shade of the accent over the card, so they read as boxes on the dark page.
  const node = plainColor(`color-mix(in srgb, ${accent} 14%, ${style.getPropertyValue('--hcss-surface').trim() || '#111311'})`, surface);
  return {
    background: none, primaryColor: node, primaryTextColor: text, primaryBorderColor: accent,
    secondaryColor: node, tertiaryColor: node, lineColor: muted, textColor: text, mainBkg: node,
    clusterBkg: none, clusterBorder: muted, edgeLabelBackground: surface, fontFamily: 'inherit', fontSize: '15px',
  };
}

export async function renderMermaid(host: HTMLElement, source: string): Promise<void> {
  try {
    ready ??= import('mermaid').then((module) => module.default);
    const mermaid = await ready;
    mermaid.initialize({ startOnLoad: false, securityLevel: 'strict', theme: 'base', themeVariables: themeVariables(host),
      flowchart: { curve: 'basis', htmlLabels: true, padding: 12 } });
    const { svg } = await mermaid.render(`dash-mermaid-${++count}`, source);
    host.innerHTML = svg;  // generated from the bundled diagram source by mermaid's strict renderer
  } catch (error) {
    console.error('mermaid', error);
    host.textContent = 'The diagram could not be drawn.';
  }
}
