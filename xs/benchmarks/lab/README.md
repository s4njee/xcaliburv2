# Benchmark lab

The measurement framework planned in [experiments.md](../../experiments.md).
So far this holds the privileged helper, milestone M1 (host declarations,
endpoint probes and the preflight check), milestone M2 (corpora) and
milestone M3 (building and staging binaries), milestone M4 (plans, the run
agent and the sample record) and milestone M5 (analysis and reports).

| File | Runs on | Purpose |
|---|---|---|
| `hosts.toml` | controller | Hosts, benchmark roots, and the interface each host must use on each link |
| `probe.py` | endpoint | JSON reports: `inventory`, `snapshot`, `route`, `staged`, `sample` for a once-a-second series, and `storage`, a write test |
| `preflight.py` | controller | Runs the probes over SSH, checks them against `hosts.toml`, and writes a record under `benchmarks/results/lab/preflight/` |
| `stage.py` | controller | Builds `xs` or `xs-rs` from a commit, stages it and the lab scripts on the hosts, and checks what they hold |
| `plan.py` | controller | Expands an experiment spec into a randomized block plan; starts, follows and fetches a run |
| `agent.py` | driver endpoint | Executes a plan detached and writes one record per sample |
| `runner.py` | driver endpoint | Works the driver's backlog and sentinel list around the clock, one plan at a time |
| `analyze.py` | controller | Paired ratios, intervals, robust checks and verdicts from the valid blocks; writes the tables |
| `report.py` | controller | Renders an experiment's analysis as Markdown |
| `selftest.py` | anywhere | Checks the analysis on simulated experiments with known ratios |
| `corpus.py` | endpoint | Generates the seeded corpora, and pins any tree by a manifest digest |
| `corpora.json` | — | The pinned digests of the generated and the frozen real corpora |
| `xsbench-helper` | endpoint, as root | The only root operations a run performs |
| `test_lab.py` | anywhere | Unit tests for the parsers, the preflight verdicts and the helper's argument checks |
| `test_helper_container.sh` | a disposable container | Exercises the helper for real |

## Preflight

```sh
python3 benchmarks/lab/preflight.py --link lan
```

It inventories both hosts on the link and probes the path in each direction.
For each direction it makes an SSH connection from one host to the other,
exactly as a transfer would, and checks that the connection reached the
expected host, left by the declared interface, and that the interface is up,
of the declared medium and at the declared speed, with no `netem` qdisc and
a round trip inside the declared limit. It exits nonzero and prints one
`PROBLEM` line per failed check. A run may start only when it prints
`preflight passed`.

## Building and staging

```sh
python3 benchmarks/lab/stage.py build --rev REV
python3 benchmarks/lab/stage.py push --rev REV
python3 benchmarks/lab/stage.py check --rev REV
```

`build` exports the commit with `git archive` and builds its static musl
release for linux/amd64 and linux/arm64 in Docker, using that commit's own
`tools/release.Dockerfile`. The working tree is never built, so a binary
cannot contain uncommitted changes, whatever state the tree is in. The
binaries go to `.bench/lab/builds/<rev12>/` and their hashes to
`benchmarks/results/lab/builds/<rev12>.json`, which is tracked. An existing
build is kept unless `--rebuild` is given, since a rebuild need not be
bit-identical.

The Rust xs is built the same way, from `git archive` of a commit, with `--engine xs-rs` (the default since MONO-7; the C++ engine, `--engine xs`, builds only at its last release, `7a8a0ff6`, or earlier):

```sh
python3 benchmarks/lab/stage.py build --engine xs-rs --rev REV --on mac
python3 benchmarks/lab/stage.py push --engine xs-rs --rev REV --host mac --host apollo
```

