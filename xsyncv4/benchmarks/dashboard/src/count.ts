// Counted numbers use HoloCSS's counter instead of the old flip clock: the integer itself is the
// accessible text, and CSS interpolates the visible one over the registered --hcss-count, counting
// up when it grows and down when it shrinks. Counters only express integers; decimals and composite
// readings ("1.2", "1.2 TiB", "3 min 05 s", "5 min 12 s ago") stay plain text.
import { createCounter, type CounterController } from '@mk7s/holocss/text';
import { esc } from './format';

// The integer each counter last showed. A rebuilt element counts from here, so a card re-rendered
// by the feed still animates from the value that was on screen rather than jumping to the new one.
const shown = new Map<string, number>();

// Markup for one counted integer. `key` must identify the readout, not the render, so the counter
// remembers its value across rebuilds.
export function count(key: string, value: number): string {
  return `<span class="hcss-count dash-count" data-count="${esc(key)}">${value}</span>`;
}

// Turn the counted markup under `root` into HoloCSS counters once it is in the document. Every
// render rebuilds these elements, so the binding is one-shot per element; the guard keeps a second
// pass over the same root (a card's body holds several) harmless.
export function bindCounts(root: ParentNode): void {
  for (const el of root.querySelectorAll<HTMLElement>('[data-count]')) {
    if (el.dataset.countBound) continue;
    el.dataset.countBound = '';
    const value = Number(el.textContent);
    if (!Number.isSafeInteger(value)) continue;
    const key = el.dataset.count!;
    const from = shown.get(key);
    shown.set(key, value);
    let counter: CounterController;
    try {
      counter = createCounter(el, from === undefined || from === value ? undefined : { from });
    } catch {
      continue; // element already initialised or unusable; the plain number stays in place
    }
    // Show the old value for a frame so the change is what CSS animates.
    if (from !== undefined && from !== value) requestAnimationFrame(() => counter.set(value));
  }
}
