import * as THREE from 'three';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';
import { constellation, STAR_COLORS, stateLabel, type Constellation, type Branch } from './constellation-data';
import { esc } from './format';
import type { State } from '../schema/model';

const COLORS = { taken: '#55e0b3', rejected: '#ae667e', open: '#435a7e', failed: '#f37891' };
interface StarObject {
  group: THREE.Group; core: THREE.Mesh; halo: THREE.Sprite; orbit: THREE.Mesh;
  progress: THREE.Line; label: HTMLButtonElement; color: THREE.Color; target: THREE.Color; scale: number;
}
interface BranchObject { line: THREE.Line; curve: THREE.CubicBezierCurve3; marker: THREE.Mesh; opacity: number; target: number }

export class ExperimentConstellation {
  private state: State | null = null;
  private model: Constellation | null = null;
  private connected = false;
  private visible = false;
  private paused = false;
  private lost = false;
  private frame = 0;
  private lastTime = 0;
  private phase = 0;
  private lastSecond = 0;
  private treeId = '';
  private nodeId = '';
  private structure = '';
  private scene = new THREE.Scene();
  private world = new THREE.Group();
  private camera = new THREE.PerspectiveCamera(42, 1, .1, 500);
  private controls: OrbitControls | null = null;
  private renderer: THREE.WebGLRenderer | null = null;
  private stars = new Map<string, StarObject>();
  private branches: BranchObject[] = [];
  private hits: THREE.Object3D[] = [];
  private raycaster = new THREE.Raycaster();
  private down: [number, number] = [0, 0];
  private texture: THREE.CanvasTexture | null = null;
  private viewport: HTMLElement;
  private labels: HTMLElement;
  private inspector: HTMLElement;
  private status: HTMLElement;
  private summary: HTMLElement;
  private selector: HTMLSelectElement;
  private index: HTMLElement;
  private question: HTMLElement;
  private pauseButton: HTMLButtonElement;
  private reduced = matchMedia('(prefers-reduced-motion: reduce)');
  private observer: ResizeObserver;
  private timer: ReturnType<typeof setInterval>;

