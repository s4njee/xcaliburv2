// A runner card's latest-block section: the block's cell and summary, its chart, and its numbers.
// It lives outside the card body's innerHTML so it can move rather than blink. The section opens
// and closes with HoloCSS's collapse; when a new block (or its summary) arrives, the old text
// slides up and out while the new text slides up into place, and the height between them eases.
// The chart re-draws in place with HoloChart's own transition.
import { enter, leave, motionAllowed } from '@mk7s/holocss/runtime';
import { blockFigure, Plot } from './charts';
import { esc } from './format';
import type { Runner } from '../schema/model';

type LatestBlock = NonNullable<NonNullable<Runner['current']>['latestBlock']>;

export class BlockSection {
  readonly root = document.createElement('div');
  private head = swapSlot();
  private summary = swapSlot();
  private numbers = swapSlot();
  private chartHost = Object.assign(document.createElement('div'), { className: 'dash-block-chart' });
  private chartFrame = Object.assign(document.createElement('div'), { className: 'dash-chart-frame' });
  private plot: Plot | null = null;
  private chartKey = '';
  private open = false;
  private request = 0;
  private axisLabel = Object.assign(document.createElement('span'), { textContent: 'speed vs control (log)' });

  constructor() {
    this.root.className = 'hcss-collapse dash-block-wrap';
    this.root.dataset.hcssState = 'closed';
    this.root.hidden = true;
    this.root.inert = true;
    const body = document.createElement('div');
    body.className = 'hcss-collapse-body';
    const stack = document.createElement('div');
    stack.className = 'hcss-stack dash-tight dash-block';
    const direction = Object.assign(document.createElement('span'), { className: 'dash-chart-direction', textContent: 'higher is better' });
    const caption = Object.assign(document.createElement('div'), { className: 'dash-chart-caption' });
    caption.append(this.axisLabel, direction);
    const key = Object.assign(document.createElement('p'), { className: 'dash-block-key' });
    key.innerHTML = '<span>Dot: this block</span><span>Diamond: average so far</span>';
    this.chartFrame.append(this.chartHost, caption, key);
    stack.append(this.head, this.chartFrame, this.summary, this.numbers);
    body.append(stack);
    this.root.append(body);
  }

  update(block: LatestBlock | null): void {
    if (!block) { void this.close(); return; }
    const first = !this.open;
    swap(this.head, `<div class="dash-section-head"><h3>Latest block</h3><span class="hcss-badge" data-status="neutral">Block ${esc(block.block ?? '?')}</span></div><p class="dash-muted dash-block-cell">${esc(block.cell)}</p>`, first);
    swap(this.summary, block.summary ? `<p class="dash-block-summary">${esc(block.summary)}</p>${block.by ? `<p class="dash-muted dash-small">Summary by ${esc(block.by)} from these measurements</p>` : ''}` : '', first);
    swap(this.numbers, `<p class="dash-muted dash-block-numbers">${esc(block.numbers)}</p>`, first);
    this.chart(block);
    if (first) void this.show();
  }

  destroy(): void {
    this.plot?.destroy();
    this.root.remove();
  }

  private chart(block: LatestBlock): void {
    const arms = (block.arms || []).filter((a) => a.control || (a.valid && a.speed != null));
    const drawable = arms.some((a) => !a.control);
    this.chartFrame.hidden = !drawable;
    if (!drawable) return;
    this.axisLabel.textContent = `speed vs ${arms.find((a) => a.control)?.arm ?? 'control'} (log)`;
    this.chartHost.style.setProperty('--dash-rows', String(arms.length));
    const key = JSON.stringify([block.cell, block.block, block.utc, block.arms, block.soFar]);
    if (key === this.chartKey && this.plot) return;
    this.chartKey = key;
    this.plot ??= new Plot(this.chartHost);
    this.plot.show(blockFigure(this.chartHost, block.arms!, block.soFar ?? []));
  }

  private async show(): Promise<void> {
    const request = ++this.request;
    this.open = true;
    this.root.hidden = false;
    this.root.inert = false;
    const result = await enter(this.root);
    if (request === this.request && result.status === 'finished') this.root.dataset.hcssSettled = 'open';
  }

  private async close(): Promise<void> {
    if (!this.open) return;
    const request = ++this.request;
    this.open = false;
    delete this.root.dataset.hcssSettled;
    if (this.root.contains(document.activeElement)) (document.activeElement as HTMLElement).blur();
    this.root.inert = true;
    const result = await leave(this.root);
    if (request === this.request && result.status === 'finished') this.root.hidden = true;
  }
}

function swapSlot(): HTMLDivElement {
  return Object.assign(document.createElement('div'), { className: 'dash-swap' });
}

// Replace a slot's content, unless it is the same. The outgoing panel turns into a slide-down
// panel, whose closed end sits above, so leaving carries it up and out; the incoming one is a
// slide-up panel, whose closed end sits below, so entering carries it up into place. Both share
// one grid cell while they cross, and the slot's height eases from the old content to the new.
function swap(slot: HTMLElement, html: string, instant: boolean): void {
  const old = slot.querySelector<HTMLElement>(':scope > [data-current]');
  if (old?.dataset.html === html) return;
  const panel = document.createElement('div');
  panel.className = 'hcss-stack dash-tight hcss-transition hcss-fade hcss-slide-up';
  panel.dataset.current = '';
  panel.dataset.html = html;
  panel.innerHTML = html;
  const animate = !instant && !!old && motionAllowed(slot);
  if (!animate) {
    slot.replaceChildren(panel);
    return;
  }
  const from = slot.offsetHeight;
  delete old.dataset.current;
  old.inert = true;
  old.classList.replace('hcss-slide-up', 'hcss-slide-down');
  panel.dataset.hcssState = 'closed';
  slot.append(panel);
  const to = panel.offsetHeight;
  void leave(old).then((result) => { if (result.status === 'finished') old.remove(); });
  void enter(panel);
  if (from !== to) slot.animate([{ blockSize: `${from}px` }, { blockSize: `${to}px` }], { duration: 260, easing: 'cubic-bezier(0.2, 0, 0, 1)' });
}
