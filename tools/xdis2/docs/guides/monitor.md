# The monitor

```bash
xdis2 monitor
```

It shows the whole fleet and lets you change it. `q` leaves, and the encodes go on. It needs a terminal of at least 28
rows for everything; on a small one, [parts give way](#in-a-small-terminal).

<img src="../../assets/monitor.svg" alt="The monitor with its four parts: queues at the top, encodes and the log in the middle, and a panel for each machine" width="100%">

<sub>Drawn by the program from an invented fleet.</sub>

Do you only want a message when a season is done? Go to [Notifications](#notifications).

## The four parts

### Queues

Each queue has two lines. The first has its state, how many episodes are open, waiting and done, and when it will be
finished. The second has the encoded frames out of all, and the size of the sources so far with the size of the files
made from them. `≈` means that unfinished episodes are in these numbers. A queue disappears 8 hours after its last file.

### Encodes

The episodes that run now, and those you paused. The first bar is the progress. The second one is made of the chunks:
green when checked, crimson while they encode. Waiting, finished and failed episodes are in `xdis2 queue`.

### Log

What just happened, the newest at the bottom.

### Fleet

A panel for each machine:

- **a bar for each logical CPU.** Dim numbers are those that xdis2 may not use. With little room the bars become dashes,
  then one average.
- **temperatures, the graphics card and the power**, where the machine has such sensors. `—` means that it has none.
- **memory**, with the amount that stays free for you. It is highlighted when less is free.
- **network, disk and scratch folder.**
- **why it does less than it could:** paused, stepped back because somebody uses it, held back by heat, or the reason
  for a free slot.

## Keys

| Key | |
|---|---|
| `Tab`, `Shift-Tab` | The next or last part |
| `↑` `↓` | Select a queue, an episode or a machine; scroll the log |
| `←` `→` | Select a machine |
| `Enter` | Open the settings of the machine: slots, cores, share of the processor, yield, memory |
| `+` `-` | More or fewer slots |
| `Space` | Pause the machine, or let it go on |
| `d` | Drain it, or let it go on |
| `z` | Take back the last change of a machine |
| `a` | Add a machine that is in `hosts.toml` for other tools |
| `x` | Remove the machine from the fleet, after a question |
| `p` | Pause the queue or the episode, or let it go on |
| `K` | Stop the episode |
| `l` | Open the log of the episode |
| `?` | Show the keys. `Esc` closes |
| `q` | Leave |

In the settings of a machine, `←` and `→` change a value, and leaving the line applies it. What each setting does is in
[Use a machine while it encodes](limits.md).

<img src="../../assets/monitor-settings.svg" alt="The settings of a machine over the monitor: slots is being changed from 6 to 7, with cores, cpu, yield and min-free below it" width="100%">

## In a small terminal

This one has 80 columns and 40 rows. The parts are below each other, and each core is a dash instead of a bar:

<img src="../../assets/monitor-small.svg" alt="The monitor with 80 columns: queues, encodes, the log and the fleet below each other" width="75%">

## From another computer

```bash
xdis2 monitor --on main
```

`main` is the coordinator's name in the `hosts.toml` of the computer that you sit at. It is reached over ssh, and needs
xdis2 there. After a lost connection the monitor tries again by itself.

`--kiosk` is for a screen on the wall: nobody can change anything, and the line with the keys is hidden.

## Record and look again

```bash
xdis2 events --json > fleet.ndjson
```

Stop it with Ctrl-C. This shows how the fleet was at the end of the recording:

```bash
xdis2 monitor --replay fleet.ndjson
```

## Notifications

xq sends them. To see a message on your desktop when a queue is done or something needs you, write this into
`~/.config/xcalibur/xq.toml` on the coordinator:

<!-- not checked: xq.toml belongs to xq -->
```toml
[notify]
to = ["desktop"]
when = ["queue-finished", "attention", "host-offline"]
```

| Name | When |
|---|---|
| `queue-finished` | A queue has nothing left to do |
| `attention` | Something needs you, see below |
| `host-offline` | A machine has been away for five minutes. Not for one with [`optional`](machines.md#a-machine-that-is-often-off) |
| `failed`, `succeeded` | An episode ended |

`@` keeps one to a queue or machine: `queue-finished@tv`, `host-offline@workstation1`. Messages can also go to a web
address or a command of yours; [xq](../../../xq/README.md) says how. A message that cannot be sent is not sent again,
but it stays in the monitor's log.

`attention` tells you once when one of these begins, and the monitor when it is over:

- A finished file does not fit on its disk. It waits, and everything else goes on.
- A disk has less room than the queued episodes will need.
- A machine encodes at less than 40 % of its usual speed for ten minutes.
- All machines fail in the same way.
- The [ledger](coordinator.md#the-ledger) could not be copied.

## Add a power meter or another sensor

A command of yours that prints one reading can be shown on a machine's panel. In `xdis2.toml`:

```toml
[[sensor]]
host = "workstation1"
command = ["/opt/meter/read-meter", "--json"]
```

It runs on that machine once a second and must answer within 800 ms:

```json
{"label":"Wall power","value":147.2,"unit":"W"}
```

A reading in `W` counts as the power of the whole machine, also for [`xdis2 report`](library.md#what-did-it-cost) and
`max_watts`. One in `°C` counts for `max_temp`. Restart the coordinator after you add a sensor.

Machines that are paired over [xsh](../../../xsh/README.md) also show how they are reached, and keep their readings while
xdis2 is not connected there.

---

Next: [Titles and names](titles.md) · [Events for scripts](../reference/events.md) · [All pages](../README.md)