  constructor(private root: HTMLElement) {
    root.innerHTML = `<div class="lab-heading"><div><p class="hcss-eyebrow">EXPERIMENT CONSTELLATION</p>
      <h1 id="constellation-title">Follow the evidence<span>.</span></h1><p class="dash-muted">A living map of the questions, decisions, and experiments still ahead.</p></div>
      <div class="lab-actions"><button class="hcss-button" data-variant="outline" type="button" data-action="pause" aria-pressed="false">Pause motion</button>
      <button class="hcss-button" data-variant="outline" type="button" data-action="reset">Reset camera</button></div></div>
      <div class="constellation-toolbar"><label for="constellation-campaign">Campaign</label><select id="constellation-campaign" class="hcss-select" aria-label="Campaign"></select>
      <p class="constellation-question"></p></div>
      <div class="lab-layout"><div class="lab-viewport constellation-viewport" aria-label="3D experiment constellation. Drag to orbit, scroll to zoom; select an experiment to inspect its evidence." data-wt-obstacle>
        <div class="lab-scene-heading"><span class="lab-signal"></span><span class="lab-status" role="status">Waiting for decision trees</span><span class="lab-summary"></span></div>
        <div class="lab-labels"></div><p class="constellation-empty" hidden>No decision trees have arrived yet. Campaigns appear here when the conductor publishes them.</p>
        <p class="lab-hint">DRAG TO ORBIT <span>·</span> SCROLL TO ZOOM <span>·</span> SELECT A QUESTION</p>
        <div class="lab-legend"><span><i style="--lab-color:#6aa9ff"></i>Running</span><span><i style="--lab-color:#55e0b3"></i>Decided / chosen path</span>
        <span><i style="--lab-color:#f4bf74"></i>Queued</span><span><i style="--lab-color:#5c7597"></i>Waiting</span><span><i style="--lab-color:#ae667e"></i>Closed path</span></div>
      </div><aside class="lab-inspector constellation-inspector hcss-card" aria-label="Selected experiment" data-wt-obstacle></aside></div>
      <div class="constellation-index-wrap"><p class="hcss-eyebrow">EXPLORE THIS CAMPAIGN</p><div class="constellation-index" aria-label="Experiments in the selected campaign"></div></div>
      <p class="lab-note">Solid green branches were chosen by the conductor; dashed rose branches were not taken; faint branches remain undecided. Pulses mark experiments confirmed running by a fresh feed. Rows follow dependencies, with confirmation experiments raised and unattached replicates on their own row. Positions and motion do not encode performance or certainty.</p>`;
    this.viewport = root.querySelector('.lab-viewport')!; this.labels = root.querySelector('.lab-labels')!;
    this.inspector = root.querySelector('.lab-inspector')!; this.status = root.querySelector('.lab-status')!;
    this.summary = root.querySelector('.lab-summary')!; this.selector = root.querySelector('select')!;
    this.index = root.querySelector('.constellation-index')!; this.question = root.querySelector('.constellation-question')!;
    this.pauseButton = root.querySelector('[data-action="pause"]')!;
    this.selector.addEventListener('change', () => this.navigate(this.selector.value));
    this.pauseButton.addEventListener('click', () => {
      this.paused = !this.paused; this.pauseButton.textContent = this.paused ? 'Resume motion' : 'Pause motion';
      this.pauseButton.setAttribute('aria-pressed', String(this.paused)); this.refresh(); this.schedule();
    });
    root.querySelector('[data-action="reset"]')!.addEventListener('click', () => { this.fitCamera(); this.schedule(); });
    root.addEventListener('click', this.onSelect);
    this.observer = new ResizeObserver(() => { this.resize(); this.schedule(); }); this.observer.observe(this.viewport);
    this.reduced.addEventListener('change', this.onMotion);
    document.addEventListener('visibilitychange', this.onVisibility);
    this.timer = setInterval(() => { if (this.visible && !document.hidden) { this.refresh(); this.schedule(); } }, 1000);
  }

  route(tree: string, node: string): void {
    if (tree === this.treeId && node === this.nodeId) return;
    this.treeId = tree; this.nodeId = node; if (this.visible) { this.refresh(); this.schedule(); }
  }
  update(state: State): void { this.state = state; if (this.visible && !document.hidden) { this.refresh(); this.schedule(); } }
  connection(live: boolean): void { this.connected = live; if (this.visible && !document.hidden) { this.refresh(); this.schedule(); } }
  show(visible: boolean): void {
    this.visible = visible;
    if (visible) { if (!this.renderer) this.mount(); this.resize(); this.refresh(); this.schedule(); }
    else this.sleep();
  }
  private navigate(tree: string, node = ''): void {
    location.hash = `threejs/constellation/${encodeURIComponent(tree)}${node ? `/${encodeURIComponent(node)}` : ''}`;
  }
  private onSelect = (event: Event): void => {
    const button = (event.target as Element).closest<HTMLButtonElement>('[data-star]');
    if (button && this.model) this.navigate(this.model.tree.id, button.dataset.star!);
  };

