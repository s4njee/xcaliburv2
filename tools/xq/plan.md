# xq plan: from job queue to process manager

xq today is a job queue (suite plan.md, E6.1). This plan grows it into the one tool for anything
that should run without you watching: one-off jobs, recurring jobs, long-running services,
batches across machines and xdis runs. It covers resource control (CPU affinity, limits, GPUs),
real scheduling (priorities, windows, retries, timeouts, cron), and pm2-style process
management (services, restart policies, watch and reload, health checks, metrics, a live view).

README.md describes what exists. This file is what comes next.

## 1. Where it starts

**Done** (E6.1, 2026-12-09):
- `xq CMD` queues a command. `xq` shows the queue.
- A per-user daemon keeps the queue: socket-activated, or started by the first client.
- The queue is a SQLite ledger kept by xdis-ledger's rules.
- Jobs keep their folder and environment, as bytes.
- Logs are capped per job with the tail kept; `log -f` follows them.
- Commands: pause and resume (all, a group, or one job's process group), kill, restart, remove,
  clean, wait.
- Groups, each with its own slots.
- `--after` and `--after-any`, with blocking down the chain.
- Interrupted or retried jobs after a restart.
- `--at`, through x-time.
- `--on HOST` and `--on any` over ssh, in the same folder on that host.

**Done** (phase 1, the daily driver, 2026-12-09): QA-2..5, QB-1..3, QE-1, QE-3, QE-4, QI-2,
QI-3, QI-6.
- Names (`-n`), and references everywhere: an id, a name, `last`, `3-7`, `@group`.
- `xq show` (`--env`, `--env-diff`, masked secrets, `--json`); `-w`, `-f` and `--now`.
- A default view that folds old jobs; `--all`, `--state`, `--since`, `-g`, `--format`, `-W`.
- Priorities and order: `-p`, `first`, `move`, `bump`, `priority`.
- `--timeout` (`timed_out`); `--retry`, `--retry-delay`, `--backoff`, `--retry-on`, with each
  attempt's end kept.
- `xq events`, and `--progress=json` on `wait` and `log -f`.
- Hooks per job and in xq.toml; notifications (desktop, ntfy, webhook, mail, command) by rule
  or `--notify`.
- A private ledger and logs (0600 in 0700), `[env] exclude`, and the socket's uid check.
- Indexes and live-only reads: `xq` takes about 20 ms with 100,000 jobs in the ledger.

**Left from E6.1:** inputs and outputs for remote jobs (xs-engine), xdis's worker protocol, remote
recovery.

**Done** (macOS, 2026-12-23): QI-4, and LLM-G8, the check of the socket path's length.

**Done** (phase 2, 2026-12-23): QC-1 to QC-5, QB-11, QH-6, and groups, the machine and log limits in
xq.toml (QA-9). It ran on macOS; the
Linux parts are tested in CI, with a real user systemd. QC-4 has not run on a machine with GPUs.

**Done** (phase 3, 2026-12-23): QD-1 to QD-11, with the crash-loop notifications of QE-4 (the
`errored` rule) and the `--env-pass` of QI-2. Services were tried on macOS and in CI on Linux; a
start at boot and `--journal` have not been tried on a real Linux session.

**Done** (phase 4, 2026-12-23): QB-4 to QB-10, and the windows of QA-9. A large batch
goes to xdis since QH-2. The conditions
`idle` and `cool` on Linux are tested with made-up readings only.

**Done** (phase 5, 2026-12-23): QA-6 to QA-8, QE-2, QE-5, QF-1, QF-2. Decided: xq saves stdin
only when it is not shared with the shell that started it, because a `while read` loop or a script
on a pipe would lose its own input otherwise. xq adds `--progress=json` for jobs on this machine
only: another may have an older tool. Progress lives in the daemon's memory, not the ledger.

**Done** (phase 6, 2026-12-23): QG-1 to QG-4 and QH-1, QH-2, QH-4, QH-5; QG-5 was there as
`--queue-host`; QH-3 was dropped. Tried with a stand-in for ssh, not with a second machine.

**Done** (2026-12-23): QA-2's completions, QC-6 (off unless `[pressure]` is set; tried with made-up
figures only), QI-5 and QI-1 (timeouts are tested with real processes only, not in the simulation).

Decided for services: a service is a job row for each instance, not a second kind of thing, so that
names, logs, limits, events, `show` and `remove` work as they do for jobs. It is left out of the
queue's view, `wait`, `clean` and folding. A log stays the plain output, with times and streams in an
index beside it, so that `xq log` reads as fast as before and other tools can read the file.

## 2. What it learns from

xq copies only what earns its place:

