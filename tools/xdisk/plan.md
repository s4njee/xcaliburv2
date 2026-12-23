# xdisk — plan

`xdisk` answers one question for every machine you own: **is a drive or a pool in trouble, and what
would it take with it?** It ships two ways, over one engine:

- **`xdisk`**, a command for the terminal, for scripts and for servers.
- **`xxdisk`** ("Drives"), a desktop app in GPUI that looks and behaves like xxplorer.

> **For agents.** This file is the source of truth for xdisk. It grew out of epic E11 in
> [backlog-utilities.md](../../backlog-utilities.md), whose story numbers (XDISK-1 to 7) it keeps; XDISK-8
> and up are new here. The suite's rules are in [plan.md](../../plan.md), mainly §5 (the contract every
> tool meets). Work the milestone marked current in §11, and record decisions in §13.

**Status:** planned, nothing built. "Measured" means it was run on 2026-12-14 as an ordinary user, on
the machines in §2.

## 0. Map

| Section | What it covers |
|---|---|
| §1 | Goal, users, what it will not do |
| §2 | What was measured, and what that decides |
| §3 | Programs, crates, and what moves out of xxplorer |
| §4 | Reading drives and pools |
| §5 | The health rules |
| §6 | History |
| §7 | The command line |
| §8 | **The app**: what it takes from xxplorer, and its screens |
| §9 | Other machines |
| §10 | Testing and budgets |
| §11 | Milestones (**current: M0**) |
| §12 | Open questions |
| §13 | Decisions |

---

## 1. Goal

**The questions, in the order they matter:**

1. Is anything failing, or getting worse?
2. If this drive dies, what is lost, and how many more can the pool lose?
3. Which physical drive is it? (Model, serial number, size.)
4. How old is this drive, how worn, how hot, and how has that changed?

**Who it is for:** the owner, with a workstation of 19 drives, a desktop and a MacBook, and no wish to
read `smartctl -x`. The command must work on a server with no screen. The app must be useful from the
MacBook about the workstation.

**What it will not do:**

- **Change a drive.** No formatting, partitioning, repair, or replacing of pool members. xxplorer
  already formats removable drives and writes images, with its own guards.
- **Run as root or start `sudo`.** It shows what an ordinary user may read, and says what it could not.
- **Run a daemon.** Readings change daily; a timer is enough (§6).
- **Predict a date of failure.** It reports what a drive says and what grew.
- **Say "fine" about what it could not read.** A drive with no reading is `unknown`, never `ok`.

The one action planned is starting a drive's own self-test (XDISK-6), which writes no data.

## 2. What was measured

| Fact | What it decides |
|---|---|
| UDisks2 gave an ordinary user health for 18 of the workstation's 19 drives: 16 hard drives and 2 NVMe. `smartctl` was refused. | UDisks2 is the main reader (§4). |
| The full attribute tables came too (`SmartGetAttributes`), all 18 in 0.05 s, with no password. | No cache is needed, and a pending sector can be told from a remapped one. |
| The same NVMe call worked on the desktop **over ssh**, with no password. | `--hosts` needs nothing special there (§9). |
| The 19th drive, a USB hard drive, reports nothing. | `unknown` is a normal state, and needs a good sentence, not an error. |
| **11 of the 16 hard drives have cable (CRC) errors on their counter, up to 17,298, and no pending sectors.** The counter never goes down. | Such a count says nothing about today. Only growth does, so history matters early (§5, §6). |
| One drive has 2 remapped sectors, the same 2 that xxplorer found on 3 December. | The same: steady is worth a note, growing is worth a warning. |
| `lsblk` names a ZFS member on only 1 of the pool's 16 drives. | Pool membership comes from `zpool`, never from file system types. |
| `zpool status -j` (OpenZFS 2.4.4) gives every member's errors. `--json-int` gives exact numbers instead of text like "75.4T", and `zpool list -jp` gives exact sizes. | Read JSON with `--json-int`, and never parse rounded sizes. |
| The big pool is 86% full, and the system pool has never been scrubbed. | Both will show as `watch` on the first run, as they should. |
| Both NVMe drives have no WWN; all 19 have a serial number. | A drive's key is its model and serial number, not its WWN or `sdX`. |
| On the MacBook, `diskutil info -plist` gave the internal SSD's temperature, wear, spare and hours with no administrator. | The Mac can have real numbers, not just "Verified" (§4.4). |

