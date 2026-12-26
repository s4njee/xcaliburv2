# xtop

A compact terminal resource monitor for macOS and Linux, written in Rust with ratatui and Crossterm. The screen follows btop's composition: equally prominent CPU and GPU panels across the top, memory/disk/network down the left, and a dense process table alongside them.

**M1–M3 and most Tier 2 core features are implemented.** The app opens with live CPU, available GPU, process, memory/swap, physical disk and network data on both platforms. Process workflows include pause, All/My scopes, a collapsible tree, identity-pinned detail, settings, and confirmed Quit/Force Quit for owned processes. Use `--fixture` for deterministic sample data and action previews.

## Install

Each [release](https://github.com/s4njee/xcaliburv2/releases) has an `xtop` file for Linux (Intel/AMD and ARM) and for macOS (Apple silicon and Intel in one). Linux needs glibc 2.28 or newer (Debian 10, RHEL 8, Ubuntu 18.10); the macOS program is built for macOS 11 or newer. There is nothing else to install, and xtop runs as an ordinary user.

```sh
tar -xzf xtop-linux-x86_64.tar.gz
install -Dm755 xtop-linux-x86_64/xtop ~/.local/bin/xtop    # on macOS: mkdir -p ~/.local/bin, then install -m755
xtop --version
```

macOS blocks a program that a browser downloaded, because these files aren't notarized: clear that with `xattr -d com.apple.quarantine ~/.local/bin/xtop`. The archive also holds the man page `xtop.1` and completions for bash, fish and zsh.

To upgrade, install the new file over the old one. Your settings are in `~/.config/xcalibur/xtop.yaml` (or the older `~/.config/xtop/config.yaml`) and stay as they are. For `--host`, upgrade the other machine too.

If a reading is missing, `xtop --diagnose` says what xtop can read on this machine, why it can't read the rest, and what a sample costs. It names no processes, users or addresses, so its output can go in a bug report. For a script, `xtop --json` prints one reading: totals, file systems, GPUs and the busiest processes, or those that `--filter` finds.

## Run

With the workspace's Rust toolchain installed, run from this directory in an interactive terminal:

```sh
cargo run --locked
```

For a release build:

```sh
cargo build --release --locked
./target/release/xtop
```

Start with a terminal around **120 columns × 40 rows** for the full overview. Smaller terminals get compact layouts; below 80 × 24 the app prioritizes the process table while keeping CPU and GPU usage visible in the system summary. Below 40 × 12 it displays a resize message.

```sh
cargo run --locked -- --interval 0.5 --interface en0
cargo run --locked -- --fixture
cargo run --locked -- --color rgb
cargo run --locked -- --color indexed
cargo run --locked -- --color never --ascii --no-mouse
```

Automatic color selection respects `NO_COLOR`, uses RGB for `COLORTERM=truecolor` or `24bit`, and otherwise selects indexed color. Explicit flags override detection. Fonts and font size come from your terminal; Nerd Fonts are not required.

Usage colors progress from green through yellow and orange to red. CPU, GPU, memory, swap, and disk capacity reach red at 85% usage. Disk and network rates use the corresponding graph scale, and process CPU follows the units shown in the table. CPU and GPU temperature colors run from green at 40°C or cooler to red at 85°C or hotter. The temperature scale is a visual guide. Missing readings stay neutral, and `--color never` disables the colors.

## Power at the wall

On a machine that runs powermon, which polls the smart plug the machine is on, xtop shows the watts at the wall: in the CPU panel's title, and in the overview as a line with today's and this month's energy and a graph. xtop finds powermon by `~/.config/powermon/config.yaml` and reads only its local API. Readings older than 30 seconds are not shown.

## Other machines

```sh
xtop --host apollo              # another machine, as if xtop ran there
xtop --hosts all                # a panel for every machine
xtop --hosts @gpu,apollo        # or for some of them
```

`--host` takes a name from the suite's [`hosts.toml`](../../docs/hosts.example.toml), a machine paired with xsh, or anything ssh accepts. `--hosts` takes names and `@groups` from `hosts.toml`. `all` adds this machine and every paired xsh peer.

**One machine.** `--host` opens xtop's usual screen, with that machine's processes, drives, network and GPUs. `+` and `-` change how often it samples. Process actions (`x` and `N`) work only on this machine. If the connection drops, xtop says so and tries again every five seconds.

**All of them.** Each panel shows every CPU with its use and clock, all temperature sensors, GPUs, memory, swap, network, disks, pressure, the last minute as graphs, and the busiest processes. A smaller font in your terminal leaves more room for the graphs and processes. A smaller panel leaves out the least important first. The arrow keys select a machine, Page Up and Page Down change pages, Enter opens the machine's own screen and Escape comes back.

**How it works.** xtop starts `xtop --sample` on the other machine, over ssh or, for a host with `transport = "xsh"`, over xsh. It has to be installed there, on the `PATH` or in `~/.local/bin`; `XCAL_XTOP_REMOTE_BIN` names another place. It stops when you leave. Only what changed about a process is sent, which is about 60 KB a second for a machine with 2,500 processes, and under 10 KB a second for a panel. Install the same version on both, or xtop will say that they differ.

A machine paired with xsh that has no xtop still gets a panel, without processes, from `xsh stats`. If it paired you as a guest, it must grant you `stats`.

## Keys

| Key | Action |
| --- | --- |
| `Ctrl+Z` | Stop xtop and return to the shell; `fg` brings it back |
| `q` / `Ctrl+C` | Quit; `Ctrl+C` also works in search and overlays |
| `?` | Help |
| Arrows / `j` / `k` | Select a process |
| Page Up/Down, Home/End | Navigate the list |
| `/` | Filter by process name, PID, or owner |
| Enter | Finish search or inspect the selected process |
| Escape | Close an overlay, finish search, or clear the filter |
| Tab / Shift+Tab | Cycle panel focus |
| `1`–`4` | Toggle and focus CPU, memory, disk, or network |
| `5` | Toggle and focus GPU |
| `g` / `G` | Next GPU / show all GPUs side by side when wide enough |
| `c` / `m` / `d` | Sort by CPU, RSS, or process I/O; `[` / `]` cycles every sort |
| `a` | Sort by the CPU use of the last ten seconds, so rows jump less, or by the present one |
| `C` / `%` | Total vs per-core graphs / process CPU as one-core vs total capacity |
| `b` / `n` / `D` | Previous/next network interface / next physical disk (including aggregate) |
| `S` / `R` | Scale of the network graphs: own, shared, 100 Mbit/s, 1 or 10 Gbit/s / set the shown interface's totals to zero |
| `+` / `-` | Increase/decrease sample interval, clamped to supported values |
| `z` | Expand/close detail for the focused resource; use Tab to focus |
| `f` / `i` | Literal/fuzzy/regex filter mode / inline process CPU histories |
| `A` / `E` | Collapse all tree branches / expand all |
| `L` | Cycle saved named layouts |
| `r` | Toggle ascending/descending, select the first row, and scroll to the top |
| `t` / `T` | Cycle to the next / previous theme, including custom YAML themes |
| `p` | Pause/resume process rows and detail metrics; system panels keep updating |
| `o` | Toggle All Processes / My Processes (numeric real UID) |
| `v` | Toggle process tree; sort applies to roots and siblings |
| Space | Collapse/expand the selected tree branch |
| `s` | Settings; arrows select/change, Enter or Space changes, `w` saves |
| `x` / `N` | Choose a signal / nice value; Enter reviews, `y` confirms, Escape or `n` cancels |

Mouse clicking selects a process row and the wheel moves selection. Sort tabs and visible column headers are clickable; headers at 150+ columns also include box and interval buttons. Use `--no-mouse` to retain your terminal's normal mouse behavior. In search, shortcut letters are treated as text; Ctrl+U clears the query. Numeric queries match an exact PID; other queries match name, owner, executable or command. `f` cycles literal substring, fuzzy subsequence and case-insensitive regex matching. Invalid regexes are reported in the footer. Tree searches retain matching ancestors inside the current scope when tree context is enabled. Selection follows process identity when changing the sort metric or receiving live samples. Press `r` to toggle ascending/descending and jump to the first row; Home jumps to the top without changing the sort.

### If you come from btop

| To do this | btop | xtop |
|---|---|---|
| Filter processes | `f` or `/` | `/`; then `f` changes between plain text, fuzzy and regex |
| Change the sorting | Left, Right | `c`, `m`, `d`, or `[` and `]` for the others |
| Steadier CPU order | the `cpu lazy` sort | `a` |
| Reverse the order | `r` | `r` |
| Tree, fold a branch | `e`, Space | `v`, Space |
| Look into a process | Enter | Enter |
| Send a signal | `t`, `k`, `s` | `x`, then choose, Enter and `y` |
| Change the interface | `b`, `n` | `b`, `n` |
| Compare up and down, reset totals | `y`, `z` | `S`, `R` |
| Hide a panel | `1` CPU, `2` memory, `3` network, `5` GPU | `1` CPU, `2` memory, `3` disk, `4` network, `5` GPU |
| Change the interval | `+`, `-` | `+`, `-` |
| Save a layout | presets, `p` | `s`, then `P` and a name; `L` changes between them |
| Options | `o` | `s` |
| Themes | the options menu | `t`, `T`; `--btop-theme FILE` reads a btop theme |

**Something is missing?**

- A reading says `unavailable`: `xtop --diagnose` says why.
- The terminal is small: `1` to `5` hide panels, `--layout processes` keeps the table, and `z` on a panel (Tab goes there) opens it alone.
- Graphs or frames look broken: `--ascii`. Colors do: `--color indexed`.
- Text cannot be selected with the mouse: `--no-mouse`.
- It does not start because of saved settings: `--no-preferences`.

## Process workflows

Pause freezes process values, order, CPU/RSS histories, and detail data while CPU/GPU/memory/I/O/network panels keep sampling. The header and process frame mark the paused state. Resuming applies the latest process snapshot. Sorting and searching still work while paused. Scope filtering compares numeric real UIDs; unreadable ownership is excluded from My Processes.

Tree view keeps parents before children and sorts roots/siblings by the chosen metric. Missing or filtered parents become roots. Space collapses a branch; the view handles orphaned parents and cycles without duplicating rows. Collapsed rows sum CPU and RSS over their scoped subtree; missing constituent measurements keep the sum unavailable. These RSS sums can double-count shared pages and do not represent unique physical RAM. `A`/`E` collapses/expands every branch.

Enter pins the detail pane to the selected identity. It includes parent/status, owner, executable, available command, CPU/RSS/I/O, and separate CPU/RSS histories when space permits. Up/down scrolls wrapped metadata (and help text). If the identity disappears, the pane reports the exit instead of showing another process.

`x` opens an action dialog for one exact identity. Choose **Quit (SIGTERM)** or **Force Quit (SIGKILL)**, press Enter to review, then `y` to confirm. Escape/`n` cancels. The picker also includes standard Unix signals and Linux real-time signals; libc-reserved signal numbers are skipped. There is no automatic force escalation. Only owned processes can be signaled; PID 0/1, xtop itself, missing ownership, exited/replaced identities, and unavailable native identity checks are rejected. Fixture dialogs only preview and never send signals. A sent signal is reported as a request, not a guaranteed exit.

The macOS action service rechecks native start identity and real UID, then uses a PID-version audit token for the signal so PID reuse between the check and signal cannot hit a replacement process. This capability depends on XNU's `PROC_PIDUNIQIDENTIFIERINFO` ABI and `proc_signal_with_audittoken`; unavailable capabilities stop the action rather than falling back to a PID-only signal. Linux actions use a pidfd bound to the target task, then compare `/proc/PID/stat` start ticks and fresh real UID before `pidfd_send_signal`. Unsupported or denied pidfds stop the action; there is no PID-only signaling fallback. Neither platform escalates privileges or signals process groups. References: [Apple libproc](https://github.com/apple-oss-distributions/xnu/blob/main/libsyscall/wrappers/libproc/libproc.c) and [XNU process identity ABI](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/sys/proc_info_private.h).

`N` opens a nice-value picker (-20 to 19), with the same separate review and confirmation. The kernel enforces priority permissions. **Renice differs from signaling:** POSIX `setpriority` takes a numeric PID, so its identity/owner recheck and the priority operation are not atomic. The dialog states this limitation; renice is tested only on owned disposable children.

CPU detail shows load average, uptime, frequency and temperature when available, and battery state on laptops. `C` selects per-core meters with mini histories. Process CPU uses one-core units by default; `%` switches the table to total capacity, while process detail shows both definitions.

Disk panels use physical device counters, with separate read/write graphs; `D` cycles devices and the aggregate. Its title names what the busiest drive holds. `Tab`, then `z`, opens the [drives](#which-drive-is-busy-and-who-uses-it). Network `b`/`n` switches among independently sampled interfaces; expanded detail includes each direction's scale, session byte totals and an IP address. `G` shows all GPUs when each can fit 30 columns.

### Which drive is busy, and who uses it

`z` on the disk panel lists every drive, the busiest first: how busy it is, what it reads and writes, how long a request waits, its last minute, its temperature and what is on it. Drives of one pool or array stand under it, and Space folds them. The file systems follow below; Down past the last drive scrolls them.

A drive can be 100% busy at a few MB/s, because a hard drive spends its time moving its head. For an SSD, which does many things at once, the wait says more than the busy time.

Enter on a drive shows who uses it, on Linux:

- **measured**: a service or app, with what the kernel counted for it on this drive.
- **likely**: a process that has files open on this drive, and reads or writes something somewhere. Its rate is for all drives together.

Enter on a process lists its open files there and how fast it moves through each. Escape goes back.

xtop says what it cannot see: files of other users' processes, ZFS writes, which the kernel charges to nobody, and services on a machine that doesn't count their I/O. The rates of the services and of the drive can differ while writes wait in memory. macOS says only how much each drive reads and writes. All of this works with `--host` too, if the xtop on that machine is as new as this one.

xtop looks at open files only while this view is open, every two seconds.

## Settings and persistence

Press `s` to configure theme, sample interval, layout, and optional PID/User/I/O/Threads/memory-percent/state/elapsed/command/GPU columns. Changes apply immediately; interval changes reach the existing sampler without restarting its histories. Name, CPU, and RSS remain present. Optional columns reduce at narrow widths, and I/O appears automatically when sorting by I/O. Thread counts come from `PROC_PIDTASKINFO` on macOS (readable processes only) and `/proc/PID/stat` on Linux; unavailable values are not invented.

`w` in the settings also saves how you left xtop: the sort and its direction, the tree, and the network interface you chose. While that interface is gone, xtop shows the busiest one, and returns to it when it is back. `--layout NAME` starts with a layout, one of xtop's or one you saved, and `--filter TEXT` with a process filter; options win over what is saved.

`drives` in the settings file chooses which drives and file systems are listed. A pattern with `/` in front is about file systems, any other about drives and pools, and `*` stands for anything:

```yaml
drives:
  hide: ['/snap/*', '/System/Volumes/*', 'zram*']
  show: []
```

The overview names the first file system, or the fullest once one is 85% full.

Layout presets are `auto` (default breakpoints), `compact` (smaller overview on large terminals), and `processes` (dense table with CPU/GPU totals). CPU and GPU are visible by default; `1`–`5` toggles individual resource boxes. `--layout MODE` selects a startup preset. In settings, `P` prompts for a layout name and saves the current preset/box visibility; `L` cycles those named layouts.

The main YAML supports `theme`, `themes`, `interval`, `layout`, `columns`, `view`, `presets`, and an optional `btop_theme` file path. For example, add:

```yaml
interval: 1
layout: auto
columns:
  pid: true
  owner: true
  io: false
  threads: true
```

For example, extend the YAML with:

```yaml
view:
  boxes: [true, true, true, true, true] # CPU, GPU, memory, disk, network
  cores: false
  all_gpus: false
  total_cpu: false
  filter: literal                     # literal, fuzzy, regex
  tree_context: true
  sparklines: false
  graphs: [braille, braille, block, block, braille]
presets:
  work:
    layout: compact
    boxes: [true, false, true, true, true]
```

Graph symbols are independently configurable as `braille`, `block`, or `tty`; `--ascii` remains a global override. Settings scroll to keep the selected option visible.

Press `w` inside settings to save theme, interval, columns, view options, named layouts, and layout. Saves are atomic and leave the source theme YAML/comments intact. The default saved file is `~/.config/xcalibur/xtop.preferences.yaml` (under `$XDG_CONFIG_HOME` when set), or `~/.config/xtop/preferences.yaml` while xtop's earlier folder is the only one in use. With `--config PATH`, a `config.yaml` uses a sibling `preferences.yaml`; other filenames use `<stem>.preferences.yaml`. Startup precedence is defaults → main YAML → saved preferences → explicit CLI flags. Failed saves appear in the footer and leave the app usable. Preferences are only written on `w`; pause, scope, tree expansion, the search query, resource selection and process selection are session state.

## Themes

Press **`t`** to cycle themes or **`T`** to cycle backwards. The header shows the active theme. This also works in help and process detail; in search, `t` and `T` remain query text. Switching themes preserves the selected process, filter, sort, and panel focus.

The original `xtop` palette remains the default. **17 HoloCSS themes** are bundled: `shadcn-dark`, `shadcn-light`, `dark`, `light`, `high-contrast`, `ceres`, `glass`, and the ten `md7-*` palettes (Carbon dark/light, One dark/light, Dracula dark/light, Tokyo Night dark/light, and GitHub dark/light).

```sh
cargo run --locked -- --theme md7-dracula
cargo run --locked -- --list-themes
cargo run --locked -- --config themes/config.example.yaml
```

Save your theme preference and custom tokens in `~/.config/xcalibur/xtop.yaml` (under `$XDG_CONFIG_HOME` when set). An existing `~/.config/xtop/config.yaml` keeps being read until the new file exists. `--config PATH` uses an explicit file; `--theme NAME` overrides its startup preference. For example:

```yaml
theme: personal
themes:
  personal:
    extends: md7-tokyo-night
    colors:
      cpu: "#7dcfff"
      gpu: "#ff9eaf"
      selected: "#283457"
    border: rounded
    emphasis: true
```

Themes are loaded and validated before terminal setup. `t` changes the current session; edit `theme:` in YAML or save with `s`, then `w`, to set the next launch's preference. All palettes support indexed colors, `NO_COLOR`, and ASCII overrides. See [themes/README.md](themes/README.md) for every token, inheritance, and HoloCSS extraction details; [themes/config.example.yaml](themes/config.example.yaml) is a ready-to-use example.

Import an existing btop color file with `--btop-theme PATH` or YAML `btop_theme: PATH`. Relative YAML paths resolve beside the config. The importer maps supported colors (including `#xx` grayscale) onto xtop roles, validates values and never executes shell syntax. Imported paths are included in saved preferences. No third-party btop themes are bundled or redistributed.

## Live metrics and their limits

The background sampler owns collection and timestamped histories, and publishes a single replaceable snapshot. Drawing and input handling read published snapshots; the header also reads the local wall clock. Sampling supports **0.5, 1, 2, or 5 seconds**; the history window remains 60 seconds at every interval. On macOS, rate/history timestamps use `mach_continuous_time`, which includes sleep, so wake gaps reset baselines. Blank graph regions mean no observation, including startup and sleep gaps. Sample freshness uses wall-clock capture time; clock changes cannot produce negative rates. The header and footer identify startup, warm-up/reset, live, stale, and sampler-error states, along with sample age and collection duration.

| Metric | Source and meaning |
| --- | --- |
| System/core CPU | sysinfo 0.37.2; native user/system/idle splits use Linux `/proc/stat` or macOS `host_processor_info`. Linux iowait is separate; macOS leaves it unavailable. Needs separated samples |
| CPU sensors and battery | Linux cpufreq/cpuinfo current frequency, CPU hwmon temperature, power_supply battery. macOS: on Intel the nominal `hw.cpufrequency`; on Apple silicon the mean clock of the performance cores while they work, from IOReport. The temperature is the hottest core's, from SMC or IOHID; the battery is IOPowerSources' |
| Process list | macOS: libproc directly (`proc_listallpids`, `PROC_PIDTBSDINFO`, `PROC_PIDTASKINFO` for threads); path and arguments are read once per process identity. Protected macOS processes retain name/owner/parent via `PROC_PIDT_SHORTBSDINFO` and a kernel unique ID when full BSD metadata is denied. Linux: sysinfo without per-thread tasks, thread counts from `/proc/PID/stat` |
| Process CPU | macOS `proc_pid_rusage`, user + system Mach ticks converted through `mach_timebase_info`, divided by actual monotonic elapsed time; 100% equals one core and values can exceed 100% |
| Process RSS | macOS `proc_pid_rusage` resident bytes; this is RSS, not Activity Monitor physical footprint |
| RAM and swap | sysinfo totals; Linux meminfo available/cache/buffers/free and PSI pressure. macOS host_statistics64 wired/compressed/cached/free, app-resident approximation (internal minus purgeable pages) and memorystatus pressure. Swap has its own used/total meter |
| GPU | macOS: IOKit `IOAccelerator` → `PerformanceStatistics` → `Device Utilization %`, every accelerator exposing a valid 0–100 value, looked for again every 5 seconds. GPU memory uses `In use system memory` on Apple Silicon or `inUseVidMemoryBytes` on AMD; used bytes are shown without an assumed capacity. Linux: DRM sysfs per card — amdgpu `gpu_busy_percent`, VRAM, hwmon temperature/power/clock; i915/xe perf PMU when available, otherwise readable DRM clients as a lower bound. NVIDIA uses optional runtime NVML. Per-process DRM stats deduplicate client IDs, honor engine capacities and support ns or cycle counters. Every detected GPU is listed; `g` cycles. No subprocesses or elevation |
| Physical disk I/O | Linux diskstats for whole physical devices, excluding partitions/stacked/loop devices; macOS IOBlockStorageDriver statistics. Aggregate rates sum measured devices. Every device/direction has its own rate baseline and graph scale |
| Drives | Linux: `/proc/diskstats` for busy time, requests, wait and queue; `/sys/block`, udev and `mountinfo` for what is on a drive; hwmon for temperature. Users of a drive: `io.stat` of the control groups, `/proc/PID/fd` and `fdinfo` |
| Process disk I/O | Native per-process read/write byte counters divided by elapsed time; kept in the process column/sort, separate from physical disk rates |
| Mount capacity | sysinfo Disks, refreshed every 10 seconds; mount usage is not summed across shared filesystems |
| Network | Selected interface counters divided by elapsed time; automatic selection picks the non-loopback interface with the largest cumulative traffic and retains it until it disappears; `--interface IF` fixes selection |

A missing/denied native process query leaves CPU, RSS, and I/O cells unavailable rather than showing zero. Counters warm up on first observation and reset on decreases, missing observations, process replacement, or gaps longer than three sample intervals. Process identity uses PID + native start identity where readable, falling back to a tagged native kernel unique ID for protected macOS processes. Linux uses kernel start ticks from `/proc/PID/stat`; unreadable identities cannot authorize an action. Histories and counters for departed processes are discarded. Interface replacement resets network baselines/history. Disk and network graphs separate their two directions, with independent scales and gradual scale reduction. Network session totals begin at the first observed counters, include traffic during sampling gaps, and tolerate counter resets.

GPU driver properties are capability-dependent. Unsupported hardware or driver keys keep the prominent GPU panel visible with an explicit reason. This version does not infer GPU activity from CPU or start a privileged helper. DRM per-process GPU % sums engine time (100% is one engine); shared GPU memory can appear in multiple processes. New DRM file descriptors in an existing process are discovered within five seconds. Readable-client device usage is labeled a lower bound. GPU sampling was verified on **Apple M1 Max** by a controlled Metal workload; AMD discrete utilization and memory collection were also verified on Intel macOS; a controlled AMD GPU workload and exact parity with Activity Monitor remain unverified. Apple Silicon GPU memory is covered by parser fixtures and still needs runtime verification.

For collection API details, see [sysinfo 0.37.2](https://docs.rs/sysinfo/0.37.2/sysinfo/) and [Apple's libproc interface](https://github.com/apple-oss-distributions/xnu/blob/main/libsyscall/wrappers/libproc/libproc.h). Native adapters are in [src/collectors/macos.rs](src/collectors/macos.rs).

## Verification

```sh
cargo fmt --check
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
cargo build --release --locked
```

Rendering snapshots cover seven terminal sizes, RGB/indexed/monochrome styles, ASCII graphs, Unicode names, and unavailable values. CPU/GPU prominence, GPU focus, and unavailable GPU measurements are covered explicitly. Exhaustive breakpoint checks exercise tiny and zero-sized rectangles and overlays. At 120 × 40, the default table displays 24 process rows.

Unix PTY tests exercise startup, resize, quit, Ctrl+C, SIGTERM, error cleanup, and panic cleanup. A live sampler at a 5-second interval verifies responsive quit; a worker-panic probe verifies the UI terminal stays active until normal cleanup. They verify terminal mode flags and restoration sequences for the alternate screen, cursor, mouse capture, and bracketed paste. macOS's kernel-managed PENDIN status is excluded from the raw-mode flag comparison.

M3 tests cover pause/resume, UID scopes, exact PID search, tree ordering/collapse/cycles, pinned detail after PID reuse, confirmation, settings, YAML persistence and interval changes without restarting the sampler. Live PTY checks save and reload preferences and confirm Quit on a disposable child. Native action tests signal only their own children and verify rejection of changed identities, ownership, protected PIDs, and mismatched kernel PID versions. Workflow snapshots cover tree, detail, settings, pause, and confirmation.

### Where it has been run

December 2026, with the pinned Rust 1.100.1, which is also the declared minimum:

| System | What ran |
| --- | --- |
| Apple silicon, macOS 26.6 | All tests, clippy, the release program, the packed download with new and existing settings |
| Linux on ARM (Debian 13 in a container) | All tests, clippy, the release program, the packed download with new and existing settings, tmux and ssh |
| Linux on ARM and Intel/AMD (Debian 10 in a container, the latter emulated) | The packed download starts and samples |

A container shows few processes and no GPU, temperature or battery, so those readings on Linux rest on the November checks below. The macOS program links with a deployment floor of 11.0; it has not been run on an older macOS.

`scripts/smoke-terminals.sh` uses xtop in tmux, and in a shell over ssh if given one: start, `Ctrl+Z`, `fg`, help, resize and quit at 80 × 24 and 120 × 40, in full colour, in 256 colours with ASCII and no mouse, and without colour. It also closes the connection under a running xtop. A key pressed at the very moment of a resize can wait for the next key; that is crossterm's.

### Which readings were checked

Checked means that the reading followed a load that was put on, or agreed with another source.

| Reading | Checked on | Not checked |
| --- | --- | --- |
| CPU, memory, drives, network, processes | Apple silicon, Intel Mac, Linux on AMD | |
| CPU clock | M1 Max against counted cycles; Linux on AMD | other Apple chips; an Intel Mac only has a nominal clock |
| CPU temperature | M1 Max: 95 to 105 °C with every core busy; Linux on AMD | other Apple chips, Intel Macs (none was readable) |
| Battery | M1 Max on its charger, held at 80% | charging and running down, Linux |
| GPU use | M1 Max and an AMD card on a Mac under a Metal load; AMD on Linux | NVIDIA and Intel on Linux: only made-up readings |
| GPU memory | M1 Max and AMD: shown | how exact it is |
| Several GPUs | made-up readings | a Mac or Linux machine with more than one |
| Drives screen: busy, wait, users, files | one drive in a Linux container | a machine with ZFS, encrypted or many drives |

### What it costs

`scripts/bench.py` runs xtop and btop side by side at 120 × 40 with a sample every second, and measures how long a key takes to show with 5,000 made-up processes:

| | xtop | btop |
| --- | --- | --- |
| Mac, 1,553 processes: CPU | 1.7% of one core | 2.7% |
| Mac: memory | 28 MiB | 18 MiB |
| Container, 5 processes: CPU | 0.9% of one core | 0.5% |
| Container: memory | 7 MiB | 6 MiB |

In 30 minutes on that Mac xtop's memory did not grow: 32 MiB in the first ten minutes and 30 MiB in the last. In the Linux container it stayed at 8 MiB (7.9 and 8.1), and btop at 6 MiB (5.7 and 5.8).

Key to redraw, p95: 25 to 45 ms on the Mac; 34 to 74 ms in the container, and 134 ms for switching the tree. Both ran on a Mac that was very busy with other work (a load of 245 on 10 cores), so a quiet machine should do better. On the Mac a sample's time goes to reading the processes, 12 ms at the median, and to the temperature sensors, which are read every three seconds because asking all of them takes 50 ms or more.

The explicit macOS workload test allocates/touches 64 MiB, writes and syncs a disposable temporary file, transfers loopback traffic, and runs a short CPU loop. It passed with approximately 95% of one core, an RSS increase of about 65 MiB, and positive disk/network rates:

```sh
cargo test --locked --test collection -- --ignored --nocapture --test-threads=1
```

A four-second Metal workload raised the driver GPU reading from roughly 30% to 94–98%, then it returned near baseline. Reproduce using the optional Swift helper alongside the sampler example:

```sh
swiftc scripts/gpu_workload.swift -o target/gpu-workload
cargo run --locked --example sample_live -- 24
# In another terminal while sampling:
./target/gpu-workload
```

During that development run, collection took roughly 22–41 ms with about 1,050 processes and 850 readable native queries. This is a measurement on a busy Mac, not an idle overhead guarantee; a 30-minute run came later, see [What it costs](#what-it-costs).

Tier 1 was verified on November 9, 2026 using `hackintosh.local`: Intel MacPro7,1, 32 logical CPUs, 64 GiB RAM, an AMD Navi14 accelerator, macOS 26.6.2, and Rust 1.99.1. Twenty release samples measured **4–5 ms collection after warm-up** (18 ms first sample), with 677 processes and 406 readable native counters. Before the protected-process fix, only 405 processes appeared and collection took 3–4 ms. The older 22–41 ms measurement above used a different, busier Mac and is not a matched speedup comparison.

At 120 × 40, with a 1 s interval and no input, `top` measured **0.56% of one core on average** over 20 one-second intervals after five seconds of warm-up. Two readings reached 1.1%; the average meets the idle target, but a strict <1% ceiling on every interval does not. The pre-change run averaged 0.43% with fewer processes displayed. The UI now waits for input, sampler publication or a redraw deadline instead of polling every 25 ms. Redraws retain their 33 ms throttle and 1 s freshness deadline; Unix shutdown-signal latency is bounded by that 1 s wait.

All 57 macOS tests passed, plus the explicitly enabled live workload (about 100% of one core, RSS 4 → 71 MiB, positive disk and loopback rates). Native child tests verified both SIGTERM and SIGKILL using identities from the collector, plus rejection of stale identities, changed PID versions and wrong ownership. Metadata checks covered 174 root processes with unreadable arguments. Tests, fmt, clippy and release builds passed on both Linux and macOS; all targets also type-check for `aarch64-apple-darwin`. Raw measurement logs are under ignored `target/tier1/` in the development checkout.

Reproduce collection and idle CPU measurements with the release binary in a terminal:

```sh
cargo run --locked --release --example sample_live -- 20
./target/release/xtop --interval 1 --no-mouse
# In another terminal; omit the first top sample from interval comparisons:
top -pid "$(pgrep -x xtop)" -l 21 -s 1 -stats pid,command,cpu,time,threads
```

Tier 2 verification on November 9, 2026 passed **72 tests on Linux and 72 on Intel macOS**, plus the explicitly enabled macOS CPU/memory/disk/loopback workload. The workload now also requires positive physical-disk write counters after a synced file write. fmt, clippy, release builds and the Apple Silicon cross-target check passed. Native action checks use only disposable children, including nice-value changes. Rendering checks cover all 32 box combinations, every sort, clickable controls, multiple GPUs and settings/preset persistence; the default and expanded-resource cell buffers were visually reviewed.

Live Linux collection found about 1,170 processes, 18 physical block devices, 62 interfaces and ten readable AMD DRM clients; six release samples took 37–38 ms warm (98 ms first sample). The Intel Mac's six samples took 5 ms warm (39 ms first sample), with five physical devices and 13 interfaces. A 20-interval idle UI run on that Mac averaged **0.66% of one core**, with a 2.1% peak; mount refresh and startup/discovery cost more than ordinary samples. These short runs do not replace the deferred soak test. Logs and cell-buffer exports are under ignored `target/tier2/`.

Remaining platform work: batteries, NVIDIA/NVML and Intel PMUs need checks on appropriate hardware; the current Intel Mac exposes nominal frequency but no readable CPU temperature. NVML's compiled C fixture validates ABI/units and PCI identity, not real NVIDIA hardware. Several graphics cards in one Mac have not been tried. Sources: [Linux DRM accounting](https://www.kernel.org/doc/html/latest/gpu/drm-usage-stats.html), [NVML queries](https://docs.nvidia.com/deploy/nvml-api/latest/api/group__nvmlDeviceQueries.html), [Apple VM statistics](https://developer.apple.com/documentation/kernel/1502863-host_statistics64), and the [IOHID ABI used by Chromium](https://chromium.googlesource.com/chromium/src/+/112.0.5615.165/components/power_metrics/m1_sensors_mac.mm).

Theme checks render all 18 bundled palettes across four layouts in RGB, indexed, and monochrome modes. They verify YAML inheritance, token validation, CLI precedence, custom selection styles, and switching without losing process state. A PTY test checks `t`/`T` redraws and terminal cleanup. The HoloCSS importer also supports `--check` for reproducible extraction.

## Render exports

Generate plain-text, ANSI, and styled cell-buffer exports without entering raw mode:

```sh
cargo run --locked --example render_fixture -- 120 40 target/fixture-120x40
cargo run --locked --example render_fixture -- 80 24 target/fixture-80x24
cargo run --locked --example render_fixture -- 120 40 target/dracula --theme md7-dracula
cargo run --locked --example render_fixture -- 120 40 target/detail --view=detail
cargo run --locked --example render_fixture -- 80 24 target/settings --view=settings
cargo run --locked --example render_fixture -- 40 12 target/confirm --view=force-confirm
cargo run --locked --example render_fixture -- 120 40 target/live-120x40 --live
```

On macOS, the optional Pillow helper generates a PNG from the actual exported cells:

```sh
python3 scripts/render_cells.py target/fixture-120x40.cells target/fixture-120x40.png
```

This is a buffer render, not a screenshot of a particular terminal emulator. Outputs stay under ignored `target/`. Snapshot baselines include a fingerprint of all cell colors/modifiers. Generate candidates with `UPDATE_SNAPSHOTS=1 cargo test --test rendering --locked`, inspect the changes, then rerun normally.

See [plan.md](plan.md) for the remaining milestones.