| Tool | What it does well | What xq takes |
|---|---|---|
| pueue | A local queue, groups, parallel slots, dependencies | The model it already has |
| pm2 | Long-running apps: restart policies, watch and reload, instances, `monit`, an ecosystem file, startup on boot | Services (§4.4), the declarative file, the live view |
| task-spooler, nq | Tiny queues, `ts -w` | `xq CMD` as the whole interface for the common case |
| systemd-run, systemd units | cgroup limits, accounting, timers, restart policies, journald | Per-job cgroups (§4.3); xq stays a front end for one user, not a unit writer |
| cron, systemd timers, at | Recurring and one-time jobs | `--every`, `--cron`, `--at` on the same queue, with history and logs |
| Slurm, HTCondor | Resource requests, packing, fair share, priorities | Resource requests on one user's machines, without a cluster's admin load |
| supervisord | Process groups, events | Event hooks |
| GNU parallel, xdis | Many small tasks across machines | xq hands big batches to xdis (§5) instead of becoming it |

## 3. Principles

These hold for every story below.

1. **`xq CMD` stays the whole interface for the common case.** Every feature is an option on
   `xq` (`xq --cores 4 CMD`), a subcommand, or a line in `xq.toml`. None is required.
2. **The ledger is the truth.** Desired state (services that should run, recurring templates,
   groups, limits) and observed state (jobs, attempts, metrics) are rows. A restart of the daemon
   or the machine loses nothing, and the next daemon reconciles reality to the rows.
3. **One daemon per user per machine.** Other machines are workers reached over ssh. They need no
   daemon of their own (§4.7, QG-7 is the exception, for queueing *on* another machine).
4. **Jobs and services are one thing with different policies.** A service is a job whose restart
   policy is `always` and which has no end. The scheduler, logs, limits, views and hooks apply to
   both.
5. **Nothing is lost silently.** Every state change has a reason that the log or `xq show` names:
   blocked by, timed out, OOM-killed, out of its window, waiting for a slot on apollo.
6. **The suite's contract.** Exit codes, `--progress=json` events, x-time, x-hosts, x-term
   themes, man pages and completions, bytes for paths. Each story's tests cover its man page.
7. **xdis owns big batches; xq owns the queue.** xq does not grow xdis's distributed scheduler.
   It queues xdis runs, lends them machines, and uses xdis's worker for remote commands (§5).

## 4. Epics

Sizes: S (a day or two), M (about a week), L (more). Stories within an epic are in order of
priority. IDs continue from XQ-8.

### 4.1 QA: everyday use

**QA-1: `xq CMD`.** S. Done.
*As a user, I want `xq ffmpeg -i a.mkv a.mp4` to queue the command, so that queueing is as short
as running.*
- AC: anything that is not a subcommand is queued, with `add`'s options in front of it.
- AC: `xq -- log` queues a program named like a subcommand.
- AC: `xq` alone shows the queue.

**QA-2: Names and references.** S. Done (phase 1).
*As a user, I want to name jobs and refer to them without looking up ids.*
- AC: `-n NAME` gives a name, unique among jobs that have not finished.
- AC: every command takes an id, a name, `last` (the newest job), a range (`3-7`), or `@group`.
- AC: completions offer the names and ids of jobs in the queue.

**QA-3: `xq show ID`.** S. Done (phase 1).
*As a user, I want everything about one job in one place.*
- AC: it shows the command, folder, group, dependencies (and why it is waiting), times,
  attempts, exit or signal, resources used, and the log's path and size.
- AC: `--env` lists the saved environment, `--env-diff` only what differs from mine now.
- AC: `--json` for scripts.

**QA-4: Wait for what I just queued.** S. Done (phase 1).
*As a user, I want `xq -w CMD` to queue a command and wait for it, and `xq -f CMD` to follow its
output, so that I can queue behind other work and still see the result.*
- AC: the exit status is the job's own. Ctrl-C stops waiting; the job goes on.
- AC: `xq --now CMD` starts at once, past the group's slots (pueue's `--immediate`).

**QA-5: A queue that stays readable.** S. Done (phase 1).
*As a user, I want filters and a short default view, so that a month of history does not bury what
is running.*
- AC: by default, finished jobs older than a day are folded into one summary line.
- AC: `--all`, `--state failed,running`, `-g encode` and `--since 2d` filter the list.
- AC: `--format id,state,cmd` picks the columns.
- AC: `xq -W` refreshes the table in place, like `watch`.

**QA-6: Edit what has not started.** S. Done (phase 5).
*As a user, I want to fix a typo in a queued command instead of removing and re-adding it.*
- AC: `xq edit ID` opens the command, folder, label, group and priority in `$EDITOR`.
- AC: `xq env ID NAME=VALUE` changes one saved variable.

**QA-7: Input.** S. Done (phase 5).
*As a user, I want `cat list.txt | xq ./process` to give the job that input.*
- AC: stdin that is a pipe or file of its own (not one it shares with the shell around it) is
  saved with the job and given to it when it starts.