Not measured: md RAID, btrfs, LVM, SAS drives, RAID cards, a machine without UDisks2, an external
drive on the Mac, and whether a sleeping drive stays asleep.

## 3. Programs and crates

### 3.1 Two programs, one engine

The suite names terminal tools `x…` and desktop apps `xx…` (plan.md §2.1), as with `xdu` and `xxdu`.
So this is two binaries rather than one with a mode: the command stays small and installs on a server
with no graphics libraries. `xdisk gui [DRIVE]` starts the app, and says how to install it if it is
missing.

Neither name is taken: on 2026-12-14 there was no such program in Arch's packages, Debian stable or
Homebrew, and no such name in the AUR. (`xdiskusage` exists, and is something else.)

```
crates/common/x-block/      which drives, volumes, pools and mounts exist, and how they stack
                            (BLK-1, BLK-2; also for xtop, xwho and xxplorer). No UI.
xdisk/
  plan.md                   this file
  README.md                 use, and the health rules with their sources
  design/                   the app's mockups (§8.6)
  crates/
    xdisk-core/             readings, health rules, history, the report, other machines. No UI.
    xdisk/                  the command
    xxdisk/                 the app: the only crate here that uses GPUI, Blackbird and mkit
```

**The report** is the one type everything passes around: machines, each with drives, pools, volumes,
and what could not be read. The command prints it, `--json` writes it, ssh carries it, the app draws
it. It has a version number, and a reader ignores fields it does not know.

### 3.2 What moves out of xxplorer

xxplorer has most of the reading already, in `xx-sys`, behind Properties ▸ Drive. The command cannot
use that crate: it brings in Wayland, GIO, FUSE and an SSH library. So the code moves down, and
xxplorer uses it from there. It must not be copied.

| Today in `xxplorer/crates/xx-sys` | Goes to |
|---|---|
| `udisks.rs`: the object snapshot and its parsing | `x-block`. Mounting, unlocking and ejecting stay in `xx-sys` |
| `drive_tools.rs`: `Verdict`, `ata_verdict`, `nvme_verdict`, `selftest_words` | `xdisk-core`, extended by §5 |
| `drive_tools.rs`: `Scrub`, `parse_zpool_scan`, `parse_btrfs_scrub`, `scrub_overdue` | `xdisk-core` |
| `drive_tools.rs`: "Scrub now" and "Trim now", through `pkexec` | Stays. xdisk does not start them (§13) |
| `zfs.rs`: which drives a pool is on | `x-block` |

xxplorer's Drive tab gets the new rules by this, and the two can never disagree about a drive. One
thing it says today is corrected on the way: UDisks2's bad sector count is *pending and* remapped
sectors, but the tab calls them all "remapped".

## 4. Reading

### 4.1 Sources on Linux

| Source | For | If it is missing |
|---|---|---|
| UDisks2 over D-Bus | Drives; SMART attributes; the NVMe health log; the age of a reading | Try `smartctl --json`; if refused, health is `unknown` and the reason is shown |
| `/sys/block`, `/proc/self/mountinfo` | Partitions, LUKS, LVM, md, mounts | — |
| `zpool status -j --json-int`, `zpool list -jp` | Pools, members, errors, scrubs, space | Before OpenZFS 2.3 there is no JSON: the text parser from xxplorer reads the scrub, and the rest says it is not available |
| `btrfs` | Devices, errors, scrub | Needs root for some of it: say which |
| `/proc/diskstats` | Throughput and busy time (`--watch`) | — |

### 4.2 Rules for every reader

- **Never wake a drive.** Every SMART call passes UDisks2's `nowakeup`. A sleeping drive shows its last
  reading and its age.
- **Never hang.** Each source has a time limit. A network mount that does not answer holds up nothing
  else, and is named in the result.
- **Absent is not zero.** A value that was not reported is empty in the table and `null` in JSON.
  UDisks2 uses −1 for "unknown" in several counts; those become absent.
- **Names come from drives**, so they are escaped before they reach a terminal.

