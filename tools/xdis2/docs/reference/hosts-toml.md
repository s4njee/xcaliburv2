# hosts.toml: the machines

The machines of the fleet and their limits. It is `~/.config/xcalibur/hosts.toml` on the coordinator, or the file that
`XCAL_HOSTS` names. Other tools of the suite read the same file. `xdis2 setup` and `xdis2 fleet add` write it for you.

The coordinator reads it again a moment after you save it. With a mistake in it nothing changes, and `xdis2 fleet` says
what is wrong. A key in `[host.xdis]` that xdis2 does not know, such as a misspelled one, has no effect. The rest of the
file counts, and `xdis2 fleet` and the monitor name the key.

## `[[host]]`

One table for each machine. The one without `ssh` is the machine that the file is on; there is one at most.

| Key | Default | Meaning |
|---|---|---|
| `name` | required | 1 to 32 letters, digits, `-`, `_` and `.` |
| `ssh` | this machine | What you type after `ssh`: a name from your ssh configuration, or `me@192.168.1.5` |
| `roles` | none | `["xdis"]` puts the machine in xdis2's fleet |
| `ssh_options` | none | A table with options for ssh, such as `{ Port = 2222 }` |
| `slots` | | For other tools, and for xdis2 when `[host.xdis]` has no `slots` |
| `groups` | none | For other tools |
| `transport` | `"auto"` | `"xsh"` reaches the machine through a paired [xsh](../../../xsh/README.md). With `"auto"` and `"ssh"`, xdis2 uses ssh |
| `address`, `port` | | Where that xsh is reached |

## `[host.xdis]`

What xdis2 may do on the machine above it. Each key belongs to the last `[[host]]` before it.

The last column says when a change in the file counts. **At once**: for running chunks too. **Next chunk**: running
chunks finish as they are. **Reconnect**: the coordinator connects again, and running chunks carry on.

| Key | Default | Meaning | Counts |
|---|---|---|---|
| `slots` | `2` | 0 to 32. How many chunks it encodes at once | Next chunk |
| `min_free_mib` | `2048` | No new chunk starts when less memory than this, in MiB, would stay free | Next chunk |
| `cores` | all | How many cores it may use: `6`, `"-2"` (all but two), `"leave-threads=4"`, `"fast"` or `"slow"` (on a processor with two kinds) | At once |
| `cpus` | | Or the exact logical CPUs, as a list: `[0, 1, 2, 3]`. Not together with `cores` | At once |
| `cpu` | no limit | `"50%"`: the most that all tasks together use of the processor | At once |
| `yield` | `false` | `true`: tasks have the lowest priority, so that your programs go first | At once |
| `lp` | the profile's | 1 to 6. The encoder's level of parallelism on this machine. The made file is the same | Next chunk |
| `max_temp` | no limit | 30 to 120, in °C. It gets less of its processor while it is hotter | At once |
| `max_watts` | no limit | The same for the power that it draws | At once |
| `scratch` | `~/.cache` | The folder for work files. Use a fast disk. On the coordinator the default is [`coordinator_scratch`](xdis2-toml.md#fleet) | When its work in the old folder is done; the coordinator's own when it starts again |
| `min_scratch_free_mib` | `4096` | Whole sources that no job needs are deleted while less than this is free, or would be after the copies on their way | At once |
| `library` | none | The folder of your sources, when the machine can read them itself under this same path. Nothing is copied to it then | Next chunk |
| `staging` | `"pieces"`, or `"whole"` with `library` | Whether it gets a piece of the source for each chunk, or the whole file | Next chunk |
| `bandwidth` | no limit | `"50M"`: the most that copies to it take a second, and those from it. At least `"64K"` | At once |
| `peer` | none | The ssh address where other workers can copy whole sources from this one, such as `"me@192.168.1.5"` | Next copy |
| `optional` | `false` | `true`: nobody is told when it goes offline | At once |
| `time_zone` | the machine's | Such as `"Europe/Berlin"`, for the schedule below | At once |
| `agent` | copied there by the coordinator | The path of the program on the worker. `fleet add` writes it | Reconnect |
| `runtime` | `~/.local/share/xdis-runtime` | The folder of the runtime there | Reconnect |
| `xs` | `"xs-rs"` | The program that receives files there. xdis2 itself can do it: give the same path as for `agent` | Reconnect |
| `monitor` | `["xdis2"]` | How [`monitor --on`](../guides/monitor.md#from-another-computer) starts xdis2 on this machine, as a list. It is read on the computer that you sit at | Next `monitor --on` |
| `keepalive` | none | A command that the coordinator keeps running while the machine is in the fleet, as a list. It keeps a WSL2 machine from stopping | Reconnect |

`xdis2 fleet set` and `xdis2 fleet slots` change some of these without the file. Such a change goes on top of the file
until `xdis2 fleet reset`.

## `[[host.xdis.schedule]]`

Other settings at some hours. The table can be there several times; where two overlap, the later one counts.

| Key | Default | Meaning |
|---|---|---|
| `days` | `"daily"` | The days on which it starts: `"mon-fri"`, `"sat,sun"` |
| `from`, `to` | `"00:00"` | The hours, in the machine's time. When `to` is not later than `from`, it ends on the next day |
| `slots`, `min_free_mib`, `cores`, `cpu`, `yield`, `bandwidth` | unchanged | At least one of them, as above |

```toml
[[host.xdis.schedule]]
days = "mon-fri"
from = "09:00"
to = "18:00"
slots = 2
yield = true
```

## `[host.xdis.busy]`

What the machine does while somebody uses it. Linux only; under WSL2 the programs of Windows are not seen.

| Key | Default | Meaning |
|---|---|---|
| `others` | `25` | It steps back when other programs use this much of the processor, in percent |
| `programs` | none | And when one of these runs: `["blender"]`. Steam games and gamescope always count |
| `quiet` | `"10m"` | It goes back to normal after this time without them |
| `pause` | `false` | `true` pauses its chunks, which keep their memory |
| `slots`, `min_free_mib`, `cores`, `cpu`, `yield`, `bandwidth` | unchanged | What changes. One of them, or `pause`, is needed |

```toml
[host.xdis.busy]
programs = ["blender"]
cores = 4
```

## A whole example

A desktop that leads the fleet, a server, and a Windows computer with WSL2. Windows stops WSL2 when nothing uses it. The `keepalive`
line logs in to Windows itself, here under the ssh name `workstation1-windows`, and runs a command in WSL2 that never
ends.

```toml
[[host]]
name = "main"
roles = ["xdis"]

[host.xdis]
slots = 4
min_free_mib = 8192
cores = "-2"
yield = true

[host.xdis.busy]
pause = true

[[host]]
name = "server"
ssh = "server"
roles = ["xdis"]

[host.xdis]
slots = 6
min_free_mib = 4096
scratch = "/fast-disk"
agent = "~/.local/bin/xdis2"
xs = "~/.local/bin/xdis2"
max_temp = 85

[[host]]
name = "workstation1"
ssh = "workstation1"
roles = ["xdis"]

[host.xdis]
slots = 5
min_free_mib = 6144
agent = "~/.local/bin/xdis2"
xs = "~/.local/bin/xdis2"
optional = true
keepalive = ["ssh", "workstation1-windows", "wsl.exe", "--", "sleep", "infinity"]

[[host.xdis.schedule]]
days = "mon-fri"
from = "09:00"
to = "18:00"
slots = 2
```

---

[All pages](../README.md)
