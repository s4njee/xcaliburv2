# xq

A job queue for long commands. `xq CMD` queues a command, and a per-user daemon runs the
queue in the background: one job at a time, or as many as you allow. Each job keeps its output.
Jobs survive the terminal that added them. They can have names and priorities, wait for one
another, time out, retry, run hooks, send notifications, and run on another machine from
`hosts.toml`. The stories are the suite plan's E6.1 (XQ-1 to XQ-8) and phase 1 of
[plan.md](plan.md), the plan to grow it into a full process manager.

```sh
xq -n talk ffmpeg -i talk.mkv -c:v libx265 talk.mp4
xq --after talk rsync -a talk.mp4 nas:videos/
xq                      # the queue
xq log talk -f          # follow its output
xq -w make test         # queue, wait, and exit as it did
```

## Use it

### Queue commands

```sh
xq make -j8 release                 # the command, word for word
xq -s 'gzip -9 *.log && ls'         # -s: one line for /bin/sh (globs, pipes, &&)
xq -n nightly ./build.sh            # a name to refer to it by
xq -l 'before the release' ./x.sh   # a note, shown in the queue
id=$(xq ./long.sh)                  # on a pipe, xq prints only the new id
xq -- log 3                         # a program named like a subcommand: after --
```

Anything that is not one of xq's subcommands is queued: `xq CMD` is short for `xq add CMD`, and
the options before the command are `add`'s. To queue a program named `log`, `kill` or another
subcommand, put `--` before it (or write `xq add log`).

A job runs in the folder you added it from, with the environment you had then: the same `PATH`,
the same variables, even if you change them or close the terminal afterwards. `-e NAME=VALUE`
sets one more variable for that job.

### Wait for it

```sh
xq -w make test         # queue it, wait for it, exit with its exit code
xq -f ./deploy.sh       # the same, printing its output as it runs
xq --now ./quick.sh     # start at once, past the group's slots and pause
```

With `-w` and `-f`, "job 12 queued" goes to stderr and the exit status is the job's own: its exit
code, 128+N for signal N, 124 for a timeout. Ctrl-C stops waiting; the job goes on.

### Name jobs

Every command that takes a job takes any of these:

| | |
|---|---|
| `12` | its id |
| `talk` | its name (`-n talk`) |
| `last` | the newest job |
| `3-7` | ids 3 to 7 |
| `@encode` | every job in the group `encode` |

A name is unique among the jobs that have not finished. Once its job has, the name is free, and
it means the newest job that had it. A range or a group passes over jobs an action does not apply
to: `xq kill @encode` stops the running and queued encodes and leaves finished ones alone.

### See the queue

```
$ xq
groups: default 1, encode 2
1520 jobs ended over a day ago: 1490 succeeded, 30 failed (xq --all)
ID  NAME  STATE                        PRI  GROUP    START           TIME    COMMAND
41  -     succeeded                    0    default  today 21:12:45  1.0 s   sh -c 'echo hello; sleep 1'
42  -     failed (3)                   0    default  today 21:12:46  0.00 s  ./check.sh
44  talk  running                      0    encode   today 21:12:46  4:10    ffmpeg -i talk.mkv talk.mp4
47  -     queued                       5    default  -               -       ./urgent.sh
45  -     queued (after 44)            0    default  -               -       rsync -a talk.mp4 nas:videos/
46  -     queued (at 02:00)            0    default  -               -       ./backup.sh
48  -     queued (retry 1/3 at 21:20)  0    default  -               -       curl -fO https://example.com/a
```

Jobs that ran come first, then the queue in the order it will start. Finished jobs older than a
day fold into one line. The NAME, PRI, GROUP and HOST columns appear when they say something.

```sh
xq --all                       # every job, however old
xq --state failed,timed_out    # only these states
xq --since 2d                  # what ended in the last two days
xq list -g encode              # one group
xq --format id,name,state,cmd  # these columns
xq -W                          # redraw every 2 seconds, like watch (-W 5: every 5)
xq --json                      # for scripts
```

`-v` also shows how busy each host is.

`xq top` is the same as one live screen, with the services, CPU and memory, the machines and the
selected job's output. Its keys pause (`p`), kill (`K`, asks first), restart (`r`), change the
priority (`+`, `-`) and open the log (`l`); `?` lists them.

For a prompt, tmux or waybar:

```sh
xq status --short    # 2▶ 5… 1✗ (failed: in the last day), and nothing when there is nothing to say
xq status --waybar   # {"text": …, "tooltip": …, "class": "running"}, for "return-type": "json"
```

It asks a running daemon and never starts one.

### See how far a job is

The state column shows percent and the time left (`running 40%, 2:10 left`) for the suite's own
tools (xs, xc, xct, xd, xdis, xdis2), which xq asks for their progress events unless you gave
`--progress` yourself, and for ffmpeg. Their warnings and errors go to the log as text. For any
other program, say where its output has the number:

```sh
xq --progress-regex '(\d+)%' ./render.sh
```

`xq --json` and `xq events --json` have it as `progress`.

### Everything about one job