  private mount(): void {
    try { this.renderer = new THREE.WebGLRenderer({ antialias: true, powerPreference: 'low-power' }); }
    catch { this.status.textContent = '3D unavailable · use the experiment list below'; this.viewport.classList.add('lab-unavailable'); return; }
    this.renderer.setPixelRatio(Math.min(devicePixelRatio, 1.5)); this.renderer.setClearColor('#0b0d0b');
    this.structure = '';
    this.renderer.outputColorSpace = THREE.SRGBColorSpace;
    const canvas = this.renderer.domElement; canvas.className = 'lab-canvas'; canvas.setAttribute('aria-hidden', 'true'); this.viewport.prepend(canvas);
    canvas.addEventListener('webglcontextlost', (event) => { event.preventDefault(); this.lost = true; this.sleep(); this.status.textContent = 'Restoring graphics · experiment list remains available'; });
    canvas.addEventListener('webglcontextrestored', () => { this.lost = false; this.refresh(); this.schedule(); });
    this.scene.add(new THREE.AmbientLight('#bed9ff', 2));
    const light = new THREE.DirectionalLight('#e4f1ff', 3); light.position.set(0, 4, 12); this.scene.add(light);
    // A fixed star field supplies depth without inventing extra experiment nodes.
    const points: number[] = [];
    let seed = 4271;
    const random = () => { seed = (seed * 1664525 + 1013904223) >>> 0; return seed / 4294967296; };
    for (let i = 0; i < 450; i++) points.push((random() - .5) * 75, (random() - .5) * 60, -8 - random() * 25);
    this.scene.add(new THREE.Points(new THREE.BufferGeometry().setAttribute('position', new THREE.Float32BufferAttribute(points, 3)),
      new THREE.PointsMaterial({ color: '#7091bc', size: .045, transparent: true, opacity: .45, depthWrite: false })));
    this.scene.add(this.world);
    const glow = document.createElement('canvas'); glow.width = glow.height = 64;
    const context = glow.getContext('2d')!;
    const gradient = context.createRadialGradient(32, 32, 0, 32, 32, 32);
    gradient.addColorStop(0, 'rgba(255,255,255,.9)'); gradient.addColorStop(.16, 'rgba(255,255,255,.5)');
    gradient.addColorStop(.5, 'rgba(255,255,255,.09)'); gradient.addColorStop(1, 'rgba(255,255,255,0)');
    context.fillStyle = gradient; context.fillRect(0, 0, 64, 64); this.texture = new THREE.CanvasTexture(glow);
    this.controls = new OrbitControls(this.camera, canvas); this.controls.enableDamping = false;
    this.controls.minDistance = 5; this.controls.maxDistance = 200; this.controls.addEventListener('change', this.schedule);
    canvas.addEventListener('pointerdown', (event) => { this.down = [event.clientX, event.clientY]; });
    canvas.addEventListener('click', (event) => {
      if (Math.hypot(event.clientX - this.down[0], event.clientY - this.down[1]) > 5) return;
      const box = canvas.getBoundingClientRect();
      this.raycaster.setFromCamera(new THREE.Vector2((event.clientX - box.left) / box.width * 2 - 1, -(event.clientY - box.top) / box.height * 2 + 1), this.camera);
      const hit = this.raycaster.intersectObjects(this.hits)[0];
      if (hit && this.model) this.navigate(this.model.tree.id, hit.object.userData.id);
    });
  }

