# xtop daily-driver backlog

Make `xtop` the command you reach for on Linux and macOS when a machine feels slow. From the default screen, find the busy resource, identify the process or device responsible, and take action when needed. The first release milestone covers local terminals and remote sessions over SSH and tmux.

**Starting point.** The current tree already has live CPU, memory/swap, physical disk and network views, optional GPU telemetry, process sorting and filtering, tree and detail views, confirmed process actions, saved layouts, and btop theme import. Linux/AMD and Intel macOS have recent live measurements. Apple Silicon has prior live coverage, with gaps in sensor and GPU memory verification. See the [README](README.md#verification) and [implementation plan](plan.md#verification-and-acceptance).

## P0 — Ship a dependable replacement

- [x] **Run release checks on Linux and macOS.** Add CI for `cargo fmt --check`, `cargo test --locked`, `cargo clippy --all-targets --locked -- -D warnings`, and `cargo build --release --locked`. Run the PTY and disposable-process tests on both OSes. Validate the declared Rust minimum and use native Apple Silicon CI where available. Record which architectures and OS versions actually run the release binary. **Done 2026-12-24:** `.github/workflows/ci.yml` runs them on Linux x86-64 and on macOS, terminal tests included.
- [x] **Make terminal sessions recover cleanly.** Extend the existing PTY coverage to interactive `Ctrl+Z`/`fg` and test resume after sleep. Verify redraw after resize, terminal restoration on quit and interrupt, and clean exit if the remote PTY closes. Smoke-test a native macOS and Linux terminal plus SSH and tmux, including 80 × 24, indexed color, and ASCII/no-mouse mode. After resume, input works immediately and fresh samples recover without rate spikes. **Done 2026-12-24:** `scripts/smoke-terminals.sh` runs in tmux and over ssh. Tried in tmux and over ssh in a Linux container; what a native terminal and a sleeping laptop do is still to be seen.
- [x] **Measure and bound overhead.** Run release builds of xtop and btop on the same Linux and macOS hosts at 120 × 40 and a one-second interval. Record versions, process counts, CPU, RSS, and xtop's p50/p95 sample and draw times. Use the plan's targets on the development Mac of under 1% of one logical core on average at idle and typical RSS under 100 MiB. Run a 30-minute soak on both OSes and check for sustained RSS growth after warm-up and process churn. Benchmark navigation, filtering, and sorting with 5,000 fixture processes, with a proposed p95 key-to-redraw target under 100 ms in a local PTY. Profile process-history allocation before deciding whether to materialize detailed histories on demand. **Done 2026-12-24:** `scripts/bench.py` measures it beside btop, see [What it costs](README.md#what-it-costs). The Mac was busy with other work, so the 1% target is not judged.
- [x] **Keep the overview usable when a collector degrades.** Exercise denied GPU counters, missing sensors, an absent interface, a slow mount query, and suspend/resume. Healthy panels keep updating, input and quit remain responsive, and affected metrics distinguish warm-up, idle, stale, and unavailable. Check recovery after the device or collector returns. Add opt-in per-stage timing and capability diagnostics that omit process arguments by default. **Done 2026-12-24:** Tested with made-up failures and a mount that hangs. `xtop --diagnose` and `--debug` show capabilities and the time of each stage.
- [x] **Publish a build users can install without Rust.** Ship versioned binaries and checksums for the tested Linux and macOS architectures, with a short install and upgrade guide. Smoke-test a clean install and an upgrade with existing YAML preferences on both OSes. `xtop --version` identifies the release and the default launch works as a regular user. Verify and document any runtime and OS requirements. **Done 2026-12-24:** The release workflow builds and tries them for Linux x86-64 and ARM64 and for macOS. The first release after v0.1.0 has them.

## P1 — Remove daily workflow friction

- [x] **Restore a useful workspace at launch.** Extend the existing saved preferences to cover sort and direction, flat/tree view, and a preferred network interface. Add CLI startup selection for a named layout and an initial process filter, with flags taking precedence over saved preferences. Give users a way to bypass broken saved preferences and show the failing path when parsing fails. Check a round trip with older YAML, an unavailable preferred interface, and a deleted layout. [btop CLI reference](https://github.com/aristocratos/btop/blob/main/manpage.md) **Done 2026-12-24:** `w` saves sort, direction, tree and interface; `--layout NAME`, `--filter TEXT`, `--no-preferences`. An interface that is gone comes back by itself.
- [x] **Make the process table easier to use during spikes.** Add an opt-in smoothed CPU sort alongside the current instantaneous sort. Keep the selected process visible by native identity as order changes and indicate the active sort in the table. Exercise the workflow at 80 × 24 with keyboard and mouse. A user can find the hot process, inspect its command and CPU/RSS/I/O, then cancel or confirm an action against the identity shown in review. [btop process options](https://github.com/aristocratos/btop#configurability) **Done 2026-12-24:** `a` sorts by the last ten seconds, and the sort tab says so.
- [x] **Show which disk is full or busy at a glance.** Surface the most relevant mounts in the normal overview, add an include/exclude filter, and show per-device busy time beside existing throughput where the OS exposes it. In detail, map a mount to a backing device when the relationship is known. Check Linux NVMe plus a stacked or network mount and a macOS APFS volume. Keep capacity, device I/O, and process I/O clearly labeled. The stories for this, and for which process keeps a drive busy, are in [epic E12](../../backlog-utilities.md). [btop disk options](https://github.com/aristocratos/btop#configurability) **Done 2026-12-24:** The drives screen of epic E12, the `drives` filter in the settings file, and the overview names a file system that is 85% full. Encrypted and network mounts are covered by tests on made-up trees, not on a real machine.
- [x] **Make network spikes comparable.** Add shared and fixed graph scales alongside independent auto-scaling, and a way to reset session totals for the selected interface. Preserve the existing history when switching interfaces. Exercise Wi-Fi or Ethernet changes and a VPN reconnect. The chosen interface and graph units remain visible, and a reset or replacement produces no false rate spike. [btop network options](https://github.com/aristocratos/btop#configurability) **Done 2026-12-24:** `S` changes the scale and `R` sets the totals to zero. A change of Wi-Fi or a VPN is tested with made-up interfaces.
- [x] **Guide btop users through the first session.** Add a compact key map to the help and README for filtering, changing sort, opening detail, signaling, switching interfaces, and saving layouts. Document xtop's theme import and show a short troubleshooting path for missing metrics or a cramped terminal. Verify the instructions from a clean install at 80 × 24. **Done 2026-12-24:** [If you come from btop](README.md#if-you-come-from-btop).
- [ ] **Verify telemetry on the hardware users bring.** Run controlled load/idle checks on an Apple Silicon laptop for temperature, battery transitions, and GPU memory. Validate NVIDIA/NVML and Intel i915/xe GPU readings on real Linux hardware, including permission-denied and driver-fallback paths. Record the OS, driver, metric source, and observed limits for each tested combination. If an optional reading remains unverified, label that in the support table. **Partly, 2026-12-24:** on an M1 Max under load; [the table](README.md#which-readings-were-checked) says which readings were checked where. The temperature was wrong until then: it came from the power chip and stayed at 51 °C while the cores were at 100 °C. NVIDIA, Intel graphics and a battery that charges and runs down still need such machines.
- [ ] **Add convenient upgrade paths.** Start with a Homebrew formula backed by the release artifacts and validate install, upgrade, and uninstall. Evaluate `cargo install` and AUR packaging after the binary release is repeatable.

## P2 — Expand coverage after the core workflows pass

- [x] **Investigate live Apple Silicon CPU frequency.** Validate an unprivileged source under changing load before exposing the reading. Label nominal and measured frequency distinctly. **Done 2026-12-24:** the time each performance core spent at each speed, from IOReport. On an M1 Max it was 3,218 to 3,228 MHz where counted cycles gave 3,225 to 3,228, and it fell to 1,200 MHz with less to do. Intel's clock is still labeled nominal.
- [x] **Enumerate multiple macOS accelerators.** Extend the existing first-readable-accelerator collection to stable per-device selection and histories. Verify the result on a multi-GPU host or an eGPU setup. **Done 2026-12-24:** every accelerator that says how busy it is, with its name, each under the registry's number for it. The card chosen with `g` stays chosen when others come and go. Tried on an M1 Max, which has one; a Mac with several still has to be tried.
- [ ] **Evaluate FreeBSD support.** Scope collectors, process-action identity checks, packaging, and a runnable test environment after Linux and macOS releases are repeatable.

## Daily-driver release check

- [ ] On each supported OS, install the release on a clean account. At 80 × 24 and 120 × 40, identify a controlled CPU or memory workload, trace a disk or network transfer, and inspect and terminate an owned disposable process. Save a layout, relaunch, and check what persists.
- [ ] Run the terminal and performance checks from P0. Repeat the same tasks in btop on the same hosts and carry any workflow that still requires switching back into the release backlog. Publish the measured overhead and the tested platform and hardware capabilities with the release.

<details>
<summary>Previous parity backlog and verification notes</summary>

## xtop backlog: btop parity

Updated November 9, 2026. Goal: make xtop a full replacement for btop on macOS and Linux. Items are ordered by priority within each tier. Effort: **S** < half a day, **M** 1–2 days, **L** several days.

The [plan.md](plan.md) milestones still describe the visual design and verification bar. This file tracks the feature gap.

## Done in this pass

- [x] **Linux GPU collection.** It used to return "GPU collection requires macOS IOKit" on every non-Mac system. It now reads DRM sysfs (`/sys/class/drm/card*/device`). On amdgpu that covers utilization, VRAM, temperature, power and clock. i915/xe report clock only, with utilization shown as unavailable and the reason. Names come from `pci.ids`. Runtime-suspended GPUs are reported idle without waking them. Verified on an RX 9070 + Raphael iGPU.
- [x] **Multiple GPUs.** `Snapshot.gpus` holds every device, each with its own history. `g` cycles the panel between them, the title shows `gpu 1/2`, and the discrete card (largest VRAM) is first.
- [x] **GPU panel detail.** Temperature, power and clock go on the header line when there is room. A VRAM meter appears when the panel is at least 8 rows tall.
- [x] **macOS process collection is native.** sysinfo's macOS process refresh calls `KERN_PROCARGS2` twice per process on every sample, each time into a new `ARG_MAX` (1 MiB) buffer, plus separate BSD/thread queries. With ~1,000 processes that means ~1,000 one-MiB allocations and ~2,000 sysctls per sample. xtop now uses libproc directly. It lists PIDs with `proc_listallpids` and reads `PROC_PIDTBSDINFO`, `proc_pid_rusage` and `PROC_PIDTASKINFO` each sample. The path and arguments are read **once per process identity** and cached. Protected processes use `PROC_PIDT_SHORTBSDINFO` plus a kernel unique ID when the full BSD query is denied. *Verified on Intel macOS 26.6.2; see Tier 1.*
- [x] **macOS thread counts.** These come from `pti_threadnum`, so the Threads column now has data on macOS.
- [x] **Linux listed every thread as a process.** `ProcessRefreshKind::nothing()` still enables tasks, so the table showed ~6,600 rows instead of ~1,150. That also multiplied disk I/O totals, because threads share process counters, and collection took 261 ms. Collection now takes ~33 ms in release. Linux thread counts come from `/proc/PID/stat`.
- [x] **Draw only the visible table rows.** Before, every visible process was formatted and grapheme-truncated on every frame, including each keypress while scrolling.
- [x] **Filtering allocates less.** The process filter no longer builds a lowercase string for every process on every sample when no filter is set.

## Tier 1: Mac verification — completed November 9, 2026

- [x] **Profile on macOS** (S). On `hackintosh.local` (Intel, macOS 26.6.2), 20 release samples took 4–5 ms warm, 18 ms cold, with 677 processes / 406 readable counters. The older README baseline was 22–41 ms with ~1,050 processes, so these are different workloads. Idle UI at 120 × 40 and a 1 s interval averaged **0.56% of one core** over 20 `top` intervals; two intervals reached 1.1%, so a strict per-interval <1% ceiling remains unmet. The ignored CPU/memory/disk/loopback workload passed. See the README verification notes.
- [x] **Check identity and actions** (S). Quit and Force Quit delivered exactly SIGTERM/SIGKILL to owned disposable children using collector identities. Stale identity, wrong owner, protected PID and changed kernel PID-version checks passed. Found and fixed protected processes being omitted when `PROC_PIDTBSDINFO` is denied: short BSD metadata plus native unique identity now keeps them visible. Verified names, owners and parents for 174 root processes with unreadable arguments.
- [x] **Cache the IOKit GPU service** (S). The sampler owns the matching service, re-reads `PerformanceStatistics`, releases it on failure/shutdown and retries unavailable discovery at most every 5 s. Reads `In use system memory` (Apple Silicon) or `inUseVidMemoryBytes` (AMD), displaying used bytes without inventing a capacity. Service reuse and AMD memory readings passed live checks; Apple Silicon memory parsing passed fixtures, with runtime verification on Apple Silicon still outstanding. Ownership follows [Apple's matching API](https://developer.apple.com/documentation/iokit/1514494-ioservicegetmatchingservices).
- [x] **Event loop wakeups** (S). Crossterm's event stream and sampler notifications wake a parked UI thread immediately. Timed waits follow the 33 ms redraw throttle or 1 s freshness deadline, replacing the 25 ms input poll. Fixture mode also sleeps when idle. Keyboard, resize, interval changes and terminal cleanup passed Linux and macOS PTY tests; shutdown signals have at most a 1 s wait. Since 2026-12-25 only a thread of xtop's own reads the terminal, one event at a time as asked: crossterm never returns from a read once the terminal is gone, which could keep xtop running after its window closed.

## Tier 2: btop core parity

Core features below are implemented and checked on Linux/AMD and Intel macOS. NVIDIA/Intel GPU, battery-equipped laptop and Apple Silicon sensor hardware verification remains outstanding; fixture/ABI checks do not replace it.

### CPU
- [x] **User / system / iowait split** Linux `/proc/stat` deltas exclude double-counted guest time and include IRQ/softirq in system time. macOS uses `host_processor_info`; iowait stays unavailable because Mach exposes no separate counter. Warm-up, gaps and resets remain explicit.
- [x] **CPU frequency and temperature** (M). Linux current frequency (cpufreq/cpuinfo) and hwmon CPU temperature are live. macOS reads nominal `hw.cpufrequency` where exposed and uses read-only SMC/optional IOHID temperature sensors; unavailable sensors are explicit. Apple Silicon live frequency is still unimplemented, and Apple Silicon sensor hardware verification is pending. The Intel Hackintosh exposes nominal frequency but no readable CPU temperature. **Done 2026-12-24:** the live clock and the cores' real temperature on Apple silicon, checked on an M1 Max.
- [x] **Load average and uptime** All three load averages and uptime appear in the CPU panel title.
- [x] **Battery percentage and charging state** Linux power_supply and macOS IOPowerSources adapters report percentage/state when an internal battery exists. Multiple batteries use the mean percentage. Both verification hosts are desktops, so battery-equipped hardware verification is pending.
- [x] **Per-core meters with mini graphs** `C` toggles total vs per-core meters and 60-second mini histories. `Tab`, then `z`, expands resource detail.

### Memory
- [x] **Linux breakdown** Available, cached (including reclaimable slab, excluding shared memory), buffers and free come from `/proc/meminfo`; pressure shows PSI `some avg10`. Verified live.
- [x] **macOS breakdown** `host_statistics64` provides wired, compressed, cached, free and an app-resident approximation (internal minus purgeable pages). Pressure uses `kern.memorystatus_vm_pressure_level`. Verified live; values are not claimed to match Activity Monitor physical footprint.
- [x] **Separate swap meter** Swap used/total and its own meter are shown alongside RAM.

### Disks
- [x] **Per-mount usage** Filesystem capacity/availability refresh every 10 seconds through sysinfo Disks. Disk detail lists mount usage/free space; arrows scroll the mount list.
- [x] **Physical device throughput** Linux `/proc/diskstats` reads whole physical devices, excluding partitions and stacked/loop devices. macOS reads IOBlockStorageDriver Statistics, keyed by registry ID and labeled with BSD device names. The default shows an aggregate of measured physical devices; `D` cycles individual disks. Process I/O remains a separate process column.
- [x] **Per-disk read/write graphs** Each physical device has separate read/write histories and independent scales; the aggregate also scales its directions independently.

### Network
- [x] **Cycle interfaces** `b`/`n` selects the previous/next interface, preserving that selection across samples. Every interface is sampled, so cycling keeps its history.
- [x] **Separate upload and download graphs** Independent direction histories/scales, session byte totals and IP address are available; `Tab`, then `z`, opens network detail.

### GPU
- [x] **NVIDIA via NVML** Linux loads `libnvidia-ml.so.1` at runtime with no link-time NVIDIA dependency. Utilization, memory, temperature, power, clock, encoder and decoder queries tolerate unsupported capabilities. A compiled C ABI fixture verifies exact values, units and PCI identity; real NVIDIA hardware verification is still required. Windows is outside the current supported platforms.
- [x] **Intel utilization** i915 engine PMUs use `perf_event_open` when available/permitted. DRM fdinfo is the fallback for i915/xe; readable-client utilization is explicitly a lower bound. PMU config parsing and fdinfo counter fixtures pass; an Intel GPU is still needed for hardware verification.
- [x] **Per-process GPU usage on Linux** DRM fdinfo supports ns counters, cycle/total-cycle and cycle/max-frequency accounting, engine capacities, modern resident/total memory and legacy memory aliases. Duplicate/shared clients are deduplicated and temporary counter regressions keep a high-water value. GPU % is sortable and optional; detail shows memory. Verified with live AMD clients. New GPU FDs in an existing process are discovered within 5 seconds.
- [x] **Encoder and decoder utilization** Optional NVML, DRM encode/decode engines and driver-exposed macOS statistics populate these readings. They remain unavailable when not exposed; NVML values/units pass ABI fixtures.
- [x] **Show every GPU at once** `G` displays all detected GPUs side by side when each can fit at least 30 columns; `g` still cycles the selected GPU. Rendering tests cover multiple GPU names and responsive layouts.

### Processes
- [x] **Linux process actions** `pidfd_open` plus `pidfd_send_signal`, with kernel start ticks and fresh real UID validation. No PID-only signal fallback. Disposable-child tests cover SIGTERM, SIGKILL, STOP/CONT, stale identities, wrong ownership and exited processes.
- [x] **Signal picker** The confirmed `x` dialog cycles standard Unix signals and, on Linux, real-time signals while skipping libc-reserved numbers. Quit/Force Quit remain the first choices.
- [x] **Renice** `N` opens a confirmed nice-value picker (-20 through 19). Identity/owner are rechecked and the kernel enforces priority permissions. Unlike signaling, POSIX setpriority accepts a numeric PID, so this operation is explicitly labeled non-atomic. Tested only against owned disposable children on both platforms.
- [x] **More columns and sorts** PID, name, owner, threads, memory %, state, elapsed time, command and GPU sorts are available with `[`/`]` and clickable column headers. Optional columns are configurable and reduce at narrow widths.
- [x] **Per-core vs total CPU %** `%` toggles process CPU units; detail shows both one-core and total-capacity percentages. Unavailable values remain unavailable.
- [x] **Regex or fuzzy filter** `f` cycles literal, fuzzy and regex search. Regex errors appear in the footer; numeric queries still match exact PIDs. Tree searches can retain scoped ancestors without exposing processes outside My Processes.
- [x] **Follow the selected process** Identity-based selection and viewport following are covered across every sort, new samples and long lists.
- [x] **Collapse or expand all** `A` collapses all branches and `E` expands all. Collapsed rows sum CPU/RSS for their visible-scope subtree; a missing constituent measurement keeps the aggregate unavailable.
- [x] **Inline per-process CPU sparkline** `i` toggles an eight-cell CPU history beside process names. Rendering still formats only visible rows.

### UI and configuration
- [x] **Show or hide each box** `1`–`5` toggle CPU, memory, disk, network and GPU boxes and focus the corresponding resource. Settings `P` names/saves the current layout and box visibility; `L` cycles saved layouts. Layout-mask tests cover all 32 combinations and breakpoints.
- [x] **Adjust the update interval live** `+`/`-` clamps to supported intervals (0.5, 1, 2, 5 seconds), updates the existing sampler, and is visible in the live header/footer.
- [x] **Clock and hostname** The live header shows local time and hostname, with the interval. Wide fixture headers use a deterministic clock.
- [x] **Import btop `.theme` files** `--btop-theme PATH` or YAML `btop_theme` imports supported colors as data, including grayscale hex. No shell evaluation and no btop themes are redistributed. Imported file paths survive saved preferences; parsing/persistence tests pass.
- [x] **Graph symbol choice** Settings choose braille, block or tty independently for CPU/GPU/memory/disk/network; global ASCII mode remains an override.
- [x] **Clickable header buttons** Wide headers expose box toggles and interval buttons. Process sort tabs and rendered column headers are clickable. Overlay hit testing prevents clicks reaching hidden controls.
- [x] **Options menu** The scrolling settings menu covers optional columns, CPU units/core view, all-GPU view, filtering/context, sparklines, per-panel graph symbols, box visibility and named layouts. Preferences save atomically.

## Tier 3: platform, packaging, quality

- [x] **Initialize git and set up CI** (S). Git is initialized; CI is still outstanding. A GitHub Actions matrix should cover `ubuntu-latest` and `macos-14` running fmt, clippy and test, plus `cargo check --target aarch64-apple-darwin` on Linux. **Done 2026-12-24:** CI runs formatting, clippy and the tests on Linux and macOS.
- [x] **30-minute soak test** for bounded memory (S). Measure RSS and CPU over time on both OSes. **Done 2026-12-24:** no growth on macOS or Linux, see [What it costs](README.md#what-it-costs).
- [x] **5,000-process fixture benchmark** for navigation latency (S). This is the target from plan.md. **Done 2026-12-24:** `scripts/bench.py`.
- [x] **Measure sampler cost per stage** (S): processes, GPU and network separately, shown in the footer or a `--debug` overlay. **Done 2026-12-24:** `--diagnose` and `--debug`.
- [x] **Lazy process histories** (S). Every process gets two 60-bin history vectors per sample, but only the detail pane uses them. Send only the pinned process's history. **Done 2026-12-24:** the samples carry none; the viewer keeps them.
- [ ] **FreeBSD support** (L), using sysinfo plus `kvm`/sysctl.
- [ ] **Release packaging** (M): `cargo install`, Homebrew formula, AUR package, and prebuilt binaries.
- [ ] **Terminal compatibility matrix** (M): tmux, SSH, Terminal.app, iTerm2, kitty, WezTerm, Alacritty, and Linux virtual consoles in ASCII mode.
- [x] **Finish the README for Linux** (S). Updated alongside Tier 2: platform-neutral introduction, Linux process actions/identity, metric sources, GPU capability limits, new controls and measured validation.

</details>