```
$ xq show nightly
job 12 (nightly)  failed (3)
command     ./build.sh
folder      /home/me/src/app
group       default  priority 0
times       added today 21:56:04, started today 21:57:34, ended today 21:57:34, ran 2:13
timeout     1h
retries     2 of 2 used, delay 30s, doubling
on-failure  notify-send 'build failed'
attempts    1 failed (3), 2:10 at today 21:51:04
            2 failed (3), 2:11 at today 21:53:44
            3 failed (3), 2:13 at today 21:55:34
log         /home/me/.local/state/xcalibur/xq/logs/12.log (48.2 KiB)
```

A queued job also says what it waits for: a dependency, its time, a retry's delay, a paused
group, a free slot or a free host. `xq show 12 --env` lists its saved environment, with the values
of names that look secret (`*TOKEN*`, `*SECRET*`, `*PASSWORD*`, `*_KEY`, …) masked unless
`--reveal`. `--env-diff` prints only what differs from your shell now: `+NAME=VALUE` for what the
job has that you do not (or has differently), `-NAME` for what only you have. `--json` for
scripts.

### Read output

```sh
xq log 4        # everything kept so far
xq log 4 -n 20  # the last 20 lines
xq log 4 -f     # keep printing until the job ends (Ctrl-C stops reading, not the job)
```

stdout and stderr go into one log, in the order they were written. Each job keeps at most 16 MiB
(`XCAL_XQ_LOG_MAX=64M` to change it). When a job writes more, the newest output is kept and the
log starts with `[xq: earlier output was not kept]`. Lines xq adds (`[xq: …]`) mark where each
attempt starts, retries, timeouts and hooks.

```sh
xq grep 'error|warn'       # which jobs said it: JOB:LINE: TEXT, the history's tails too
xq grep -i oom 12 @encode  # only these jobs
```

### Give it input

```sh
cat list.txt | xq ./process         # saved with the job, and given to it when it starts
xq --stdin list.txt ./process       # the file is read when the job starts
```

Only input that is this command's own is saved: in `while read f; do xq gzip "$f"; done < list`
the list stays the loop's. `--stdin -` saves stdin in any case. Input reaches jobs here and over
ssh, not on xsh hosts.

### Control jobs

| Command | What it does |
|---|---|
| `xq pause` | Stop starting new jobs. Running jobs go on. `-g NAME` for one group |
| `xq resume` | Start jobs again |
| `xq pause 4` | Freeze running job 4 (SIGSTOP to its whole process group) |
| `xq resume 4` | Let it go on (SIGCONT) |
| `xq kill 4` | SIGTERM, then SIGKILL after 10 seconds. A queued job is marked `killed` and never starts |
| `xq kill --all` | Every running job |
| `xq restart 2` | Queue a finished job again, with its original folder and environment; its retries count again |
| `xq remove 2` | Forget a job that is not running, and delete its log |
| `xq clean` | Remove succeeded jobs. `--all`: every finished one |
| `xq wait [JOBS]` | Block until those jobs (default: all queued and running ones) end |

`xq wait 4` exits with job 4's own exit code, so `xq wait 4 && notify-send done` works.

```sh
xq edit 12   # its command, folder, group, label and priority in $EDITOR, before it starts
```

### Look back

`xq clean`, and `[history] keep = "30d"` in xq.toml, move finished jobs out of the queue. Their
summary (without variables) and the last 16 KiB of their output stay in the history;
`xq remove` keeps nothing.

```sh
xq history                         # the last 50
xq history ffmpeg --state failed   # by command or name
xq history --folder . --since 7d
xq history --log 12                # the end of its output
```

### Run several at once

```sh
xq -j 4                # four jobs at once in the default group
xq -g encode x265 ...  # a job in the group "encode" (made on first use, 1 slot)
xq -j encode=2         # two encodes at once, beside the default group's four
xq pause -g encode     # hold the encodes; other groups go on
```

Each group has its own slots, so a pile of encodes never holds up a quick job in another group.
`--now` jobs take no slot.

### Priority and order

```sh
xq -p 10 ./urgent.sh        # higher priorities start first (default 0; -p -5 for later)
xq first 47                 # next to start
xq move 47 --before 45      # just before job 45 (or --after)
xq bump 47                  # one place up
xq priority 47 5            # set it; +2 or -2 changes it
```

Within one priority, jobs start in queue order: the order they were added, unless moved. `move`
and `bump` give the job the priority of the job it lands next to, so the order holds.

### Order in time

```sh
xq --after 12 ./publish.sh      # after job 12 succeeds; blocked if it fails
xq --after talk,13 ./merge.sh   # after both
xq --after-any 12 ./cleanup.sh  # after 12 ends, however it ended
xq --at 02:00 ./backup.sh       # not before 2 am
xq --at 'in 30m' ./retry.sh     # or after a delay
```

Times are read as the rest of the suite reads them (x-time): `02:00` is the next 2 am, `tomorrow
9:00`, `fri 17:00`, `2026-12-24 18:00`, `in 2h`.

`--after 12:exit=2` starts a job only if job 12 ended with 2, and `--after @encode` waits for that
group's jobs that have not finished. `xq graph` draws what waits for what.

When a dependency fails, is killed, or is itself blocked, the jobs after it become `blocked`, and
the jobs after those too. Restart the failed job and then the blocked ones once it has succeeded.