  private refresh(): void {
    if (!this.state) return;
    const trees = this.state.trees ?? [];
    const options = JSON.stringify(trees.map((tree) => [tree.id, tree.question]));
    if (this.selector.dataset.options !== options) {
      this.selector.replaceChildren(...trees.map((tree) => new Option(tree.id, tree.id))); this.selector.dataset.options = options;
    }
    this.selector.disabled = !trees.length;
    const tree = trees.find((t) => t.id === this.treeId) ?? trees[0];
    if (!tree) {
      this.model = null; this.clearWorld(); this.structure = ''; this.labels.replaceChildren(); this.index.replaceChildren();
      this.status.textContent = this.connected ? 'Waiting for decision trees' : 'Feed disconnected'; this.summary.textContent = '';
      this.question.textContent = ''; this.root.querySelector<HTMLElement>('.constellation-empty')!.hidden = false;
      this.setInspector('<p class="hcss-eyebrow">EXPERIMENT CONSTELLATION</p><h2>Awaiting a campaign</h2><p>Decision trees and their recorded branches will appear when the feed arrives.</p>'); return;
    }
    this.root.querySelector<HTMLElement>('.constellation-empty')!.hidden = true;
    this.selector.value = tree.id; this.question.textContent = tree.question ?? 'Experiments linked by recorded decisions.';
    this.model = constellation(tree, this.state, Date.now() / 1000, this.connected);
    if (!this.model.stars.some((star) => star.id === this.nodeId)) this.nodeId = this.model.stars.find((s) => s.live)?.id ?? this.model.stars.find((s) => s.state === 'queued')?.id ?? this.model.stars[0]?.id ?? '';
    const stamp = JSON.stringify([tree.id, this.model.stars.map((s) => [s.id, s.node.kind, s.position]), this.model.branches.map((b) => [b.from, b.to])]);
    if (this.structure !== stamp) { this.structure = stamp; this.build(); this.fitCamera(); }
    this.syncObjects(); this.details();
    this.viewport.dataset.connected = String(this.connected);
    if (this.renderer && !this.lost) this.status.textContent = !this.connected ? 'Feed disconnected · showing last evidence'
      : this.paused ? 'Live evidence · motion paused' : this.reduced.matches ? 'Live evidence · reduced motion' : 'Live from the conductor';
    this.summary.textContent = `${this.model.stars.length} experiments · ${this.model.stars.filter((s) => s.live).length} running · ${this.model.stars.filter((s) => s.state === 'decided').length} decided`;
  }

  private build(): void {
    this.clearWorld(); this.labels.replaceChildren(); this.index.replaceChildren();
    if (!this.model) return;
    for (const star of this.model.stars) {
      const button = document.createElement('button'); button.type = 'button'; button.className = 'constellation-index-node'; button.dataset.star = star.id;
      button.innerHTML = `<strong>${esc(star.id)}</strong><span></span>`; this.index.append(button);
      if (!this.renderer) continue;
      const group = new THREE.Group(); group.position.set(...star.position); this.world.add(group);
      const color = new THREE.Color(STAR_COLORS[star.state] ?? STAR_COLORS.waiting);
      const geometry = star.node.kind === 'confirm' ? new THREE.OctahedronGeometry(.25) : star.node.kind === 'end' ? new THREE.BoxGeometry(.28, .28, .28) : new THREE.IcosahedronGeometry(.22, 2);
      const core = new THREE.Mesh(geometry, new THREE.MeshStandardMaterial({ color, emissive: color, emissiveIntensity: .8, metalness: .35, roughness: .3 })); group.add(core);
      const pick = new THREE.Mesh(new THREE.SphereGeometry(.48, 12, 8), new THREE.MeshBasicMaterial({ visible: false })); pick.userData.id = star.id; group.add(pick); this.hits.push(pick);
      const halo = new THREE.Sprite(new THREE.SpriteMaterial({ map: this.texture, color, transparent: true, opacity: .5, blending: THREE.AdditiveBlending, depthWrite: false })); halo.scale.setScalar(2); group.add(halo);
      const orbit = new THREE.Mesh(new THREE.TorusGeometry(.43, .014, 6, 48), new THREE.MeshBasicMaterial({ color, transparent: true, opacity: .6 })); orbit.rotation.x = .4; group.add(orbit);
      const progress = new THREE.Line(new THREE.BufferGeometry().setFromPoints(Array.from({ length: 101 }, (_, i) => new THREE.Vector3(Math.cos(i / 100 * Math.PI * 2) * .58, Math.sin(i / 100 * Math.PI * 2) * .58, 0))), new THREE.LineBasicMaterial({ color: '#bedbff' })); group.add(progress);
      const label = document.createElement('button'); label.type = 'button'; label.className = 'constellation-label'; label.dataset.star = star.id;
      label.innerHTML = `<strong>${esc(star.id)}</strong><span></span>`; this.labels.append(label);
      this.stars.set(star.id, { group, core, halo, orbit, progress, label, color: color.clone(), target: color.clone(), scale: 0 });
    }
    if (!this.renderer) return;
    const byId = new Map(this.model.stars.map((s) => [s.id, s]));
    for (const branch of this.model.branches) {
      const from = new THREE.Vector3(...byId.get(branch.from)!.position), to = new THREE.Vector3(...byId.get(branch.to)!.position);
      const curve = new THREE.CubicBezierCurve3(from, from.clone().lerp(to, .33).add(new THREE.Vector3(0, .1, .6)), from.clone().lerp(to, .66).add(new THREE.Vector3(0, -.1, .6)), to);
      const line = new THREE.Line(new THREE.BufferGeometry().setFromPoints(curve.getPoints(80)), new THREE.LineDashedMaterial({ color: COLORS.open, transparent: true, opacity: .08, dashSize: 100, gapSize: 0, depthWrite: false }));
      line.computeLineDistances(); this.world.add(line);
      const marker = new THREE.Mesh(new THREE.SphereGeometry(.055, 8, 8), new THREE.MeshBasicMaterial({ color: '#b6ffe7' })); marker.visible = false; this.world.add(marker);
      this.branches.push({ line, curve, marker, opacity: .08, target: .08 });
    }
  }

