import * as THREE from 'three';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';
import { esc, gib } from './format';
import { hostName, linkName, site } from './site';
import { labModel, speedColor, type LabModel, type LabReading } from './threejs-data';
import type { State } from '../schema/model';

const BLUE = '#0055ff', CYAN = '#22d3ee', AMBER = '#f4ad65';
const number = (value: number) => value.toLocaleString(undefined, { maximumFractionDigits: 1 });
const rate = (value: number | null) => value === null ? '—' : value >= 1000 ? `${number(value / 1000)} Gb/s` : `${number(value)} Mb/s`;
const reading = (value: LabReading, format: (n: number) => string) => `<span title="${esc(value.reason ?? '')}">${value.value === null ? '—' : esc(format(value.value))}</span>`;
const clamp = (n: number) => Math.min(1, Math.max(0, n));
const point = new THREE.Vector3();

interface HostObject {
  group: THREE.Group; rings: THREE.Line[]; core: THREE.Mesh; label: HTMLButtonElement; position: THREE.Vector3;
  storage: Map<string, { mesh: THREE.Mesh; label: HTMLButtonElement }>;
  disks: THREE.InstancedMesh;
}
interface LinkObject {
  group: THREE.Group; curve: THREE.QuadraticBezierCurve3; forward: Flow; reverse: Flow;
  label: HTMLButtonElement; progress: THREE.Points; line: THREE.Mesh; glow: THREE.Mesh;
  color: THREE.Color; targetColor: THREE.Color;
}

// One particle represents 64 megabits of observed interface traffic. The pool
// caps display density; it never allocates in the render loop.
class Flow {
  readonly points: THREE.Points;
  private positions = new Float32Array(320 * 3);
  private lives = new Float32Array(320);
  private ages = new Float32Array(320).fill(-1);
  private cursor = 0;
  private credit = 0;
  constructor(color: string, private curve: THREE.QuadraticBezierCurve3, private reverse: boolean) {
    const geometry = new THREE.BufferGeometry();
    geometry.setAttribute('position', new THREE.BufferAttribute(this.positions, 3));
    geometry.setAttribute('life', new THREE.BufferAttribute(this.lives, 1));
    const material = new THREE.ShaderMaterial({
      uniforms: { color: { value: new THREE.Color(color) }, dpr: { value: Math.min(devicePixelRatio, 1.5) } },
      vertexShader: `attribute float life; varying float strength; uniform float dpr;
        void main() { strength = life; gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); gl_PointSize = 7.0 * dpr; }`,
      fragmentShader: `uniform vec3 color; varying float strength;
        void main() { float d = length(gl_PointCoord - .5) * 2.; if (d > 1. || strength <= 0.) discard;
          float a = pow(1. - d, 2.) * strength; gl_FragColor = vec4(mix(color, vec3(1.), pow(1. - d, 8.)), a); }`,
      transparent: true, blending: THREE.AdditiveBlending, depthWrite: false,
    });
    this.points = new THREE.Points(geometry, material);
    this.points.frustumCulled = false;
  }
  tick(dt: number, mbps: number, enabled: boolean): void {
    if (!enabled || mbps < 1) { this.ages.fill(-1); this.lives.fill(0); this.credit = 0; }
    else {
      this.credit += Math.min(mbps, 12000) / 64 * dt;
      const count = Math.floor(this.credit); this.credit -= count;
      for (let i = 0; i < count; i++) { this.ages[this.cursor] = 0; this.cursor = (this.cursor + 1) % this.ages.length; }
      for (let i = 0; i < this.ages.length; i++) {
        if (this.ages[i] < 0) continue;
        const t = (this.ages[i] += dt) / 1.6;
        if (t >= 1) { this.ages[i] = -1; this.lives[i] = 0; continue; }
        this.curve.getPoint(this.reverse ? 1 - t : t, point);
        // A narrow deterministic bundle, with no random speed encoding.
        point.y += Math.sin(i * 13.7) * .035;
        point.toArray(this.positions, i * 3);
        this.lives[i] = Math.min(1, t * 12, (1 - t) * 12);
      }
    }
    this.points.geometry.attributes.position.needsUpdate = true;
    this.points.geometry.attributes.life.needsUpdate = true;
  }
  color(value: THREE.Color): void { (this.points.material as THREE.ShaderMaterial).uniforms.color.value.copy(value); }
}