- AC: `--stdin FILE` names a file instead.

**QA-8: History.** S. Done (phase 5).
*As a user, I want old jobs cleaned up without losing their record.*
- AC: finished jobs are removed after a retention period (`[history] keep = "30d"`). Their
  summary row and the tail of their log stay in the ledger's history table.
- AC: `xq history` searches it by command, folder or state.

**QA-9: `xq.toml` defaults.** S.
*As a user, I want my groups and defaults written down once.*
- AC: `~/.config/xcalibur/xq.toml` sets groups (slots, priority, limits, windows), log limits,
  notifications and hooks.
- AC: `xq config check` validates it. Changes apply without restarting the daemon (`xq reload`).

### 4.2 QB: scheduling

**QB-1: Priorities and order.** S. Done (phase 1).
*As a user, I want an urgent job to go next, without reordering everything by hand.*
- AC: `-p/--priority N` (default 0). Higher priorities start first; within one priority, jobs
  start in queue order.
- AC: `xq first ID`, `xq move ID --before 4` and `xq bump ID` reorder the queue.
- AC: `xq` shows the order jobs will start in.

**QB-2: Timeouts.** S. Done (phase 1).
*As a user, I want a job that hangs to be stopped.*
- AC: `--timeout 2h` sends SIGTERM, then SIGKILL after the grace period. The state is
  `timed_out`.
- AC: a group can set a default timeout.

**QB-3: Retries.** S. Done (phase 1).
*As a user, I want a flaky network job retried a few times before it counts as failed.*
- AC: `--retry 3`, `--retry-delay 30s`, `--backoff` (doubling up to a cap).
- AC: `--retry-on 75,signal` limits which exits retry.
- AC: each attempt's exit is kept, and the log marks where each attempt starts.

**QB-4: Recurring jobs.** M. Done (phase 4).
*As a user, I want `xq --every 1h ./sync.sh` and `xq --cron '0 2 * * *' ./backup.sh`, with the same
logs and notifications as any job.*
- AC: a recurring job is a template that queues one job each time it comes due.
- AC: when the previous run is still going, the overlap policy decides: `skip` (the default),
  `queue` or `parallel`.
- AC: a run missed while the machine was off runs once at the next start (`--catch-up`), or is
  skipped.
- AC: `xq timers` lists the templates with their next times.
- Needs: cron expressions in x-time (a suite story: XC-TIME gains `cron`). xt stays the foreground,
  one-shot timer; anything that must survive a reboot is xq's.

**QB-5: Time windows.** S. Done (phase 4).
*As a user, I want heavy encodes to run only at night.*
- AC: a group or job with `--window 01:00-07:00` starts jobs only inside the window.
- AC: `--window-stop` also pauses running jobs (SIGSTOP) when the window ends, and resumes them
  when it opens again.

**QB-6: Conditions.** M. Done (phase 4).
*As a user, I want jobs to wait for the right moment: on mains power, when I am away from the
desk, when the load is low, when a disk has room.*
- AC: `--when` takes conditions joined by commas: `power`, `idle:10m` (logind's IdleHint or
  input idleness), `load<4`, `free:/data>50G`, `exists:PATH`, `host:apollo` (reachable), `cool`
  (CPU temperature under a limit).
- AC: a group can hold conditions. `xq show` says which condition a job waits for.

**QB-7: Dependencies, more.** S. Done (phase 4).
*As a user, I want to wait for a whole group or a named job, and to see the graph.*
- AC: `--after NAME`, `--after @encode` (every job in the group that has not finished when this
  one is added), `--after 3:exit=2`.
- AC: `xq graph` draws the dependency graph in the terminal.

**QB-8: Workflow files.** M. Done (phase 4).
*As a user, I want to submit a set of jobs with their dependencies at once, and run it again
later.*
- AC: `xq run flow.toml` queues the jobs it declares (name, command, folder, group, after,
  resources) as one batch, with a batch id.
- AC: `xq` shows a batch as one line that expands; `xq kill BATCH` and `xq restart BATCH --failed`
  act on all of it.

**QB-9: One job per file.** M. Done (phase 4; large batches go to xdis with QH-2).
*As a user, I want `xq --each '*.mkv' ffmpeg -i {} {.}.mp4`, so that a folder becomes a batch.*
- AC: placeholders follow fd's (`{}`, `{.}`, `{/}`, `{//}`, `{/.}`), as xd's do.
- AC: `--each-line` takes items from stdin.
- AC: the batch shows progress as N of M done.
- AC: past a size (or with `--xdis`), the batch is handed to xdis as one run instead (§5, QH-4).

**QB-10: Fair share.** S. Done (phase 4).
*As a user, I want groups to share the machine by weight when they compete.*
- AC: an optional global cap (`--max-total N`) and per-group weights.
- AC: when groups compete for the global cap, starts are shared by weight. A group without
  queued jobs lends its share.

