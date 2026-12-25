# Queues and watch folders

Every title you add goes into a queue. All queues share the same machines. You need more than one only when some work
should go first, use other settings, or stay off some machines.

```bash
xdis2 add -q tv -o /media/encodes/My-Show "/media/rips/My Show/Season 01"
```

Without `-q` a title goes to the queue `default`. A queue that does not exist yet is made.

**Two programs do this together.** [xq](../../../xq/README.md), the job queue of the suite, decides which episode starts
next. xdis2 shares out the chunks of the episodes that have started. You use the commands of xdis2 for both.

## See what is there

```bash
xdis2 queue
```

That lists all queues. `xdis2 queue show tv` lists the episodes of one, with their job numbers, and
[`xdis2 monitor`](monitor.md) shows them live.

## Two queues, one more important

You encode series all day, and a film now and then should not wait for them:

```bash
xdis2 queue new films --priority 1 --profile film
```

As long as a film has chunks to give out, all free slots go to it. Chunks of a series that run already finish first.

To let both advance together, give them the same priority and different weights. Here films get about three slots for
each one that `tv` gets:

```bash
xdis2 queue set films priority=0 weight=3
```

A queue can keep to some machines:

```bash
xdis2 queue set tv hosts=main,workstation1
```

## How many episodes at once?

- **`open`** is how many episodes of a queue are in progress. With 1, the machines wait at the end of each episode, while
  its last chunks finish. With 3, one is being joined, one encodes and one fills free slots.
- **`prepare_ahead`** is how many more are indexed before their turn, so that nobody waits for it later.

```bash
xdis2 queue set tv open=3 prepare_ahead=1
```

A higher `open` starts more episodes, and does not make them faster. The first one finishes later.

You can write these settings into [xdis2.toml](../reference/xdis2-toml.md#queuename) too, but there they count only when
the queue is made.

## Change the order

`xdis2 job list` shows the job numbers. Then:

```bash
xdis2 job move 7 --before 4
```

That works for episodes that have not started, within one queue. For a whole title, give a priority when you add it. The
higher number starts first:

```bash
xdis2 add -q tv --priority 5 -o /media/encodes/My-Show "/media/rips/My Show/Season 02"
```

## Start later

```bash
xdis2 add -q tv --at 22:00 -o /media/encodes/My-Show "/media/rips/My Show/Season 02"
```

`--at` also takes a delay, such as `2h`. `--after` waits until other jobs of xq have succeeded. To encode only at some
hours, give the machines a [schedule](limits.md#other-settings-at-some-hours) instead.

## Pause, stop and try again

| You want to | Command | What happens |
|---|---|---|
| Hold a queue | `xdis2 queue pause tv` | Running chunks finish. Nothing new starts until `queue resume` |
| Hold one episode | `xdis2 job pause 3` | The same for this episode, until `job resume` |
| End one episode | `xdis2 job stop 3` | Its running chunks end now. Checked chunks are kept |
| Go on with it, or try a failed one again | `xdis2 job retry 3` | It starts with the chunks that are checked |
| See why it failed | `xdis2 job log 3` | The end of its log. `xdis2 job show 3` has every chunk |
| Give the file another name | `xdis2 job rename 3 My.Show.S01E03.mkv` | Not while it is encoded; stop it first |

To free a machine and not an episode, see [Use a machine while it encodes](limits.md).

## Remove a queue

```bash
xdis2 queue rm films
```

This is refused while the queue still has jobs.

## Queue new files by themselves

Name a folder in `~/.config/xcalibur/xdis2.toml`, and where its files go:

```toml
[[watch]]
folder = "/media/incoming"
output = "/media/encodes"
queue = "tv"
profile = "tv"

[profile.tv]
video = { crf = 23 }
```

```bash
xdis2 watch
```

It looks once a minute, and queues a file that has not changed for two minutes, so a file that is still being copied is
left alone. `--every` and `--settle` change these times.

- The output must be outside the watched folder. Otherwise finished files would be encoded again, so it is refused.
- A file that cannot be encoded is reported once, and again when the file or the settings change.
- With `recipe = "~/recipes/show.toml"` in place of `folder` and `output`, the recipe's own input is watched.
- `xdis2 watch --once` looks one time, for a timer of your own.

To keep it running without a terminal, install the [service](coordinator.md#start-it-with-your-session) after you have
named a folder.

---

Next: [The monitor](monitor.md) · [All pages](../README.md)