  private syncObjects(): void {
    if (!this.model) return;
    for (const star of this.model.stars) {
      const selected = this.nodeId === star.id, object = this.stars.get(star.id);
      const progress = star.job?.progress;
      const caption = star.live && progress?.valid.value != null && progress.planned.value ? `${progress.valid.value}/${progress.planned.value} valid` : stateLabel(star.state);
      const index = [...this.index.querySelectorAll<HTMLButtonElement>('button')].find((b) => b.dataset.star === star.id);
      if (index) {
        index.lastElementChild!.textContent = stateLabel(star.state); index.setAttribute('aria-pressed', String(selected)); index.dataset.state = star.state;
        index.style.setProperty('--star-color', STAR_COLORS[star.state] ?? STAR_COLORS.waiting);
      }
      if (!object) continue;
      object.target.set(STAR_COLORS[star.state] ?? STAR_COLORS.waiting);
      object.label.lastElementChild!.textContent = caption; object.label.setAttribute('aria-pressed', String(selected)); object.label.dataset.state = star.state;
      object.label.title = `${star.node.question ?? star.node.experiment ?? star.id} · ${stateLabel(star.state)}`;
      object.label.style.setProperty('--star-color', STAR_COLORS[star.state] ?? STAR_COLORS.waiting);
      (object.core.material as THREE.MeshStandardMaterial).wireframe = ['waiting', 'not taken', 'skipped'].includes(star.state);
      const valid = progress?.valid.value, planned = progress?.planned.value;
      object.progress.geometry.setDrawRange(0, valid != null && planned && planned > 0 ? Math.min(101, Math.floor(valid / planned * 100) + 1) : 0);
      object.progress.visible = star.live || selected && !!star.job;
    }
    this.model.branches.forEach((branch, i) => {
      const object = this.branches[i]; if (!object) return;
      const adjacent = branch.from === this.nodeId || branch.to === this.nodeId;
      object.target = branch.state === 'taken' ? adjacent ? .95 : .65 : branch.state === 'open' ? adjacent ? .5 : .18 : adjacent ? .6 : .22;
      const material = object.line.material as THREE.LineDashedMaterial;
      material.color.set(COLORS[branch.state]); material.dashSize = ['rejected', 'failed'].includes(branch.state) ? .12 : 100;
      material.gapSize = ['rejected', 'failed'].includes(branch.state) ? .12 : 0;
    });
  }