export class LivingLab {
  private state: State | null = null;
  private model: LabModel = { hosts: [], links: [], physical: {} };
  private connected = false;
  private visible = false;
  private paused = false;
  private lost = false;
  private frame = 0;
  private lastFrame = 0;
  private lastSecond = 0;
  private structure = '';
  private selected = '';
  private renderer: THREE.WebGLRenderer | null = null;
  private scene = new THREE.Scene();
  private camera = new THREE.PerspectiveCamera(40, 1, .1, 100);
  private controls: OrbitControls | null = null;
  private world = new THREE.Group();
  private hosts = new Map<string, HostObject>();
  private links = new Map<string, LinkObject>();
  private viewport: HTMLElement;
  private labels: HTMLElement;
  private inspector: HTMLElement;
  private status: HTMLElement;
  private summary: HTMLElement;
  private pauseButton: HTMLButtonElement;
  private reduced = matchMedia('(prefers-reduced-motion: reduce)');
  private observer: ResizeObserver;
  private raycaster = new THREE.Raycaster();
  private hits: THREE.Object3D[] = [];
  private pointerDown: [number, number] = [0, 0];
  private freshTimer: ReturnType<typeof setInterval>;

  constructor(private root: HTMLElement) {
    root.innerHTML = `<div class="lab-heading"><div><p class="hcss-eyebrow">THE LIVING LAB</p><h1 id="threejs-title">Experiments in motion<span>.</span></h1>
      <p class="dash-muted">The machines, the traffic, and the work that continues after the wire goes quiet.</p></div>
      <div class="lab-actions"><button type="button" class="hcss-button" data-variant="outline" data-action="pause" aria-pressed="false">Pause motion</button>
      <button type="button" class="hcss-button" data-variant="outline" data-action="reset">Reset camera</button></div></div>
      <div class="lab-layout"><div class="lab-viewport" aria-label="Interactive 3D lab. Drag to orbit; scroll to zoom. Select labelled machines or connections to inspect them." data-wt-obstacle>
        <div class="lab-scene-heading"><span class="lab-signal"></span><span class="lab-status" role="status">Waiting for the lab</span><span class="lab-summary"></span></div>
        <div class="lab-labels"></div><p class="lab-hint">DRAG TO ORBIT <span>·</span> SCROLL TO ZOOM <span>·</span> SELECT TO INSPECT</p>
        <div class="lab-legend"><span><i class="lab-speed-gradient"></i>Forward · low → full link speed</span><span><i style="--lab-color:${CYAN}"></i>Return traffic</span>
          <span><i style="--lab-color:${AMBER}"></i>Disk activity</span></div></div>
        <aside class="lab-inspector hcss-card" aria-label="Selected lab element" data-wt-obstacle></aside></div>
      <p class="lab-note">Speed runs from red through amber to green relative to each link’s own capacity (1 or 10 Gb/s). Particles show aggregate interface traffic, not individual files or packets. Host rings: CPU / 100%, temperature / 100°C, dirty memory / 1 GiB. Amber bars show device writes on a shared 1 GiB/s scale. Missing readings stay dim.</p>`;
    this.viewport = root.querySelector('.lab-viewport')!;
    this.labels = root.querySelector('.lab-labels')!;
    this.inspector = root.querySelector('.lab-inspector')!;
    this.status = root.querySelector('.lab-status')!;
    this.summary = root.querySelector('.lab-summary')!;
    this.pauseButton = root.querySelector('[data-action="pause"]')!;
    this.pauseButton.addEventListener('click', () => {
      this.paused = !this.paused; this.pauseButton.setAttribute('aria-pressed', String(this.paused));
      this.pauseButton.textContent = this.paused ? 'Resume motion' : 'Pause motion'; this.refresh(); this.schedule();
    });
    root.querySelector('[data-action="reset"]')!.addEventListener('click', () => { this.resetCamera(); this.schedule(); });
    this.labels.addEventListener('click', (e) => {
      const button = (e.target as Element).closest<HTMLButtonElement>('[data-selection]');
      if (button) this.select(button.dataset.selection!);
    });
    this.onVisibility = this.onVisibility.bind(this);
    this.onMotion = this.onMotion.bind(this);
    document.addEventListener('visibilitychange', this.onVisibility);
    this.reduced.addEventListener('change', this.onMotion);
    this.observer = new ResizeObserver(() => { this.resize(); this.schedule(); });
    this.observer.observe(this.viewport);
    this.freshTimer = setInterval(() => { if (this.visible && !document.hidden) { this.refresh(); this.schedule(); } }, 1000);
  }

  update(state: State): void { this.state = state; if (this.visible && !document.hidden) { this.refresh(); this.schedule(); } }
  connection(live: boolean): void { this.connected = live; if (this.visible && !document.hidden) { this.refresh(); this.schedule(); } }
  show(visible: boolean): void {
    this.visible = visible;
    if (visible) { if (!this.renderer) this.mount(); this.resize(); this.refresh(); this.schedule(); }
    else this.sleep();
  }

