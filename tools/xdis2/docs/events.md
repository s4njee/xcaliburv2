# xdis2 monitor and events

`xdis2 events --json` follows the coordinator on its private Unix socket. Each line is one
JSON record. To record the stream, redirect it to a file. Use
`xdis2 monitor --replay recording.ndjson` to inspect the state at the end of that recording.

```sh
xdis2 events --json > fleet.ndjson
xdis2 events --json --since 1248
xdis2 monitor
xdis2 monitor --on main --kiosk
```

## Records and replay

The first record has `event: "snapshot"`, an event high-water mark in `seq`, a timestamp in
`at_ms` and the current fleet `state`. In the state, queues and hosts are keyed by name,
jobs are an array whose items carry a numeric `id`, and `today` contains publication counts
and input and output bytes since midnight on the coordinator.

An update has `event: "update"`, a strictly increasing `seq`, an `at_ms` Unix timestamp in
milliseconds and a `kind` with its payload.

| Kind | Payload |
|---|---|
| `queue` | `queue` contains the effective policy, xq slots and pause state, counts, titles, remaining frames and an optional ETA in seconds. Optional `totals` carries encoded and total frames over every job that was not withdrawn, and the source bytes used against the bytes written. `estimated` is true while unfinished jobs are in the byte counts. |
| `queue_removed` | `name` identifies the queue to remove. |
| `job` | `job` contains its identity, queue order, xq state, frames, measured fps, optional ETA, task states and per-host source preparation. `view.oversize` is there when the job comes out much larger than its title's others, and says how many times. Tasks and live transfers include progress where available. A shared transfer reports the whole batch. |
| `job_removed` | The numeric `job` leaves the active projection. |
| `progress` | Update the job in `progress.id` with current frames, fps, ETA, transfer counters and the progress values of changed tasks. |
| `host` | `host` contains capabilities, limits, slots and the latest telemetry. `min_free_mib` is the configured memory floor used with the agent's `mem_available_mib`. `cores` and `yield` are the choice of cores and the priority in force, `cpu` is the limit of the processor in percent, if there is one, `share` says what holds tasks to it (`by`, and `why` it is not a control group), `held` is there while heat or power lowers it, and `bandwidth` is the limit of copies, if there is one. For each live change, `normal_…` has the value in `hosts.toml`, and `timers` says when (Unix milliseconds) a setting goes back to its earlier value. `paused` has the start of a pause, the chunks that wait, the memory they are expected to hold and when they are given back. `settling_seconds` is the time until no more chunks run than there are slots, and `idle` lists why slots are free. `leaving` is there while a machine leaves the fleet, with the `chunks` that still run and the `episodes` collected there. Optional `xsh` carries the coordinator's paired-peer reachability and path. |
| `host_removed` | The machine `name` has left the fleet. |
| `notes` | `notes` replaces the list of things that need the owner's eye, such as a mistake in `hosts.toml`. |
| `stats` | Replace the telemetry for the named `host` with `stats`, including any custom sensor readings. |
| `xq` | The `available` Boolean reports whether the coordinator can read xq. |
| `published_today` | `totals` replaces the snapshot's local-day publication totals. |
| `notice` | A ledger event with `category`, optional numeric `job` and `body`. Categories include job, task, host, setting, transfer, source cache, notification and log entries. These describe what happened without changing the projection. |

A `setting` notice records one changed setting of a machine. Its `body` has `host`, `setting`,
the `old` and `new` values, `until_ms` if the change is for a while, a `message` in words, and
`source`: `command`, `monitor`, `file` (an edit of `hosts.toml`), `timer` (the time was over) or
`agent` (the machine could not do it).

A client can send `Subscribe {since}` after the version handshake. The live snapshot always
comes first. If the cursor is retained, `replay_after` echoes it and the coordinator
then sends updates strictly after that cursor. A consumer that has applied the snapshot
should use updates up to its `seq` for history only. Later updates change the current
state. Without a usable cursor, `replay_after` is null and the snapshot's `recent` array
contains up to 24 retained notices to seed the log.

The ledger keeps the most recent 10,000 event sequences and retains the high-water mark
across coordinator restarts. A consumer should resume from the last update it processed,
or the snapshot's sequence if there was no replay. The coordinator closes a subscriber
whose outbox fills or whose cursor falls behind retention. Unix clients receive
`stream_snapshot` and batches of `stream_updates` replies. The CLI emits individual
records in delivery order.

Job ETAs use measured fps. Queue ETAs use the recent fleet rate per active encode slot
and the remaining frames, weighted by queue policy on each eligible host. The estimate
reallocates slots as queues finish. The display omits estimates until it has measurements.
A queue with nothing left to do leaves the display 8 hours after its last encode was published.

## The screen

Each queue has two lines: its state, and its frames encoded out of the total with the source bytes
used so far → the bytes written (`≈` while a job is unfinished). `1 failed` appears after the
counts when a job failed.

The encodes pane lists only the encodes that are running now, or that you paused. Use
`xdis2 queue` for the waiting, finished and failed ones, `xdis2 job retry` to try one again and
`xdis2 job move` to change the order. The second bar of an encode is its chunks: green when
checked, crimson while they encode. From 96 columns the log is beside the encodes, and below that
it goes under them, or is hidden on a screen of fewer than 28 rows.