**QB-11: Resource requests.** M. Done (phase 2).
*As a user, I want to say what a job needs rather than how many jobs fit.*
- AC: `--needs cores=4,mem=8G,gpu=1`. The scheduler starts a job when the machine (or a host,
  for `--on`) has that much unreserved, and reserves it while the job runs.
- AC: slots stay as the simple case, as one unit each.
- AC: a job whose needs no machine can meet is refused when it is added.

### 4.3 QC: resources

**QC-1: CPU affinity.** M. Done (phase 2).
*As a user, I want jobs pinned to cores so that four encodes on 16 cores do not trample each other
or my desktop.*
- AC: `--cpus 0-7` pins a job to those logical CPUs.
- AC: `--cores 4` picks four whole physical cores, keeping cores that share an L3 cache (a CCD)
  together, and away from CPU 0's group while it can. Running jobs get disjoint sets.
- AC: a group can set `cores_per_job`, and `reserve = 2` keeps cores free for the desktop.
- AC: `xq show` and the live view show each job's CPUs.
- Needs: xdis's `cpus.rs` (topology, `choose`, pinning) moved into a common crate (QH-6).

**QC-2: Niceness and I/O priority.** S. Done (phase 2).
*As a user, I want background jobs to give way to my interactive work.*
- AC: `--nice 10`, `--ionice idle|best-effort:7`, `--sched batch|idle`.
- AC: a group default, for example `nice = 10` for `encode`.

**QC-3: Limits with cgroups.** M. Done (phase 2).
*As a user, I want `--mem 8G` and `--cpu 400%` so that a runaway job cannot take the machine down.*
- AC: each job runs in a cgroup of its own under the daemon's. Use systemd's delegation when the
  daemon runs as `xq.service`, or a transient scope (`systemd-run --user --scope`) otherwise.
- AC: `--mem` (MemoryMax, and no swap. Without MemoryHigh: over it the kernel slows a job to a
  crawl instead of ending it), `--cpu` (CPUQuota), `--io-weight`,
  `--pids-max`.
- AC: an OOM kill is reported as `failed (out of memory)`.
- AC: killing a job kills its whole cgroup, so a double-forked child cannot escape, as one can from
  a process group today.
- AC: without cgroups (macOS, no systemd), the same options fall back and say what they cannot do.
  Done without `setrlimit`: its limits are per process or per user, not per job. The daemon looks
  at the job's memory instead.

**QC-4: GPUs.** S. Done (phase 2), not yet tried on a machine with GPUs.
*As a user, I want GPU jobs to share the GPUs instead of all landing on GPU 0.*
- AC: hosts.toml lists a host's GPUs (`gpus` in `[host.xq]`; `[machine]` in xq.toml here). `--gpus 1` reserves one and sets `CUDA_VISIBLE_DEVICES` (or
  ROCm's equivalent) for the job.

**QC-5: Accounting.** S. Done (phase 2).
*As a user, I want to know what a job cost.*
- AC: CPU time, peak memory, bytes read and written, and wall time for every job, from its cgroup
  or `wait4`'s rusage.
- AC: shown in `xq show`, kept in the ledger, and summed by `xq stats` per group, command or
  day.

**QC-6: Pressure.** S. Done.
*As a user, I want xq to stop adding load when the machine is struggling.*
- AC: new starts wait while memory or CPU pressure (Linux PSI) is over a threshold.
- AC: optionally, the lowest-priority running job is paused under memory pressure, and resumed
  when the pressure falls.

### 4.4 QD: services (pm2)

**QD-1: Services.** M. Done (phase 3).
*As a developer, I want `xq start web -- npm run serve` to keep a server running, so that I stop
leaving terminals open for them.*
- AC: a service is a named job with no end. `xq start`, `stop`, `restart` and `reload NAME`.
- AC: `xq ps` lists services with state (online, stopped, errored, restarting), uptime,
  restarts, CPU and memory.
- AC: services do not take queue slots unless they are given a group.

**QD-2: Restart policies.** S. Done (phase 3).
*As a developer, I want a crashed service restarted, but not forever in a tight loop.*
- AC: `--restart always|on-failure|never`, `--restart-delay` with exponential backoff up to a cap.
- AC: `--max-restarts 10 --within 1m` stops a crash loop and marks the service `errored`.
- AC: `--min-uptime 5s` decides when a start counts as stable and resets the backoff.

**QD-3: The project file.** M. Done (phase 3).
*As a developer, I want my project's services and jobs written in one file, so that `xq up` brings
up everything, like pm2's ecosystem file or docker compose.*
- AC: `xq.toml` in a folder declares services and jobs: command, folder, env and env files,
  instances, watch, limits, restart, health and dependencies.