  private mount(): void {
    try { this.renderer = new THREE.WebGLRenderer({ antialias: true, alpha: false, powerPreference: 'low-power' }); }
    catch {
      this.status.textContent = '3D rendering is unavailable in this browser';
      this.viewport.classList.add('lab-unavailable');
      return;
    }
    const renderer = this.renderer;
    renderer.setPixelRatio(Math.min(devicePixelRatio, 1.5));
    renderer.setClearColor('#070d18');
    renderer.outputColorSpace = THREE.SRGBColorSpace;
    const canvas = renderer.domElement;
    canvas.className = 'lab-canvas'; canvas.setAttribute('aria-hidden', 'true');
    this.viewport.prepend(canvas);
    canvas.addEventListener('webglcontextlost', (event) => {
      event.preventDefault(); this.lost = true; this.sleep(); this.status.textContent = 'Graphics paused · restoring context';
    });
    canvas.addEventListener('webglcontextrestored', () => { this.lost = false; this.refresh(); this.schedule(); });
    this.scene.fog = new THREE.Fog('#0b0d0b', 22, 48);
    this.scene.add(new THREE.AmbientLight('#b5d0ff', 2));
    const light = new THREE.DirectionalLight('#a8d5ff', 4); light.position.set(2, 8, 5); this.scene.add(light);
    const floor = new THREE.Mesh(new THREE.PlaneGeometry(80, 80), new THREE.MeshStandardMaterial({ color: '#080f1d', roughness: .75, metalness: .4 }));
    floor.rotation.x = -Math.PI / 2; floor.position.y = -.7; this.scene.add(floor);
    const grid = new THREE.GridHelper(40, 40, '#293d2a', '#172018'); grid.position.y = -.69;
    (grid.material as THREE.Material).transparent = true; (grid.material as THREE.Material).opacity = .45; this.scene.add(grid);
    this.scene.add(this.world);
    this.controls = new OrbitControls(this.camera, canvas);
    this.controls.enableDamping = false; this.controls.enablePan = false;
    this.controls.minDistance = 10; this.controls.maxDistance = 34;
    this.controls.minPolarAngle = .2; this.controls.maxPolarAngle = Math.PI / 2.1;
    this.controls.addEventListener('change', () => this.schedule());
    canvas.addEventListener('pointerdown', (e) => { this.pointerDown = [e.clientX, e.clientY]; });
    canvas.addEventListener('click', (e) => {
      if (Math.hypot(e.clientX - this.pointerDown[0], e.clientY - this.pointerDown[1]) > 5) return;
      const r = canvas.getBoundingClientRect();
      this.raycaster.setFromCamera(new THREE.Vector2((e.clientX - r.left) / r.width * 2 - 1, -(e.clientY - r.top) / r.height * 2 + 1), this.camera);
      const hit = this.raycaster.intersectObjects(this.hits, false)[0];
      if (hit) this.select(hit.object.userData.selection);
    });
    this.resetCamera();
  }

  private resetCamera(): void {
    const scale = Math.max(1, Math.sqrt(this.model.hosts.length / 5)) * Math.max(1, 1 / this.camera.aspect);
    this.camera.position.set(0, 12.5 * scale, 15.5 * scale);
    this.controls?.target.set(0, .3, 0); this.camera.lookAt(0, .3, 0); this.controls?.update();
  }
  private resize(): void {
    if (!this.renderer || !this.visible) return;
    const width = this.viewport.clientWidth, height = this.viewport.clientHeight;
    if (!width || !height) return;
    const oldFit = Math.max(1, 1 / this.camera.aspect), newFit = Math.max(1, height / width);
    this.camera.position.multiplyScalar(newFit / oldFit);
    if (this.controls) this.controls.maxDistance = 34 * newFit;
    this.renderer.setSize(width, height, false); this.camera.aspect = width / height; this.camera.updateProjectionMatrix();
  }

  private refresh(): void {
    if (!this.state) return;
    this.model = labModel(this.state, Date.now() / 1000, this.connected);
    const stamp = JSON.stringify([this.model.hosts.map((h) => [h.id, h.endpoints, h.disks.map((d) => d.id)]),
      this.model.links.map((l) => [l.id, l.from, l.to, l.sender, l.receiver]), site.hosts, site.links]);
    if (this.renderer && stamp !== this.structure) { this.structure = stamp; this.build(); }
    if (!this.selected || !this.selectionExists()) this.selected = this.model.links[0] ? `link:${this.model.links[0].id}` : this.model.hosts[0] ? `host:${this.model.hosts[0].id}` : '';
    this.syncObjects(); this.details();
    if (this.renderer && !this.lost) this.status.textContent = !this.connected ? 'Feed disconnected · motion stopped'
      : !this.model.hosts.length ? 'Waiting for the lab' : this.reduced.matches ? 'Live measurements · reduced motion'
      : this.paused ? 'Live measurements · motion paused' : 'Live from the lab';
    this.summary.textContent = `${this.model.hosts.length} machines · ${this.model.links.filter((l) => l.active).length} experiments running`;
    this.viewport.dataset.connected = String(this.connected);
  }