`build` runs `cargo build --release --locked -p xs-rs` here (a linux/amd64
machine, for the Linux hosts) and, with `--on HOST`, on that host for its
own platform (the Mac, where rustup picks the pinned toolchain), in
`~/.cache/xsbench-build`. The binaries link each host's own zstd and
xxhash, as an installed xs-rs does. They go to `.bench/lab/builds/xs-rs-<rev12>/`,
their hashes to `benchmarks/results/lab/builds/xs-rs-<rev12>.json`, and a
host keeps one as `ROOT/bin/xs-rs-<rev12>`, never anywhere on its `PATH`.
Its `--version` names the newest commit that touched `xs/rs/`, not the
commit built, and that is what `check` expects.

`push` copies the binary for each host's architecture to
`ROOT/bin/xs-<rev12>`, checking its SHA-256 on the host before it takes that
name, along with `probe.py`, `corpus.py`, `corpora.json` and `measure.py`.

`check` fails for a host whose `xs-<rev12>` is missing, is not byte-for-byte
the recorded build, reports another revision or a `-dirty` one, or whose
scripts differ from the working copy. It also records each host's rsync
path, version and hash. `preflight.py --rev REV` runs the same check.

## Tuning the engine

The engine's tuning constants are compiled into a release build. A commit
can also be built with `XSYNC_TUNABLES=ON`, which reads them from
`XSYNC_TUNE` when it starts; that build is written `REV-tune` everywhere a
revision is accepted, and is staged beside the release build as
`xs-<rev12>-tune`:

```sh
python3 benchmarks/lab/stage.py build --rev REV-tune
python3 benchmarks/lab/stage.py push --rev REV-tune
```

An arm that names a tunables build may set constants and ask for the
engine's own counters:

```toml
[arms.send1]
tool = "xs"
rev = "ddefa041364e-tune"
tune = { sender = "jobs=1", receiver = "pipe_size=1048576" }   # or one string for both ends
metrics = true
```

The environment does not cross SSH, so the agent hands each end its
variables through `measure.py --env`. `sender` and `receiver` follow the
data, whichever end starts the transfer. The keys and their defaults are in
`src/tune.h`; an unknown key or a value out of range stops the transfer
before anything is written. With `metrics`, each sample records an `engine`
object with one entry per end: stage timers, phase marks, CPU, context
switches, wire bytes, pipe sizes and the constants in force.

A tunables build is used for conclusions only at a commit where E0c
(`benchmarks/experiments/E0c-tunables.toml`) found it *equivalent* to the
release build at default values.

## Running an experiment

A spec in `benchmarks/experiments/` names the arms, the cell matrix, the
control arm and a block budget. `E00-smoke.toml` is the harness's own check.

```sh
python3 benchmarks/lab/plan.py make benchmarks/experiments/E00-smoke.toml
python3 benchmarks/lab/plan.py start benchmarks/experiments/E00-smoke.toml
python3 benchmarks/lab/plan.py status RUN_ID
python3 benchmarks/lab/plan.py fetch RUN_ID
python3 benchmarks/lab/plan.py stop RUN_ID
```

`make` prints the plan: every arm once per block in an order drawn from the
seed, cells interleaved round by round, and two spare orders per block for
retries. `start` runs preflight (with `--rev` for each `xs` arm), copies the
plan to the driver host and launches `agent.py` there with `setsid`, so it
keeps running when the controller disconnects. `fetch` copies the records to
`benchmarks/results/lab/EXPERIMENT/RUN_ID/`.

The agent, for each sample: empties or seeds the destination, pre-reads the
source (or drops caches for a cold cell), flushes the destination filesystem
and waits until both hosts are idle, cool and have nothing dirty, then runs
the transfer under `measure.py` on the client host with the peer wrapped by
`measure.py` through `--rsync-path`. Afterwards it times a `sync -f` of the
destination, snapshots both hosts again and verifies the destination against
the corpus manifest. It sets the `performance` governor for the run and
restores it at the end.

Incremental cells use `update-0p1pct`, `update-1pct`, or `update-10pct`. Before
each timed sample the harness restores a scratch backup with untimed checksum
rsync, then makes a deterministic 4 KiB-or-smaller edit in that fraction of its
nonempty, non-hard-linked files and sets their modification times two seconds
older. Fractions count files, not bytes. The pinned source is never modified.
Arms in one block receive the same edit selection. Every updated file is hashed
after every sample, with full-tree hashes on the first and last blocks. Records
include the actual changed-file count, edited bytes, and selected-file bytes;
the latter is the incremental logical rate numerator, rather than the entire
tree. Destination setup, cache conditioning, and verification are untimed.