  private details(): void {
    const model = this.model, star = model?.stars.find((s) => s.id === this.nodeId);
    if (!model || !star) { this.setInspector('<h2>No experiments in this campaign</h2>'); return; }
    const node = star.node, progress = star.job?.progress, last = node.runs.at(-1);
    const runKey = last?.key && this.state?.runs.some((r) => r.key === last.key) ? last.key : null;
    const routes = (title: string, branches: Branch[], outgoing: boolean) => branches.length ? `<hr><p class="hcss-eyebrow">${title}</p><ul class="constellation-branches">${branches.map((branch) => {
      const id = outgoing ? branch.to : branch.from;
      return `<li data-branch-state="${branch.state}"><button type="button" data-star="${esc(id)}">${outgoing ? '→' : '←'} ${esc(id)}</button><span>${esc(branch.labels.join(' or '))}</span><small>${branch.state === 'open' ? 'undecided' : branch.state === 'rejected' ? 'not taken' : branch.state === 'failed' ? 'chosen · run failed' : 'chosen'}</small></li>`;
    }).join('')}</ul>` : '';
    const decisions = model.tree.decisions.filter((d) => d.node === node.id).sort((a, b) => b.utc - a.utc).slice(0, 3);
    this.setInspector(`<p class="hcss-eyebrow">${esc(model.tree.id)}</p><div class="constellation-selected-head"><h2>${esc(node.id)}</h2>
      <span class="constellation-state" style="--star-color:${STAR_COLORS[star.state] ?? STAR_COLORS.waiting}">${esc(stateLabel(star.state))}</span></div>
      <p class="constellation-experiment">${esc(node.experiment ?? (node.kind === 'end' ? 'End of branch' : 'Experiment'))}</p>
      <p class="lab-question">${esc(node.question ?? node.hypothesis ?? 'No question has been recorded for this node.')}</p>
      ${node.hypothesis && node.question ? `<details class="constellation-hypothesis"><summary>Hypothesis</summary><p>${esc(node.hypothesis)}</p></details>` : ''}
      <dl class="lab-facts"><div><dt>Kind</dt><dd>${esc(node.kind === 'fill' ? 'Replicate' : node.kind === 'confirm' ? 'Confirmation' : node.kind)}</dd></div>
      <div><dt>Design</dt><dd>${esc(node.design ?? '—')}</dd></div><div><dt>Recorded runs</dt><dd>${node.runs.length}</dd></div>
      ${star.runner ? `<div><dt>Runner</dt><dd>${esc(star.runner.id)}</dd></div>` : ''}
      ${progress ? `<div><dt>Valid samples</dt><dd>${progress.valid.value ?? '—'} / ${progress.planned.value ?? '—'}</dd></div><div><dt>Voided attempts</dt><dd>${progress.voided.value ?? '—'}</dd></div>` : ''}</dl>
      ${progress?.planned.value ? `<progress class="hcss-progress" aria-label="Experiment valid sample progress" value="${progress.valid.value ?? 0}" max="${progress.planned.value}"></progress>` : ''}
      ${['stale', 'unreachable'].includes(star.state) ? '<p class="lab-note">Showing the last reported progress. Live activity is unavailable.</p>' : ''}
      ${node.decision ? `<div class="constellation-decision"><p class="hcss-eyebrow">RECORDED DECISION</p><p>${esc(node.decision)}</p>${node.decidedUtc ? `<time datetime="${new Date(node.decidedUtc * 1000).toISOString()}">${esc(new Date(node.decidedUtc * 1000).toLocaleString())}</time>` : ''}</div>` : ''}
      ${runKey ? `<a class="hcss-link" href="#runs/${esc(runKey)}">Explore the latest run ↗</a>` : ''}
      ${routes('LED HERE', model.branches.filter((b) => b.to === node.id), false)}
      ${routes('POSSIBLE NEXT STEPS', model.branches.filter((b) => b.from === node.id), true)}
      ${star.detached ? '<p class="lab-note">This node is outside the tree’s start paths. It is shown separately without an invented connection.</p>' : ''}
      ${decisions.length ? `<hr><p class="hcss-eyebrow">RECENT NODE EVENTS</p><ol class="constellation-events">${decisions.map((d) => `<li>${esc(d.text)}</li>`).join('')}</ol>` : ''}
      ${model.diagnostics.length ? `<p class="lab-note">${esc(model.diagnostics.join(' '))}</p>` : ''}`);
  }
  private setInspector(html: string): void {
    if (this.inspector.dataset.content === html) return;
    const top = this.inspector.scrollTop, active = document.activeElement;
    const focusedStar = active instanceof HTMLButtonElement && this.inspector.contains(active) ? active.dataset.star : null;
    const focusedHref = active instanceof HTMLAnchorElement && this.inspector.contains(active) ? active.getAttribute('href') : null;
    const openHypothesis = this.inspector.querySelector('details')?.open ?? false;
    this.inspector.innerHTML = html; this.inspector.dataset.content = html; this.inspector.scrollTop = top;
    const details = this.inspector.querySelector('details'); if (details) details.open = openHypothesis;
    if (focusedStar) [...this.inspector.querySelectorAll<HTMLButtonElement>('[data-star]')].find((b) => b.dataset.star === focusedStar)?.focus({ preventScroll: true });
    if (focusedHref) [...this.inspector.querySelectorAll('a')].find((a) => a.getAttribute('href') === focusedHref)?.focus({ preventScroll: true });
  }