  private label(selection: string, className: string): HTMLButtonElement {
    const button = document.createElement('button'); button.type = 'button'; button.className = className;
    button.dataset.selection = selection; this.labels.append(button); return button;
  }
  private mesh(geometry: THREE.BufferGeometry, material: THREE.Material, selection: string): THREE.Mesh {
    const mesh = new THREE.Mesh(geometry, material); mesh.userData.selection = selection; this.hits.push(mesh); return mesh;
  }
  private build(): void {
    this.disposeWorld(); this.labels.replaceChildren(); this.hosts.clear(); this.links.clear(); this.hits = [];
    const count = this.model.hosts.length;
    const radius = Math.max(5.3, Math.sqrt(count) * 2.4);
    this.model.hosts.forEach((host, index) => {
      const angle = index / Math.max(1, count) * Math.PI * 2 - Math.PI * .75;
      const position = new THREE.Vector3(Math.cos(angle) * radius, 0, Math.sin(angle) * radius * .7);
      const group = new THREE.Group(); group.position.copy(position); this.world.add(group);
      const base = this.mesh(new THREE.CylinderGeometry(1.2, 1.4, .2, 48), new THREE.MeshStandardMaterial({ color: '#14243b', metalness: .7, roughness: .3 }), `host:${host.id}`);
      base.position.y = -.4; group.add(base);
      const core = this.mesh(new THREE.IcosahedronGeometry(.47, 1), new THREE.MeshStandardMaterial({ color: '#5a9bff', emissive: BLUE, emissiveIntensity: .6, metalness: .6, roughness: .25 }), `host:${host.id}`);
      core.position.y = .8; group.add(core);
      const cage = new THREE.Mesh(new THREE.IcosahedronGeometry(.7, 1), new THREE.MeshBasicMaterial({ color: BLUE, wireframe: true, transparent: true, opacity: .22 })); cage.position.y = .8; group.add(cage);
      const rings = [BLUE, CYAN, AMBER].map((color, i) => {
        const r = .83 + i * .19, y = .3 + i * .12;
        const points = Array.from({ length: 101 }, (_, k) => new THREE.Vector3(Math.cos(k / 100 * Math.PI * 2) * r, y, Math.sin(k / 100 * Math.PI * 2) * r));
        const bg = new THREE.Line(new THREE.BufferGeometry().setFromPoints(points), new THREE.LineBasicMaterial({ color, transparent: true, opacity: .12 })); group.add(bg);
        const ring = new THREE.Line(new THREE.BufferGeometry().setFromPoints(points), new THREE.LineBasicMaterial({ color, transparent: true, opacity: .9 })); group.add(ring); return ring;
      });
      const storage = new Map<string, { mesh: THREE.Mesh; label: HTMLButtonElement }>();
      const aliases = host.endpoints.filter((e) => e !== host.id);
      for (const [i, id] of aliases.entries()) {
        const mesh = this.mesh(new THREE.BoxGeometry(.55, .32, .65), new THREE.MeshStandardMaterial({ color: '#316283', emissive: CYAN, emissiveIntensity: .15, metalness: .65, roughness: .3 }), `storage:${id}`);
        mesh.position.set((i - (aliases.length - 1) / 2) * .8, -.1, 1.45); group.add(mesh);
        const label = this.label(`storage:${id}`, 'lab-storage-label'); label.textContent = hostName(id); storage.set(id, { mesh, label });
      }
      const disks = new THREE.InstancedMesh(new THREE.BoxGeometry(.13, 1, .13), new THREE.MeshBasicMaterial({ color: AMBER }), Math.max(1, host.disks.length));
      disks.count = host.disks.length; group.add(disks);
      const label = this.label(`host:${host.id}`, 'lab-host-label');
      this.hosts.set(host.id, { group, rings, core, label, position, storage, disks });
    });
    for (const [i, link] of this.model.links.entries()) {
      const from = this.hosts.get(link.from), to = this.hosts.get(link.to);
      if (!from || !to) continue;
      const start = from.position.clone().add(new THREE.Vector3(0, .8, 0));
      const end = to.position.clone().add(new THREE.Vector3(0, .8, 0));
      const sourceStorage = from.storage.get(link.sender);
      if (sourceStorage) start.copy(from.position).add(sourceStorage.mesh.position).add(new THREE.Vector3(0, .2, 0));
      const storage = to.storage.get(link.receiver);
      if (storage) end.copy(to.position).add(storage.mesh.position).add(new THREE.Vector3(0, .2, 0));
      const curve = new THREE.QuadraticBezierCurve3(start, start.clone().lerp(end, .5).add(new THREE.Vector3(0, 3 + i * .55, 0)), end);
      const group = new THREE.Group(); this.world.add(group);
      const line = this.mesh(new THREE.TubeGeometry(curve, 64, .035, 6, false), new THREE.MeshBasicMaterial({ color: BLUE, transparent: true, opacity: .6 }), `link:${link.id}`); group.add(line);
      const hit = this.mesh(new THREE.TubeGeometry(curve, 32, .2, 4, false), new THREE.MeshBasicMaterial({ visible: false }), `link:${link.id}`); group.add(hit);
      const glow = new THREE.Mesh(new THREE.TubeGeometry(curve, 64, .12, 6, false), new THREE.MeshBasicMaterial({ color: BLUE, transparent: true, opacity: .045, depthWrite: false, blending: THREE.AdditiveBlending })); group.add(glow);
      const forward = new Flow(BLUE, curve, false), reverse = new Flow(CYAN, curve, true); group.add(forward.points, reverse.points);
      const progress = new THREE.Points(new THREE.BufferGeometry(), new THREE.PointsMaterial({ size: .065, vertexColors: true, sizeAttenuation: true }));
      progress.position.copy(to.position); progress.position.y = -.25; group.add(progress);
      const label = this.label(`link:${link.id}`, 'lab-link-label');
      const color = new THREE.Color(speedColor(link.traffic.value, link.capacity));
      this.links.set(link.id, { group, curve, forward, reverse, label, progress, line, glow, color, targetColor: color.clone() });
    }
  }

