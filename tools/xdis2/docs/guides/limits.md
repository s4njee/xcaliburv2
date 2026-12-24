# Use a machine while it encodes

xdis2 takes what a machine has. You can take back as much as you want, at once or by rules.

| You want | Command | Encodes that run |
|---|---|---|
| The whole machine this second | `xdis2 fleet pause workstation1` | Freeze, and keep their memory |
| The whole machine soon, with its memory | `xdis2 fleet drain workstation1` | Finish their chunk |
| Your programs to go first | `xdis2 fleet set workstation1 yield=on` | Go on, at the lowest priority |
| Some cores for yourself | `xdis2 fleet set workstation1 cores=-2` | Move to the other cores |
| Less heat and noise | `xdis2 fleet set workstation1 cpu=50%` | Go on, slower |
| More free memory | `xdis2 fleet set workstation1 min-free=8G` | Finish their chunk |
| Fewer encodes | `xdis2 fleet slots workstation1=2` | Finish their chunk |

For normal work on a machine, two of them together are a good start:

```bash
xdis2 fleet set workstation1 yield=on cores=-2
```

**To go back:** `xdis2 fleet resume workstation1` ends a pause or drain. `xdis2 fleet reset workstation1` takes back the
others, so that the values in `hosts.toml` count again.

**For a while:** add `--for 2h` or `--until 18:00`. The earlier value then returns by itself.

**For all machines:** write `all` in place of a name.

**At once:** where running chunks finish first, `--now` gives them back instead. They start again on another machine.

`xdis2 fleet` prints what counts now, and what it would be normally.

## Pause or drain

A **paused** chunk continues at the same frame, so nothing is lost. But it keeps its memory, up to about 3.5 GiB. If a
game needs that memory, use `drain`, or fewer slots. While a machine is paused, its chunks wait for it, and so may the
episode. With `--give-back 30m` other machines get them after that time.

A **draining** machine finishes its chunks, which takes some minutes, and gets no new ones.

## How many slots?

A slot is one chunk at a time. One encode does not fill a large processor, so several run together. `fleet add` proposes
one slot for every 6 threads, as far as the memory allows. To measure what is best, run this while a long title encodes:

```bash
xdis2 fleet tune workstation1
```

It tries one slot fewer, the present number and one more, each for three minutes in which nothing else disturbs it. Then
it shows the speed, the free memory and the temperature, and recommends the fewest slots within 5 % of the fastest. The
number stays as it was, unless you add `--apply`.

`lp` in a machine's `[host.xdis]` gives each encode there more or fewer threads. The made file is the same. Fewer slots
with a higher `lp` need less memory.

## Other settings at some hours

In `hosts.toml`, under the machine's `[host.xdis]`:

```toml
[[host.xdis.schedule]]
days = "mon-fri"
from = "09:00"
to = "18:00"
slots = 2
yield = true
```

Outside these hours the other values count. Fewer slots let running chunks finish, and `slots = 0` starts no new ones.
Over midnight, `days` are those on which it starts. `xdis2 fleet` shows what comes next, such as `from 18:00: slots 6`.
All keys are in [hosts.toml](../reference/hosts-toml.md#hostxdisschedule).

## Step back by itself

A Linux machine can notice that you use it:

```toml
[host.xdis.busy]
cores = 4
programs = ["blender"]
```

It steps back when other programs use a quarter of the processor for a while, or when one of the named programs runs.
Steam games count without a name. Ten minutes after the last sign of them it goes back to normal.

- `cores`, `cpu`, `yield` and `pause = true` work at once. Fewer `slots` let running chunks finish.
- Encodes are not counted as other programs, and short peaks do not matter.
- It only ever takes less than the machine would get without it.
- `xdis2 fleet` and the monitor say why a machine has stepped back.
- `xdis2 fleet resume workstation1` makes it go on anyway, until it has been quiet for a while.

In WSL2 only Linux programs are seen, not those of Windows.

## Heat and power

```toml
[host.xdis]
max_temp = 85
max_watts = 300
```

While the machine is hotter, or draws more, it gets less of its processor, and slowly more again afterwards. For all
machines together, put a limit into [xdis2.toml](../reference/xdis2-toml.md#fleet):

```toml
[fleet]
max_watts = 900
```

The power then goes where it makes the most frames. A machine without a reading of its temperature or power cannot be
held to these limits, and `xdis2 fleet` says so. A [meter at the wall](../reference/xdis2-toml.md#sensor) gives the best
reading.

`cpu`, `max_temp` and `max_watts` hold the tasks in a control group of Linux, where that is allowed. On a worker, this
needs one command, once:

```bash
loginctl enable-linger
```

Without it, xdis2 uses fewer cores for the same effect. `xdis2 fleet` says which of the two it does.

## Which setting counts?

From the weakest to the strongest:

1. the machine's `[host.xdis]` in `hosts.toml`
2. its schedule, during those hours
3. `[host.xdis.busy]`, while somebody uses the machine
4. your command, until `fleet reset` or until its time is over
5. the limits of heat and power, which nothing raises

[Architecture](../../ARCHITECTURE.md#changing-the-fleet-while-it-runs) has this as a picture.

---

Next: [Queues and watch folders](queues.md) · [All pages](../README.md)