### Timeouts and retries

```sh
xq --timeout 2h ./sync.sh                          # SIGTERM after 2h, SIGKILL 10s later: timed_out
xq --retry 3 --retry-delay 30s curl -fO https://…  # up to 4 attempts, 30s apart
xq --retry 5 --retry-delay 2s --backoff ./flaky    # 2s, 4s, 8s, … (up to an hour)
xq --retry 3 --retry-on 75,signal ./net.sh         # retry only exit 75 or a signal
xq --retry 2 --retry-on timeout --timeout 10m ...  # retry only when it timed out
```

A failed or timed-out attempt with retries left goes back in the queue, after its delay, without
its hooks or notifications: those wait for the job's last end. Each attempt's end is kept, and
`xq show` lists them.

### Share the machine

```sh
xq --cores 4 x265 …                # four whole cores that no other --cores job has
xq --cpus 0-7,16 ./bench.sh        # exactly these logical CPUs
xq --nice 10 --ionice idle ./index.sh
xq --mem 8G --cpu 400% ./build.sh  # ended when it uses more memory; at most four CPUs' worth
xq --needs cores=4,mem=8G ./sim    # waits until that much is free, and keeps it while it runs
xq --gpus 1 ./train.sh             # one GPU of its own (CUDA_VISIBLE_DEVICES)
```

| Option | Linux with cgroups | Elsewhere |
|---|---|---|
| `--cpus`, `--cores` | pinned; cores that share an L3 cache are kept together | counted, not pinned (macOS) |
| `--nice` | yes | yes |
| `--ionice` | yes | macOS: `idle` only |
| `--sched batch`, `idle` | yes | noted in the log as not possible on macOS |
| `--mem` | the kernel ends the job at the limit | xq looks four times a second, so a fast job can go over for a moment |
| `--cpu`, `--io-weight`, `--pids-max` | yes | the job runs, and its log says the option had no effect |

A job over its `--mem` is `failed (out of memory)`. A job that needs more than any machine it may
use has is refused when it is added (exit 3). On an SSH host, the limits go through `systemd-run`,
`taskset`, `chrt`, `ionice` and `nice` there; what a host has for jobs is `cores`, `mem` and
`gpus` in its `[host.xq]` table in hosts.toml.

xq finds this machine's cores and memory by itself. GPUs, and cores to leave alone, are in
xq.toml, with what each group's jobs get unless they say otherwise:

```toml
[machine]
gpus = 2
reserve = 2          # cores that --cores and --needs never take

[groups.encode]
slots = 2
priority = -5
timeout = "6h"
nice = 10
cores_per_job = 4    # or: cpus, ionice, sched, mem, cpu, io_weight, pids_max

[log]
max = "64M"          # output kept for each job
keep = 3             # older parts, compressed
rotate = "1d"        # start a new part after this long too
```

`xq config check` says what is wrong with the file. The daemon reads it again after an edit;
`xq reload` makes it do so at once, and reads hosts.toml again too.

### What jobs cost

`xq show` gives each attempt's CPU time, peak memory, and bytes read from and written to disks.
`xq stats` sums them:

```
$ xq stats --by group --since 7d
RUNS  WALL     CPU       PEAK MEM  READ     WRITTEN  GROUP
12    9:41:03  61:20:11  3.1 GiB   210 GiB  44 GiB   encode
208   1:12:40  0:31:09   1.2 GiB   9.0 GiB  2.1 GiB  default
```

`--by command` and `--by day` sum them that way, and `--json` is for scripts. macOS does not give
the bytes read and written, and a removed job's cost goes with it.

### Run it again and again

```sh
xq --every 1h ./sync.sh                         # now, and each hour after
xq --cron '0 2 * * mon-fri' -n nightly ./backup.sh    # at 2:00 on weekdays
xq timers                                       # when each is next due, and its last job
xq timers pause nightly                         # or: resume, run (now, too), remove
```

Each time a new job is queued, with its own log. If the last one has not finished, the run is
skipped; `--overlap queue` queues it after that one, `--overlap parallel` beside it. A run missed
while the machine was off is passed over, or with `--catch-up` made once, late. Cron takes its five
fields with ranges, lists, steps and names, or `@daily` and the like. When clocks change, a time
that is skipped comes as much later, and one that comes twice runs once (unless the hour is `*`).

### Wait for the right moment

```sh
xq --window 01:00-07:00 ./reindex.sh            # starts only in those hours
xq --window 22:00-06:00 --window-stop ./encode.sh    # and is paused outside them
xq --when power,idle:10m ./train.sh             # on mains power, and nobody at the desk
xq --when 'free:/data>50G,host:apollo' ./copy.sh
```