  private syncObjects(): void {
    const matrix = new THREE.Matrix4();
    for (const host of this.model.hosts) {
      const object = this.hosts.get(host.id); if (!object) continue;
      const levels = [host.cpu.value === null ? 0 : host.cpu.value / 100,
        host.temperature.value === null ? 0 : host.temperature.value / 100, host.dirty.value === null ? 0 : host.dirty.value / 1073741824];
      object.rings.forEach((ring, i) => ring.geometry.setDrawRange(0, Math.round(clamp(levels[i]) * 100) + (levels[i] > 0 ? 1 : 0)));
      (object.core.material as THREE.MeshStandardMaterial).emissiveIntensity = host.reachable ? .7 : .03;
      (object.core.material as THREE.MeshStandardMaterial).color.set(host.reachable ? '#5a9bff' : '#354354');
      object.label.innerHTML = `<strong>${esc(hostName(host.id))}</strong><span>${host.reachable ? host.cpu.value === null ? 'online · CPU unavailable' : `${number(host.cpu.value)}% CPU` : 'unreachable or stale'}</span>`;
      object.label.dataset.online = String(host.reachable);
      host.disks.forEach((disk, i) => {
        const height = disk.reading.value === null ? .015 : .015 + clamp(disk.reading.value / 1024) * 1.4;
        const a = i / Math.max(1, host.disks.length) * Math.PI * 1.5;
        matrix.compose(new THREE.Vector3(Math.cos(a) * 1.48, -.3 + height / 2, Math.sin(a) * 1.48), new THREE.Quaternion(), new THREE.Vector3(1, height, 1));
        object.disks.setMatrixAt(i, matrix);
        object.disks.setColorAt(i, new THREE.Color(disk.reading.value === null ? '#283447' : AMBER));
      });
      object.disks.instanceMatrix.needsUpdate = true;
      if (object.disks.instanceColor) object.disks.instanceColor.needsUpdate = true;
    }
    for (const link of this.model.links) {
      const object = this.links.get(link.id); if (!object) continue;
      const speed = link.traffic.value;
      const status = !link.active ? 'waiting' : speed === null ? 'stale' : speed < 1 ? 'idle' : rate(speed);
      const title = `${esc(hostName(link.sender))} <span aria-hidden="true">${link.cell ? '→' : '↔'}</span> ${esc(hostName(link.receiver))}`;
      if (object.label.children.length !== 2) object.label.innerHTML = `<strong></strong><span></span>`;
      if (object.label.firstElementChild!.innerHTML !== title) object.label.firstElementChild!.innerHTML = title;
      object.label.lastElementChild!.textContent = status;
      object.targetColor.set(speedColor(speed, link.capacity));
      object.label.style.setProperty('--lab-speed-color', speedColor(speed, link.capacity));
      const planned = Math.max(1, Math.min(512, link.job.progress.planned.value ?? 100));
      const valid = link.job.progress.valid.value ?? 0, voided = link.job.progress.voided.value ?? 0;
      const denominator = Math.max(1, link.job.progress.planned.value ?? 100);
      const positions: number[] = [], colors: number[] = [];
      for (let i = 0; i < planned; i++) {
        const a = i / planned * Math.PI * 2;
        positions.push(Math.cos(a) * 1.7, 0, Math.sin(a) * 1.7);
        const color = new THREE.Color(i / planned < valid / denominator ? BLUE : '#1c2a40'); colors.push(color.r, color.g, color.b);
      }
      // Invalid attempts get their own outer track; they do not consume the
      // planned valid-sample slots, since the runner retries those samples.
      for (let i = 0; i < Math.min(voided, 128); i++) {
        const a = i / 128 * Math.PI * 2; positions.push(Math.cos(a) * 1.85, 0, Math.sin(a) * 1.85);
        const color = new THREE.Color('#ef6579'); colors.push(color.r, color.g, color.b);
      }
      object.progress.geometry.dispose(); object.progress.geometry = new THREE.BufferGeometry();
      object.progress.geometry.setAttribute('position', new THREE.Float32BufferAttribute(positions, 3));
      object.progress.geometry.setAttribute('color', new THREE.Float32BufferAttribute(colors, 3));
      (object.line.material as THREE.MeshBasicMaterial).opacity = link.active && speed !== null && speed >= 1 ? .65 : .16;
    }
    for (const button of this.labels.querySelectorAll<HTMLButtonElement>('button')) button.setAttribute('aria-pressed', String(button.dataset.selection === this.selected));
  }