- AC: `xq up [FILE]` reconciles: it starts what is missing, restarts what changed and stops what
  was removed. `xq down` stops the file's services.
- AC: profiles (`[profile.production]`) override fields, chosen with `xq up --profile production`.
- AC: services remember their file, so `xq up` from another folder needs `-f`.

**QD-4: Watch and reload.** S. Done (phase 3).
*As a developer, I want a service restarted when its code changes.*
- AC: `--watch src --ignore 'node_modules,*.log'` restarts after a change, debounced.
- AC: the same works for jobs: `xq --watch . cargo test` runs again after each change (like
  entr).
- Needs: xxplorer's `xx-watch` crate, or the notify crate behind it, moved to a common crate if
  both need it.

**QD-5: Signals and graceful stop.** S. Done (phase 3).
*As a developer, I want my server to get the signal it expects.*
- AC: `--stop-signal`, `--stop-timeout`, `--reload-signal HUP` (reload without a restart).
- AC: `xq signal NAME USR1`.

**QD-6: Instances.** M. Done (phase 3).
*As a developer, I want four copies of a worker, one per core.*
- AC: `-i 4` (or `-i cores`) runs copies with `XQ_INSTANCE=0..3`, and `--port-base 8000` sets
  `PORT` per copy.
- AC: with `--cores 1`, each copy gets its own core.
- AC: `xq reload NAME` restarts copies one at a time, waiting for each to be ready (QD-7), so the
  service never drops to zero.

**QD-7: Health and readiness.** S. Done (phase 3).
*As a developer, I want a service that is up but broken to be restarted, and dependents to wait
until it is ready.*
- AC: `--health-cmd`, `--health-http URL` or `--health-tcp PORT`, with an interval and a failure
  count. An unhealthy service is restarted.
- AC: a service is `ready` after its first passing check. `--after NAME` on a service waits for
  ready, not started.

**QD-8: Start at boot.** S. Done (phase 3).
*As a user, I want my services back after a reboot without logging in.*
- AC: `xq service install` also enables `xq.service` itself while any service is enabled, so that
  the daemon starts at boot, not at first use.
- AC: it offers `loginctl enable-linger` so the user's manager runs without a login. That one asks
  first: it changes a system setting.
- AC: after a reboot, enabled services start, and recurring jobs catch up per their policy.

**QD-9: Environment files and secrets.** S. Done (phase 3).
*As a developer, I want `--env-file .env`, read when the service starts, not frozen when it was
added.*
- AC: env files are read at each start. `xq env NAME` shows the result.
- AC: `--env-pass NAME` keeps a variable out of the ledger and reads it from the daemon's own
  environment instead (for secrets).

**QD-10: Service logs.** M. Done (phase 3).
*As a developer, I want `xq logs` to tail every service at once, with timestamps, like `pm2
logs`.*
- AC: logs are records (time, stream, bytes) rather than raw bytes.
- AC: `--timestamps`, `--stderr`, `--since 10m`.
- AC: `xq logs [NAMES]` merges streams with a coloured name prefix.
- AC: rotation by size and age, compressed with zstd. `--journal` sends a service's log to
  journald instead.

**QD-11: Metrics.** S. Done (phase 3).
*As a developer, I want CPU and memory per service over time.*
- AC: sampled every 2 s from the job's cgroup (or /proc), and kept in a ring for the live view.
- AC: `xq metrics --listen 127.0.0.1:9101` serves OpenMetrics, so Prometheus can scrape it.

### 4.5 QE: logs, events and notifications

**QE-1: Events.** S. Done (phase 1).
*As a user, I want state changes as a stream, for scripts and status bars.*
- AC: `xq events [--json]` follows every state change.
- AC: `xq log -f` and `xq wait` take `--progress=json` with the suite's event schema
  (docs/events.md).

**QE-2: Progress from jobs.** M. Done (phase 5).
*As a user, I want to see how far along a job is, not only that it runs.*
- AC: a job that is an xcalibur tool (xs-rs, xc, xdis, xd) is started with `--progress=json`
  when the user did not choose, and xq reads its events from a separate pipe. The queue shows
  percent and ETA.
- AC: `--progress-regex '(\d+)%'` reads percent from any tool's output. ffmpeg's `-progress`
  output is understood.

**QE-3: Hooks.** S. Done (phase 1).
*As a user, I want to run something when a job ends.*
- AC: `--on-success CMD`, `--on-failure CMD`, `--on-finish CMD`, and global hooks in xq.toml.
- AC: hooks get `XQ_ID`, `XQ_NAME`, `XQ_STATE`, `XQ_EXIT` and `XQ_LOG`. A failing hook is logged,
  never retried.

