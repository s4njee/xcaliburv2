# xdis2 backlog

The open work for xdis2, as epics and stories. **Part 1** is the priority: change the fleet while it runs. Add and
remove machines, change their slots, their cores and how much of the processor they use, without stopping an encode.
**Part 2** has other features that would be useful.

The numbers carry on from [plan.md](plan.md), which ends at G11. This file is where open stories live from now on.
plan.md keeps the design and the finished ones. What "today" says was read from the code on 2026-12-15. Nothing was
built or run for it.

**Priority:** P0 is wrong today or blocks others, P1 is worth building next, P2 completes an epic, P3 is nice to have.
**Size** is a rough proposal: S up to a day, M a few days, L a week or more.

| Epic | What | Priority | Size |
|---|---|---|---|
| **Part 1** | **The live fleet** | | |
| [G12](#g12-one-place-for-live-settings) | One place for live settings | P0 | M |
| [G13](#g13-add-and-remove-machines) | Add and remove machines | P0 | L |
| [G14](#g14-slots-pausing-and-memory) | Slots, pausing and memory | P1 | M |
| [G15](#g15-cores-and-processor-use) | Cores and processor use | P1 | M |
| [G16](#g16-the-fleet-from-the-monitor) | The fleet from the monitor | P1 | M |
| [G17](#g17-limits-that-change-by-themselves) | Limits that change by themselves | P2 | L |
| **Part 2** | **Other features** | | |
| [G18](#g18-anyone-can-set-it-up) | Anyone can set it up | P1 | L |
| [G19](#g19-choose-settings-from-evidence) | Choose settings from evidence | P1 | L |
| [G20](#g20-subtitles) | Subtitles | P1 | M |
| [G21](#g21-more-kinds-of-video) | More kinds of video | P2 | L |
| [G22](#g22-looking-after-the-library) | Looking after the library | P2 | M |
| [G23](#g23-losing-a-disk-or-the-coordinator) | Losing a disk or the coordinator | P1 | M |
| [G24](#g24-reports) | Reports | P2 | S |
| [G25](#g25-faster) | Faster | P2 | M |
| [G26](#g26-other-screens) | Other screens | P3 | L |
| [G27](#g27-send-pieces-not-sources) | Send pieces, not sources | P1 | L |

---

# Part 1: the live fleet

## What works today

| You want to | Today | While encodes run? |
|---|---|---|
| Change the slots of a machine | `xdis2 fleet slots workstation1=4`, or `+` and `-` in the monitor; `xdis2 fleet reset workstation1` goes back to `hosts.toml` | **Yes.** Applies at the next pass, survives a restart. A lower number lets running chunks finish |
| Stop giving work to a machine | `xdis2 fleet drain`, `resume`, or `d` in the monitor | **Yes** |
| Send a machine pieces or whole sources | `staging` in `hosts.toml`, or `xdis2 fleet set workstation1 staging=whole`; `fleet reset` goes back to the file | **Yes.** Pieces already there are still used |
| Add a machine | Edit `hosts.toml`, copy the program, push the runtime, restart the coordinator | **No.** The file is read at start only |
| Remove a machine | Drain it, edit `hosts.toml`, restart the coordinator. Its unfinished work goes to the others (G13.1) | **No** |
| Choose its cores | `cores` or `cpus` in `hosts.toml`, then restart the coordinator | **No.** Running chunks keep the cores they started with |
| Change the memory to leave free | `min_free_mib` in `hosts.toml`, then restart the coordinator | **No** |
| Pause a machine's encodes | Nothing. The agent can pause a task, but the coordinator never asks it to | **No** |
| Let other programs go first | Nothing. Encodes run at normal priority | **No** |

Restarting the coordinator is less bad than it sounds: encodes are detached and carry on. But it interrupts copies and
drops every monitor for a moment, and it should not be needed to change a number.

### The four controls

They are easy to confuse, so each has one job and one name everywhere: in commands, the monitor, events and
`hosts.toml`.

| Control | Says | Use it to |
|---|---|---|
| `slots` | How many chunks at once | Fill the machine, or use less memory |
| `cores` | Which part of the processor they may touch | Keep some cores free for yourself, always |
| `cpu` | How much processor time they get in all, in percent | Limit heat, noise and power |
| `yield` | Whether your own programs go first | Keep working on a machine that encodes |

### Rules for every story in part 1

- **One second.** A change takes effect on a connected machine within a second, and the monitor shows it within
  another. If it needs longer (a chunk has to finish), the monitor says what it is waiting for.
- **No lost work** unless you ask for that with `--now`.
- **It lasts.** A change survives a restart of the coordinator, the agent and the machine.
- **A machine that is away** gets the change when it returns, and `xdis2 fleet` says that it is waiting.
- **Same pixels.** No control changes a chunk's frames or its key, so nothing is encoded twice.
- **All or nothing.** A command that names three machines and gets one wrong changes none of them.
- **Tested** with the stand-in hosts in `xdis-cli/tests/e2e.rs`, including a coordinator killed halfway through the
  change.

---

## G12: One place for live settings

**P0 · M.** The other epics stand on this one.

**G12.1 A machine has an identity, not a position.** P0 · M · **done 2026-12-23**
*As the coordinator, I want to know machines by an id that is never used again, so that one can leave while others
work.*
- Today the machines are a `Vec`, and copies, index jobs, reservations and cancellations refer to them by position. If
  one is taken out, all of that points to the wrong machine.
- AC: positions are replaced by an id. A message, transfer or timer for a machine that has gone is dropped.
- AC: the order on screen is still the order in `hosts.toml`.
- AC: no `expect` assumes that every machine has a row in the ledger.
- Done: a machine keeps its place in the coordinator's list for good, and the place is used again only for a machine of
  the same name. A second list has the machines in the fleet, in the file's order. Test:
  `hosts_toml_counts_without_a_restart`.

**G12.2 `hosts.toml` and the live value.** P0 · S · **done 2026-12-15**
*As the owner, I want to know which of the two numbers counts.*
- Before, the ledger took `slots` and `min_free_mib` from `hosts.toml` the first time it saw a machine. Later edits of
  the file were ignored without a word.
- Done: ledger schema 8 keeps the file's values next to the values in force. `fleet slots` back to the file's number
  also ends the live change. `fleet reset` leaves draining alone; `resume` ends that. There is no live command for
  `min_free_mib` yet (G14.4), so its live value only comes from older ledgers. Tests:
  `hosts_toml_gives_the_normal_values_and_a_live_change_stays_on_top`,
  `a_ledger_from_before_keeps_its_numbers_as_live_changes`, `hosts_toml_edits_count_and_live_slots_stay_until_reset`.
- AC: the file has the normal values, and a live change is an override on top of it. `xdis2 fleet` shows both when
  they differ: `slots 2 (normally 4)`.
- AC: when the file's value changes, it becomes the new normal. An override stays until it is reset.
- AC: `xdis2 fleet reset workstation1` drops the overrides.
- AC: existing ledgers keep the numbers they have now, as overrides where they differ from the file.

**G12.3 One command for every setting.** P1 · S · **done 2026-12-23**

```bash
xdis2 fleet set workstation1 slots=4 cores=12 cpu=75% yield=on min-free=6G
```

- AC: one request carries all of it and is applied as a whole. `fleet slots` stays as the short form.
- AC: several machines at once, and `all`. `--json` prints the settings before and after.
- AC: a wrong value says what is allowed on that machine: `workstation1 has 12 cores`.
- AC: shell completion offers the machines and the settings.
- Done: `fleet set` takes hosts or `all`, then `slots`, `min-free`, `cores`, `leave-threads`, `yield` and `staging`.
  Ledger schema 11 applies all of it in one transaction. `cpu=` waits for G15.4. Test:
  `one_command_changes_settings_for_a_while_and_logs_them`.
- Not done: the shell offers the settings' names in the help only, not the machines. xs is getting shared code for
  completions that ask the tool; use that when it is in main.

**G12.4 Say what changed.** P1 · S · **done 2026-12-23**
- AC: each change is an event with the machine, the old and the new value, and where it came from: command, monitor,
  file, timer or rule. It is in the monitor's log.
- AC: the event stream's version and [docs/reference/events.md](docs/reference/events.md) are updated with the new fields.
- Done: a `setting` event per change, from `command`, `monitor`, `file` (an edit of `hosts.toml`, seen at the next
  start), `timer` or `agent` (it refused the cores). New fields are optional, so the protocol's version stays 2.

**G12.5 Old agents keep working.** P1 · S · **done 2026-12-23**
*As the owner, I want to update the coordinator first, so that nine hours of encodes don't depend on the order.*
- Today both sides stop if the protocol's version differs, and an agent refuses a request it does not know.
- AC: new abilities are announced in the agent's `Hello`, as `sensors` and `remote_mux` are now. The coordinator does
  not send what an agent can't do.
- AC: a control that the agent is too old for is refused with "update workstation1 first", not ignored.
- Done: the agent announces `live_limits` and `core_kinds`. An older one still gets the memory floor and a number of
  cores from `hosts.toml`.

---

## G13: Add and remove machines

**P0 · L.**

**G13.1 Work on a machine that is gone comes back.** P0 · S · **done 2026-12-15**
- Before, if a machine disappeared from `hosts.toml` while it had chunks, nobody released them. They stayed "running",
  and the episode never finished. If it was an episode's mux host, the coordinator refused to start.
- Done: at start, `Store::forget_hosts` does all of it in one transaction. The episode's collection moves to the
  fleet's mux host now, and results that were collected on the old one are made again, with a line in the log and
  the events; the AC's "offers" became "does". Results the coordinator keeps stay, even if its own name changed.
  Index tasks of the machine's own copies wait for it, in case it returns. Tests:
  `a_host_that_left_the_fleet_gives_back_its_work`, `results_kept_by_a_renamed_coordinator_are_not_made_again`,
  `a_host_removed_from_hosts_toml_gives_back_its_work`.
- AC: a test reproduces it first.
- AC: when the coordinator starts, chunks of unknown machines go back to the pile at once, without a mark against
  them. Finished chunks that were already collected stay.
- AC: an episode pinned to such a machine (`schedule = "files"`) may be placed again.
- AC: an episode whose results were collected there (`mux_host`) says so, and offers to collect again elsewhere. Today
  the coordinator refuses to start at all.

**G13.2 Read `hosts.toml` again without a restart.** P1 · M · **done 2026-12-23**
*As the owner, I want to edit the file and see the machine appear.*
- AC: `xdis2 fleet reload`, and also by itself when the file changes.
- AC: new machines connect. Missing ones are removed as in G13.4. A changed address, scratch folder or runtime
  reconnects that machine only. The others notice nothing, and no copy to them is interrupted.
- AC: a file with a mistake changes nothing. The error, with its line, is in the log and in `xdis2 fleet`.
- AC: the same for `[[sensor]]` and `[fleet] mux_host` in `xdis2.toml`, which are read at start only too.
- Done: the coordinator looks at both files every second and takes up a change once it stays the same for a second.
  A new scratch folder is used when the work in the old one is done; the old one stays, and the log names it. A machine
  that is taken out of the file by hand drains and keeps its files; only `fleet remove` deletes them. The name and
  scratch folder of the coordinator's own machine still need a restart. Tests: `hosts_toml_counts_without_a_restart`,
  `a_host_that_is_away_is_cleaned_when_it_returns`, `a_mistake_names_its_line`.

**G13.3 `xdis2 fleet add`.** P1 · M · **done 2026-12-23**
*As the owner of a new machine, I want one command that takes it from "ssh works" to "encodes".*

```bash
xdis2 fleet add workstation3 --slots 4
```

- AC: it checks and does each step, showing which one it is at: ssh, same platform, scratch folder and its space, the
  program, the runtime, a two-second test encode (the steps of `xdis2 doctor`). Then the machine gets work.
- AC: nothing is written to `hosts.toml` before the checks pass. The file's comments and other tools' settings are
  kept.
- AC: it proposes `slots`, `min_free_mib` and a scratch folder from the machine's cores, memory and disks, and says
  why.
- AC: a failed step says how to fix it, and running the command again goes on from there.
- AC: while this runs, the fleet works as before. The runtime's copy does not slow the encodes' copies down (G25.4).

- Done, for machines reached by ssh; one that uses xsh is set up on the machine itself. The step that runs the runtime's
  copy at a lower speed waits for G25.4. Nothing is remembered between two runs: the steps are checked again, and
  copies that are there are not made again. Tests: `one_command_adds_a_machine`,
  `settings_follow_what_the_machine_has`. Not tried on a real new machine.

**G13.4 `xdis2 fleet remove`.** P1 · M · **done 2026-12-23**
- AC: by default it drains: no new chunks, the running ones finish and are collected, then the machine leaves.
  The monitor shows "leaving, 2 chunks left".
- AC: `--now` stops the running chunks, gives them back and leaves within 15 seconds. It also works for a machine that
  is already dead.
- AC: it removes what xdis2 made there (sources, indexes, chunks, the agent), and says how much space that frees.
  `--keep-files` leaves it. A machine that cannot be reached is cleaned up if it ever comes back.
- AC: it refuses to remove the coordinator's own machine. `slots=0` is the way to keep that one from encoding.
- AC: statistics and the history of finished work keep the machine's name.
- Done: ledger schema 12 remembers a machine that is still to be cleaned. The command takes only the `xdis` role and
  `[host.xdis]` out of `hosts.toml`; the entry stays for the other tools. The agent deletes its known folders, not links
  or anything else in the scratch folder. What stays: its small folder of leases, a program that you installed yourself
  (`agent = …`), and the runtime. The fleet's `mux_host` is refused too. Tests:
  `a_removed_host_finishes_its_chunk_and_is_cleaned`, `a_host_removed_now_gives_its_chunk_back_at_once`,
  `a_host_that_is_away_is_cleaned_when_it_returns`, `cleaning_removes_only_what_xdis2_made`.

**G13.5 Machines that come and go.** P2 · S · **done 2026-12-23**
*As the owner of a gaming PC or a laptop, I want it to help when it is on, and not to hear about it when it is off.*
- AC: `optional = true`: no notification when it goes offline, and a quiet line in the monitor.
- AC: sources are copied to it only when the work left is worth the copy (G25.1).

**G13.6 Update every machine.** P1 · M · **done 2026-12-23**
*As the owner, I want one command after a build, so that I never copy a program by hand.*
- Today a worker with `agent` set in `hosts.toml` has to be updated by hand, and two different builds fail in the
  middle of a copy with `protocol error`.
- AC: `xdis2 fleet upgrade` copies the program, and the runtime if that changed, one machine after another. It is
  switched to only after a check, and running chunks carry on under the old one.
- AC: different builds are reported before a copy starts, with this command as the answer.
- AC: `--rollback` goes back to the previous program.

- Done. A machine without `agent` gets the coordinator's own program when that restarts. `--from` installs a build for
  another platform. `--rollback` changes the program back, not the runtime. Test:
  `an_upgrade_replaces_the_program_under_a_running_chunk`.

**G13.7 Disks that are not like the Mac's or Linux's own.** P2 · S · **done 2026-12-25**
- Why: on a Mac with the scratch folder on ExFAT, the encode check of `fleet add` said "the source changed since the job
  was planned". And a finished episode could not be published to such a disk, which has no hard links: it failed at the
  last step.
- Done: a copy of a source may have its time rounded, as ExFAT (10 ms), Windows shares (100 ns) and FAT (2 s) do. Where
  there are no hard links, an empty file takes the name first and the finished one is renamed over it. A crash in
  between is finished at the next start. A source stays the same when its disk is mounted again: size, time and sample
  decide, not the numbers of the device and the file.
- Tests: `an_episode_is_published_where_there_are_no_hard_links` and `one_command_adds_a_machine`. With
  `XDIS2_TEST_DISK` they use a folder on a real disk, and passed on ExFAT on macOS.

**G13.8 A misspelled setting of a machine is told.** P2 · S · **done 2026-12-25**
- AC: `xdis2 fleet` and the monitor name a key of `[host.xdis]` that means nothing, and the one that was probably meant.
  The rest of the file counts, since the old `xdis` and other programs share it.
- Test: `hosts_toml_counts_without_a_restart`.

---

## G14: Slots, pausing and memory

**P1 · M.** Slots are live already. These stories finish the job.

**G14.1 Fewer slots, now.** P1 · S · **done 2026-12-23**
- AC: `xdis2 fleet slots workstation1=2 --now` gives back the chunks that have done the least, instead of waiting
  for them.
- AC: without `--now`, `xdis2 fleet` and the monitor show the way down: `4 → 2, about 6 minutes`.
- Done. Test: `fewer_slots_now_gives_a_chunk_back`.

**G14.2 Pause a machine.** P1 · S · **done 2026-12-23**
*As someone about to start a game, I want the whole processor back this second, and to lose nothing.*
- AC: `xdis2 fleet pause workstation1` freezes its encodes at once. `xdis2 fleet resume` continues them at the same
  frame.
- AC: the chunks keep their leases while they are paused, and their memory. `xdis2 fleet` says how much memory that
  is.
- AC: a pause survives a restart of the coordinator.
- AC: after a time that you can set (`--give-back 30m`), paused chunks go back to the pile for the others.
- Note: the request, the agent's side and their tests exist. Only the coordinator and the command are missing.
- Done. The memory shown is the scheduler's estimate for each chunk, not a measurement. The coordinator still cuts
  pieces for the other machines while its own machine is paused. Test:
  `a_paused_host_keeps_its_chunk_until_it_resumes_or_gives_it_back`.

**G14.3 For a while.** P1 · S · **done 2026-12-23**

```bash
xdis2 fleet set workstation1 slots=1 --for 2h
```

- AC: `--for` and `--until 18:00` work for every setting, for `pause` and for `drain`. Afterwards the earlier value
  returns.
- AC: the monitor shows the time left. It works across a restart, also if the time ran out meanwhile.
- Done: a second change for a while still goes back to the value before the first.

**G14.4 Change the memory floor.** P1 · S · **done 2026-12-23**
- AC: `min-free=6G` applies to the next chunk, on both sides: the coordinator's plan and the agent's own check.
- AC: if free memory is already under the new floor, nothing is stopped. `--now` gives chunks back until it fits.
- Done.

**G14.5 Find the right number of slots.** P2 · M · **done 2026-12-23, not tried on a real machine**
*As the owner, I want to know whether a fifth slot helps.*
- AC: `xdis2 fleet tune workstation1` tries several numbers during a real encode, each long enough to settle, and
  shows frames per second, memory and temperature for each.
- AC: it compares like with like: the same kind of source, and no measurement while a copy or an index runs.
- AC: it recommends one and changes nothing without `--apply`.
- Done: only time counts in which the same chunks of one title run and nothing is copied or indexed. The coordinator
  puts the number back by a timer, also when `tune` dies. Test: `tune_measures_slots_and_puts_them_back`.

---

## G15: Cores and processor use

**P1 · M.**

**G15.1 Change the cores of running encodes.** P1 · M · **done 2026-12-23**
*As the owner, I want to take four cores back now, not when the current chunks are done.*
- Today the list of cores is set once, when a chunk's process starts.
- AC: `xdis2 fleet set workstation1 cores=8` moves every thread of the running encodes, audio and index tasks, as well
  as later ones. More cores are used within a second too.
- AC: threads and processes that start during the change end up on the right cores.
- AC: a warning appears if the number of slots no longer suits the cores.
- Note: `x-hosts` can already move a whole tree of running processes (`pin_tree`), and picks cores that share a cache.
- Done: `pin_session` in `x-hosts` moves every thread of a worker's session until nothing is left to move. A worker
  that is starting reads its limits under the same lock, so it cannot miss a change. Linux only. The warning appears
  below two cores a slot.

**G15.2 Say what to leave free.** P1 · S · **done 2026-12-23**
*As someone who works on this machine, I want to keep four threads for myself, and not to count the rest.*
- AC: `cores=-2` means all but two. `leave-threads=4` is the same in threads, for a processor with two per core.
- AC: the free ones include core 0, where the system's own work tends to run.
- AC: on processors with fast and slow cores, you can choose by kind: `cores=fast`, `cores=slow`.
- AC: the monitor marks which cores are off limits, as it does now, within a second of the change.
- Done, also in `hosts.toml`: `cores = "-2"`, `"leave-threads=4"`, `"fast"`.

**G15.3 Let my programs go first.** P1 · S · **built 2026-12-23, not measured**
*As someone who works on this machine, I want encodes to use every idle core and never to slow me down.*
- AC: `yield=on` runs encodes at the lowest priority. Without other work they lose no more than 2% of their speed.
- AC: it applies to running encodes. Their disk access yields too, where the system allows.
- AC: the measurement is in the story's notes: the time of a build with and without encodes, for `yield` on and off.
- Built: `yield=on` gives every thread of the encodes nice 19, and disk access follows that where the scheduler uses
  priorities. On kernels that share by session it also lowers the session, which is what counts there. An ordinary
  user may not raise a priority again, so after `yield=off` running chunks keep it until they end, and the log says so.
- Open: the measurement needs a real build on a real worker.
- Decision: on by default for the coordinator's machine, off for the others?

**G15.4 A limit in percent.** P2 · M · **built** 2026-12-23, not measured
*As the owner of a loud machine, I want half the heat, and don't care on which cores.*
- AC: `cpu=50%` holds the average of all encodes on that machine within 5 points of it, over ten seconds.
- AC: it uses the limits of control groups where an ordinary user may set them, and fewer cores where not (WSL
  without systemd). `xdis2 fleet` says which of the two is used.
- AC: the encodes slow down but do not fail: no timeout counts the time they were held back.
- AC: the plan for finish times follows the new speed within a minute.
- Built as `fleet set HOST cpu=50%`, `cpu = 50` in hosts.toml, its schedule and its rule for other programs, and a
  line in the monitor. A systemd slice of the user's own holds all tasks, and the ones that run are moved into it.
  The agent moves a process of its own first and reads the kernel's limit, and takes fewer cores if either fails. It
  also does that when the user does not linger, because systemd then ends such groups after the last logout. No
  timeout counts an encode, and the finish times use the speed of the last minute.
- Tested with stand-ins for systemd (`a_machine_is_held_to_a_share_of_its_processor`). To do on a real machine: that
  the user's systemd passes the limit on, and that the average is within 5 points.

**G15.5 Threads per encode.** P3 · S · **done 2026-12-23**
- `lp` (how many threads one encoder may use) is part of an episode's settings and of every chunk's key, so it is
  not a live control. A machine with many cores would like more, a small one fewer.
- AC: first, measure whether the same chunk with `lp` 2, 3 and 4 gives identical files.
- AC: only if it does, take `lp` out of the key and let each machine have its own. If not, write that down here and
  close the story.
- Measured 2026-12-23 with SVT-AV1 4.2.0 on a Mac (arm64), on 240 made frames of 1280x720 with noise (72 for preset
  2): `lp` 1, 2, 3, 4 and 6 give the same packets, byte for byte, at presets 2, 4 and 6, with film grain, and with
  `tune=0` and variance boost. Not measured: x86-64, 4K, and real film.
- Done: `lp` is out of the key, in a way that keeps the chunks of jobs with the usual 3. `lp = 5` in a machine's
  hosts.toml entry replaces `video.lp` there. Test: `a_machine_has_its_own_encoder_threads`.

---

## G16: The fleet from the monitor

**P1 · M.** Every control above, without leaving the picture. Every key is also a command, as in plan.md's G8.3.

**G16.1 Edit a machine.** P1 · M · **done 2026-12-23**
*As someone looking at a hot machine, I want to turn it down right there.*
- AC: `Enter` on a machine opens its settings: slots, cores, percent, yield, memory. Arrow keys change a value, and
  it is applied when you leave the line. `Esc` closes.
- AC: next to each value: the normal one, what is used right now, and what is still on its way.
- AC: `+`, `-` and `d` work as before, `Space` pauses a machine, and `z` takes back your last change.
- AC: quick presses of `+` do not get lost. Today a key is ignored while the previous command runs.
- Done, without percent (G15.4). `Esc` closes without the value of the line that was not left yet.

**G16.2 See why a machine does not work.** P1 · S · **done 2026-12-23**
- AC: an idle slot has a reason in plain words: waiting for the source, not enough memory, too hot, paused,
  drained, no work left, the runtime differs.
- AC: the same in `xdis2 fleet`, with all reasons in `--json`.
- Done, without "too hot", which comes with G17.

**G16.3 Add and remove.** P2 · S · **done 2026-12-23**
- AC: `a` adds a machine: it lists those of `hosts.toml` that do not encode yet, then shows the steps of G13.3 as they
  run. `x` removes one after a question that says what will be lost.
- Done: `y` lets its chunks finish, `n` stops them. `xdis2 fleet add` without a name lists the machines that `a`
  offers. Test: `the_monitor_adds_and_removes_machines`, with a real terminal window.

**G16.4 From another computer.** P2 · S · **done 2026-12-23**
- AC: all of it works with `xdis2 monitor --on main`, also from a Mac.
- AC: `--kiosk` changes nothing by accident: there every changing key is off. (Done 2026-12-23.)
- Done: tested on a Mac with a stand-in for ssh, in `the_monitor_adds_and_removes_machines`.

---

## G17: Limits that change by themselves

**P2 · L.** After G14 and G15, since it only turns their controls. Order of precedence: what you set by hand, then a
timer, then a rule, then `hosts.toml`. The monitor always names the one that counts.

**G17.1 By the clock.** P2 · M · **done 2026-12-23**

```toml
[[host.xdis.schedule]]
days = "mon-fri"
from = "09:00"
to = "18:00"
slots = 2
yield = true
```

- AC: it uses the machine's own time zone, and is right over midnight and when the clocks change.
- AC: `xdis2 fleet` shows what is next: `from 18:00: slots 6`.
- AC: the finish time in the monitor takes the schedule into account.
- Done. A timer is a change by hand with an end, so both come before the schedule. `days` are those on which an entry
  starts. The finish time looks eight days ahead. Test: `a_machine_follows_its_schedule`, and unit tests with both
  changes of the clocks.

**G17.2 When someone is using the machine.** P2 · M · **done 2026-12-23, not tried on a real machine**
- AC: a machine steps back (fewer slots, or paused) when other programs need the processor or a full-screen game
  runs, and returns after a quiet time that you can set.
- AC: it tells its own load from others', and does not swing back and forth.
- Done: `[host.xdis.busy]`. It counts the time of programs in `/proc`, less that of the tasks' sessions, over about
  30 seconds. The kernel's own time does not count. Games are found by Steam's launcher or gamescope, and others by
  the names in `programs`; the display is not asked. `resume` overrules it until the machine has been quiet. In WSL
  it sees Linux programs only. Test: `a_machine_steps_back_for_other_programs`, with a stand-in for `/proc`.

**G17.3 When it gets too hot, or uses too much.** P2 · M · **built** 2026-12-23, not measured
- AC: `max-temp=85` and `max-watts=300` lower the percentage in small steps, and raise it again slowly.
- AC: without a working sensor the rule does nothing and says so. A missing reading is not 0 °C.
- AC: a limit on the whole fleet's power is shared between the machines by the frames each one makes per watt.
- Built as `max_temp` and `max_watts` in a machine's hosts.toml entry, and `max_watts` under `[fleet]` in xdis2.toml.
  The share of the processor goes down by 5 to 20 points every 20 seconds, never below 10%, and up by 5 after two
  minutes; each time that this was too much, the next wait is twice as long, up to half an hour. The temperature is the
  processor's or a sensor's of your own in °C, the power as in the report. A limit without a reading does nothing, and
  `xdis2 fleet` says so. It counts on top of a change by hand.
- Tests: a simulated processor and shared power in `heat.rs`, and `a_machine_is_held_to_a_share_of_its_processor`.
  To do: a real hot machine, and real meters.

---

# Part 2: other features

## G18: Anyone can set it up

**P1 · L.** The largest gap: today it runs only where the tools already are. See the [status](README.md#status).

**G18.1 A runtime that can be built or downloaded.** P1 · L
- AC: a script builds every part (FFmpeg with SVT-AV1, VapourSynth, BestSource, the QTGMC plugins, the subtitle
  reader) from named versions, in a container, with no file from the owner's disk.
- AC: two builds give the same fingerprint, or the difference is explained.
- AC: `xdis2 runtime install` downloads a released one and checks its signature.
- AC: the licenses of all parts allow sharing it, and the list is in the package.

**G18.2 `xdis2 setup`.** P1 · M · **partly built** 2026-12-23
- AC: it asks for the machines, the folders and a quality, then writes both settings files and does G13.3 for each
  worker. *Built*, and tested with stand-in machines. It needs the runtime to be there (G18.1).
- AC: from a fresh Linux with ssh between two machines, the first finished episode needs no file edited by hand.
  Tried by someone who has not used it before. *Open:* it needs G18.1, two real machines and that person.

**G18.3 Releases.** P1 · M
- AC: ready programs for x86-64 Linux with checksums, and the monitor alone for macOS and Windows.

**G18.4 Take over the name.** P1 · M
- What is left of plan.md's G9.4: `xdis2` becomes `xdis`, and the old one `xdis-legacy`.

---

## G19: Choose settings from evidence

**P1 · L.** Picking a quality and a grain setting for a show takes a whole test queue today: add the same episode
several times with other settings, wait, and compare by hand.

**G19.1 Compare settings on samples.** P1 · M · **built** 2026-12-23

```bash
xdis2 compare "My.Show.S01E01.mkv" --crf 16,20,24,28 --film-grain 0,8
```

- AC: it picks a few short samples (dark, bright, moving, grainy) and encodes them on the whole fleet, ahead of the
  queue. *Built:* 40 places are looked at, and the four samples go to a queue `samples` with the highest priority.
  Their jobs leave the queue afterwards.
- AC: a table per setting: size of the whole episode (estimated), VMAF, speed. And files with the versions one after
  another, to look at. *Built:* one file per sample, with a chapter for each setting.
- AC: it says that VMAF punishes added grain, so grain settings are for your eyes.
- AC: `--save tv` writes the one you choose into a profile. *Built:* it asks for the row, and leaves the rest of the
  settings file as it was.
- Tested with stand-in tools only. A real source and real encoders have not been through it.

**G19.2 Say how big it will be.** P1 · S · **built** 2026-12-23
*As the owner, I want to hear about a 4 GB episode before the season is done.*
- AC: `plan --estimate` encodes a few samples and gives the size of the season, with a margin.
  *Built:* twelve samples from up to four files.
- AC: while a season runs, an episode that is much larger than the others is marked in the monitor, and the log says
  which chunks are to blame. *Built:* `LARGE 2.3x` from 1.6 times the bytes per frame of the title's others, once a
  quarter of the episode is encoded and two others are that far.

**G19.3 Aim for a quality, not a number.** P2 · L · **built** 2026-12-23
- plan.md's G11.2: the CRF is found for each title from samples so that it reaches a VMAF score.
- AC: one value per episode, so that every chunk still has the same setting. A limit for the size can be given too.
  *Built:* `add --vmaf 94 --max-size 2G` finds one CRF for the title, and files added to it later get the same.

---

## G20: Subtitles

**P1 · M.** Both scripts exist and were used on real seasons. They change files after publishing, which xdis2 itself
would do before.

**G20.1 Styled subtitles.** P1 · M · **built** 2026-12-23
- AC: `subtitles.style` in a profile writes ASS with the fonts in the file, as `scripts/style-subtitles.py` does. SRT
  stays the default. *Built:* `style = "roboto"`; `plan` says "to ASS" for each track that gets it, and languages
  without letters in Roboto stay SRT. The join runs on the coordinator.
- AC: a change of style makes a new join, not a new encode. *Built:* `add --replace` with the same picture settings
  takes the picture, and unchanged sound, from the published file. The new file's packets are compared with it.
- Not tried on a player.

**G20.2 Redo the subtitles of finished episodes.** P2 · M · **built** 2026-12-23
- AC: `xdis2 redo subtitles TITLE` reads them again with the current reader and replaces only those tracks, with
  the checks of `scripts/repair-subtitles.py`. The old file is kept until the new one is checked. *Built:* a new job
  per file, which replaces the old one as G22.2 does. A reading without a line where the old text has one, more than
  twice in a hundred, is refused.
- Not tried with the real reader.

**G20.3 Say which lines are doubtful.** P2 · S · **built** 2026-12-23
- AC: lines on which the two readers disagree, and words in no dictionary, are in a report per episode with the
  time and the picture. `xdis2 job show` gives their number. *Built:* `xdis2 job doubts JOB`, with the pictures in
  `--html`. Words are looked up with Hunspell or Aspell when one is there with the language; the report says when
  none was. A word that comes three times counts as a name. Not tried with the real reader.
- AC: a correction that you make is kept, and used again if the episode is joined again. *Built:* `xdis2 job
  correct`. The ledger keeps it by the source, so every later reading uses it.

**G20.4 Every language of the disc.** P3 · S · **done 2026-12-23**
- AC: `plan` says before the start which tracks have no reader model, and the command that gets it.
- Done, for `add` too, and also when only one of the two readers is there. It asks the machine that it runs on, which
  should be the coordinator. The names of the packages for Arch, Debian and Fedora are from memory. Test:
  `plan_says_which_subtitles_have_no_reader`.

---

## G21: More kinds of video

**P2 · L.** Such files are refused today, or come out as they went in.

**G21.1 Crop black bars.** P1 · M · **built** 2026-12-23
- AC: `crop = "auto"` looks at many places in the file, and `plan` shows the result. Changing formats within a film
  are left alone. *Built:* it looks at 72 places and cuts nothing that any of them shows. `plan` says why bars stay.
  A part in another format of less than 1/72 of the film can be missed.
- AC: the crop is part of the chunk's key, and subtitles still sit in the right place.
  *Built:* copied PGS tracks are moved. With a copied ASS or DVD track, whose places cannot be moved, the bars stay.
- Tested with stand-in tools, and the black bar search and the join of a moved track with a real FFmpeg. Not tried on a
  real film or player.

**G21.2 HDR10.** P1 · L · **done 2026-12-15** (plan.md's "G11.1 status")
- plan.md's G11.1. AC: the mastering data and light levels of the source are in every chunk and in the joined file.
- ~~AC: Dolby Vision and HDR10+ are refused with their name until they are carried over correctly.~~ Changed: they
  are dropped and `plan` names what is dropped, because the frame source cannot pass them. Dolby Vision profile 5,
  which has no base layer to fall back on, is refused.
- Tests: `hdr10_keeps_its_metadata_and_says_what_dolby_vision_loses`, `an_hdr_chunk_needs_its_tags_and_metadata`,
  `an_hdr10_encode_carries_its_metadata`, `an_hdr10_source_publishes_with_its_metadata`, and
  `a_real_hdr10_clip_keeps_its_tags_and_metadata` with `XDIS2_TEST_RUNTIME`.

**G21.6 Dolby Vision and HDR10+ kept.** P3 · L · **Dolby Vision done 2027-01-01** (plan.md's "G21.6 status"); HDR10+ open
- AC: a profile 7 or 8 source publishes as profile 10 with the same RPU on every frame, and HDR10+ sources keep
  their dynamic metadata.
- Dolby Vision: done at the mux, not in the chunks, without `dovi_tool`. 7.6, 8.1 and 8.4 are kept. Tests: in
  `dovi.rs`, `dolby_vision_is_kept_where_it_can_be`, `dolby_vision_takes_its_own_way_around_the_encoder`,
  `a_plan_says_what_dolby_vision_becomes`, and `a_real_clip_keeps_its_dolby_vision` with `XDIS2_TEST_RUNTIME` and
  `XDIS2_TEST_DOLBY_VISION`.
- HDR10+ can go the same way: its records are SEI messages in HEVC and T.35 metadata in AV1.

**G21.7 SDR colour tags.** P1 · S · **done 2026-12-15**
- Found with G21.2: SDR files lost their primaries and transfer. FFmpeg takes them from the frames, and a Y4M
  frame has none, so `-color_primaries` and `-color_trc` did nothing. The published Breaking Bad episodes say
  `color_primaries=unknown`, `color_transfer=unknown` (range and matrix are right). Players assume BT.709 for HD,
  so the picture is right, but the tags are not.
- Done at the mux, not the encode: `-bsf:v:0 av1_metadata=…` writes the source's values (as H.273 codes) into
  the joined stream's sequence headers, and Matroska's header follows. Chunks, chunk keys and job identities do
  not change, so queued jobs keep their chunks and adding a folder again still finds its jobs. Jobs already
  queued (Mad Men) get the tags when they are muxed by this build.
- The agent checks the joined file's values against the source's (`check_colour`). Importing legacy files does
  not, because they were made before.
- Tests: `the_mux_must_have_the_sources_colour_values`, the mux arguments in `commands.rs`, the primaries in
  `plans_encodes_and_publishes_an_episode`, and `a_real_sdr_clip_keeps_its_colour_tags` with
  `XDIS2_TEST_RUNTIME`.
- Not done: files already published keep `unknown`. The same filter in a stream copy would fix them in place
  without encoding again (`ffmpeg -i F -map 0 -c copy -bsf:v av1_metadata=color_primaries=1:transfer_characteristics=1`),
  but that rewrites library files, which is the owner's call.

**G21.8 SDR colours are not converted.** P1 · S · **done 2026-12-26**
- Found by comparing published files with their sources: SDR files with a BT.709 matrix came out 2 to 5% darker and
  with less colour. A Y4M frame has no matrix, so FFmpeg read it as BT.601's, and `-colorspace bt709` made it convert
  the picture. Sources without a matrix, and HDR ones (tagged since G21.2), were right.
- The encode now tags the frames of these sources with their range and matrix (`setparams`), and nothing is converted.
- Only these jobs' chunk keys change. Whether to tag is part of the job (`tag_frames`), so a job that was added before
  is finished with the colours it began with. To make such a file again, add it with `--replace`.
- Tests: `an_sdr_encode_keeps_its_colours`, `frames_are_tagged_when_their_colours_would_change`, and the pixels in
  `a_real_sdr_clip_keeps_its_colour_tags` with `XDIS2_TEST_RUNTIME`.

**G21.3 Resize and denoise.** P2 · M · **built** 2026-12-23
- AC: `height = 1080` for a 4K source, with a good filter. Light denoising for old film. Both run before the cut, so
  chunks join without a seam.
- Built differently: both filter each frame by itself (Lanczos, and FFmpeg's `fftdnoiz` without neighbours), so there
  is no seam to begin with. In the frame source, before the cut, they would have changed the key of every chunk that
  is already made. On a made-up picture with noise of 6 steps, `fftdnoiz` was the best that costs little (44.5 dB
  against 38.4 dB without; `hqdn3d` 39.4, `vaguedenoiser` 41.6, `bm3d` 38.9; `nlmeans` 45.5 takes six times as long).
- The height and the denoising are part of the chunk's key. `height` counts for the whole picture, before a crop.
- Found with it: the subtitles of a cropped 4K disc went to wrong places when the disc counts them on a 1920x1080
  screen. They now follow that screen.
- Test: `a_picture_is_scaled_and_denoised` with stand-in tools, and the filters with a real FFmpeg. Not tried on real
  film.

**G21.4 DVDs.** P2 · L
- plan.md's G11.4: inverse telecine and variable frame rates.

**G21.5 A filter script of your own.** P3 · M · **built** 2026-12-23
- AC: a profile can name a VapourSynth script. Its text is part of the key. If it changes the number of frames,
  `plan` finds that out, not the first chunk.
- Built as `video.script`. `plan` runs the script on an empty clip like the source, so it needs no index, and refuses
  another number, rate or size of frames. The text goes with the job, and its chunks come from whole sources, as a
  script may look at neighbours. Test: `a_script_of_the_users_own_filters_the_picture`, with a stand-in for `vspipe`.
  Not tried with a real VapourSynth.

**G21.6 Cut at scene changes.** P3 · M
- plan.md's G11.3. Only worth it if a comparison on real episodes shows that fixed cuts cost a measurable number of
  bytes.

---

## G22: Looking after the library

**P2 · M.**

**G22.1 Check finished files later.** P1 · S · **done 2026-12-23**
- AC: `xdis2 verify` compares published files with the size and hash in the ledger, and lists the changed and missing
  ones. `--decode` also plays them through, on the whole fleet.
- Done. With `--decode` a file is sent to a worker's FFmpeg as it is read, so nothing is stored there, and the number
  of frames must be the job's. A machine that goes away hands its file to the others. Test:
  `verify_finds_changed_missing_and_damaged_files`. Not tried with real video or on real machines.

**G22.2 Encode again with better settings.** P1 · M · **done 2026-12-23**
*As the owner, I want season 1 again at another quality, without moving files by hand.*
- AC: `xdis2 add --replace` encodes beside the old file. Only when the new one has passed every check does it take
  the name, and the old one goes to a folder you choose, or the trash.
- AC: it only replaces files that xdis2 published itself and that have not changed since.
- Done: `--replace`, with `--keep-old DIR` instead of the trash. The old file is read and compared with its receipt when
  the job is added and again before it moves. A crash in between is finished at the next start. Where a disk has no
  trash, the old file stays beside the new one as `NAME.replaced.mkv`. The old job is withdrawn. Tests:
  `a_better_encode_takes_the_place_of_the_published_one`, `an_interrupted_replacement_is_finished`. Moving to the
  trash itself is xxplorer's code and was not tried from here.

**G22.3 Watch a folder.** P2 · M · **done 2026-12-23**
- AC: new files in a folder are planned and queued with that folder's recipe, once they have stopped growing.
- AC: a refused file is reported once, and again if it changes.
- Done: `[[watch]]` in xdis2.toml and `xdis2 watch`, which is its own program beside the coordinator. The ledger
  remembers the files. The report goes to its output and the event log. Test: `a_watched_folder_queues_its_new_files`.
  The systemd unit was not tried.

**G22.4 Names from a title database.** P3 · M · **done 2026-12-23**
- AC: a source named `title_t03.mkv` gets its season, episode and title from its length and the disc's order, as a
  proposal that you confirm.
- Done as `xdis2 names`, which asks TVmaze for the season (no account needed; it gets the show's name) and writes a
  recipe after a yes. The new `[names]` of a recipe gives files a name in the place of their own, so `output_name`
  works with them. The lengths can only show extras, double episodes and a wrong start: episodes of one length are told
  apart by their order alone. Not tried with a real disc. Test: `files_of_a_disc_are_named_from_a_list_of_episodes`.

**G22.5 A failed episode is not hidden by adding it again.** P2 · S · **done 2026-12-26**
- AC: `xdis2 add` names each episode that failed before and is not queued, says how to go on with it, and exits with 1.
- `job run` was right already: it tries the failed work again and ends with what came of it. The old `xdis run` leaves
  failed files alone and exits with 0; that is LLM-G12 of the suite.
- Test: `add_imports_a_verified_legacy_publication_and_queues_the_remaining_episode`.

---

## G23: Losing a disk or the coordinator

**P1 · M.**

**G23.1 Back up the ledger.** P1 · S · **done 2026-12-23**
- AC: a copy once a day and before every migration, taken while it runs. Seven are kept, on another disk if you
  name one.
- AC: `xdis2 ledger restore` brings one back, and finds files that were published after the copy by their receipt.
- Done: `[fleet] backup = "DIR"` names another disk. If it is not mounted the copy goes beside the ledger, and you are
  told. Receipts are lines in `receipts.jsonl` beside the copies. A restored ledger keeps the one it replaces, and
  numbers new jobs far after the old ones, so that they never find another job's scratch files. Tests: `backup.rs` in
  xdis-store, `a_restored_ledger_finds_files_published_after_the_copy`.

**G23.2 Move the coordinator.** P2 · M · **done 2026-12-23**
- AC: `xdis2 coordinator move workstation1` hands the ledger and the queue to a machine that can read the library.
  Running chunks carry on. There is never a moment with two coordinators.
- Done. The new machine checks first that it can do the work, and nothing changes if it cannot. The ledger here is
  closed before the copy, so when the connection breaks in between nothing coordinates until the same command ends the
  move, or `xdis2 coordinator keep` takes it back. Chunks carry on when the new coordinator uses the scratch folder
  that the machine had as a worker. Not tried on real machines or with systemd. Test:
  `the_coordinator_moves_to_another_machine_while_a_chunk_runs`.

**G23.3 Enough space before the start.** P1 · S · **done 2026-12-23**
- AC: `plan` and `add` compare the sources and the expected output with the free space of every disk involved, and
  warn. While it runs, a full output disk pauses publishing and nothing else.
- Done. The output's size is an estimate from the queue's published files, or 40% of the source before there are any.
  Workers count only when a coordinator runs, and only those that get whole sources. Test:
  `a_full_disk_only_delays_publishing`.

**G23.4 Say when it needs you.** P1 · S · **done 2026-12-23**
- Today there are notices for a machine that is away and for a finished queue, and xq's for jobs.
- AC: also for: a machine that gets much slower, a disk that will be full tonight, the same failure on every machine.
- AC: one message for one cause, and one more when it is over.
- Done: the rule `attention` in xq.toml's `[notify] when` sends them (docs/reference/events.md has the causes). Tests:
  `a_concern_is_told_once_and_once_when_it_is_over`, and unit tests of the comparisons. The slow machine and the same
  failure everywhere have not been seen on a real fleet.

---

## G24: Reports

**P2 · S.** The ledger has nearly all of it.

**G24.1 After a season.** P1 · S · **done 2026-12-23**
- AC: `xdis2 report TITLE`: size before and after, per episode and in all, hours, frames per second, each machine's
  share, retries and their reasons. `--json` and `--html`.
- AC: where the time went: copying, indexing, encoding, joining, and slots that stood idle.
- Done. The ledger adds up copies, idle slots and energy for each job and machine, since the events that had them are
  only the last 10,000. Titles from before have no copies, idle time or retries. An idle slot counts only for running
  jobs whose queue may use the machine. Test: `a_report_says_who_did_what`.

**G24.2 What it cost.** P2 · S · **done 2026-12-23**
- AC: energy per episode and per machine from the power readings, and money if you give a price. Episodes without a
  reading say so.
- Done: `--price PRICE`. A sensor of your own whose unit is `W` counts as the whole machine; without one it is the
  processor's own reading and the graphics cards. Only time with an encode counts, and a machine's draw is divided by
  its running chunks. Not tried with a real meter.

**G24.3 Has it become slower?** P2 · S · **done 2026-12-23**
- AC: the speed of each machine over the weeks, with the changes of program, runtime and settings marked.
- Done: `xdis2 report --speed [--weeks N]`, the middle chunk of each week and picture height, with changes of the
  program, FFmpeg, runtime, slots, cores and encoder settings.

---

## G25: Faster

**P2 · M.** Measure first: G24.1 shows where the time goes. Close a story here if it would win less than 3%.

**G25.1 Copy only what is worth it.** P2 · M · **built** 2026-12-23, not measured
- AC: a slow or distant machine gets a source only if it will finish chunks of it before the others are done.
- Built: it goes by the speeds of the machine's last chunks and copies, and by what the others still have to do before.
  A machine that has not encoded or copied anything yet gets the source. Test: `a_source_goes_only_where_it_helps`,
  in the scheduler. What it wins on a real fleet is not known.

**G25.2 The last chunks of a queue.** P2 · S · **built** 2026-12-23, not measured
- AC: at the very end, a chunk does not go to a slow machine if a fast one would finish it sooner after its current
  one. While other episodes are open this changes nothing.
- Built: a machine leaves the chunks alone when the others are done with all that is left before it would finish one,
  by a tenth and half a minute at least. `xdis2 fleet` then says why it is idle. Test: `the_last_chunks_do_not_go_to_a_slow_host`.

**G25.3 Copy from worker to worker.** P3 · M · **done 2026-12-23**
- AC: the second worker can take a source from the first, so that the coordinator's link is not used twice. Checked
  against the same hash.
- Done, for machines whose hosts.toml entry has `peer`, because a worker needs its own ssh login for it. While one
  worker gets a source, the others wait for it. If the copy fails, the coordinator sends the source, and that pair
  is not tried again for ten minutes. Only whole sources: pieces go to one machine each. A new `bandwidth` counts from
  the next such copy. Not measured on a real network. Test: `a_worker_copies_the_source_from_another_worker`.

**G25.4 Limit the copies.** P1 · S · **done 2026-12-23**
- AC: `xdis2 fleet set workstation1 bandwidth=50M` limits copies to and from it, live. The copy engine already has
  a limit. Useful over Wi-Fi.
- Done, also as `bandwidth = "50M"` in hosts.toml. The limit counts for each direction. While there is one, copies in
  one direction take turns. A copy that runs starts again with the new limit from where it was. Test:
  `a_running_copy_follows_a_new_bandwidth`. Not measured on a real network.

---

## G26: Other screens

**P3 · L.** The event stream already carries everything, so these are clients only.

**G26.1 A window.** P3 · L
- plan.md's G8.6, with sliders for the controls of part 1. After G16, so that the controls are settled.

**G26.2 A page for the phone.** P3 · M
- AC: a read-only page that the coordinator can serve: what runs, when it is done, what failed. Off by default, and
  reachable only from the machine itself until you open it.
- plan.md §8 leaves a web page out of the first version. This needs your yes first.

**G26.3 A machine on a desk.** P3 · S
- AC: a small icon in the panel of a worker shows that it encodes, and offers "pause for an hour" (G14.2, G14.3).

## G27: Send pieces, not sources

**P1 · L.** Today every machine gets the whole source, however few of its chunks it encodes. A 4K remux is about
27 GB an episode (one series runs at 77 Mbps). A machine that encodes 6 of its 28 chunks still receives all
27 GB and keeps them on its disk. With pieces, the coordinator (main, which reads the library in place) cuts the
video of each chunk out of the source, and only the chunks a machine will encode are sent to it: about 6 GB in that
example.

ARCHITECTURE.md ("Where the cut is") rules cuts out, because a stream can only be cut at a keyframe and the frames
next to a cut can be lost or repeated without an error. This design keeps what that section protects. The piece
is only transport: the chunk is still the same frame numbers of the source, and each piece is checked against the
whole file's frames before a single frame is encoded.

### Evidence (2026-12-15)

A test (`/media/temp/piece-test/piece_test.py`, with its results there) decoded each chunk with BestSource from the whole
file, as xdis2 does today, and hashed every frame. It then cut the chunk's piece with `ffmpeg -ss KEYFRAME -i SRC
-t … -map 0:v:0 -c copy`, indexed the piece with BestSource, hashed every frame, and searched the piece for the
chunk's frames. Four margins were tried, from none to one GOP before and two keyframes after.

| Source | Chunks | Pieces | Exact | Size of a piece |
|---|---|---|---|---|
| Breaking Bad S02E01, 1080p AVC Blu-ray remux (open GOP) | 3 of 100 s | 12 | 12 | +0.4% with no margin, +4% with the widest |
| A series in 4K HEVC UHD remux, Dolby Vision 7.6 with an enhancement layer | 3 of 50 s | 12 | 12 | +0.4% to +8% (50 s chunks, so the margin weighs double) |

"Exact" means all of the chunk's frames were in the piece, in order, with the same hash, and none were missing. The
chunk began at a different frame of each piece (26 to 60), so the position has to be found, not assumed.
Not tested: an interlaced source (none is left in the library) and QTGMC.

### Design

1. **The cut.** On the coordinator, just before a chunk is sent: the video stream only, stream-copied, from the
   keyframe one GOP before the chunk's first frame to the second keyframe after its last. That costs about 4% more
   bytes than the chunk itself, and the margin covers open GOPs and filters that look at neighbouring frames. Audio,
   subtitles, chapters and attachments are not in a piece.
2. **The fingerprint.** The coordinator has the whole source and its index. With the piece it sends the chunk's
   frame count, the expected position (from the packet timestamps it already reads when planning), and the hashes
   of the chunk's first two and last two decoded frames.
3. **The check on the machine.** It indexes the piece (a few seconds' decode for a 100-second chunk), finds the
   position where the first two hashes match (near the expected position), checks the last two hashes at position +
   count − 2, and only then encodes `--start POS --end POS+COUNT−1`. A frame lost or repeated anywhere between them
   moves the last frames, so the check catches it.
4. **The same chunk.** The pixels are the same, so the encode is too: the chunk's key and the job's identity do not
   change. Machines with pieces and machines with the whole source can work on one job, and a retry can go to
   either kind.
5. **When the check fails,** that piece's chunk goes back with a capability failure, the job is marked "whole
   sources only", and it carries on the way it works today. The log and the monitor say why.
6. **Sending ahead.** A machine gets the piece of its next chunk while it encodes the current one: the scheduler
   leases one chunk ahead for each slot, so slots do not wait for transfers. Pieces go through the same copy engine,
   with the same hash check, and are deleted once their chunk is verified.
7. **What still needs the whole file.** Audio, subtitles and the mux read copied tracks, picture subtitles,
   chapters and attachments from the source. They run on the coordinator, or on a machine with `library` set. A
   remote mux host gets the whole source as today.
8. **Not for these, until proven:** QTGMC jobs (the filter looks a few frames each way; the margin is more than a
   GOP, but this has to be shown on an interlaced source), sources whose timestamps BestSource misreads
   (`assume_rate`), sources with one packet per field, and `schedule = "files"` jobs (the whole file goes to one
   machine anyway).

### Stories

**G27.1 Cut and check a piece.** P1 · M · **done 2026-12-16** (branch `xdis2-g27-pieces`)
- AC: `xdis2 job piece JOB CHUNK --scratch DIR` (hidden, for tests) cuts a piece and prints its fingerprint
  (`--cut-only`), encodes from it, or encodes from the whole source (`--whole`). The agent finds the position,
  checks the four hashes, and encodes from the piece. The argv and the check have unit tests.
- AC: an end-to-end test on the fake tools, and one on real tools (`XDIS2_TEST_RUNTIME`) with a generated open-GOP
  x264 source with B-frames, where the chunk made from a piece is byte-for-byte the chunk made from the whole file.
- AC: a piece with one frame removed, or a fingerprint off by one frame, is refused before the encode starts.

How it went:
- `xdis-core/src/piece.rs`: the `Fingerprint`, where to cut, and finding the chunk in the piece's hashes.
  `xdis-pipeline`: the keyframe, cut and frame commands, and hashing Y4M frames. `xdis-agent`: `make_piece`
  (on the host with the source) and `encode_piece` (on the host with the piece).
- "Byte for byte" is the AV1 packets and their timestamps (`-f framemd5`). The Matroska files differ, as two
  encodes of the whole file do: each gets a random segment ID.
- Found on the way: FFmpeg seeks 3/23 s before `-ss` in a stream with B-frames, so a seek to a keyframe's own
  time lands on the keyframe before it, a GOP more than planned. `-ss` is given 0.2 s past the keyframe. The
  chunk is now found where its timestamps say (frame 72 of 242 in the test, not 120 of 290).
- The real test's refusals: a piece missing a frame ("its last frames differ at 190 and 191: a frame is missing
  or repeated"), and a fingerprint whose first frame is the chunk's second ("its first frames are not in frames
  24 to 122"). Neither leaves a chunk.
- Not done here: the wire task, the scheduler and transfers (G27.2). A refusal is a capability failure, for
  G27.2 to turn into "whole sources only".

**G27.2 Pieces in the scheduler.** P1 · L · **done 2026-12-16** (branch `xdis2-g27-pieces`)
- AC: a chunk goes to a machine that has its piece or the whole source. Pieces are cut and sent one chunk ahead
  per slot, so that a slot waits for a transfer only at the start of a queue.
- AC: a piece is deleted when its chunk is verified, or when the chunk goes to another machine. A machine's disk
  holds only the pieces of running and next chunks.
- AC: a failed check makes the job "whole sources only" and staging carries on as today, without a lost attempt.
- AC: after a coordinator restart, pieces that arrived are kept and pieces in transit are sent again.
- Done: `[host.xdis] staging = "pieces"` turns it on per machine (the default since G27.3). The
  coordinator's host cuts every piece from its own index, so it indexes a piece job's source even when it has no
  slots or is outside the queue's hosts. A piece host gets at most one piece per slot ahead and one transfer at a
  time; a chunk with a piece goes only to that machine. Checked pieces are in the ledger (`pieces`, V9), and a
  job's "whole sources only" reason is `jobs.whole_only`. The agent deletes a piece when its encode ends; the
  coordinator has it deleted when its chunk goes elsewhere, finishes, or its job ends. Needs agents from this
  build: older ones say nothing about pieces and are sent whole sources.
- Tests: the simulation's piece test, and three fleet tests on the fake tools (only pieces reach north and south;
  a bad piece turns the job to whole sources with no attempt used; a checked piece outlives a coordinator crash
  and is not cut again). Not yet run on real machines.

**G27.3 Choose per machine.** P1 · S · **done 2026-12-16** (branch `xdis2-g27-pieces`), except the report
- AC: `[host.xdis] staging = "pieces"` or `"whole"`. Pieces by default for machines without `library`.
  `xdis2 fleet set workstation1 staging=whole` changes it live (G12.1).
- AC: the monitor shows "piece 14 → workstation1 62%", and `xdis2 report` (G24.1) shows the bytes sent per episode.
- Done: owner decision 5, 2026-12-16: pieces by default for every machine without `library`. A live change is kept
  in the ledger (`hosts.staging`, schema 10) on top of `hosts.toml`, like `slots`, and `fleet reset` ends it.
  `xdis2 fleet` shows "pieces" or "whole sources", with "(normally …)" during a live change. `fleet set` is the
  start of G12.3: it takes hosts, then `slots=N` and `staging=…`, and checks every value before it sends any.
  Pieces already on a machine are still used after it is switched to whole sources. Chunks are numbered from 0 on
  screen, as in the logs.
- Not done: `xdis2 report` does not exist yet (G24.1). Every piece's bytes are already in the ledger, as a
  `transfer` event with `direction = "piece"`, for G24.1 to add up per episode.
- Tests: `a_live_change_sends_one_host_whole_sources`, `fleet_set_checks_every_value_before_sending_any`,
  `a_piece_on_its_way_names_its_chunk_and_machine`, and the staging part of
  `hosts_toml_gives_the_normal_values_and_a_live_change_stays_on_top`. The G27.2 fleet tests now rely on the
  default.

**G27.4 Pieces with QTGMC.** P2 · M
- AC: on an interlaced source, every chunk filtered by QTGMC from a piece is bit-for-bit the one filtered from the
  whole file. Until then QTGMC jobs use whole sources.

---

## Order of work

1. ~~**G13.1 and G12.2.**~~ Done 2026-12-15.
2. ~~**G14.2, G14.4 and G15.3.**~~ Done 2026-12-23, except the measurement of G15.3.
3. ~~**G15.1 and G15.2.**~~ Done 2026-12-23.
4. ~~**G12.3 to G12.5, then G16.1 and G16.2.**~~ Done 2026-12-23.
5. ~~**G12.1, G13.2 and G13.4**~~ (done 2026-12-23), ~~then **G13.3, G13.5 and G13.6**~~ (done
   2026-12-23, but for G13.5's second AC). Machines come and go without a restart.
6. ~~**G14.1, G14.3**~~ (done 2026-12-23), then **G17.**

**G27** (pieces, not sources) can go next to these: it touches the agent, the transfers and the scheduler, and
not the controls of part 1. G27.1 comes first and decides the rest: if the check fails on real sources, stop.

From part 2, ~~**G23.1** and **G22.1**~~ (done 2026-12-23) protect finished work. **G19.1** and
**G20.1** replace things that are done by hand now. **G18** comes before anyone else is invited.

Open on 2026-12-23, and what each waits for:

- **G21.4** (DVDs), **G21.6** (HDR10+; cuts at scene changes) and **G27.4** (pieces with QTGMC): real
  films, VapourSynth and `dovi_tool` to check the result frame by frame.
- **G26.1** (window) and **G26.3** (panel icon): left for later. The terminal monitor does the same.
- **G18.1**, **G18.3**, **G18.4** and **G26.2**: a container and licences, the releases, and the owner's yes.

## Not planned

- **Other codecs, and encoders on graphics cards.** One encoder keeps every chunk alike.
- **Two coordinators at once.** G23.2 moves the one there is.
- **Workers on Windows itself.** WSL2 does it.
- **Comics, file commands and ladders.** The old `xdis` keeps them (plan.md's G11.5 and G11.6).

## Decisions for the owner

1. ~~**Who wins**~~: decided 2026-12-15. A live change stays on top of `hosts.toml` until it is reset (G12.2).
2. **`yield`:** on by default for the machine you sit at (G15.3)?
3. **Watching `hosts.toml`:** apply an edit by itself, or only after `xdis2 fleet reload` (G13.2)? Built as the story
   says: by itself.
4. **Removing a machine:** delete its sources and chunks by default, as G13.4 proposes, or keep them? Built as proposed;
   a machine taken out by editing the file keeps them.
5. ~~**Pieces by default (G27.3)**~~: decided 2026-12-16. Every machine without `library`.