  private selectionExists(): boolean {
    return this.model.links.some((l) => `link:${l.id}` === this.selected) || this.model.hosts.some((h) => `host:${h.id}` === this.selected || h.endpoints.some((e) => `storage:${e}` === this.selected));
  }
  private select(id: string): void { this.selected = id; this.syncObjects(); this.details(); this.schedule(); }
  private details(): void {
    const link = this.model.links.find((l) => `link:${l.id}` === this.selected);
    if (link) {
      const job = link.job, p = job.progress;
      const comparisons = job.comparisons.filter((c) => c.cell === link.cell?.id && c.primary);
      const run = this.state?.runs.find((r) => r.run === job.id);
      const html = `<p class="hcss-eyebrow">CONNECTION / ${esc(link.interface ?? 'NO INTERFACE')}</p>
        <h2>${esc(hostName(link.sender))}<span class="lab-arrow">${link.cell ? '→' : '↔'}</span>${esc(hostName(link.receiver))}</h2>
        <p class="lab-inspector-link">${esc(linkName(job.link ?? ''))}</p>
        <div class="lab-big-rate">${rate(link.traffic.value)}</div><p class="dash-muted">${!link.active ? 'Waiting for an active cell' : link.traffic.value === null ? esc(link.traffic.reason ?? 'No reading') : link.traffic.value < 1 ? 'Interface idle now' : 'Observed interface traffic'}${link.capacity ? ` · ${number(link.capacity / 1000)} Gb/s link` : ''}${link.capacity && link.traffic.value !== null ? ` · ${number(Math.min(100, link.traffic.value / link.capacity * 100))}% utilized` : ''}</p>
        <div class="lab-direction-rates"><span>Forward <strong>${rate(link.forward.value)}</strong></span><span>Return <strong>${rate(link.reverse.value)}</strong></span></div>
        <hr><p class="hcss-eyebrow">${esc(job.experiment)}</p><p class="lab-question">${esc(job.question ?? job.hypothesis ?? 'Experiment in progress')}</p>
        <dl class="lab-facts"><div><dt>Corpus</dt><dd>${esc(link.cell?.factors.corpus ?? 'Awaiting active cell')}</dd></div>
        <div><dt>Arm</dt><dd>${esc(link.arm ?? '—')}</dd></div><div><dt>Scenario</dt><dd>${esc(link.cell?.factors.scenario ?? '—')}</dd></div>
        <div><dt>Valid samples</dt><dd>${p.valid.value ?? '—'} / ${p.planned.value ?? '—'}</dd></div><div><dt>Voided attempts</dt><dd>${p.voided.value ?? '—'}</dd></div></dl>
        <progress class="hcss-progress" aria-label="Valid sample progress" max="${p.planned.value || 1}" value="${p.valid.value ?? 0}"></progress>
        <p class="lab-note">Blue segments count valid samples. Pink outer marks count voided attempts (up to 128).</p>
        ${comparisons.length ? `<div class="lab-comparisons"><p class="hcss-eyebrow">LATEST ESTIMATES</p>${comparisons.map((c) => {
          const higher = job.metrics[c.metric]?.higherIsBetter;
          const value = c.ratio.value;
          const estimate = value !== null && value > 0 ? higher === null || higher === undefined ? `${number(value)}× ratio` : `${number(higher ? value : 1 / value)}× speed` : '—';
          return `<p><strong>${esc(c.arm)}</strong><span>${estimate} · ${esc(c.verdict)} · ${c.blocks ?? '—'} blocks</span></p>`;
        }).join('')}</div>` : ''}
        ${run ? `<a class="hcss-link" href="#runs/${esc(run.key)}">Explore the run ↗</a>` : ''}
        <p class="lab-note">Traffic includes other activity on the observed interface. Disk activity is shown per host, not attributed to an experiment.</p>`;
      this.inspector.style.setProperty('--lab-speed-color', speedColor(link.traffic.value, link.capacity));
      this.setDetails(html); return;
    }
    const host = this.model.hosts.find((h) => `host:${h.id}` === this.selected || h.endpoints.some((e) => `storage:${e}` === this.selected));
    if (!host) { this.setDetails('<p class="hcss-eyebrow">THE LIVING LAB</p><h2>Waiting for machines</h2><p>Hosts and experiments will appear when the feed arrives.</p>'); return; }
    const endpoint = this.selected.startsWith('storage:') ? this.selected.slice(8) : host.id;
    const diskValues = host.disks.map((d) => d.reading.value);
    const diskTotal = diskValues.length && diskValues.every((v) => v !== null) ? diskValues.reduce<number>((a, b) => a + b!, 0) : null;
    this.setDetails(`<p class="hcss-eyebrow">${endpoint === host.id ? 'MACHINE' : 'STORAGE ENDPOINT'}</p><h2>${esc(hostName(endpoint))}</h2>
      <p class="dash-muted">${endpoint !== host.id ? `On ${esc(hostName(host.id))} · ` : ''}${host.reachable ? 'Online' : 'Unreachable or stale'}</p>
      <dl class="lab-facts"><div><dt><i style="--lab-color:${BLUE}"></i> CPU busy</dt><dd>${reading(host.cpu, (v) => `${number(v)}%`)}</dd></div>
      <div><dt><i style="--lab-color:${CYAN}"></i> Peak temperature</dt><dd>${reading(host.temperature, (v) => `${number(v)}°C`)}</dd></div>
      <div><dt><i style="--lab-color:${AMBER}"></i> Dirty memory</dt><dd>${reading(host.dirty, (v) => `${number(v / 1048576)} MiB`)}</dd></div>
      <div><dt>Observed device writes</dt><dd>${diskTotal === null ? '—' : `${number(diskTotal)} MiB/s`}</dd></div></dl>
      ${host.endpoints.length > 1 ? `<hr><p class="hcss-eyebrow">STORAGE ENDPOINTS</p><ul class="lab-storage-list">${host.endpoints.map((e) => {
        const disk = this.state?.hosts[e]?.metrics.diskFree;
        return `<li><strong>${esc(hostName(e))}</strong><span>${disk?.value != null && host.reachable ? `${gib(disk.value)} free` : 'Free space unavailable'}</span></li>`;
      }).join('')}</ul>` : ''}
      <hr><p class="hcss-eyebrow">DEVICE WRITES</p><ul class="lab-storage-list">${host.disks.map((d) => `<li><strong>${esc(d.label)}</strong>${reading(d.reading, (v) => `${number(v)} MiB/s`)}</li>`).join('') || '<li>No device readings available</li>'}</ul>
      <p class="lab-note">Sensors describe the physical host. Device counters may include unrelated work and are not mapped to a storage pool. Hover unavailable values for the reason.</p>`);
  }
  private setDetails(html: string): void {
    // Keep keyboard focus and scroll position when incoming measurements repeat.
    if (this.inspector.dataset.content !== html) {
      const scroll = this.inspector.scrollTop;
      const focused = this.inspector.contains(document.activeElement) && document.activeElement instanceof HTMLAnchorElement ? document.activeElement.getAttribute('href') : null;
      const template = document.createElement('template'); template.innerHTML = html;
      // Preserve existing value elements so CSS color transitions have a previous
      // rendered color, rather than restarting from a newly created element.
      const morph = (current: Node, next: Node): void => {
        if (current.nodeType !== next.nodeType || current.nodeName !== next.nodeName) { current.parentNode?.replaceChild(next.cloneNode(true), current); return; }
        if (current.nodeType === Node.TEXT_NODE) { if (current.nodeValue !== next.nodeValue) current.nodeValue = next.nodeValue; return; }
        if (current instanceof Element && next instanceof Element) {
          for (const attr of [...current.attributes]) if (!next.hasAttribute(attr.name)) current.removeAttribute(attr.name);
          for (const attr of [...next.attributes]) if (current.getAttribute(attr.name) !== attr.value) current.setAttribute(attr.name, attr.value);
        }
        if (current.childNodes.length !== next.childNodes.length) {
          while (current.firstChild) current.removeChild(current.firstChild);
          for (const child of [...next.childNodes]) current.appendChild(child.cloneNode(true));
        }
        else [...current.childNodes].forEach((child, i) => morph(child, next.childNodes[i]));
      };
      if (this.inspector.childNodes.length !== template.content.childNodes.length) this.inspector.replaceChildren(template.content);
      else [...this.inspector.childNodes].forEach((node, i) => morph(node, template.content.childNodes[i]));
      this.inspector.dataset.content = html; this.inspector.scrollTop = scroll;
      if (focused) [...this.inspector.querySelectorAll('a')].find((a) => a.getAttribute('href') === focused)?.focus({ preventScroll: true });
    }
  }