A sample is void, with a reason and no timing, if the transfer or the peer
failed, the destination does not verify, a host throttled, or the hosts did
not settle. A void sample ends its block attempt; the block is tried again
in a fresh order up to twice. `samples.jsonl` holds one record per sample,
`blocks.jsonl` one per block attempt with its link probe, and `run.json` the
plan as executed.

Only one run at a time holds the driver's lock. Scenarios are `fresh` and
`noop` so far.

An arm with `inject_fraction = 0.06` sleeps, inside the measured command,
for that share of the time a baseline arm usually takes in the same cell.
The spec's `[baseline]` table names the analysed experiment and arm the
times come from. It exists to give the analysis a known effect to find
(`E0b-known.toml`).

An arm with `tool = "pipe"` copies the tree as plain tar streams, the
yardstick for what a bare pipe achieves (`xspipe.py`, `P1`–`P3`): `streams`
(1 to 32) cuts the sorted file list into that many shares sent and extracted
at once, `codec = "zstd1"` passes each through `zstd -1`, and `local = true`
runs both ends on the receiver from its own copy of the corpus, with no
network: the receiver's own ceiling. The directories go last in a stream of
their own, so their modes and times survive. Pipes push from the sender and
run only fresh cells. Any arm may set `writeback = "eager"`: the receiver's
helper starts flushing dirty pages after 64 MiB around each of its samples,
so less is left for the final sync (helper version 3).

An arm with `tool = "xs-rs"` runs the Rust engine's build of its `rev`,
with `--stats --no-fallback --progress=never`.

An arm with `parts` copies a union corpus (`corpus.py`'s `UNIONS`, such as
`split-mixed`: `small-deep` and a large part, hard-linked into one tree) as
two runs of its tool, one per part, into the same destination, which then
must match the union. `parts = ["large", "small"]` is the order, and
`mode = "serial"` runs them one after the other while `mode = "concurrent"`
starts them together. The sample's time is the whole of it, from the first
start to the last exit, measured on the client around both; each part's own
measured run is kept in the record's `parts`, with its stats and both ends'
metrics. It runs on network links and union corpora only
(`plan-mixed-order.md`, `MX1-mixed-order.toml`).

## Running around the clock

The LAN pair works continuously. A runner (`runner.py`) lives on the driver,
detached, and gives one plan at a time to that plan's agent. It never
finishes on its own and needs nothing from the controller, which may sleep
or be off.

```sh
python3 benchmarks/lab/plan.py enqueue benchmarks/experiments/E1v2-baseline.toml   # add to the backlog
python3 benchmarks/lab/plan.py enqueue SPEC --front                                 # run it next
python3 benchmarks/lab/plan.py standing benchmarks/experiments/S0-sentinel.toml --count 40
python3 benchmarks/lab/plan.py queue                                                # what it is doing, what waits
python3 benchmarks/lab/plan.py collect                                              # fetch finished runs, write reports
python3 benchmarks/lab/plan.py runner start | pause | resume | restart | stop | status
python3 benchmarks/lab/plan.py runner set --standing-every 6 --write-budget freya=750 --halt-after 3
```

What the runner does, in order, each time the hosts are free:

1. **Halted or paused?** Three failed runs in a row halt it until `runner
   resume`. `runner pause` lets the current run finish and starts no other,
   which is how to take the hosts for a test by hand; `stop RUN` ends the
   current run after its sample.
2. **Sentinel due?** `standing` prepares runs of a short spec. One is run
   every `--standing-every` hours whatever is in the backlog, so the same
   measurement is repeated through the day and night. Its two identical xs
   arms give the noise floor at that hour, and its xs to rsync ratio should
   not move: a drive slowing down or a noisy hour shows there first.
