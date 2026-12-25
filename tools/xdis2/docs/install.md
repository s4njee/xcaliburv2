# Install, update and remove

> [!IMPORTANT]
> **You cannot finish this page yet.** Step 2 needs a folder of encoding tools that nothing downloads for you. If you do
> not have it, stop there. [Status](../README.md#status) says what is planned.

## What you need

**The coordinator**, the computer with your videos:

- Linux on a 64-bit processor. WSL2 on Windows counts as Linux.
- [Rust](https://rustup.rs), to build the programs. The right version is fetched by itself.
- VapourSynth, with its program `vspipe`.
- Tesseract, only if you want picture subtitles turned into text.
- A fast disk with room for a few of your source files.

**Each worker**, if you have any:

- Linux on the same type of processor as the coordinator, for example x86-64.
- ssh from the coordinator with a key: `ssh workstation1 true` must work without a question.
- VapourSynth, with `vspipe`.
- Some room on a fast disk. Interlaced sources are sent whole, so allow about four of them.

Memory: about 1.6 GB for each chunk that is encoded at the same time, or 3.5 GB when it is deinterlaced.

macOS and Windows itself cannot encode. You need no root rights, except to install packages of your system.

## 1. Build and install the programs

In the top folder of this repository, on the coordinator:

```bash
cargo build --release --locked -p xdis-cli -p xq
```

```bash
install -m755 target/release/xdis2 target/release/xq ~/.local/bin/
```

`xq` is the job queue that xdis2 uses. Check that your terminal finds both:

```bash
xdis2 --version
```

If the command is not found, `~/.local/bin` is not in your `PATH`.

## 2. Install the runtime

The **runtime** is one folder with FFmpeg, the encoder SVT-AV1, the filters and the subtitle reader. All machines need
the very same one: pieces of one film from two different encoders would not match. xdis2 compares it by a fingerprint
over all its files, and a machine with another one gets no work.

```bash
xdis2 runtime build
```

**This is the step that fails for a new user.** It packs tools that must already be in `~/.local/share/xdis-war`. It
checks them against a list of checksums in the program, and puts the result into `~/.local/share/xdis-runtime`.

You need to do this only on the coordinator. `fleet add` and `fleet upgrade` copy the runtime to the workers, and
`xdis2 runtime push workstation1` copies it alone. `xdis2 runtime manifest` lists its files and prints the fingerprint.
To pack other versions of the tools, write a new list of checksums with `xdis2 runtime pin`, and give it to
`runtime build` with `--pins`.

## 3. Set it up

```bash
xdis2 setup
```

It asks for a name, the number of slots, a work folder, a quality and the names of your workers. Then it checks
everything with two seconds of video. [Add, change and remove machines](guides/machines.md) explains each part.

To let the coordinator start by itself, with systemd:

```bash
xdis2 service install
```

Now go to [the first encode](../QUICKSTART.md).

## Update

1. Build and install the programs again, as in step 1. Encodes that run are not disturbed.
2. Restart the coordinator. Encodes carry on:

   ```bash
   systemctl --user restart xdis2.service
   ```

3. Send the new program, and the runtime if it is another one, to the workers:

   ```bash
   xdis2 fleet upgrade
   ```

If the new one gives trouble, install the old program here again and restart. `xdis2 fleet upgrade --rollback` puts the
old one back on the workers.

An `xq` that is running keeps its old version until it is restarted, and **a restart of xq stops the jobs that run**. So
wait until the queue is empty, or let them start again afterwards with the chunks that are finished.

## Remove everything

1. Stop what is running, or let it finish. `xdis2 queue pause tv` starts nothing new.
2. Take each worker out. This deletes what xdis2 made in its scratch folder:

   ```bash
   xdis2 fleet remove workstation1
   ```

   Then delete the program and the runtime [on that machine](guides/machines.md#remove-a-machine).
3. On the coordinator, turn off the services, if you installed them:

   ```bash
   systemctl --user disable --now xdis2.socket xdis2.service xdis2-watch.service
   ```

4. Delete its files there. [Files, variables and exit codes](reference/files.md) lists every one.

| Path on the coordinator | |
|---|---|
| `~/.local/state/xcalibur/xdis2/` | **The record of all finished files, with its copies.** Without it xdis2 can no longer verify or replace them. Keep it if you may come back |
| `~/.config/xcalibur/xdis2.toml` | Your settings |
| `~/.config/xcalibur/hosts.toml` | Your machines. Other tools of the suite use this file too |
| `~/.cache/xcalibur/xdis2/`, and `xdis2/` in your `coordinator_scratch` | Work files |
| `~/.local/share/xdis-runtime`, `~/.local/share/.xdis-runtime.versions` | The runtime |
| `~/.config/systemd/user/xdis2.socket`, `xdis2.service`, `xdis2-watch.service` | The services |
| `~/.local/bin/xdis2` | The program. `xq` is a tool of its own; remove it if you do not use it |

Your sources and finished videos are never touched by any of this.

---

Next: [The first encode](../QUICKSTART.md) · [All pages](README.md)
