# xtop Rust and ratatui implementation plan

Updated October 10, 2026.

**Theme configuration implemented:** the original design tokens live in YAML; 17 HoloCSS palettes are bundled with source provenance and license. `t` / `T` cycles themes, `--theme` sets startup selection, and YAML supports preferences, inheritance and token overrides. RGB/indexed/monochrome and ASCII fallbacks remain available. See [themes/README.md](themes/README.md).

**Status:** M1–M3 implemented. The Rust/ratatui fixture app gives CPU and GPU equal prominence across the top, with compact layouts, graphs/meters, keyboard/mouse navigation, and terminal cleanup. The 120 × 40 screen displays 24 process rows. Live collection is the default, including IOKit GPU utilization on verified Apple Silicon hardware. M3 adds pause, All/My scopes, collapsible trees, pinned detail, confirmed native process actions, settings and preference persistence; native memory/pressure and physical-device throughput remain M4 work. See [README.md](README.md) for run commands and verification limits.

Build `xtop` as a macOS-first terminal resource monitor in Rust using ratatui. Its appearance should closely resemble btop: colored box frames, dense process rows, block and braille history graphs, inline meters, and a compact keyboard-driven interface. Preserve the earlier goal of Activity Monitor usefulness through clear macOS metrics, process inspection, and practical process controls.

## Scope and priorities

1. Establish the btop visual appearance with deterministic sample data.
2. Connect accurate live CPU, GPU, memory, process, disk, and network measurements; expose unavailable capabilities clearly.
3. Make searching, sorting, inspecting, and acting on processes reliable.
4. Keep sampling and terminal rendering lightweight.
5. Polish macOS terminal compatibility and distribute a command-line executable.

The implementation uses terminal cells for all layout and sizing. Rust, ratatui, and the Crossterm backend form the application foundation. The previous mkit/GPUI desktop design and pixel-based sizing are superseded.

Apple Silicon macOS is the initial development target. Keep OS collection behind an interface so Intel macOS and other operating systems can follow after testing. Establish the minimum supported macOS version and Rust toolchain during the first build milestone.

## Visual direction