**QE-4: Notifications.** S. Done (phase 1).
*As a user, I want to know when a long job is done without watching it.*
- AC: desktop notifications over D-Bus, ntfy, a webhook, or mail through sendmail.
- AC: rules decide what notifies: failed jobs in a group, any job longer than 10 minutes, a
  service in a crash loop. `xq --notify CMD` asks for one job.

**QE-5: Search output.** S. Done (phase 5).
- AC: `xq grep PATTERN [IDS]` searches kept logs, and history's tails.

### 4.6 QF: views

**QF-1: `xq top`.** M. Done (phase 5).
*As a user, I want one live screen for the queue, the services and the machines, like `pm2 monit`.*
- AC: a ratatui view in the suite's look (x-term themes, as xtop):
  - the queue in start order;
  - running jobs and services with CPU and memory sparklines;
  - a log pane for the selected job;
  - hosts with slots and load.
- AC: keys pause, resume, kill, restart, raise priority, and open the log.
- AC: it reads the daemon's event stream (QE-1), never polls the ledger.

**QF-2: Status line.** S. Done (phase 5).
*As a user, I want the queue's state in my prompt, tmux or waybar.*
- AC: `xq status --short` prints counts such as `2▶ 5… 1✗`. `--waybar` prints waybar's JSON.

**QF-3: Desktop.** L, later.
- AC: a tray icon and panel on the suite's GUI kit (Blackbird), once that has a tray. Not before
  QF-1.

### 4.7 QG: other machines (finishing XQ-7)

**QG-1: Run through xdis's worker.** M. Done, over ssh itself.
Decided 2026-12-23: jobs do not go through xdis's worker. All they needed from it was that a job
and its output outlive the session, and a script for `/bin/sh` gives that (`remote.rs`): nothing is
deployed, and any host with ssh will do. So the build is not the same everywhere, and pause and
kill still take a second ssh, over the same connection.
*As a user, I want remote jobs to be as robust as xdis's tasks: heartbeats, cancel, the same build
everywhere.*
- AC: a remote job runs as a task on `xdis worker --stdio`, with the worker deployed and
  fingerprinted by xdis's existing code (xdis E11).
- AC: output streams back live (QH-3), and pause and kill go through the protocol, not a second
  ssh.
- Needs: QH-3.

**QG-2: Inputs and outputs.** M. Done: `--in`, `--out` and `--changes`. The `xs` program copies, not
the engine in the daemon, which would bring its TLS and S3 code along; `rsync` does where there is
no xs. So the check is the copier's own whole-file one, before anything here is replaced.
*As a user, I want `xq --on apollo --in in.mkv --out out.mp4 ffmpeg -i in.mkv out.mp4` to work
without a shared filesystem.*
- AC: three modes:
  - `shared`: today's, the same path on the host;
  - `mirror`: the folder's files the command names, or `--in` and `--out`, pushed and pulled with
    xs-engine, as xd's mirror directory does (xdis E13.4);
  - `changes`: everything new or changed under the folder comes back.
- AC: outputs are verified (size and xxh3) before they replace anything here.

**QG-3: Remote recovery.** S. Done, without QH-3: a job there writes to a file, and the next daemon
follows that. A job whose host was restarted is `interrupted`; one that cannot be reached is tried
again until it can.
*As a user, I want a remote job to survive a restart of my daemon.*
- AC: the host keeps running tasks when the session drops. The next daemon reattaches (QH-3) and
  reads the output it missed from the worker's spool.
- AC: when it cannot reattach, the job is `interrupted` and its remote process is stopped.