### 4.3 From a path to a drive, and back

`x-block` answers both ways. `xdisk show /home` finds the drives under a folder. A drive's page lists
everything on it: partitions, encrypted volumes, pools, mounts. That is what makes question 2 of §1
answerable.

### 4.4 macOS

`diskutil info -plist` and `diskutil apfs list` give drives, containers and the SSD's health log. Apple
names that block "keys may vary, not guaranteed", so a missing key is an absent value. The spare
threshold there is 99, against 10 on the workstation's SSDs, so the spare rule of §5 is not used
for Apple's drives; their own "Verified" or "Failing" decides.

## 5. Health

Four states, worst first, each with its reason in words: `failing`, `watch`, `unknown`, `ok`.

### 5.1 Drives

| State | When | Source |
|---|---|---|
| `failing` | The drive predicts its own failure (ATA) | The drive |
| `failing` | An attribute is past its maker's threshold now | The drive |
| `failing` | NVMe critical warning: spare used up, unreliable, read-only. (Its temperature warning is `watch`, below; xxplorer calls it failing today) | NVMe health log |
| `watch` | Any sector is pending, or could not be corrected | Backblaze: attributes 197 and 198 |
| `watch` | Any sector was remapped | Backblaze: attribute 5 |
| `watch` | Any reported uncorrectable error (attribute 187) | Backblaze |
| `watch` | Media errors recorded (NVMe) | NVMe health log |
| `watch` | The last self-test failed | The drive |
| `watch` | 90% or more of the rated writing is used | NVMe health log; the 90 is ours |
| `watch` | Too hot: the drive's own warning temperature, or 55 °C for a hard drive | The 55 is ours; check it against makers' limits in M1 |
| `watch` | **Grew since the last reading:** CRC errors, command timeouts (188) | History (§6) |
| `unknown` | No reading | — |