The fleet pane has a panel per machine, in the order of `hosts.toml`, with a bar for every CPU (dim numbers mark those the agent
may not use), its temperatures, its graphics card and its power. A reading that a machine does not
have is `—`. When room runs out, the CPUs change in this order:

1. numbered bars with their percentages
2. bars alone
3. one short dash each, brighter when busier
4. the average only

Memory, network, disk and the other lines give way to the CPU bars before that happens. Where panels
do not fit at all, each machine has two or three lines instead.

`Enter` on a machine in the fleet pane opens its settings. `←` and `→` change a value, and leaving
the line applies it. `+` and `−` change the slots, `Space` pauses, `d` drains and `z` takes back your
last change. `a` adds a machine of `hosts.toml` and shows the steps, and `x` removes the selected one
after a question. With `--kiosk` every key that changes something is off.

## Remote display and sensors

The monitor resolves `--on` from `hosts.toml`. The named machine runs `xdis2 events --json`
over the shared private SSH configuration. The monitor renders on the operator's
terminal and resumes the stream with backoff after a disconnect. `--kiosk` hides the
key bar. `--theme gradient` uses a green-to-crimson progress bar. Press `?` to see
the controls and `Esc` to close a log or the key reference.

Each fleet panel shows the agent's available memory and any configured `min_free_mib` floor.
It highlights readings below the floor.

While a monitor is subscribed, the coordinator reads `xsh peers --json` about every five
seconds. A remote fleet host with a matching pin shows xsh reachability. Wide panels
also show the active route when known. `xsh unknown` means the local xsh daemon has no
current authenticated connection to report. The agent's heartbeat determines availability
for scheduling.

For each paired remote fleet host, the coordinator subscribes to `xsh stats` and uses fresh
samples for the fleet panel's machine and GPU readings, even while the agent is offline.
The remote Linux daemon must allow the coordinator to subscribe. A coordinator paired as a
guest needs the `stats` grant. When the stream drops or falls behind, the panel uses agent
telemetry if present. Worker affinity, memory-floor checks, scratch space and custom sensors
continue to use agent readings. The coordinator shares one subscription per peer across all
monitor clients and closes it when the last client leaves.

Put `[[sensor]]` entries in the coordinator's `xdis2.toml`. The coordinator passes each
argument vector to the named agent. Use a path available on that machine.

```toml
[[sensor]]
host = "workstation1"
command = ["/home/operator/.local/bin/read-wall-meter", "--json"]
```

Each command should complete within 800 ms and write one object such as
`{"label":"Wall power","value":147.2,"unit":"W"}`. The agent samples each configured
command once a second. Failed, timed-out or malformed readings are omitted from the
next sample. The coordinator and agent must both support custom sensors.

Readings in watts (`"unit":"W"`) are on the panel's `power` line, beside the processor's own draw
where the agent may read it (on most systems only root can). A graphics card's draw is on its
`gpu` line.

A sensor whose unit is `W` counts as the power of the whole machine in `xdis2 report`, so a meter at the
wall gives the energy that a title took. The coordinator reads `[[sensor]]` entries when it starts. A monitor on the coordinator's own
machine also runs that machine's sensors itself while the stream has none from it, so a new entry
shows the next time the monitor is opened. It does the same for the card's power and the queue
totals when the coordinator or agent is too old to send them.

## Notifications

The coordinator records a `notification` notice when a host has been offline for more
than five minutes or a managed xq queue goes from busy to empty. Queued, running and
paused jobs keep the queue busy, including jobs submitted directly to xq. The ledger
remembers the outage and the busy queues across coordinator restarts. A host that
reconnects raises a `host-online` notice if its outage was told, and can raise a new notice
after a subsequent outage. Queue completion requires
a successful snapshot from xq with group activity, available in the matching xq build.

An `attention` notice says that something needs you, and `attention-over` that it no longer
does. There is one of each for a cause, and the ledger remembers it over a restart. `subject`
names the cause:

| `subject` | Cause |
|---|---|
| `publishing` | A finished file does not fit on its disk. It waits, and everything else goes on. |
| `disk-…` | An output disk has less space than the queued episodes will need, judged by the sizes of published files. |
| `slow-HOST` | For ten minutes a machine encoded at less than 40% of its usual speed in the same episode. Not for one that is paused or has `yield` on. |
| `failures` | Every machine that takes work failed in the same way within an hour. |
| `backup` | The ledger was not copied, or not to the folder you named. |

The monitor and event stream show these notices. To also send them through xq's
notification targets, add `host-offline`, `queue-finished` or `attention` to `[notify] when` in the
coordinator's `xq.toml`. An optional `@HOST` or `@QUEUE` selects a particular subject.
For example, the following sends job notices for `docs`, outages on `workstation1`, and
completion of the `docs` queue.

<!-- not checked: xq.toml belongs to xq -->
```toml
[notify]
to = ["desktop"]
when = ["failed@docs", "succeeded@docs", "host-offline@workstation1", "queue-finished@docs", "attention"]
```

The coordinator records notices before handing them to its background delivery worker.
Webhook and command targets receive the notice JSON, which includes `kind`, `message`,
and `host` or `queue`. Host outage notices also include `since_ms` and `reason`.
Delivery is best effort. The ledger event remains visible if a target fails.

---

[All pages](README.md)
