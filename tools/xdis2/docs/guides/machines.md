# Add, change and remove machines

One computer is the **coordinator**. It has your videos and the output folder. The others are **workers**. You need a
worker that:

- runs Linux, or Linux in WSL2 on Windows, on the same type of processor as the coordinator (for example, x86-64)
- lets you in over ssh with a key: `ssh workstation1 true` must work without a question
- has VapourSynth's `vspipe` installed, and a fast disk with some room

You need no server, open port or shared folder there.

This is what each of them has. Everything goes through ssh, and the coordinator starts every connection:

```mermaid
flowchart LR
  subgraph main["main, the coordinator"]
    V["your videos<br>(only read)"]
    O["output folder"]
    H["hosts.toml<br>xdis2.toml"]
    L[("ledger")]
    S1["scratch folder:<br>finished chunks,<br>audio, subtitles"]
  end
  subgraph work["workstation1, a worker"]
    R["xdis2 and<br>the runtime"]
    S2["scratch folder:<br>pieces of sources,<br>its own chunks"]
  end
  V -->|"pieces"| S2
  S2 -->|"checked chunks"| S1
  S1 -->|"joined file"| O
```

The coordinator has xdis2, the runtime and pieces too, when it encodes itself. With
[`mux_host`](../reference/xdis2-toml.md#fleet), another machine collects the chunks and joins them. When a worker is
lost, its unfinished chunks go to the others. The [paths of all this](../reference/files.md) are in the reference.

## Add the first machines

On the coordinator, with the [runtime](../install.md#2-install-the-runtime) in place:

```bash
xdis2 setup
```

It asks for a name, the number of slots, a work folder and a quality, and writes the two settings files. Then it checks
this machine and adds the workers that you name. What is set already stays, so you can run it again.

## Add one more

```bash
xdis2 fleet add workstation1
```

The name is what you type after `ssh`. If that is something else, say so: `--ssh me@192.168.1.5`. The command does these
steps, and prints one line for each:

1. It looks at the processor, the memory and the disks, and proposes settings. Your own go in with `--slots`,
   `--min-free` and `--scratch`.
2. It copies this xdis2 to `~/.local/bin/xdis2` there.
3. It copies the runtime, if the machine has none or another one.
4. It copies a small file there and back, and encodes two seconds of video.
5. It writes the machine into `hosts.toml`, and the coordinator takes it up a moment later.

Step 5 happens only when all others worked. If one fails, it says which. Repair it and run the command again; finished
copies are not made twice.

A fleet needs no more than this. The rest of the page is for special cases.

## Write hosts.toml by hand

`~/.config/xcalibur/hosts.toml` lists the machines. The one without `ssh` is the coordinator:

```toml
[[host]]
name = "main"
roles = ["xdis"]

[host.xdis]
slots = 4
min_free_mib = 6000

[[host]]
name = "workstation1"
ssh = "workstation1"
roles = ["xdis"]

[host.xdis]
slots = 4
min_free_mib = 4500
scratch = "/fast-disk"
agent = "~/.local/bin/xdis2"
xs = "~/.local/bin/xdis2"
```

A change counts a moment after you save the file. With a mistake in it nothing changes, and `xdis2 fleet` says what is
wrong. To see the answer at once, use:

```bash
xdis2 fleet reload
```

Every key is in [hosts.toml](../reference/hosts-toml.md).

## Check the machines

```bash
xdis2 doctor
```

It connects to every machine, compares the tools, copies a file there and back and encodes two seconds. A line that says
`failed` also says why. `xdis2 doctor workstation1` checks one.

<!-- made by a test: doctor -->
```text
workstation1
  reachable ok · Linux x86_64
  agent ok · 0.1.0+03e550162cac662a5afd28b36c2ddfa0 (x86_64-linux)
  runtime ok · a0a4849a1334d941
  FFmpeg ok · n8.0
  scratch ok · 753016750080 bytes free at /fast-disk/xdis2
  push ok · 48211 checked bytes
  encode ok · 100 checked AV1 frames
  pull ok · 90536 verified bytes and 100 AV1 frames
workstation2
  reachable failed · ssh: connect to host workstation2 port 22: No route to host
```

What to do about each line is in [doctor says failed](../troubleshooting.md#doctor-says-failed).

## Update xdis2 on all machines

All machines need the same build. Install the new one on the coordinator, restart the coordinator, and send it out:

```bash
xdis2 fleet upgrade
```

It also copies the runtime where that is another one. Chunks that run carry on under the old program. To go back:

```bash
xdis2 fleet upgrade --rollback
```

That exchanges the program with the one of before the last upgrade. It does not change the runtime.

## Remove a machine

```bash
xdis2 fleet remove workstation1
```

Its running chunks finish first. Then xdis2 deletes what it made in the scratch folder there, and takes the machine out
of `hosts.toml`. No work is lost: other machines do the rest.

- `--now` stops its chunks, and other machines start them again.
- `--keep-files` deletes nothing.

The program and the runtime stay on the machine. To delete them too, once it has left the fleet, run this there:

```bash
rm -r ~/.local/bin/xdis2 ~/.local/share/xdis-runtime ~/.local/share/.xdis-runtime.versions
```

## Special cases

### A machine that is often off

`optional = true` in its `[host.xdis]`. Then nobody is told when it goes offline. Its unfinished chunks go to other
machines in any case.

### A machine that sees your videos itself

If it has the folder of your sources mounted under the **same path** as the coordinator, name that folder:

```toml
[host.xdis]
library = "/media/rips"
```

Nothing is copied to it then.

### Pieces or whole sources

Without `library`, a machine gets only the part of the source that belongs to its next chunk, about 4 % more than the
chunk itself. Interlaced sources, files with misread timestamps and titles with a script of your own are sent whole.
`staging = "whole"` always sends the whole file. That can help when the coordinator's disk is slow and the network is
fast, because the file is read once for each machine.

### A slow network

`bandwidth = "50M"` limits the copies to a machine and from it, in bytes a second. For now only:

```bash
xdis2 fleet set workstation1 bandwidth=10M --for 2h
```

### Copies from one worker to another

Where machines get whole sources, one worker can give them to the others, so that the coordinator sends each one once.
Name the ssh address under which the others reach it:

```toml
[host.xdis]
peer = "me@192.168.1.5"
```

`ssh me@192.168.1.5 true` must work on each of the others without a question. Run it there once, by hand. When such a
copy fails, the source comes from the coordinator.

### Windows

xdis2 runs in WSL2, which you reach over ssh like any Linux machine. Windows stops WSL2 when nothing uses it; the
[example with `keepalive`](../reference/hosts-toml.md#a-whole-example) prevents that. Keep some memory for Windows with
`min_free_mib`, or with a limit in `.wslconfig`.

---

Next: [Use a machine while it encodes](limits.md) · [All pages](../README.md)