  private fitCamera(): void {
    if (!this.model?.stars.length) return;
    const box = new THREE.Box3(); this.model.stars.forEach((star) => box.expandByPoint(new THREE.Vector3(...star.position)));
    const size = box.getSize(new THREE.Vector3()).addScalar(3), center = box.getCenter(new THREE.Vector3());
    const distance = Math.max(size.y, size.x / Math.max(.2, this.camera.aspect)) / (2 * Math.tan(THREE.MathUtils.degToRad(this.camera.fov / 2))) * 1.18 + size.z;
    this.camera.position.copy(center).add(new THREE.Vector3(0, distance * .12, distance));
    this.camera.lookAt(center); this.controls?.target.copy(center); this.controls?.update();
  }
  private resize(): void {
    if (!this.renderer || !this.visible) return;
    const width = this.viewport.clientWidth, height = this.viewport.clientHeight; if (!width || !height) return;
    const changed = Math.abs(this.camera.aspect - width / height) > .02;
    this.camera.aspect = width / height; this.camera.updateProjectionMatrix(); this.renderer.setSize(width, height, false);
    if (changed) this.fitCamera();
  }
  private positionLabels(): void {
    if (!this.model) return;
    const occupied: { x: number; y: number; w: number; h: number }[] = [];
    const ranked = [...this.model.stars].sort((a, b) => Number(b.id === this.nodeId) - Number(a.id === this.nodeId) || Number(b.live) - Number(a.live));
    for (const star of ranked) {
      const object = this.stars.get(star.id); if (!object) continue;
      const p = object.group.position.clone().add(new THREE.Vector3(0, -.35, 0)).project(this.camera), label = object.label;
      const x = (p.x * .5 + .5) * this.viewport.clientWidth, y = (-p.y * .5 + .5) * this.viewport.clientHeight + 23;
      label.hidden = false;
      const w = label.offsetWidth, h = label.offsetHeight, box = { x: x - w / 2, y: y - h, w, h };
      const outside = p.z > 1 || p.z < -1 || box.x < 6 || box.x + w > this.viewport.clientWidth - 6 || box.y < 65 || box.y + h > this.viewport.clientHeight - 100;
      const collides = occupied.some((r) => box.x < r.x + r.w + 5 && box.x + w + 5 > r.x && box.y < r.y + r.h + 5 && box.y + h + 5 > r.y);
      label.hidden = outside || collides;
      if (!label.hidden) { occupied.push(box); label.style.left = `${x}px`; label.style.top = `${y}px`; }
    }
  }
  private render = (time: number): void => {
    this.frame = 0;
    if (!this.renderer || !this.visible || document.hidden || this.lost) return;
    const dt = this.lastTime ? Math.min(.05, (time - this.lastTime) / 1000) : 0; this.lastTime = time;
    if (Math.floor(time / 1000) !== this.lastSecond) { this.lastSecond = Math.floor(time / 1000); this.refresh(); }
    const motion = !this.paused && !this.reduced.matches && this.connected, ease = motion ? 1 - Math.exp(-dt * 6) : 1;
    if (motion) this.phase += dt;
    for (const star of this.model?.stars ?? []) {
      const object = this.stars.get(star.id); if (!object) continue;
      object.color.lerp(object.target, ease); object.scale += (1 - object.scale) * ease;
      object.group.scale.setScalar(Math.max(.01, object.scale));
      const pulse = star.live && motion ? .5 + .5 * Math.sin(this.phase * 3) : .35;
      const material = object.core.material as THREE.MeshStandardMaterial;
      material.color.copy(object.color); material.emissive.copy(object.color); material.emissiveIntensity = star.live ? 1 + pulse : star.state === 'decided' ? .75 : .18;
      const halo = object.halo.material as THREE.SpriteMaterial; halo.color.copy(object.color);
      halo.opacity = star.live ? .5 + pulse * .25 : star.state === 'decided' ? .28 : .09;
      object.halo.scale.setScalar(star.live ? 2.3 + pulse * .5 : 1.8);
      const orbit = object.orbit.material as THREE.MeshBasicMaterial; orbit.color.copy(object.color);
      orbit.opacity = star.id === this.nodeId ? 1 : star.live ? .7 : .2;
      if (star.live && motion) object.orbit.rotation.z += dt * .5;
    }
    this.model?.branches.forEach((branch, i) => {
      const object = this.branches[i]; if (!object) return;
      object.opacity += (object.target - object.opacity) * ease; (object.line.material as THREE.LineDashedMaterial).opacity = object.opacity;
      object.marker.visible = motion && branch.state === 'taken' && !!this.model?.stars.find((s) => s.id === branch.to)?.live;
      if (object.marker.visible) object.marker.position.copy(object.curve.getPoint((this.phase * .3) % 1));
    });
    this.camera.updateMatrixWorld(); this.positionLabels(); this.renderer.render(this.scene, this.camera);
    if (motion && this.model?.stars.length) this.schedule();
  };
  private schedule = (): void => { if (!this.frame && this.visible && !document.hidden && this.renderer && !this.lost) this.frame = requestAnimationFrame(this.render); };
  private sleep(): void { cancelAnimationFrame(this.frame); this.frame = 0; this.lastTime = 0; }
  private onMotion = (): void => { if (this.visible) { this.refresh(); this.schedule(); } };
  private onVisibility = (): void => { if (document.hidden) this.sleep(); else if (this.visible) { this.refresh(); this.schedule(); } };
  private clearWorld(): void {
    this.world.traverse((object) => { const mesh = object as THREE.Mesh; mesh.geometry?.dispose(); if (mesh.material) for (const material of Array.isArray(mesh.material) ? mesh.material : [mesh.material]) material.dispose(); });
    this.world.clear(); this.stars.clear(); this.branches = []; this.hits = [];
  }
  destroy(): void {
    this.sleep(); clearInterval(this.timer); this.observer.disconnect(); this.controls?.dispose(); this.clearWorld();
    this.reduced.removeEventListener('change', this.onMotion); document.removeEventListener('visibilitychange', this.onVisibility);
    this.root.removeEventListener('click', this.onSelect); this.texture?.dispose();
    this.scene.traverse((object) => { const mesh = object as THREE.Mesh; mesh.geometry?.dispose(); if (mesh.material) for (const material of Array.isArray(mesh.material) ? mesh.material : [mesh.material]) material.dispose(); });
    this.renderer?.dispose(); this.root.replaceChildren();
  }
}