The remapped, pending and uncorrectable rules follow
[Backblaze's comparison](https://www.snia.org/sites/default/files/SDC/2016/presentations/storage_management/Gleb_Budman_What_Can_One_Billion_Hours_of_Spinning_Hard_Drives_Tell_Us.pdf)
of failed and working drives. Attribute 5 was above zero on 42.2% of the failed drives and 1.1% of the
working ones, and 197 on 43.1% against 0.7%. That also says what the rules cannot do: more than half
of the failed drives showed nothing on any one attribute. The README must say so.

**Not signs of trouble by themselves:** age in hours, load cycles, unsafe shutdowns, and a CRC count
that stands still. They are shown on the drive's page. A CRC count that grows reads "The cable or the
connection, more likely than the drive".

### 5.2 Pools and arrays

| State | When |
|---|---|
| `failing` | Not whole: degraded, faulted, or a member is missing |
| `failing` | Data errors that could not be repaired |
| `watch` | A member has read, write or checksum errors |
| `watch` | More than 80% full (`full` in `xdisk.toml`, for all pools or for one) |
| `watch` | Not scrubbed for 35 days, or never |

Each pool shows how many more drives it can lose, for its weakest group. A pool on one drive says "no
redundancy", as a fact and not a warning. A rebuild shows its progress.

### 5.3 Accepting a known state

Two remapped sectors that have stood still for years should not stay at the top forever, or nobody
looks any more. `xdisk accept DRIVE` (and a button) stores the values of that moment. The drive then
shows `ok · 2 sectors accepted on 14 Dec`, and goes back to `watch` as soon as a value passes the
accepted one. `failing` cannot be accepted.

## 6. History (XDISK-4, XDISK-5)

- `xdisk record` appends one line for each drive and pool under `$XDG_STATE_HOME/xcalibur/xdisk/`: a
  JSON-lines file per drive, named after its model and serial number. Text that can be read and
  repaired by hand, and small: a reading a day is 365 lines a year.
- A half-written last line is dropped when reading. Two recorders at once are kept apart by a lock.
- All readings are kept for 90 days, then one a day for a year, then one a month.
- `xdisk check` records, compares with the reading before, and prints only what got worse. With
  `--notify` it sends a desktop notification, through the code xq has for that (moved to a shared crate). Each problem is reported once, and again only if it grows.
- Nothing is installed by itself. The README and the app show the one line that runs `check` daily,
  with a systemd timer or `xt`.
- History stays on the machine it is about. The app reads another machine's over ssh.
- With 30 days of readings, an SSD gets an estimate of the time left at its rate of writing, labelled as
  an estimate.

## 7. The command line

```
xdisk [OPTIONS]             drives and pools, worst first
xdisk show DRIVE|PATH       everything about one drive, or the drives under a folder
xdisk pools [POOL]          pools, with every member
xdisk record                save a reading
xdisk check [--notify]      save a reading, and say what got worse
xdisk accept DRIVE          this drive's state is known (§5.3)
xdisk test DRIVE [--long]   start the drive's own self-test
xdisk gui [DRIVE]           open the app

--hosts SELECTOR    these machines: a name, @group, or all (as in xtop)
--json              the whole report on stdout
--watch             keep it on screen, with throughput and temperature
```

How it reads (an illustration, not real output):

```
workstation  19 drives, 2 pools · read 4 minutes ago

  watch    tank         raidz2 of 16   86% full        can lose 2 more · scrubbed 9 Dec, no errors
  watch    system       one drive      74% full        never scrubbed · no redundancy
  watch    sdh  HGST 6 TB     tank     38 °C   6.4 y   2 sectors remapped
  unknown  sdq  WDC 4 TB      /backup                  the drive does not report its health
  ok       nvme0  SK hynix 2 TB  system  58 °C   2.9 y   1% worn
  ok       nvme1  SOLIDIGM 2 TB  /scratch  37 °C   2.5 y   9% worn
  ok       15 drives in tank           35–43 °C        xdisk --all lists them
```

- Healthy drives of one pool fold into a line; `--all` unfolds them. Anything not `ok` is never folded.
- A `DRIVE` can be `sdh`, a serial number, or the unique start of one.
- **Exit codes** (plan.md §5.3): 0 when nothing is failing, `watch` included. 1 when a drive is failing,
  a pool is not whole, or a machine could not be asked. 2 for a wrong command line. For `check`, 1 when
  something got worse.
- It is clap, `x-term`'s colours and themes, a man page, completions, and a place in the multicall
  binary, like the other tools.

## 8. The app

### 8.1 What it takes from xxplorer

xxdisk should feel like another window of xxplorer, so it is made of the same parts.

| Part | Where it is today | For xxdisk |
|---|---|---|
| Five themes plus System, fonts, scale, window frame | `crates/gui/blackbird` | As it is, with a new accent (§8.6) |
| Buttons, chips, status dots, progress bars | `blackbird::bb` | As it is |
| Stat card | `blackbird::bb::stat_card` | Takes only fixed text today; make it take changing text |
| Sidebar column and rows, content panel, row fill, section label, back and forward buttons | `xx-ui/src/widgets.rs`, on xxplorer's own palette | **Move to Blackbird**; xxplorer uses them from there |
| A slim window with one view in it | `xx-ui/src/diskusage/standalone.rs` | The pattern to follow |
| Drive card: icon, name, chip, 4 px usage bar, one line of text | `xx-ui/src/shell/computer.rs`, `drives_section` | Move the card; My Computer uses the same one |
| Health and scrub sections | `xx-ui/src/shell/properties.rs`, `drive_panel` | The wording goes to `xdisk-core`, shared by both |
| Table, segmented control, search field, menus, tooltips, dialogs, alerts | mkit | As it is |
| Line graph | Nowhere; mkit has none | New in Blackbird, drawn on GPUI's `canvas` |

Moving the shared parts is also what the suite's BLACKBIRD story asks for (plan.md, E1). The app
depends on Blackbird and mkit, as xxtract does, and **not** on `xx-ui`, which would bring the whole
file manager with it.

Inherited rules: no colour is written in a view, they come from the palette; every control works by
keyboard and has a name for screen readers; mockup first, then code.

### 8.2 The window

1180 × 760, at least 720 × 480. The frame, sidebar, header and status bar have xxplorer's sizes.

```
┌──────────────────┬─────────────────────────────────────────────────────────────┐
│ Drives        ⟳  │ ‹ ›   workstation › Overview     [▦|☰]  [Search…]   ⋯  – ▢ ✕│
│                  ├─────────────────────────────────────────────────────────────┤
│ Machines         │  NEEDS ATTENTION 4                                          │
│ ▌workstation  ●  │  ● tank        86% full                                     │
│  desktop      ●  │  ● system      Never scrubbed                               │
│  macbook      ○  │  ● HGST 6 TB   2 sectors remapped · in tank                 │
│                  │  ○ WDC 4 TB    Does not report its health                   │
│ workstation      │                                                             │
│  Overview        │  POOLS 2                                                    │
│  All drives  19  │  ┌ tank ─────────── raidz2 ┐  ┌ system ─── one drive ┐      │
│                  │  │ ███████████████░░  86%  │  │ █████████████░░  74% │      │
│ Pools            │  │ ▪▪▪▪▪▪▪▪ ▪▪▪▪▪▪▪▪       │  │ ▪                    │      │
│  tank         ●  │  │ can lose 2 more drives  │  │ no redundancy        │      │
│  system       ●  │  └─────────────────────────┘  └──────────────────────┘      │
│                  │                                                             │
│ Other drives     │  OTHER DRIVES 2                                             │
│  SOLIDIGM 2 TB ● │  ┌ SOLIDIGM 2 TB ─ NVMe ┐  ┌ WDC 4 TB ──── USB ┐            │
│  WDC 4 TB      ○ │  │ 9% worn · 37 °C      │  │ no health reading │            │
├──────────────────┴─────────────────────────────────────────────────────────────┤
│ 19 drives · 2 pools · 4 need attention                        read 4 min ago   │
└────────────────────────────────────────────────────────────────────────────────┘
```

### 8.3 Screens

**Overview (XDISK-8).** What needs attention comes first; with nothing there, one line says so and
names what could not be read. Each drive of a pool is a small square in its pool's card, coloured by
state, so a bad one shows its neighbours. Hover names it, a click opens it.

**All drives (XDISK-8).** The table: name, model, size, what it holds, health, temperature, age, wear or
bad sectors, reading. Sort by any column, search by model, serial number, pool or mount.

**A drive (XDISK-9).** In this order:
1. The state and its reason in a sentence, and what to do about it.
2. Stat cards: temperature, time powered on, wear or bad sectors, data written.
3. **What depends on it:** its partitions, volumes, pool and mounts, and what happens if it dies:
   "tank keeps working, and can then lose 1 more".
4. Graphs of what has history: temperature, bad sectors, wear, CRC errors. Until there are two
   readings, this says how to start collecting them.
5. Identity: model, serial number, firmware, connection. One button copies it, for finding the drive in
   the case or sending it back.
6. Every raw value, folded away.

**A pool (XDISK-10).** State, space, redundancy, last scrub or rebuild progress; then its groups with
each member's state and errors. When a scrub is overdue it says so and shows the command to copy; there is
no button that starts one.

**Other machines (XDISK-11).** In the sidebar from `hosts.toml`, with a dot for the worst state on
each. One that does not answer says why and when it last did, and keeps its last report, marked old.

### 8.4 Behaviour

- It opens with the last report it saw, marked with its age, then fills in the new one. Reading
  happens off the interface's thread.
- Readings are refreshed every minute while the window is in front, and not at all when it is hidden.
- Colour is never the only sign: the dot's shape and the word differ too. `unknown` is an open ring.
- Keys follow xxplorer: Ctrl+F search, Ctrl+1 and Ctrl+2 for cards and table, Alt+Left and Alt+Right,
  F5, F9 for the sidebar, Ctrl+C copies the selected drive's identity.
- The app changes nothing but its own settings, the accepted states (§5.3), and, after a question,
  starts a self-test.

### 8.5 With xxplorer (XDISK-12)

- A drive's menu in xxplorer (sidebar, My Computer) gets "Drive health", which opens `xxdisk` on that
  drive. Properties ▸ Drive gets the same link. Both are hidden if xxdisk is not installed.
- A mount in xxdisk has "Open", which goes to the default file manager over D-Bus, as xxdu does.
- It is a separate app, not a tab: it is about machines, not folders, and xxplorer has enough tabs.

### 8.6 Design first

Mockups in [design/](design/), in Blackbird; also on a
[canvas](https://claude.ai/artifact/NbzyxT27thcR6HiU75hKuV). **Drawn 2026-12-14, not agreed yet.** The
owner agrees to them before M6 starts. Their serial numbers, failure, rebuild and history are made up.

| Screen | File |
|---|---|
| Overview with four problems | [Main](design/screens/Main.png) |
| Overview with none | [AllClear](design/screens/AllClear.png) |
| All drives | [AllDrives](design/screens/AllDrives.png) |
| A failing drive with history | [Drive](design/screens/Drive.png) |
| A drive with no reading | [DriveUnknown](design/screens/DriveUnknown.png) |
| A pool rebuilding | [PoolRebuilding](design/screens/PoolRebuilding.png) |
| A pool whose scrub is overdue | [PoolOverdue](design/screens/PoolOverdue.png) |
| A machine that does not answer | [MachineOff](design/screens/MachineOff.png) |

Where they differ from the text above, to be agreed with them:
- No cards/table switch in the header: the sidebar's Overview and All drives already are those two views.
- "Accept" (§5.3) also works on a drive with no reading, so that it can leave "Needs attention".
- Each state has its own shape: diamond `failing`, triangle `watch`, ring `unknown`, dot `ok`.

**Accent:** the indigo of the Blackbird project (`~/Projects/blackbird`, `design/tokens.json`). It is a
deeper one than the kit's `Accent::Indigo` (#818cf8, for xxbackup), so it is a new accent beside it:

| Use | Colour | Contrast |
|---|---|---|
| Fills: main buttons, the marked part of a control | `#35418f` | with its text, `#f4f2ff`, well over 4.5:1 |
| Text, lines and the focus ring on dark | `#9097c1` | 6.6:1 on the window |
| Selected row; active sidebar row; chip | `#35418f` mixed at 22%, 30% and 28% into the surface | as in Blackbird |
| On Blackbird light, for all of these | `#35418f` | 9.1:1 on white |

On dark surfaces `#35418f` itself is only 2:1, too dark for text or a thin line. The kit has one colour
for fills and lines today, so M5 splits it in two; the other accents use the same colour for both and do
not change.

App id `dev.xxdisk.Drives`, its own icon and desktop entry ("Drives", System), one running instance.

## 9. Other machines (XDISK-3, XDISK-11)

- The machines and selectors of `hosts.toml`, over ssh, through `x-hosts`. `xdisk` must be installed
  there. If it is not, that machine's line says so.
- One ssh connection runs `xdisk --sample` there, which prints the report as a line of JSON every time
  it is asked, and ends when its input does: the way `xtop --hosts` works.
- A machine's answer is data from outside: it has a size limit, its version is checked, and its text is
  escaped.
- The app can be used on the MacBook to watch the workstation. That is the case to test, not an extra.
- A remote session is not at the machine's screen, so UDisks2 asks for an administrator there before a
  self-test. Over ssh, `xdisk test` is refused with that reason.

## 10. Testing and budgets

- **Recorded machines.** A script saves the `/sys`, `/proc`, UDisks2 and `zpool` answers of the
  workstation, the desktop and the MacBook as test data, **with serial numbers, WWNs, pool ids, host
  and user names replaced**. A test fails if a real one is left in.
- **Every rule in §5** has a test for each side of its limit, and one with the value absent.
- **States no machine here has** (a failing drive, a degraded pool, a rebuild, md, btrfs) are made by
  hand from the formats' own documentation, and marked as such. ZFS ones can be made for real, with
  pools on files in a virtual machine; never on the owner's pools.
- **UDisks2** is faked over a private socket, as xxplorer's tests do. No test uses the system's.
- **History:** a cut-off last line, two recorders, a clock that went backwards, a drive that moved to
  another machine.
- **The app:** GPUI view tests on recorded machines, and screenshots of each screen in all five themes
  on a private display, like `xxplorer/scripts/e2e/blackbird-themes.sh`.
- **No wake-up:** tested by hand on one spare drive that was put to sleep, with the owner's permission.

| Budget | Target |
|---|---|
| `xdisk` on the workstation, start to finish | 300 ms |
| The app, from start to the last report on screen | 500 ms |
| No frame while a report arrives over | 8 ms |
| Memory of the app with five machines | 150 MB |

## 11. Milestones

Each one ends with something that works. Sizes as in plan.md: S is days, M a few weeks.

| | What | Done when |
|---|---|---|
| **M0 — Look and test data** · S ← current | The mockups of §8.6; recordings of the three machines | The owner agrees to the mockups; recordings hold no real serial numbers |
| **M1 — Readers and rules** · M | `x-block` (BLK-1), `xdisk-core` with §4 and §5 for Linux; xxplorer moved onto both | xxplorer's Drive tab works as before on the new crates; the rules pass on the recordings |
| **M2 — The command** · S | XDISK-1 and 2: the table, `show`, `pools`, `--json`, man page, completions, CI | In daily use on the workstation and the desktop |
| **M3 — History** · S | XDISK-4 and 5: `record`, `check`, `accept`, growth rules | A daily `check` has run for a week with no false alarm |
| **M4 — Other machines** · S | XDISK-3: `--hosts`, `--sample` | `xdisk --hosts all` covers the workstation and the desktop, and a machine that is off |
| **M5 — Shared look** · S | The moves of §8.1 into Blackbird; the line graph; the accent of §8.6, and its contrast test | xxplorer looks the same in all five themes, compared by screenshot |
| **M6 — The app** · M | XDISK-8 to 12 | Every mockup exists in the app; it works by keyboard; xxplorer opens it |
| **M7 — The Mac** · S | XDISK-13: the reader of §4.4, and the app's window there | The app on the MacBook shows the MacBook and the workstation |
| **M8 — Live and self-tests** · S | XDISK-6 and 7: `--watch` (with BLK-2 and xtop's drawing), `test` | A short self-test started from both programs shows its result |

M3 comes before the app on purpose: history only exists from the day it starts being recorded. M5 needs
nothing from M1 to M4 and can be done at any time after M0. On the Mac, M7's part that only *watches*
other machines needs no reader, so it can be pulled forward if that is wanted first.

**New stories**

| Story | As a user, I want… |
|---|---|
| XDISK-8 | a window that shows what needs attention first, then every pool and drive |
| XDISK-9 | a drive's page that says what is wrong, what depends on it, and how it changed |
| XDISK-10 | a pool's page with its members, its redundancy and its last scrub |
| XDISK-11 | my other machines in the same window |
| XDISK-12 | to get from a drive in xxplorer to its health, and back to its files |
| XDISK-13 | the same on my Mac |

**Adding the project:** members and `default-members` in the root `Cargo.toml`, the project in `changed-projects.py`, the map and §4 in `plan.md`, `scripts/gen-docs.sh`, and
the multicall binary for `xdisk` only.

## 12. Open questions

To find out while building:

1. Does UDisks2 leave a sleeping drive asleep, and how old does a reading get? (M1)
2. Do history and a future recorder for xtop share a store? (backlog-utilities.md §9; before M3)
3. What does an external drive report on the Mac? (M7)

## 13. Decisions

| Date | Decision |
|---|---|
| 2026-12-14 | Both a command and a GPUI app, in xxplorer's design (the owner). |
| 2026-12-14 | Two binaries, `xdisk` and `xxdisk`, over one engine: the suite's naming rule, and servers need no graphics libraries. |
| 2026-12-14 | The health code moves out of `xx-sys` and is shared. The command cannot depend on that crate, and two copies would disagree. |
| 2026-12-14 | The app uses Blackbird and mkit, not `xx-ui`. What it needs from `xx-ui` moves to Blackbird. |
| 2026-12-14 | CRC errors and command timeouts count only when they grow: 11 of 16 healthy-looking drives here have old CRC errors. |
| 2026-12-14 | History before the app, because it cannot be collected afterwards. |
| 2026-12-14 | The accent is the Blackbird project's indigo, `#35418f` (the owner). |
| 2026-12-14 | No "Scrub now" in xdisk or xxdisk (the owner). It says when a scrub is overdue and shows the command. |
| 2026-12-14 | A pool is `watch` from 80% full (the owner). The limit can be changed. |