Use [btop](https://github.com/aristocratos/btop) as the primary reference for composition, density, frames, graph glyphs, keyboard hints, and selection. Create an original Rust implementation and an original default palette. Any reuse of upstream source or theme assets needs a separate license review.

The default theme should have:

- A near-black background, bright neutral values, and subdued but readable labels.
- Thin rounded Unicode frames with panel titles embedded in the top border.
- Cyan CPU, rose GPU, violet memory, amber disk, and green network accents. Use these consistently in borders, meters, and graphs.
- Equally sized CPU and GPU panels at the top of the full and compact overview. Keep both usage percentages visible in narrow layouts.
- More saturated data marks than panel borders, keeping the data visually dominant.
- One-line process rows with right-aligned numbers and a restrained selection background plus a visible selection marker.
- Small inline key hints, compact status information, and no empty spacer rows between table entries.
- No dependency on Nerd Fonts, emoji, or graphical terminal extensions.

The app inherits font family and font size from the user's terminal. Density comes from using cells efficiently: one-row headers, one-row table entries, zero vertical panel padding, and at most one cell of horizontal inset. Use a small shared theme and geometry module rather than scattering color and padding constants throughout widgets.

Provide RGB, indexed-color, and monochrome styles, plus an ASCII glyph fallback. Expose explicit overrides for color and glyph capabilities; terminal capability detection should be treated as a best effort. Make panel names, units, pressure states, and selected rows understandable without color.

## Default layout

Target the full overview at 120 columns × 40 rows and larger:

```text
 xtop                          / filter   p pause   ? help   q quit
╭─ cpu ────────────────────────╮ ╭─ gpu ──────────────────────────╮
│ total %     per-core meters │ │ GPU utilization %              │
│ CPU history / user / system │ │ utilization meter / history    │
╰─────────────────────────────╯ ╰────────────────────────────────╯
╭─ memory ───────────╮ ╭─ processes ──────────────────────────────╮
│ pressure history  │ │ CPU  Memory  Disk       all / mine / apps │
│ used / physical   │ │ Name          PID    CPU %   Memory      │
│ wired / compressed│ │ cargo         4281   178.3   864 MiB     │
│ swap              │ │ WindowServer   312    39.1   421 MiB     │
╰───────────────────╯ │ dense process rows, optional tree view   │
╭─ disk ────────────╮ │                                         │
│ read / write      │ │                                         │
│ throughput graph  │ │                                         │
╰───────────────────╯ │                                         │
╭─ network ─────────╮ │                                         │
│ receive / send    │ │                                         │
│ interface history │ │                                         │
╰───────────────────╯ ╰─────────────────────────────────────────╯
 1s interval   60s history   sample freshness   process count
```

The diagram shows arrangement rather than exact proportions. Implement layout from the current terminal `Rect` using ratatui constraints.

| Region | Default allocation |
| --- | --- |
| Top command strip | 1 row |
| CPU/GPU band | Approximately 9–11 rows at 120 × 40; equal-width panels separated by one cell |
| Lower resource rail | Approximately 30–34 columns; memory gets more height than disk/network |
| Process panel | All remaining width and lower-region height |
| Footer | 1 row |

The process table should show at least 20 process rows at 120 × 40 when detail is closed. Avoid rendering both an outer process frame and a redundant inner table frame. Show CPU and memory together in the default table; changing a metric lens changes the primary sort and relevant secondary columns.

### Terminal resize behavior

- **120 × 40 and larger:** full btop overview, equally prominent CPU/GPU histories, per-core CPU meters, resource rail, and process table.
- **80 × 24 through smaller overview sizes:** side-by-side compact CPU/GPU panels, a reduced resource area, and fewer table columns. Keep process name, CPU, and memory visible; omit optional threads, user, history, and then PID as necessary.
- **Below 80 × 24:** process-focused view with CPU and GPU usage always visible in compact system totals and switchable resource detail. Remove graphs before sacrificing process readability.
- **Below a usable floor, initially 40 × 12:** show a concise resize message with a working quit shortcut. Handle zero-size regions safely.

Recompute layout after resize and preserve the selected process. Truncate names according to terminal display width, including wide Unicode characters. Sanitize terminal control sequences and embedded newlines from process names and metadata before rendering.

## Ratatui rendering approach

Start with built-in widgets where they fit, then add small custom widgets for the btop appearance.

| UI area | Approach |
| --- | --- |
| Panel frames and labels | `Block`, styled borders, and titles |
| CPU history | `Chart` or a custom history widget using braille/half-block cells |
| GPU utilization | Dedicated top-level panel, percentage, meter, and 0–100% history; explicit unavailable state |
| Narrow histories | `Sparkline`, with explicit ranges and time labels |
| Per-core and memory bars | Compact custom segmented meter; prototype with `Gauge` or `LineGauge` |
| Process list | `Table` and persistent `TableState`, with numeric sorting owned by the app |
| Process detail, help, settings | Bounded popup or lower detail pane using `Clear` and `Paragraph` |
| Scroll position | `Scrollbar` where space permits |

Store `TableState` across frames and remap its selected index from a stable process identity after filtering or sorting. Ratatui's table supports selection and scrolling, but application state must preserve the selected process when row order changes. See the [Table documentation](https://docs.rs/ratatui/latest/ratatui/widgets/struct.Table.html).

Keep draw functions free of system calls and process actions. Clip every custom widget to its assigned rectangle. Use a bounded 60-second history, bucketed to the available graph width, with actual timestamps so changing sample interval does not change the meaning of the x-axis. CPU charts use fixed percentage bounds; disk/network graphs show their current scale and use a gradual autoscale reduction to avoid constant visual jumping.

Prefer event-driven redraws after input, resize, or a new sample. Cap redraws at approximately 20–30 per second during interaction; do not continuously redraw idle telemetry at that rate. The sampling interval and UI responsiveness are independent.

## Application architecture

Start with a single Rust binary crate and a simple event → update → render flow. A standard background sampling thread is sufficient initially; introduce an async runtime only if later collection requirements justify it. Ratatui documents several suitable [application patterns](https://ratatui.rs/concepts/application-patterns/).

```text
src/
  main.rs                 CLI parsing and application startup
  terminal.rs             raw mode, alternate screen, cleanup, suspend/resume
  app.rs                  persistent state and event loop
  action.rs               typed keyboard and mouse actions
  config.rs               preferences, CLI overrides, saved settings
  theme.rs                palette, glyphs, styles, cell geometry
  model.rs                snapshots, process identities, metric availability
  collectors/
    mod.rs                collector interface and worker lifecycle
    system.rs             baseline sysinfo collection
    macos.rs              native macOS metric extensions
  history.rs              bounded series, rate calculations, graph bucketing
  processes.rs            filtering, numeric sorting, grouping, selection
  process_actions.rs      revalidated termination commands
  ui/
    mod.rs                frame composition
    layout.rs             terminal-size layout modes
    cpu.rs                CPU panel
    gpu.rs                GPU panel and availability states
    memory.rs             memory and pressure panel
    disk.rs               disk throughput panel
    network.rs            interface throughput panel
    table.rs              process table
    detail.rs             selected-process inspection
    widgets.rs            shared meters and history rendering
tests/
  fixtures/               deterministic snapshots and histories
  rendering/              terminal buffer snapshots
  interactions/           action and selection scenarios
```

Use `ratatui`, a compatible `crossterm`, and `sysinfo` as the initial core dependencies. Add configuration/CLI/error crates only where they reduce real complexity. Choose mutually compatible stable versions and an explicit Rust minimum version in milestone 1, then commit `Cargo.lock`.

The sampler owns previous counters and histories. It publishes immutable timestamped snapshots through a shared latest-snapshot slot, keeping locking brief. The UI consumes the newest snapshot and discards obsolete intermediate UI updates without losing sampler-owned history. Do not allow a slow terminal to create an unbounded sample backlog.

A thread of its own reads events from Crossterm and wakes the UI thread, which never reads the terminal itself: once a terminal is gone, Crossterm does not return. Apply typed actions according to input mode: normal navigation, search editing, settings, detail, or confirmation. On shutdown, signal and join the worker. Log to a file or another safe sink rather than writing diagnostics into the alternate-screen UI.

## Live metrics and macOS semantics

Use sysinfo for the baseline and native macOS APIs for fields it cannot supply accurately. M2 uses libproc for readable process CPU/RSS/I/O and IOKit for capability-dependent GPU utilization; the current disk panel aggregates readable process I/O, while physical-device throughput remains M4 work. Collect the baseline without elevated privileges. Treat restricted and unavailable values as explicit states, not zero.

| Area | First implementation | Later additions |
| --- | --- | --- |
| CPU | Aggregate and per-core usage, process CPU, CPU time where available | Native user/system/idle breakdown, verified core topology |
| GPU | M2 capability investigation and system utilization/history where verified; retain the prominent panel with an explicit unavailable/restricted state otherwise | Per-process attribution and additional GPU metrics only after separate verification |
| Memory | Physical/used memory, swap, process RSS | Native physical footprint, wired/compressed memory, verified OS pressure state |
| Processes | PID, parent, owner where available, name, start identity, CPU, memory | Threads and lazy executable/app metadata, app grouping |
| Disk | Per-process I/O where supported, filesystem capacity clearly labeled | Verified physical-device read/write throughput |
| Network | Receive/send counters by selected interface | Per-process attribution only after a supported collector spike |
| Battery | Capability-gated power-source and charge data | Additional verified power measurements |

Process CPU uses 100% per logical core and can exceed 100%; the system aggregate uses 0–100% of total capacity. CPU needs two separated samples before it is meaningful. Sysinfo's process memory is resident memory, so label it RSS unless a native footprint collector supplies another measurement. See [sysinfo's process definitions](https://docs.rs/sysinfo/latest/sysinfo/struct.Process.html).

Improve the memory panel toward Activity Monitor's useful distinctions: pressure, wired/compressed memory, and swap. Validate candidate Mach, sysctl, and libproc APIs before exposing those fields. Do not derive pressure solely from a RAM-used percentage or label a custom score as Apple's pressure graph. Use [Apple's memory definitions](https://support.apple.com/guide/activity-monitor/view-memory-usage-actmntr1004/mac) to guide the metric contract.

Use `(PID, native start identity)` as the preferred process key, falling back to the strongest identity available from the baseline collector. Compute byte rates from counter deltas and monotonic elapsed time. Reset baselines on process replacement, counter reset, sleep/wake, or interface replacement. Distinguish warming up, measured zero, unavailable, restricted, and stale samples.

Default sample interval: 1 second, configurable to 0.5, 1, 2, or 5 seconds. Collect static metadata lazily and cache it. Do not spawn `top`, `ps`, or privileged tools every tick. Energy Impact parity, temperatures, fans, and process-level networking remain independent capability investigations.

GPU visibility is a core requirement. M2 integrates the native IOKit Device Utilization % property after a controlled Apple M1 Max workload check. Continue verifying its meaning, hardware coverage, sampling cost, and permission requirements before expanding supported hardware. Document the selected source and compare it against Activity Monitor's GPU history under a controlled workload. Never infer GPU usage from CPU activity, invent per-core readings, or treat unavailable data as zero. Keep the GPU panel visible with an explicit availability state when no suitable source is available; privileged collection must be optional and explicitly enabled.

## Interaction and process usefulness

| Key | Action |
| --- | --- |
| `q`, `Ctrl+C` | Quit and restore the terminal; handle Ctrl+C explicitly in raw mode |
| `?` | Help overlay |
| `/` | Search by name, PID, and available owner/app metadata |
| `Esc` | Close the active overlay or leave search |
| Up/Down, `j`/`k` | Move process selection |
| Page Up/Down, Home/End | Navigate the process list |
| `Tab`, `Shift+Tab` | Cycle panel focus |
| `1`–`4` | Focus CPU, memory, disk, or network |
| `5` | Focus GPU; inspect its detail in narrow layouts |
| `c`, `m`, `d` | Sort the process table by CPU, memory, or available disk I/O |
| `r` | Toggle ascending/descending, select the first row, and scroll to the top |
| `p` | Pause/resume the displayed process list while system panels continue |
| `v` | Toggle process tree; `t` / `T` cycles themes |
| `Enter` | Inspect the selected process |
| `s` | Settings |
| `x` | Open an explicit Quit/Force Quit action dialog |

Search mode consumes printable characters as text rather than activating normal-mode shortcuts. Support optional mouse selection and scrolling, with hit regions based on the actual current layout. Keyboard behavior must remain complete without mouse support.

Sort numbers as numbers, place unavailable values consistently, and use identity as a stable tie-breaker. Preserve selection by identity while ranks change. Briefly hold visible ordering during active navigation, or let the user explicitly pause it, so moving rows do not change the action target.

The detail pane should show full identity, CPU/memory history, parent, owner, executable path when available, and available I/O. Add All Processes and My Processes scopes early; introduce app grouping only with a credible mapping from process metadata. Process trees and app groups are separate views. Label summed group memory as an aggregate rather than unique physical RAM.

Quit sends a graceful termination request; Force Quit is a separate action. Before acting, confirm the exact process, recheck its current identity, and report permission or exit errors in the UI. Keep the action service separate from rendering and collection. Test native termination only against disposable child processes. Group-wide termination is deferred until its exact target semantics are defined.

## Terminal lifecycle and compatibility

Enter raw mode and the alternate screen, hide the cursor for navigation, and show it in text entry when appropriate. Restore cursor visibility, mouse mode, raw mode, and alternate-screen state on normal exit, errors, and recoverable panics. Follow ratatui's [raw-mode guidance](https://ratatui.rs/concepts/backends/raw-mode/) and verify actual terminal behavior.

Handle resize, Ctrl+C, and Unix termination cleanly. Plan explicit suspend/resume support on macOS: leave raw/alternate-screen modes before stopping and reinitialize/redraw after continuation. Terminal restoration after uncatchable termination cannot be guaranteed.

Test the RGB theme and fallback modes in Terminal.app, iTerm2, and a modern terminal such as Ghostty or Kitty, plus tmux and SSH to a Mac. Check Unicode border/graph alignment, input sequences, mouse wheel behavior, resize, and cleanup. Respect standard monochrome preferences such as `NO_COLOR`, with CLI overrides documented.

## Implementation milestones

### 1. Terminal skeleton and btop-style fixture UI

**Completed October 10, 2026.** Dependencies are locked to ratatui 0.30.2 and Crossterm 0.29.0, with Rust 1.88 declared as the minimum. Deterministic text/style snapshots and Unix PTY lifecycle tests cover the milestone. The executable's macOS deployment floor is 11.0; older-runtime and emulator-specific visual checks remain unverified.

Create the Rust project, pin compatible dependencies, establish terminal cleanup, and render the full overview with deterministic fixtures. Implement theme tokens, borders, compact table, CPU/GPU histories, segmented meters, and all layout breakpoints. Include high CPU values, long Unicode names, unavailable GPU readings/cells, and tiny-window fixtures.

**Exit:** `cargo run` opens a recognizable btop-like terminal display with CPU and GPU front and center; resize and quit work cleanly; the 120 × 40 layout shows at least 20 process rows.

### 2. Live baseline collection

**Completed October 10, 2026.** The background sampler uses sysinfo 0.37.2 plus native macOS libproc/IOKit adapters. Default live data includes system/core CPU, process CPU/RSS, RAM/swap, selected-interface network rates, and readable per-process I/O totals. GPU utilization was verified on Apple M1 Max with a controlled Metal workload. Sampling intervals, bounded timestamped histories, latest-snapshot delivery, warm-up/reset/stale/error states, and clean worker shutdown are implemented. Controlled CPU/memory/disk/loopback workload tests and live PTY input/cleanup checks validate this milestone. See README for metric scope and hardware limits.

Connect the background worker to CPU, processes, RSS, swap, interface counters, and supported disk counters. Investigate and integrate a verified macOS GPU utilization source where available, keeping GPU availability explicit. Implement histories, timestamps, CPU warm-up, rate calculations, stale/error states, and a configurable interval.

**Exit:** live data responds correctly to controlled CPU, memory, disk, and network workloads; GPU usage responds to a controlled GPU workload on verified hardware or reports the documented capability limitation; input stays responsive during sampling.

### 3. Process workflows

**Completed October 10, 2026.** Process pause preserves rows and histories while system panels continue. All/My scopes use numeric UIDs; trees sort roots/siblings and support branch collapse. Detail includes parent/status/command and CPU/RSS histories with pinned identity and scrolling. Quit/Force Quit require review and confirmation; the separate macOS service rechecks owner/start identity and uses a PID-version audit token. Settings apply immediately and save theme/interval/columns/layout to a separate atomic preferences YAML. Native disposable-child and full live PTY search/detail/confirmed-Quit tests verify the exit workflow. App grouping, native thread counts and additional macOS metrics remain later work.

Implement search, numeric sort, stable selection, pause, scopes, tree view, and the detail pane. Add safe termination commands and the help/settings overlays. Persist theme, interval, columns, and layout preset in a documented config location.

**Exit:** a user can find a busy process, inspect it, change sorting without losing selection, and terminate an owned test process reliably.

### 4. macOS-specific usefulness

Spike and integrate footprint, wired/compressed memory, OS pressure state, thread counts, physical-device throughput, and battery data where supported. Add cached app identity/grouping only after verifying attribution. Document each metric's source, units, permissions, and fallback.

**Exit:** the app provides useful macOS context while reporting unavailable capabilities honestly.

### 5. Visual polish, profiling, and CLI release

Refine graph glyphs, border treatment, numeric alignment, narrow layouts, and high-contrast/ASCII modes. Verify mouse interaction, terminal lifecycle, suspend/resume, tmux, and SSH. Profile collection and drawing separately, then publish a macOS command-line build with install instructions. Consider Homebrew distribution after the executable is stable.

**Exit:** the terminal compatibility matrix passes, the UI remains readable and stable, and the release includes measured overhead and documented platform support.

## Verification and acceptance

- Use ratatui `TestBackend` and deterministic buffer snapshots for 160 × 50, 120 × 40, 100 × 30, 80 × 24, 60 × 18, and the tiny-window fallback. Inspect cell styles as well as text; text-only snapshots cannot establish color fidelity. See [ratatui snapshot testing](https://ratatui.rs/recipes/testing/snapshots/).
- Test CPU normalization, timestamp/rate math, counter resets, history bucketing, numeric sorting, PID reuse, Unicode truncation, search modes, stable selection, and terminal-control sanitization.
- Exercise real terminal sessions or a PTY for startup, resize, quit, panic/error cleanup, Ctrl+C, and suspend/resume. Capture actual terminal screenshots for visual review; browser mockups do not establish terminal appearance.
- Compare matching metric definitions and sample windows with Activity Monitor during steady workloads. Document differences such as RSS versus footprint rather than asserting exact instantaneous parity.
- Initial performance targets to measure on the development Mac: below 1% of one logical core while monitoring idle at a 1-second interval, typical RSS below 100MiB, responsive navigation with 5,000 fixture processes, and bounded memory over a 30-minute run. Keep these as targets until measured.
- Required implementation checks: `cargo fmt --check`, `cargo test --locked`, `cargo clippy --all-targets --locked -- -D warnings`, and `cargo build --release --locked`.

M1 establishes the btop-style fixture screen and terminal lifecycle; M2 supplies live collection. Preserve CPU/GPU prominence and compact layouts while M3 adds deeper process workflows and M4 expands verified macOS metrics.
