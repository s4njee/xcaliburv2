# Events for scripts

`xdis2 events --json` writes everything that happens in the fleet, as it happens: one JSON object on each line, until you
stop it. The monitor reads the same stream.

```bash
xdis2 events --json
```

To go on where you stopped, give the last number that you have read:

```bash
xdis2 events --json --since 1248
```

For one question at a time, `--json` of `queue`, `queue show`, `job list`, `job show`, `fleet`, `report` and `verify` is
simpler. If you only want a message when a queue is done, see [Notifications](../guides/monitor.md#notifications).

## What a script may rely on

- Every line is one JSON object with `event`, `seq` and `at_ms`, and an update has a `kind`. The first line is a snapshot.
- `seq` only grows, but not by one each time.
- A `notice` is kept, and you get each one once when you go on from the last `seq` that you have read. The others say how
  things are now: when several changes come close together, you may only see the last.
- Paths are text. One that is not UTF-8 is a list of its bytes instead.
- xdis2 is in development, so kinds and fields may still be added. Ignore those that you do not know.

## Two examples

They need Python 3 and nothing else. This one says when an episode is finished or has failed:

```python
import json, sys

failed = set()
for line in sys.stdin:
    event = json.loads(line)
    if event.get("kind") == "notice" and event["category"] == "job":
        if event["body"].get("state") == "published":
            print("Finished:", event["body"].get("path"), flush=True)
    elif event.get("kind") == "job":
        job = event["job"]
        if job["state"] == "failed" and job["id"] not in failed:
            print("Failed:", job["title"], job.get("episode"), job["error"], flush=True)
            failed.add(job["id"])
        elif job["state"] != "failed":
            failed.discard(job["id"])
```

Save it as `finished.py`, and start it with `xdis2 events --json | python3 finished.py`.

This one keeps every notice in a file, `notices.ndjson`. Start it again after a break, and it goes on where it stopped:

```python
import json, pathlib, subprocess

path = pathlib.Path("notices.ndjson")
lines = path.read_text().splitlines() if path.exists() else []
last = json.loads(lines[-1])["seq"] if lines else 0

command = ["xdis2", "events", "--json", "--since", str(last)]
events = subprocess.Popen(command, stdout=subprocess.PIPE, text=True)
with path.open("a") as file:
    for line in events.stdout:
        event = json.loads(line)
        if event["event"] == "snapshot" and event["replay_after"] is None:
            print("Some notices since", last, "are no longer there")
        elif event.get("kind") == "notice":
            file.write(line)
            file.flush()
```

xdis2 keeps the last 10,000 events, so do not wait for weeks.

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
| `job` | `job` contains its identity, queue order, xq state, frames, measured fps, optional ETA, task states and per-host source preparation. `oversize` is there when the job comes out much larger than its title's others, and says how many times. Tasks and live transfers include progress where available. A shared transfer reports the whole batch. |
| `job_removed` | The numeric `job` leaves the active projection. |
| `progress` | Update the job in `progress.id` with current frames, fps, ETA, transfer counters and the progress values of changed tasks. |
| `host` | `host` contains capabilities, limits, slots and the latest telemetry. `min_free_mib` is the configured memory floor used with the agent's `mem_available_mib`. `cores` and `yield` are the choice of cores and the priority in force, `cpu` is the limit of the processor in percent, if there is one, `share` says what holds tasks to it (`by`, and `why` it is not a control group), `held` is there while heat or power lowers it, and `bandwidth` is the limit of copies, if there is one. For each live change, `normal_…` has the value in `hosts.toml`, and `timers` says when (Unix milliseconds) a setting goes back to its earlier value. `paused` has the start of a pause, the chunks that wait, the memory they are expected to hold and when they are given back. `settling_seconds` is the time until no more chunks run than there are slots, and `idle` lists why slots are free. `leaving` is there while a machine leaves the fleet, with the `chunks` that still run and the `episodes` collected there. Optional `xsh` carries the coordinator's paired-peer reachability and path. |
| `host_removed` | The machine `name` has left the fleet. |
| `notes` | `notes` replaces the list of things that need the owner's eye, such as a mistake in `hosts.toml`. |
| `stats` | Replace the telemetry for the named `host` with `stats`, including any custom sensor readings. |
| `xq` | The `available` Boolean reports whether the coordinator can read xq. |
| `published_today` | `totals` replaces the snapshot's local-day publication totals. |
| `notice` | A ledger event with `category`, optional numeric `job` and `body`. Categories include job, task, host, setting, transfer, source cache, notification and log entries. These describe what happened without changing the projection. |

### One record of each kind

These are shortened: real ones have more fields.

```json
{"event":"snapshot","seq":1240,"at_ms":1798184660977,"replay_after":null,"state":{"xq_available":true,"queues":{},"jobs":[],"hosts":{},"today":{"jobs":0,"input_bytes":0,"output_bytes":0}},"recent":[]}
{"event":"update","seq":1241,"at_ms":1798184661404,"kind":"queue","queue":{"name":"tv","paused":null,"slots":1,"open":1,"waiting":3,"done":0,"titles":["My Show"],"remaining_frames":136800,"eta_seconds":5400}}
{"event":"update","seq":1242,"at_ms":1798184661404,"kind":"job","job":{"id":12,"title":"My Show","episode":"S01E02","queue":"tv","state":"open","error":null,"verified":0,"chunks":18,"frames":0,"total_frames":34200,"fps":0.0,"tasks":[{"id":81,"ordinal":0,"kind":"encode","state":"planned","host":null,"progress":null}]}}
{"event":"update","seq":1243,"at_ms":1798184662799,"kind":"notice","category":"task","job":12,"body":{"host":"laptop","state":"leased","task":81,"epoch":1}}
{"event":"update","seq":1244,"at_ms":1798184665063,"kind":"stats","host":"laptop","stats":{"mem_available_mib":22090,"scratch_free_bytes":344871231488}}
{"event":"update","seq":1245,"at_ms":1798184665086,"kind":"progress","progress":{"id":12,"frames":200,"fps":25.0,"eta_seconds":1360,"tasks":[{"task":81,"progress":{"frames":200,"fps":25.0}}],"transfers":[]}}
{"event":"update","seq":1246,"at_ms":1798184671346,"kind":"host","host":{"name":"laptop","online":true,"draining":false,"slots":1,"running":1,"min_free_mib":2048,"cores":"all","yield":false}}
{"event":"update","seq":1247,"at_ms":1798184671800,"kind":"notes","notes":["hosts.toml: `slot` in [host.xdis] of laptop means nothing to xdis2; is it `slots`?"]}
{"event":"update","seq":1248,"at_ms":1798184671900,"kind":"xq","available":false}
{"event":"update","seq":1249,"at_ms":1798184672575,"kind":"notice","category":"job","job":12,"body":{"path":"/srv/media/My Show/My Show - S01E02.mkv","state":"published"}}
{"event":"update","seq":1250,"at_ms":1798184672605,"kind":"job_removed","job":12}
{"event":"update","seq":1251,"at_ms":1798184672605,"kind":"published_today","totals":{"jobs":1,"input_bytes":5368709120,"output_bytes":1181116006}}
{"event":"update","seq":1252,"at_ms":1798184680000,"kind":"host_removed","name":"laptop"}
{"event":"update","seq":1253,"at_ms":1798213472605,"kind":"queue_removed","name":"tv"}
```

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

## Notices of what needs you

The ledger records these as `notice` events of the category `notification`. xq can [send them on](../guides/monitor.md#notifications).

| `kind` | When |
|---|---|
| `host-offline` | A machine has been away for more than five minutes. With `host`, `since_ms` and `reason` |
| `host-online` | It is back, if its absence was told |
| `queue-finished` | A `queue` of xq went from busy to empty. Jobs that wait or are paused keep it busy |
| `attention` | Something needs you. `subject` names the cause |
| `attention-over` | It no longer does |

There is one `attention` and one `attention-over` for each cause, also when the coordinator restarts in between:

| `subject` | Cause |
|---|---|
| `publishing` | A finished file does not fit on its disk. It waits, and everything else goes on |
| `disk-…` | An output disk has less space than the queued episodes will need, judged by the sizes of published files |
| `slow-HOST` | For ten minutes a machine encoded at less than 40 % of its usual speed in the same episode. Not for one that is paused or has `yield` on |
| `failures` | Every machine that takes work failed in the same way within an hour |
| `backup` | The ledger was not copied, or not to the folder you named |

Targets of xq that are web addresses or commands get the JSON of the notice, with `kind`, `message`, and `host` or `queue`.

---

[All pages](../README.md)