3. **Next in the backlog** that fits the write budget. A plan records how
   many bytes it will write to each host's drive. The runner charges that
   when the run starts and keeps a 24-hour total per host; a run that would
   take a host over `--write-budget` (GiB in any 24 hours) is passed over
   until it fits. A run larger than the whole allowance runs only when
   nothing has been charged to that host for a day.
4. **Nothing to do:** it waits. An empty backlog costs nothing but the
   sentinel.

A run that has a status is never repeated, and a run that fails does not
stop the queue, except that a run that failed before its first sample (a
host was down) is tried again, up to three times. Three failures in a row
halt the runner for an hour, after which it tries again by itself. On
start it settles runs left unfinished by a runner that died: those with
samples are marked interrupted, the others run again. There is no deadline
and no window: a run is whole.

Maintenance that must not overlap a measurement, such as generating
corpora, goes in the backlog as a job; `{root}` and `{bundle}` are filled
in for each host, and the steps run in turn:

```sh
python3 benchmarks/lab/plan.py job scale-corpora --host neo --host freya \
  --command 'cd {root} && python3 lib/{bundle}/corpus.py generate scale-count-30000 --root corpora'
```

Scripts are staged as bundles, `ROOT/lib/<id>`, named by a hash of their
contents and never changed. A plan names its bundle and runs under that
bundle's agent, so `stage.py push` and new plans never disturb what is
queued or running. `runner restart` replaces the runner with the current
bundle's without touching the run in progress: the old one lets go, the new
one waits for that run and carries on.

`runner start` also writes `ROOT/runner.sh`, which starts that same
runner. One line in the driver's crontab brings it back after a reboot
(installed on neo on 2026-10-14):

```
@reboot sh /home/sanjee/benchmarks/xsyncv4/lab/runner.sh
```

Mac to mars runs are not queued. They are started on demand with `plan.py
start`, run under an agent on the Mac, and wait while a path experiment
marks one of their hosts as in use.

## The controller on mars

Since 19 October 2026 the controller (the dashboard server with its collector, the conductor, the
6-hourly planner, the Analysis report and the block summaries) runs on mars, not the Mac, which changes
networks and loses its connection. It is a systemd user service with lingering on, so it starts at
boot and restarts if it stops:

```sh
systemctl --user status xsdash          # on mars
journalctl --user -u xsdash -f
```

The service sets `XSBENCH_CONTROLLER=mars`, which makes every host entry of mars `local` and the Mac
remote (`preflight.load`). Unset, hosts.toml's own `local` stands, so the Mac can still run the
harness by hand. Its working tree is `~/xsyncv4` on mars, and its secrets are in `~/.config/xsdash/`
(mode 600). Only the server's runtime dependencies are installed there
(`dashboard/server-deps`, linked as `node_modules`). The frontend is built and deployed from the Mac,
and so are binaries (`stage.py build`, which needs Docker). mars reaches neo at its home-network
address through `~/.ssh/config`, because mars has no mDNS.

Run only one controller at a time: two would both run the conductor and the planner. Code changed on
the Mac reaches mars with `rsync -a benchmarks/lab benchmarks/dashboard/server mars.local:xsyncv4/benchmarks/`
and a `systemctl --user restart xsdash`. The development log the daily analysis reads is copied
every hour by the Mac's launch agent `~/Library/LaunchAgents/dev.mk7s.xsync-devlog-sync.plist`
(`rsync -a development.md mars.local:xsyncv4/`, logging to `~/Library/Logs/xsync-devlog-sync.log`);
`launchctl kickstart gui/$(id -u)/dev.mk7s.xsync-devlog-sync` copies it at once. Results now accumulate on mars. The Mac accepts no SSH, so
the Mac runner's results do not reach the controller yet.

## The 6-hourly planner

Every six hours the dashboard server (`dashboard/server/planner.mjs`) asks Claude Opus 5.5 to
choose the next six hours of experiments for each runner, and `planner.py` decides what of that is
queued:

```sh
python3 benchmarks/lab/planner.py evidence                 # what the model sees
python3 benchmarks/lab/planner.py apply PLAN.json --dry-run # the gate, queuing nothing
touch benchmarks/results/planner/STOP                       # pause the planner
```

`evidence` gathers each runner's current run and backlog with hour estimates (at each link's
measured pace per corpus), the builds and corpora each host holds, the verdicts of experiments
analysed in the last three days, the trees in progress and earlier windows' summaries. The model
answers with structured JSON. `apply` is a deterministic gate that checks every proposed experiment:
- active links of that runner only, builds staged on every host, flags and tune keys from an
  allowlist, corpora present where the copy reads them, and `plan.py`'s own spec checks;
- at most six hours of new work, and nothing ahead of work queued by hand: the planner may put its
  work at the front only when everything waiting came from earlier planner windows.

What passes becomes screening specs in `experiments/auto/` and one tree per runner, `AUTO-<time>-
<runner>`, whose deadline is the window's end. An optional confirmation is a `promote` node on eight
fresh blocks. A runner paused by hand is left alone, and the model never runs a command.
Each window is kept in `results/planner/<window>/` (`evidence.json`, `plan.json`, `applied.json`),
and its summary appears in the dashboard's event log.

## A macOS endpoint

A host marked `local = true` in `hosts.toml` is this machine: nothing is
sent to it over SSH, `stage.py build` adds its native binary from the same
exported commit, and it can be the driver. A link with `initiator = "mac"`
is one-way: only that host starts connections, so the spec says
`client = ["initiator"]` and a transfer to it is a pull. `results =
"supplementary"` sends the link's runs to `benchmarks/results/supplementary/`
and `background = true` makes them wait while any path experiment has marked
one of their hosts as in use.

macOS has no per-filesystem sync, no cache reset without root and no
quiet-host gate here, so `durable_s` there includes a system-wide `sync` and
the cells are warm only. `cleanup = "eager"` in a spec deletes each fresh
destination as soon as it is verified, for a host short of disk.

## Analysis

```sh
python3 benchmarks/lab/report.py benchmarks/results/lab/EXPERIMENT
python3 benchmarks/lab/selftest.py
```

`report.py` analyses every fetched run of the experiment together, writes
`analysis/{effects,absolutes,pairs,noise}.{json,csv}` and renders
`report.md`. `analyze.py` does the same without the report.

Only valid blocks count, and a block is one observation: for each cell and
arm it gives one log-ratio to the control. The estimate is the mean of
those, exponentiated; the interval is the paired t interval. The robust
check is the Hodges-Lehmann estimate with its distribution-free interval,
and the p-value is an exact sign-flip test (sampled above 20 blocks). A
verdict needs at least eight blocks and both intervals to agree:

| Verdict | The interval of ratios is |
|---|---|
| faster | entirely below 1/(1+δ) |
| slower | entirely above 1+δ |
| equivalent | entirely inside [1/(1+δ), 1+δ] |
| inconclusive | anything else, or the two intervals disagree |

Only the spec's primary metric is judged; durable time, CPU seconds and
peak memory are reported with the same intervals as descriptive. A
confirmatory experiment's p-values are Holm-adjusted across its cells and
arms; a screening experiment's are not and make no claim. `--looks N` widens
every interval to 1 − 0.05/N for an experiment analysed N times.

`--control ARM` compares against another arm than the spec's control and
writes to `analysis-vs-ARM/` and `report-vs-ARM.md`, leaving the declared
analysis untouched.

`selftest.py` takes about a minute and a half. It must pass before a change
to `analyze.py` is trusted.

## Corpora

```sh
python3 corpus.py list
python3 corpus.py generate small-flat --root ROOT/corpora
python3 corpus.py verify ROOT/corpora/small-flat --manifest ROOT/corpora/small-flat.manifest.json
```

`generate` builds `ROOT/NAME/` and writes `ROOT/NAME.manifest.json` (counts,
size quantiles, a sampled zstd ratio and two digests) and
`ROOT/NAME.files.jsonl` (one line per entry) beside it. It writes only into
a directory it created or one carrying its `.xsbench-corpora` marker, and
fails if the result differs from the digest pinned in `corpora.json`.