  private project(label: HTMLElement, position: THREE.Vector3, offset = 0): void {
    const p = position.clone().project(this.camera);
    label.style.left = `${(p.x * .5 + .5) * this.viewport.clientWidth}px`;
    label.style.top = `${(-p.y * .5 + .5) * this.viewport.clientHeight + offset}px`;
    label.hidden = p.z > 1 || p.z < -1;
  }
  private separateLabels(): void {
    const occupied: { x: number; y: number; w: number; h: number }[] = [];
    // Machine labels get first choice; connection labels find the nearest clear
    // screen space as the camera moves, rather than covering a machine's name.
    const labels = ['.lab-host-label', '.lab-storage-label', '.lab-link-label']
      .flatMap((selector) => [...this.labels.querySelectorAll<HTMLElement>(selector)]);
    for (const label of labels) {
      if (label.hidden) continue;
      const w = label.offsetWidth, h = label.offsetHeight;
      const originalX = parseFloat(label.style.left), originalY = parseFloat(label.style.top);
      const candidates = [0, -18, 18, -40, 40, -65, 65, -95, 95, -130, 130]
        .flatMap((dy) => [0, -70, 70].map((dx) => ({ dx, dy, cost: Math.abs(dy) + Math.abs(dx) * 1.3 })))
        .sort((a, b) => a.cost - b.cost);
      for (const { dx, dy } of candidates) {
        const x = Math.max(w / 2 + 10, Math.min(this.viewport.clientWidth - w / 2 - 10, originalX + dx));
        const y = Math.max(h + 62, Math.min(this.viewport.clientHeight - 90, originalY + dy));
        const box = { x: x - w / 2, y: y - h, w, h };
        if (occupied.some((r) => box.x < r.x + r.w + 7 && box.x + box.w + 7 > r.x && box.y < r.y + r.h + 7 && box.y + box.h + 7 > r.y)) continue;
        label.style.left = `${x}px`; label.style.top = `${y}px`; occupied.push(box); break;
      }
    }
  }
  private render = (time: number): void => {
    this.frame = 0;
    if (!this.renderer || !this.visible || document.hidden || this.lost) return;
    const dt = this.lastFrame ? Math.min(.05, (time - this.lastFrame) / 1000) : 0;
    this.lastFrame = time;
    if (Math.floor(time / 1000) !== this.lastSecond) { this.lastSecond = Math.floor(time / 1000); this.refresh(); }
    const motion = !this.paused && !this.reduced.matches;
    for (const link of this.model.links) {
      const object = this.links.get(link.id); if (!object) continue;
      const enabled = motion && link.active;
      object.color.lerp(object.targetColor, motion ? 1 - Math.exp(-dt * 5) : 1);
      (object.line.material as THREE.MeshBasicMaterial).color.copy(object.color);
      (object.glow.material as THREE.MeshBasicMaterial).color.copy(object.color);
      object.forward.color(object.color);
      object.forward.tick(dt, link.forward.value ?? 0, enabled); object.reverse.tick(dt, link.reverse.value ?? 0, enabled);
    }
    this.camera.updateMatrixWorld();
    for (const object of this.hosts.values()) {
      this.project(object.label, object.position.clone().add(new THREE.Vector3(0, 1.8, 0)));
      for (const storage of object.storage.values()) this.project(storage.label, object.position.clone().add(storage.mesh.position), 14);
    }
    for (const object of this.links.values()) this.project(object.label, object.curve.getPoint(.5), -38);
    this.separateLabels();
    this.renderer.render(this.scene, this.camera);
    if (motion && this.connected) this.schedule();
  };
  private schedule(): void { if (!this.frame && this.visible && !document.hidden && this.renderer && !this.lost) this.frame = requestAnimationFrame(this.render); }
  private sleep(): void { cancelAnimationFrame(this.frame); this.frame = 0; this.lastFrame = 0; }
  private onVisibility(): void { if (document.hidden) this.sleep(); else if (this.visible) { this.refresh(); this.schedule(); } }
  private onMotion(): void { this.refresh(); this.schedule(); }
  private disposeWorld(): void {
    this.world.traverse((object) => {
      const drawable = object as THREE.Mesh;
      drawable.geometry?.dispose();
      if (drawable.material) for (const material of Array.isArray(drawable.material) ? drawable.material : [drawable.material]) material.dispose();
    });
    this.world.clear();
  }
  destroy(): void {
    this.sleep(); clearInterval(this.freshTimer); this.observer.disconnect(); this.controls?.dispose();
    document.removeEventListener('visibilitychange', this.onVisibility); this.reduced.removeEventListener('change', this.onMotion);
    this.disposeWorld();
    this.scene.traverse((object) => { const mesh = object as THREE.Mesh; mesh.geometry?.dispose(); if (mesh.material) for (const m of Array.isArray(mesh.material) ? mesh.material : [mesh.material]) m.dispose(); });
    this.renderer?.dispose(); this.root.replaceChildren();
  }
}
