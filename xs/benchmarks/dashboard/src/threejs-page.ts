import type { State } from '../schema/model';

interface View { update(state: State): void; connection(live: boolean): void; show(visible: boolean): void; destroy(): void; route?(tree: string, node: string): void }
type Mode = 'lab' | 'constellation';

export class ThreeJsPage {
  private state: State | null = null;
  private connected = false;
  private visible = false;
  private views: Partial<Record<Mode, View>> = {};
  private loading: Partial<Record<Mode, Promise<void>>> = {};
  private panels: Record<Mode, HTMLElement>;
  constructor(private root: HTMLElement) {
    root.innerHTML = `<nav class="lab-view-switch" aria-label="3D views"><a href="#threejs" data-scene="lab">Living lab</a><a href="#threejs/constellation" data-scene="constellation">Experiment constellation</a></nav>
      <div data-scene-panel="lab"></div><div data-scene-panel="constellation" hidden></div>`;
    this.panels = { lab: root.querySelector('[data-scene-panel="lab"]')!, constellation: root.querySelector('[data-scene-panel="constellation"]')! };
  }
  update(state: State): void { this.state = state; for (const view of Object.values(this.views)) view.update(state); }
  connection(live: boolean): void { this.connected = live; for (const view of Object.values(this.views)) view.connection(live); }
  show(visible: boolean): void {
    this.visible = visible;
    const [, scene, tree = '', node = ''] = location.hash.slice(1).split('/');
    const mode: Mode = scene === 'constellation' ? 'constellation' : 'lab';
    for (const key of ['lab', 'constellation'] as const) {
      const active = visible && key === mode;
      this.panels[key].hidden = !active;
      this.root.querySelector(`[data-scene="${key}"]`)!.setAttribute('aria-current', key === mode ? 'page' : 'false');
      if (key === 'constellation') {
        const decode = (s: string) => { try { return decodeURIComponent(s); } catch { return ''; } };
        this.views[key]?.route?.(decode(tree), decode(node));
      }
      this.views[key]?.show(active);
    }
    if (visible && !this.views[mode] && !this.loading[mode]) {
      this.panels[mode].textContent = `Loading ${mode === 'lab' ? 'the living lab' : 'the experiment constellation'}…`;
      this.loading[mode] = (mode === 'lab' ? import('./threejs').then(({ LivingLab }) => new LivingLab(this.panels.lab))
        : import('./constellation').then(({ ExperimentConstellation }) => new ExperimentConstellation(this.panels.constellation)))
        .then((view) => { this.views[mode] = view; view.connection(this.connected); if (this.state) view.update(this.state); this.show(this.visible); })
        .catch((error) => { this.panels[mode].textContent = 'This scene could not load. Reopen it to retry.'; console.error('3D scene:', error); })
        .finally(() => { delete this.loading[mode]; });
    }
  }
  destroy(): void { for (const view of Object.values(this.views)) view.destroy(); this.root.replaceChildren(); }
}