A generated corpus depends only on its name and tier. Every size, name and
byte is drawn from SHAKE-256 with integer arithmetic, with no floating point
and no `random` module, so the Mac, neo and freya produce identical trees.
File times are fixed (1,700,000,000 plus the file's index) and modes are
0644 and 0755. `--tier smoke` is ten times smaller and `--tier test` five
hundred times.

The digest covers each entry's path, type, mode, size, modification time,
content hash (or symlink target) and hard-link group. `quick_digest` leaves
out content, so `verify --quick` checks a tree without reading it; a full
`verify` re-reads everything. Ownership, extended attributes and ACLs are
not covered.

A real tree is pinned with `manifest`, which treats it the same way:

```sh
python3 corpus.py manifest /path/to/tree --name real-holochart --output ROOT/corpora/real-holochart
```

The three real corpora (`small-real`, `real-holochart`, `real-laikav2`) were
frozen on freya, and freya's copy defines them. A new host gets them from
there with `rsync -aH`, hard links included, and checks them with `verify`.
`corpora.json` records their digests and counts; their file listings stay
on the hosts.

After a change that alters generated output, bump `GENERATOR`, regenerate
and run `python3 corpus.py pin ROOT/corpora`, which records every manifest
it finds there.

## Checking a destination drive

```sh
ssh HOST python3 - storage --path /dir/on/the/drive < benchmarks/lab/probe.py
```

This writes, syncs and deletes a 512 MiB file fourteen times and reports
each round's time. A steady drive gives a slowest round within a few tens
of percent of the fastest. A drive whose write cache runs out gives a
slowest round many times longer, and makes a noisy destination. freya's
scratch drive, a QLC drive that was 86% full and had never been trimmed,
showed a 60-fold swing; reformatted, it shows 1.5-fold. Every other probe
command only reads; this one writes about 7 GB.

A newly formatted ext4 filesystem zeroes its inode tables in the background
for some minutes after it is first mounted, and writes are several times
slower until that finishes. Preflight refuses a host where that is still
running.

## Operator setup (milestone M0)

The harness never edits `sudoers`, `authorized_keys` or anything else owned
by root. These steps are done once by hand on each Linux host. Read
`xsbench-helper` first: the `sudoers` entry lets the benchmark user run it
as root with any arguments, and the script itself is what limits them.

On neo:

```sh
scp benchmarks/lab/xsbench-helper neo.local:/tmp/xsbench-helper
ssh -t neo.local '
  sudo install -o root -g root -m 0755 /tmp/xsbench-helper /usr/local/sbin/xsbench-helper &&
  printf "interface=eth0\n" | sudo install -o root -g root -m 0644 /dev/stdin /etc/xsbench-helper.conf &&
  echo "sanjee ALL=(root) NOPASSWD: /usr/local/sbin/xsbench-helper" |
    sudo install -o root -g root -m 0440 /dev/stdin /etc/sudoers.d/xsbench-helper &&
  sudo visudo -cf /etc/sudoers.d/xsbench-helper &&
  mkdir -p ~/benchmarks/xsyncv4/lab'
```

On freya, whose benchmark root is the ext4 filesystem at `/mnt/nvme`, mounted
from `fstab` (so the weekly `fstrim` covers it):

```sh
scp benchmarks/lab/xsbench-helper freya.local:/tmp/xsbench-helper
ssh -t freya.local '
  sudo install -o root -g root -m 0755 /tmp/xsbench-helper /usr/local/sbin/xsbench-helper &&
  printf "%s\n" interface=enp10s0 scratch=/mnt/nvme scratch_fstype=ext4 |
    sudo install -o root -g root -m 0644 /dev/stdin /etc/xsbench-helper.conf &&
  echo "sanjee ALL=(root) NOPASSWD: /usr/local/sbin/xsbench-helper" |
    sudo install -o root -g root -m 0440 /dev/stdin /etc/sudoers.d/xsbench-helper &&
  sudo visudo -cf /etc/sudoers.d/xsbench-helper &&
  sudo install -d -o sanjee -g sanjee /mnt/nvme/xsbench'
```

A scratch mount with no `fstab` entry can instead be named in the helper's
configuration as `scratch_source=UUID=...`, but then nothing trims it.

SSH from freya to neo, using the key freya already has (done on 2026-10-11):

```sh
ssh freya.local cat .ssh/id_ed25519.pub | ssh neo.local 'cat >> .ssh/authorized_keys'
```

mars gets the same three steps once it has been inventoried and
`hosts.toml` names its interface and root.

After any change to `xsbench-helper`, reinstall it: preflight compares the
installed copy's SHA-256 with the one in this directory.

`min_speed_mbps_by_host` can override a link's preflight speed floor for a
specific endpoint whose driver reports a different rate. On `mac-neo-direct`,
the Mac must report at least 10,000 Mb/s; neo's CDC NCM driver reports 4,294 Mb/s
and must stay above 4,000. This preserves the raw observation without accepting
a downgrade to 2.5 Gb/s or weakening the Mac's check. USB bus speed and measured
TCP throughput are recorded separately from negotiated Ethernet speed.

## What the helper does

`sudo -n /usr/local/sbin/xsbench-helper VERB`:

| Verb | Effect |
|---|---|
| `status` | Prints its state as `key=value` lines. Needs no root. |
| `drop-caches` | `sync`, then drops the page, dentry and inode caches. Does not empty a ZFS ARC. |
| `governor performance` | Saves each cpufreq policy's governor and energy-performance preference, then sets `performance`. |
| `governor restore` | Puts the saved values back. |
| `netem set DELAY_MS LOSS_PCT LIFETIME_S` | Installs a `netem` root qdisc on the configured interface, and a timer that removes it after `LIFETIME_S` (at most 3600). Delay applies to outgoing packets only, so it adds `DELAY_MS` to the round trip. Refuses if the interface already has a qdisc someone configured. |
| `netem clear` | Removes that qdisc and its timer. |
| `mount-scratch` | Mounts the configured scratch mount point if it is not mounted, from `fstab` or else from `scratch_source`, and checks its type. |
| `writeback eager` | Saves `vm.dirty_background_*`, `dirty_expire_centisecs` and `dirty_writeback_centisecs` (once), then flushes after 64 MiB and every 0.5 s. Version 3. |
| `writeback restore` | Puts the saved values back. |
| `trim-scratch` | Runs `fstrim` on the scratch filesystem. The agent calls it at the start of every run: freya's QLC scratch drive fell from 3,000 MB/s to 155 MB/s within a day of write-and-delete cycles without it. |

Exit status: 0 done, 1 failed, 2 usage, 3 not configured or not supported
on this host, 4 refused. Each change is logged to syslog with the calling
user.

## Tests

```sh
python3 benchmarks/lab/test_lab.py
```

The container test changes a qdisc, mounts a loop device and drops caches,
so it runs only inside a disposable privileged container:

```sh
docker run --rm --privileged -v "$PWD/benchmarks/lab:/lab:ro" xsync-p0-rig:latest \
  sh /lab/test_helper_container.sh
```

That container has no systemd and no cpufreq, so two paths are not covered
by it: the `systemd-run` timer that clears `netem`, and setting and
restoring a real governor. Both were checked on neo and freya on 2026-10-11;
repeat them on any new host after installing:

```sh
ssh neo.local 'sudo -n /usr/local/sbin/xsbench-helper netem set 5 0 5; sleep 8; sudo -n /usr/local/sbin/xsbench-helper status'
```

```sh
ssh neo.local 'sudo -n /usr/local/sbin/xsbench-helper governor performance; sudo -n /usr/local/sbin/xsbench-helper governor restore; sudo -n /usr/local/sbin/xsbench-helper status'
```

The first must end with `netem=off` and `netem_timer=off`; the second with
the original governor and `governor_saved=no`.