**QG-4: Choosing hosts.** S. Done. The command is `xq hosts drain`, since `xq host example.com` queues
`host`. The hosts are asked over ssh (`daemon/hosts.rs`) for their load, temperature and the job's
program. `roles` do not count: a selector takes groups. This machine is one of `all`, while `any`
still means another one.
*As a user, I want `--on any` to choose well.*
- AC: hosts are chosen by free resources (QB-11), tools they have (from the worker's fingerprint),
  `roles` and labels, and the load and temperature in the worker's host stats. This machine counts
  too when it has room.
- AC: `xq hosts` shows each host's reservations and load. `xq host drain apollo` stops new work
  there.

**QG-5: Queues on other machines.** S. Done over xsh, as `--queue-host` (XQ-7): `--host` was not taken,
and the queue goes through the paired daemon's connection instead of `ssh -L`.
*As a user, I want `xq --host apollo CMD` to queue on apollo's own xq, for work that belongs there
even when my laptop is off.*
- AC: the client reaches apollo's daemon socket through ssh (`ssh -L` to a Unix socket, through
  x-hosts' shared connection). Every subcommand works the same way.

## 5. xq and xdis

xdis is the suite's distributed batch runner: one coordinator per run, workers over ssh, a ledger,
resumable runs. Its plan (tools/xdis/plan.md §9, "several jobs") leaves open how several runs share
workers: a queue of runs, fairness, per-job capacity, a daemon mode. xq is that answer, from
outside. xdis stays a coordinator for one run, and xq queues runs, lends machines and keeps
history. The suite plan's open question 2 asks whether xq's daemon and xdis's coordinator should
become one process. The answer here is no. Cooperation through leases (QH-5) and events gives the
same result, keeps xdis's single-run design, and lets each fail on its own.

**What already fits:**
- `xq xdis run …` queues a run with no change.
- xdis treats SIGTERM like a first Ctrl-C (drain: finish tasks in flight, publish, stop), so
  `xq kill` stops a run cleanly.
- Running the same command again resumes the run, which suits `xq restart` and
  `--retry-interrupted`.
- Without a terminal, xdis prints plain lines or `--progress=json` events instead of its live
  view.
- xdis's `cores` and the worker's `SetCores` already pin and resize work.

### Stories on the xq side

**QH-1: xdis runs as jobs.** S. Done, for xdis, xdis2 and xd. Such a run also gets 150 s to drain when it
is told to stop (unless `--stop-timeout` says otherwise).
*As a user, I want to queue xdis runs one after another, and see their progress in `xq`.*
- AC: a job whose command is xdis (or xd) gets `--progress=json` on its event pipe (QE-2). The
  queue shows units done, percent and ETA.
- AC: xdis's exit codes map to xq states: drained or interrupted becomes `interrupted`, so
  `--retry-interrupted` resumes the run.
- AC: a group `xdis` with one slot is created on first use, so two runs never compete for the
  workers.

**QH-2: Batches handed to xdis.** M. Done, as a run of `xd`, not of a generated job file: a job file's
command must write one `{output}`, and xd's need not. `xd --xd-files` takes the list in place of fd.
*As a user, I want `xq --each` over 10,000 files to use every machine, without xq learning to be
a distributed scheduler.*
- AC: an `--each` batch over a threshold, or with `--xdis`, becomes one xdis run with a generated
  job file. xd's placeholders already match fd's, so the command line carries over.
- AC: xq shows the run as one job with progress, and `xq kill` drains it.

### Changes to xdis

These go into tools/xdis/plan.md as stories when xq reaches them.

**QH-3: A general command task in the worker protocol.** M. *(xdis)* Dropped: QG-1 and QG-3 do
without it.
The worker runs `exec` tasks built for short per-file commands: a deadline from input size, output
collected at the end. xq's remote jobs need more:
- `job = "command"`: argv, environment, and a folder that is either a real path on the host or a
  mirror; no deadline, or one that xq sets.
- `FromWorker::Output { task_id, stream, bytes }`: live output, with a spool on the worker's disk
  so that a reattaching session can read what it missed.
- `ToWorker::Signal { task_id, signal }`, for pause, resume and kill.
- Per-task CPU placement: `cores` or `cpus`, applied with `sched_setaffinity` before exec.
- Detached sessions: a worker started with `--keep-tasks` keeps running tasks after its stdin
  closes. A new `Hello { resume: session }` lists them and reattaches. This is QG-3; xdis's own
  coordinator could use it for faster recovery too.

**QH-4: Exit codes for callers.** S. *(xdis)* Done: 20, and `ended` with `units_left` in the `done` event.
- AC: an interrupted or drained run exits with the suite's INTERRUPTED (20) instead of 130, or
  documents 130 in docs/events.md as the suite's exception. Today `cli.rs` uses 130.
- AC: a run's final event (`--progress=json`) says `drained`, `aborted` or `finished`, with the
  number of units left. xq reads that, not the code, when it is there.

**QH-5: Host capacity leases.** M. *(suite: x-hosts, xdis, xq)* Done (`x_hosts::leases`) for xdis's
workers; xdis2's do not read it yet. The worker looks every 2 s and moves itself, so xq sends no
`SetCores`. A worker has priority 0 and yields to jobs of that priority or a higher one: it goes on
with fewer cores, which a job cannot. A job of a lower priority waits. Without affinity (macOS)
cores are counted, not assigned. Moving a worker's CPUs on Linux has not been tried on a machine.
xq jobs and xdis workers on apollo use the same cores, and neither knows about the other.
- AC: a small lease table per host (in `$XDG_RUNTIME_DIR/xcalibur/leases.db`, SQLite, by
  x-hosts) records who holds which cores, memory and GPUs, with a pid and an expiry renewed on
  heartbeat.
- AC: xq reserves through it, and the xdis worker reads it. When xq takes cores, it sends the
  worker `SetCores` (or the worker notices at its next task) and xdis runs on fewer slots
  without restarting.
- AC: priorities decide who yields. An urgent xq job can make an xdis run give back cores until it
  ends. This is the fairness that xdis plan §9 asks for, without merging the two.

**QH-6: Shared crates.** S. *(suite)* Done: `x_hosts::{cpus,stats,telemetry}`.
- AC: xdis's `cpus.rs` (topology by L3 cache, `choose`, pinning) moves to a common crate
  (`crates/common/x-cpus`), for QC-1 and xtop.
- AC: the worker's `HostStats` sampler moves to a common crate, so xq's `top`, xtop's `--host`
  (E6.5) and xdis's view read the same numbers.

## 6. Robustness, security and platforms (QI)

**QI-1: Tests the scheduler can be trusted with.** M. Done.
- AC: a simulated clock and process table for the scheduler (windows, cron, backoff, timeouts,
  fair share), with property tests: no job starts twice, slots and leases are never exceeded,
  and a dependency never runs before its prerequisite.
- AC: crash tests: kill -9 the daemon at random points in a busy queue, and check that the next
  start reconciles every job.

**QI-2: Secrets and the ledger.** S. Done (phase 1).
- AC: the ledger and logs are created 0600 in a 0700 folder.
- AC: `--env-pass` (QD-9) and an `[env] exclude = ["*TOKEN*", "*SECRET*"]` rule keep matching
  variables out of the ledger.
- AC: `xq show --env` masks values whose names match.

**QI-3: The socket.** S. Done (phase 1).
- AC: the daemon checks the peer's uid (`SO_PEERCRED` or `getpeereid`) and refuses other users,
  even if the socket's permissions are wrong.

**QI-4: macOS.** M. Done.
- AC: `xq service install` writes a launchd agent with socket activation (`launch_activate_socket`).
- AC: recovery checks pids with `proc_pidinfo` instead of `/proc`.
- AC: jobs are stopped when the daemon dies through a kqueue watcher in a small supervisor,
  because macOS has no `PR_SET_PDEATHSIG`. Done with a pipe instead of kqueue: it closes however
  the daemon ends, and also tells the supervisor which jobs run.
- AC: limits fall back as QC-3 says. The tests run on macOS in CI.

**QI-5: Protocol versioning.** S. Done.
- AC: the client and daemon exchange versions. A client newer than the daemon asks it to restart
  when no job is running, or says how.
- AC: the JSON protocol only grows; unknown fields are ignored.

**QI-6: Scale.** S. Done (phase 1).
- AC: 100,000 jobs in the ledger: `xq` answers in under 100 ms. The scheduler reads only the
  queued and running jobs through indexes. Done in phase 1: about 20 ms in a debug build.

## 7. Order of work

| Phase | Stories | What it gives |
|---|---|---|
| 1. Daily driver (done) | QA-2..5, QB-1..3, QE-1, QE-3, QE-4, QI-2, QI-3, QI-6 | A queue you can live in: names, priorities, timeouts, retries, notifications |
| 2. The machine's resources (done) | QH-6, QC-1, QC-2, QC-3, QC-5, QB-11 | Affinity, limits and requests: jobs that share a machine politely |
| 3. Services (done) | QD-1, QD-2, QD-5, QD-8, QD-10, QD-9, QD-3, QD-4, QD-7, QD-6, QD-11 | pm2's ground, on the same daemon |
| 4. Time (done) | QB-4, QB-5, QB-6, QB-7, QB-8, QB-9 | Recurring, windows, conditions, workflows, batches |
| 5. Views (done) | QF-1, QF-2, QE-2, QA-6..9 | `xq top`, status lines, progress |
| 6. Machines and xdis | QH-1, QH-4, QH-3, QG-1..4, QH-5, QH-2, QG-5 | X3's second machine, done properly; xdis and xq sharing hosts |
| 7. Reach | QI-1 (alongside every phase), QI-4, QI-5, QC-4, QC-6, QF-3 | macOS, GPUs, pressure, a desktop panel |

Phase 6 can start earlier if the second machine matters before services do. QH-1 and QH-4 are
small and useful as soon as xdis runs are queued.

## 8. Decisions to make

1. **Services in the same list as jobs, or apart?** This plan keeps one table and two views (`xq`
   for the queue, `xq ps` for services), as pm2 and pueue users would each expect.
2. **cgroups: systemd's delegation or our own?** This plan prefers delegation under `xq.service`
   (`Delegate=yes`) and a transient scope otherwise. A daemon that writes cgroupfs itself is the
   fallback, not the plan.
3. **The project file's name:** `xq.toml` matches the suite's config names, but a project may
   already have one for something else. The alternative is `Xqfile`.
4. **Where leases live (QH-5):** per host in the runtime folder (fast, lost at reboot, which suits
   leases) or in hosts.toml's state. This plan picks the runtime folder.
5. **xt and xq:** xt keeps foreground timing (`xt 00:00 -x cmd`, timeouts, watch). Anything that
   must outlive the terminal or a reboot is `xq --at` or `--every`. `xt --detach` becomes
   `xq --at`, as XQ-8 already says.