Conditions: `power`, `idle:TIME` (the desktop has not been used for that long), `load<N`,
`free:FOLDER>SIZE`, `exists:PATH`, `host:NAME` (it answers over ssh), and `cool` or `cool:80` (the
CPU's temperature in °C, on Linux). They are looked at every few seconds until the job starts, not
after. `xq show` says which one a job waits for. A group can have them too (`window`,
`window_stop` and `when` in its xq.toml table); `--now` goes past the group's, not the job's own.

### xdis runs

Jobs that reserve cores (`--needs`, `--cores`, `--cpus`) and xdis's workers on this machine share
them, whoever started the worker. While a job has cores, a worker runs on the others, with fewer
tasks at once, and takes them back when the job ends. Only a job with a priority below 0 waits for
a busy worker. A worker keeps at least one core. The table of who has what is
`$XDG_RUNTIME_DIR/xcalibur/leases.db` (else `~/.local/state/xcalibur/leases.db`; `XCAL_LEASES`
names another), and `xq` works without it. xdis2's workers do not read it yet.

Runs of `xdis`, `xdis2 job run` and `xd` go to the group `xdis`, one at a time, unless you name
another with `-g`: each one already uses every worker. When stopped, they get 150 s to finish what
is in hand (`--stop-timeout` changes it). A run that was interrupted ends as `interrupted`, not
`failed`, and with `--retry-interrupted` it is queued again and goes on where it stopped.

### Many jobs at once

```sh
xq --each '*.mkv' ffmpeg -i {} {.}.mp4          # a job for each file
fd -e log | xq --each-line gzip                 # a job for each line; {} is added at the end
xq run release.toml                             # the jobs a file declares, in order
xq list %3; xq wait %3; xq kill %3              # the batch's jobs
xq restart %3 --failed                          # only those that did not succeed
```

Quote the pattern, so that xq and not the shell expands it. The placeholders are fd's: `{}` the
path, `{.}` without its extension, `{/}` the file name, `{//}` the folder, `{/.}` the file name
without its extension. With `-s` they are quoted for the shell.

With `--xdis`, and for more than 10,000 items, the whole batch is one job instead: a run of `xd`,
which spreads it over the machines xdis has. xd reads the list from the job's saved input, so
restarting the job goes on where the run stopped. This does not take `-s`, `--on` or `--stdin`.

A workflow file has the jobs of a [project file](#a-projects-services-in-one-file), with `after` for
the order:

```toml
[jobs.build]
command = "make"

[jobs.publish]
command = "./publish.sh"
after = ["build"]
when = "host:web"
```

It is all queued or, when something in it is wrong, not at all; `--dry-run` prints the order.
A batch is one line in `xq`: `%3  release  1/2 done, 1 running`. `%release` means the newest one of
that name, and `%3/publish` one of its jobs.

### Hold back when the machine struggles

```toml
[pressure]          # in xq.toml: percent of the last ten seconds in which something waited
cpu = 80            # over this no job starts (Linux)
memory = 20
pause = true        # over `memory`, also pause running jobs, the lowest priority first
```

These are Linux's pressure figures (`/proc/pressure`, `some avg10`). macOS tells only of memory: 50
for its warning, 100 for critical. A paused job goes on when the figure is down to half; one job
always keeps running. `--now` jobs, services and jobs on other machines do not wait.

### Share the machine between groups

`xq --max-total 6` lets six jobs run at once in all groups together (`max_total` under `[queue]` in
xq.toml does the same; 0 is no limit). Groups then take turns by `weight`: one with `weight = 3`
gets three slots for each one that a group with 1 gets. Priorities still come first. Services and
`--now` jobs take none of them.

### Keep a service running

```sh
xq start web -- npm run serve        # started again whenever it ends
xq ps                                # status, uptime, restarts, CPU, memory
xq logs                              # every service's output, each line with its name; -f follows
xq stop web; xq start web            # stopped, but still defined; started again
xq restart web; xq kill web; xq show web; xq remove web    # as for jobs
xq start web -- npm run serve --port 81    # a changed command: restarted with it
```

A service is a named job with no end. It is not in the queue: `xq` only counts services, `xq wait`
and `xq clean` leave them alone, and they take no slot unless they are given a group (`-g`). They
start again with the daemon. After `xq service install`, that is with your session, or at boot if
you let your user's systemd run without a login (the command offers it).

| Option | |
|---|---|
| `--restart always`, `on-failure`, `never` | when to start it again |
| `--restart-delay 100ms` | doubled after each quick end, up to a minute; `--min-uptime 5s` starts over |
| `--max-restarts 10 --within 1m` | past that it is `errored`, and stays down |
| `-i 4`, `-i cores` | instances `web-0` to `web-3`, each with its `XQ_INSTANCE`; `--port-base 8000` sets `PORT` |
| `--health-http URL`, `--health-tcp PORT`, `--health-cmd CMD` | is it working? After `--health-failures 3` in a row it is restarted |
| `--watch src --ignore '*.log'` | restart when files change; `.gitignore` is respected |
| `--stop-signal INT --stop-timeout 30s` | how to ask it to stop, and for how long |
| `--reload-signal HUP` | what `xq reload web` sends, in place of a restart |
| `--env-file .env` | variables read at each start, and never stored |
| `--journal` | its output goes to journald instead of xq's log |

`xq reload web` restarts instances one at a time, each once the one before is ready, so that some
always run; if one does not come up, it leaves the others alone. A service with a health check is
ready when one first passes. A job added with `--after web` waits for that.

`xq signal web USR1` sends a signal. `xq env web` prints what it starts with, and `xq env web
MODE=fast` changes a variable from its next start. `xq log` and `xq logs` take `--timestamps`,
`--since 10m` and, for services, `--stderr`. `xq metrics` prints OpenMetrics, and `xq metrics
--listen 127.0.0.1:9101` serves it to Prometheus. Only listen on an address that others can reach
if they may know what you run.

Most of this works for jobs too: `--env-file`, `--env-pass`, `--stop-signal`, and `xq --watch .
cargo test`, which runs again after each change.

### A project's services in one file

`xq up` makes what the folder's `xq.toml` declares so: it starts what is missing, restarts what
changed, and removes services the file no longer has. `xq down` stops them.

```toml
[services.db]
command = ["postgres", "-D", "data"]   # words, or one line for /bin/sh
stop_signal = "INT"
health = { tcp = 5432 }

[services.web]
command = "npm run serve"
env = { MODE = "dev" }
env_file = ".env"
after = ["db", "migrate"]
watch = ["src"]

[jobs.migrate]                         # queued at each `xq up`
command = "./migrate.sh"
after = ["db"]

[profile.production.services.web]      # xq up --profile production
env = { MODE = "production" }
instances = "cores"
```

The options above are keys here, with `_` for `-`: `restart_delay = "1s"`, `port_base = 8000`,
`health = { http = "…", interval = "5s", failures = 3 }`. So are a job's: `folder`, `group`,
`timeout`, `retry`, `needs`, `mem`, `nice`, … A mistake is named before anything starts, and
`xq up --dry-run` only checks. Do not confuse the file with your settings in
`~/.config/xcalibur/xq.toml`.

### Hooks and notifications

```sh
xq --on-success 'cp out.mp4 ~/done/' ./render.sh
xq --on-failure 'echo "$XQ_COMMAND failed: $XQ_EXIT" >> ~/failures' ./nightly.sh
xq --on-finish 'rm -rf /tmp/scratch' ./job.sh
xq --notify ./long.sh                # a notification when it ends
```

Hooks run with `/bin/sh` in the job's folder, with its environment and `XQ_ID`, `XQ_NAME`,
`XQ_STATE`, `XQ_EXIT`, `XQ_SIGNAL`, `XQ_GROUP`, `XQ_COMMAND`, `XQ_LOG` and `XQ_DURATION_MS`.
Their output goes into the job's log after a `[xq: on-failure hook: …]` line. A hook gets a
minute. One that fails is noted in the log and never retried. `on-failure` covers `failed`,
`timed_out`, `blocked` and `interrupted`.

Hooks for every job, and where notifications go, are in `~/.config/xcalibur/xq.toml`:

```toml
[hooks]
on_failure = "echo \"$XQ_ID $XQ_COMMAND\" >> ~/xq-failures"

[notify]
to = ["desktop", "ntfy:https://ntfy.sh/my-topic"]
when = ["failed", "longer:10m", "succeeded@encode"]

[env]
exclude = ["*TOKEN*", "AWS_*"]
```

`to` takes `desktop` (notify-send), `ntfy:URL` and `webhook:URL` (curl; a webhook gets the job's
event as JSON), `mail:ADDRESS` (sendmail) and `command:LINE` (the event as JSON on stdin, and
`XQ_TITLE` and `XQ_BODY`). `when` says which ends notify on their own: `failed`, `succeeded`,
`killed`, `finished` (any), `errored` (a service in a crash loop), `longer:DURATION`, each with an optional `@GROUP`. `--notify` asks
for one job however it ends. The file is read when it is used: an edit applies to the next job,
with no restart. A broken file stops `xq add` with exit 78 and says where.

### Events

```sh
xq events                     # a line per change: added, started, retrying, paused, finished, …
xq events --json              # a JSON object per line, for scripts and status bars
xq wait 12 --progress=json    # the suite's events (start, item, done) on stderr
xq log 12 -f --progress=json
```

### Keep secrets out of the ledger

The ledger and logs are readable by you alone: files 0600 in folders 0700. `[env] exclude` in
xq.toml keeps matching variables out of the ledger altogether; a job gets them when it starts from
the daemon's environment instead (the environment of the shell that started the daemon, or
systemd's). `--env-pass NAME` does that for one job, and `--env-file FILE` reads variables from a
file at each start. `-e NAME=VALUE` is always kept, excluded or not. The daemon also checks each client's
uid on its socket and answers its own user only.

### Survive restarts

The queue is on disk. If the daemon stops while jobs are running on this machine (a crash, a
reboot, `xq shutdown --force`), the next daemon marks those jobs `interrupted` and does not rerun them, since
a half-finished command may not be safe to start again. Add a job with `--retry-interrupted` when
it is safe, and it is queued again instead.

### Run on another machine

```sh
xq --on apollo make -j32  # a host named in ~/.config/xcalibur/hosts.toml
xq --on any ./render.sh   # the remote host with the most free slots
xq --on all ./render.sh   # the same, and this machine counts too
xq --on @gpu ./train.sh   # any x-hosts selector: @group, a,b, all,-zeus
```

The SSH scheduler runs each job in the same folder on the worker, so that folder
must exist there. The job receives the worker's login environment and any `-e`
overrides. A host runs as many jobs at once as its `slots` in hosts.toml (default 1).
A job waits if every eligible host is full. `kill`, `pause`, `resume` and timeouts
reach the process group on the worker.

With a choice of hosts, xq asks each one how it is, about once a minute while jobs want one. Hosts
that do not answer or that lack the job's program are left out, and overloaded or hot ones (90 °C)
come last. Then the most free slots count, and then the lowest load. `xq hosts` shows all of this.
`xq hosts drain apollo` starts nothing new there, and `xq hosts resume apollo` ends that.

The job does not depend on the connection. If it breaks, the job goes on there, and xq connects
again and takes up the output where it was. The same holds for the daemon: after `xq shutdown`, a
crash or a reboot of this machine, the next daemon finds the job where it is. Only when the other
machine itself was restarted is the job `interrupted`. The worker needs ssh and a POSIX shell,
nothing of xq.

Without a shared folder, let the files go with the job:

```sh
xq --on apollo --out out.mp4 ffmpeg -i in.mkv out.mp4   # in.mkv goes there, out.mp4 comes back
xq --on apollo --in src --in Makefile --out build -s make
xq --on any --changes ./convert.sh photos               # all that is new or changed comes back
xq --each '*.mkv' --on any --out {.}.mp4 ffmpeg -i {} {.}.mp4
```

The job then has a folder of its own on the worker. It starts with what `--in` names, or else with
the files that the command names, and is removed afterwards. Paths are relative to this folder and
stay in it. Files come back when the job succeeds, by way of `xs` (or `rsync` where there is no
xs), which checks them. Only when all of them are here do they go to their places. A file that
changed here while the job ran is not replaced: the job's goes next to it as `out.mp4.xq-12`, and
the job counts as failed. In a project file these are `in`, `out` and `changes`.

### Start it with the session (systemd, launchd)

You never need to start the daemon: the first `xq` command starts it if nothing answers. To have
systemd, or launchd on macOS, own it instead (socket activation: it starts on first use and after
every reboot):

```sh
xq service install       # Linux: ~/.config/systemd/user/xq.{socket,service}, socket enabled
                         # macOS: ~/Library/LaunchAgents/org.xcalibur.xq.plist, loaded
xq service install -n    # only print them
xq service uninstall
```

A launchd agent starts with few variables of its own. `install` writes `PATH`, `XCAL_HOSTS`,
`XCAL_SSH`, `XCAL_XQ_*` and the `XDG_*` folders into it as they are set at that moment.

`xq shutdown` stops the daemon. It refuses while jobs are running unless you add `--force`.

### Remote queues over xsh

Configure the paired host's xsh daemon to forward to its xq socket. The
pair needs the owner role and the `login` grant. [Socket setup](../xsh/README.md#xq-remote-queues)

```sh
xq --queue-host apollo add make -j32
xq --queue-host apollo list
xq --queue-host apollo log 12 -f
xq --queue-host apollo pause 12
xq --queue-host apollo kill 12
```

An exact `xq --on apollo` submission also uses that host's queue when
`apollo` has `transport = "xsh"` in `hosts.toml`. Job IDs belong to the
selected queue. The remote daemon supplies the job's environment and the
client sends `-e` overrides. The working directory must exist on the worker.

`xq add --on any` and selectors such as `--on @gpu` keep the job ID and
log in the local queue. The scheduler counts its jobs against each host's
slots and delegates to the xq daemon on a selected xsh host. The worker's
group limits also apply. Use the local job ID to pause, resume, kill, or
follow the job. Both daemons need a version of xq that supports delegation.

## How it works

```
 clients (xq add, xq, xq log …)          xq daemon (one per user)
                                        ┌────────────────────────────────────────────┐
 one JSON request  ───── socket ──────▶ │ client threads:  check the uid, answer,    │
 one JSON reply    ◀──────────────────  │                  change the ledger         │
 (xq events: a line per change)         │ scheduler:       time out, block, start    │
                                        │ per job:         a waiter (exit status)    │
                                        │                  a log copier (output)     │
                                        │ per end:         hooks, notifications      │
                                        └───────┬───────────────────────┬────────────┘
                                                ▼                       ▼
                                      xq.db (SQLite, WAL)     logs/<id>.log (+ .log.1)
```

**The client** (`src/lib.rs`) parses the command line, connects to the socket, sends one request
as a line of JSON and prints the reply. If nothing answers, it starts `xq daemon` in a session of
its own (so it outlives the terminal), with its output in `daemon.log`, and connects again. Job
references (`talk`, `last`, `3-7`, `@encode`) go to the daemon as written; the daemon resolves
them. `xq log -f` reads the log file directly and asks the daemon only whether the job has ended.

**The daemon** (`src/daemon.rs`) is the only writer of the queue. It listens on its own socket,
or on the one systemd (`LISTEN_FDS`) or launchd (`launch_activate_socket`) passes. It reads each client's uid (`SO_PEERCRED`, or
`getpeereid` on macOS) and refuses other users, even if the socket's folder were open to them.
Every change goes through one lock: the ledger and the table of running processes change
together.

**The ledger** (`src/ledger.rs`) is one SQLite database with xdis-ledger's rules. It is opened by
`xdis_ledger::open_database`: WAL mode, `synchronous=FULL`, foreign keys on, and numbered
migrations in `user_version`. A job's row holds its command (argv as bytes), folder, environment,
name, group, priority and position, dependencies, time, timeout, retry rules, hooks, state, exit
code or signal, pid, and the pid's start time. Bytes stay bytes: a filename that is not UTF-8
reaches the command unchanged. The `attempts` table keeps each attempt's end. Indexes on the
state, the end time, the group, and a unique one on the names of live jobs keep the daemon's
reads small: with 100,000 finished jobs in the ledger, `xq` answers in about 20 ms.

**The scheduler** wakes when a client changes something, when a job ends, or when something is due
(a job's `--at`, a retry's delay, a timeout; otherwise once a minute). It reads only the live jobs
(queued, running, paused) and the jobs they depend on. Each pass:

1. Stops the running jobs whose `--timeout` has run out (SIGTERM, SIGKILL 10 s later).
2. Marks `blocked` every queued job whose dependency ended without success (unless
   `--after-any`). It repeats until nothing changes, so a chain blocks all the way down.
3. Walks the queued jobs by priority, then position, and starts each one whose time has come,
   whose dependencies have finished, whose group is not paused and has a free slot (or which was
   added `--now`), and, with `--on`, which has a host with a free slot.
4. Sleeps until the next thing is due, or until woken.

A job that cannot start yet does not stop the jobs behind it. A full group or host waits; other
groups go on. The same walk, done without starting anything, tells `xq` and `xq show` why each
queued job waits.

**A job's process.** The daemon forks the command with the saved folder and environment (plus
`[env] exclude` variables from its own), with stdin from `/dev/null` and stdout and stderr on one
pipe. It runs in a new session, so `kill`, `pause` and timeouts signal the whole process group: a
shell script's children stop too. It is told to stop if the daemon dies, and is never left running
unseen: a second small `xq daemon` process (`src/process.rs`) knows the running jobs and reads a
pipe from the daemon. When the pipe closes, it sends SIGTERM, and SIGKILL 10 seconds later. On
Linux, `PR_SET_PDEATHSIG` reaches the job sooner. A log thread copies the pipe into the log.
A waiter thread records the exit: `succeeded` for 0, `killed` if `xq kill` asked, `timed_out`
after a timeout, otherwise `failed` with the code or signal. Then a retry, if one is left and the
rules allow; otherwise the job has ended, and its `finished` event, hooks and notifications
(`src/notify.rs`) go out on a thread of their own.

**Limits and accounting** (`src/cgroup.rs`, `src/machine.rs`, `src/process.rs`). On Linux each job
gets a cgroup (version 2) of its own: below `xq.service` when systemd runs the daemon
(`Delegate=yes`), otherwise below a scope that the daemon asks the user's systemd for when it starts.
Stopping a job then signals every process in it, so one that left the job's process group cannot
stay behind. Where there is no user systemd, and on macOS, a job is its process group, and the
numbers come from `wait4`. Before the command runs, the child sets its CPUs, scheduling policy,
I/O priority and niceness. The scheduler adds up what running jobs reserved, and gives a job's
cores and GPUs to one job at a time.

**Services** (`src/daemon/apps.rs`, `src/services.rs`). A service is a job row whose `spec` says how
to keep it running, one row for each instance. It stays queued, running or paused while it should
run, so the ledger alone says what to start after a crash or a reboot. When its process ends,
`services::next` decides: again after a delay, over, or errored. Its stdout and stderr have a pipe
each, read by one thread. A thread per process makes the health checks, one per service watches its
files (`notify`, and `ignore` for `.gitignore`), and one for all of them samples CPU and memory
every two seconds while anything runs.

**States**

```
 add ──▶ queued ──▶ running ──▶ succeeded | failed | timed_out | killed
          │ ▲ ▲       │  ▲                  │        │
          │ │ │       ▼  │                  └────────┴──▶ queued again, while retries are left
          │ │ │      paused   xq pause JOB / xq resume JOB
          │ │ │
          │ │ └──── xq restart (from any finished state)
          ├──▶ blocked       a dependency did not succeed
          └──▶ killed        xq kill before it started

 running or paused when the daemon stops ──▶ interrupted, or queued with --retry-interrupted
```

**Logs** (`src/logs.rs`). Beside each log, `<id>.idx` says when each piece was written and to which
stream: `--timestamps` and `--stderr` read it, and the log itself stays the plain output. A writer keeps at most half the cap in `<id>.log`. When that is full it
becomes `<id>.log.1`, replacing the older one (and leaving a marker that output was dropped), and
a new `<id>.log` starts. Reading joins the two, so between half and all of the cap of the newest
output is always there, and writing never copies or truncates a file. `xq log -f` follows a log
by inode, so it reads on across a rotation without losing or repeating bytes. Lines that xq
itself adds, such as `[xq: blocked: job 2 did not succeed]`, go into the same log.

**Recovery** (XQ-6). On start the daemon looks for jobs the ledger says are running or paused. If
the old process is still alive, it is killed: the pid is checked against its start time (from
`/proc`, or `proc_pidinfo` on macOS), so a new process that reused the pid is never touched. The job then becomes
`interrupted` (with its hooks and notifications), or `queued` again with `--retry-interrupted`.
`xq shutdown --force` and `systemctl --user stop xq` lead to the same result.

**SSH remote jobs** (`src/remote.rs`, `src/daemon/far.rs`; XQ-7, QG-1, QG-3). The scheduler picks a
host from hosts.toml (x-hosts) and runs ssh through x-hosts' private config and shared connection.
The shell there gets a script on its stdin, so that no command or variable shows in a list of
processes. The script starts the job in a session of its own (`setsid`), with its output in a file
under `~/.local/state/xcalibur/xq/far/`, and follows that file from a given byte. The daemon keeps
how many bytes it has (`logs/ID.at`), so another session, or another daemon, goes on from there. The
job's folder has its exit code when it ends, and is removed once that is known here. A process is
taken for the job's only if it also started when the job did. `kill` and `pause` run
`kill -SIG -- -pid` on the host through a second ssh.

**Delegated xsh jobs** (`src/delegation.rs`, XQ-7). The local ledger saves an attempt key
before submitting to the peer's queue. The worker runs the command, handles signals, and
streams its output and result to the local daemon. On restart the local daemon checks the worker
and cancels any outstanding attempt before retrying with `--retry-interrupted`. The job keeps
its slot until the worker confirms the outcome. This can take until the worker is reachable
again.

**Versions** (`src/version.rs`, QI-5). A client asks the daemon which protocol it speaks. An older
one without running jobs is told to end, and the client starts its own version (services start
again with it). With jobs running it is left alone: xq still shows, waits and kills, but queues
nothing, since an older daemon would silently drop options it does not know.

## Files and settings

| | |
|---|---|
| `~/.config/xcalibur/xq.toml` | hooks, notifications, `[history] keep`, `[pressure]`, `[env] exclude` (`XCAL_XQ_CONFIG` for another file) |
| `~/.local/state/xcalibur/xq/xq.db` | the queue (SQLite, WAL; 0600) |
| `~/.local/state/xcalibur/xq/logs/<id>.log` | each job's output (0600, in a 0700 folder) |
| `~/.local/state/xcalibur/xq/daemon.log` | the daemon's own messages, when a client started it |
| `$XDG_RUNTIME_DIR/xcalibur/xq.sock` | the socket (in the state folder when there is no runtime folder) |
| `~/.config/xcalibur/hosts.toml` | the hosts `--on` can name (`slots` per host) |
| `XCAL_XQ_DIR` | one folder for the ledger, logs and socket (the tests use it) |
| `XCAL_XQ_LOG_MAX` | output kept per job: `16M` by default; bytes, or K, M, G |
| `XCAL_SSH` | the ssh client (the suite's setting) |
| `XS_XSH_BIN` | the local xsh connector for paired queues |

Exit codes follow the suite (x-term): 0 ok; 1 some of the named jobs could not be changed, or
some jobs waited for did not succeed; 2 usage; 3 refused (`shutdown` with jobs running, a name in
use, moving a job that is not queued); 66 no such job; 69 the daemon could not be reached or
started; 76 a garbled reply; 78 a broken xq.toml, or a socket path too long to work. Waiting for one job exits as it did (see
[Wait for it](#wait-for-it)).

`xq` is also in the multicall binary (docs/portable.md): `xcalibur xq ...` or a link named `xq`.

## Build and test

```sh
cargo build -p xq
env -u CI -u GITHUB_ACTIONS cargo test -p xq
```

The tests in `tests/queue.rs` each start a real daemon in a temporary folder: ordering, slots
and groups, dependencies and blocking, pause, kill, restart and remove, SIGSTOP on a running job,
interrupted and retried jobs across a daemon restart, the log cap and `-f`, `--at`, remote jobs
through a stand-in for ssh (`XCAL_SSH`), names and references, `show` with masked and excluded
variables, `-w`, `-f` and `--now`, priorities and moves, timeouts, retries and their rules,
`events` and `--progress=json`, hooks and notifications (through a `command:` target), file
modes, and a ledger of 100,000 jobs. `tests/services.rs` does the same for services: restarts, crash
loops, instances and rolling reloads, health, watched files, environment files, signals, merged logs,
project files and metrics; `tests/time.rs` for timers, windows and batches, and `tests/views.rs`
for progress, input, edits and the history. `tests/crash.rs` kills the daemon at random moments, and
`src/daemon/sim.rs` checks the scheduler on random queues with a made-up clock: no double starts,
slots and cores never exceeded, nothing before what it waits for, and nothing stuck. The man pages
and completions are checked against the
command line (`scripts/gen-docs.sh`).

## Not done yet

[plan.md](plan.md) has the rest; these are the gaps in what is here.

- **Inputs and outputs for remote jobs (XQ-7).** A remote job runs in the same folder path and
  copies nothing. The plan wants xs-engine to send inputs and fetch outputs, and xdis's worker
  protocol in place of a plain ssh command.
- **Remote recovery.** After a daemon crash, a remote job's process on its host is not found
  again. A graceful shutdown stops it.
