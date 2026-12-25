# Security and privacy

## What it may do

- **It runs as you.** It needs no root rights, on no machine.
- **It opens no port.** The coordinator reaches the workers over your ssh, with your keys and your `known_hosts`. It never
  asks for a password and stores none.
- **Only you can control it.** The coordinator listens on a socket file that only your user may open.
- **Workers trust the coordinator, not the other way round.** Whoever controls the coordinator can run programs on every
  worker, as with any ssh key. A worker does not log in to the coordinator. With
  [`peer`](guides/machines.md#copies-from-one-worker-to-another), workers log in to each other, and need keys for that.

## What it writes

- On a worker: its scratch folder, `~/.local/bin/xdis2` and the runtime.
- On the coordinator: those, its settings, its ledger, and finished files in the output folder.
- **It never changes your sources.** A finished file is replaced only with `--replace` or `redo`, only when xdis2 made it
  and it is unchanged, and the old one goes to the trash.

[Files, variables and exit codes](reference/files.md) lists all paths.

Copies of your videos lie on the workers while they are encoded. Others with root rights on a worker can read them.

## What it sends to the internet

xdis2 itself connects to one service, and only when you use this command:

| Command | Goes to | What it sends |
|---|---|---|
| `xdis2 names` | [TVmaze](https://www.tvmaze.com) | The name of the show, or its number there. Nothing about your files |

Three things around it use the network too:

- **`scripts/install-ocr.sh`** downloads reading models from modelscope.cn, and checks them against checksums in the script. It
  downloads one Python package from PyPI.
- **Building** downloads the Rust libraries that are listed in `Cargo.lock`.
- **Notifications** go where you tell xq to send them.

There are no statistics, no reports of crashes and no search for updates.

## Files that can run programs

These name commands or programs, which xdis2 then runs with your rights. Use them only from somebody you trust:

- `xdis2.toml`: `command` in `[[sensor]]`, `script` in a profile, and the programs in `[tools]`
- `hosts.toml`: `keepalive`, `agent`, `xs` and `ssh_options`
- a recipe: `script` and `[tools]`

So read a recipe that you got from the internet before you add it. `plan` runs its script too, to check it.

Video files are read by FFmpeg and VapourSynth on all your machines. A damaged or malicious file is their risk, as in any
player.

## Report a weakness

If you find a way to misuse xdis2, please do not describe it in a public issue. Use
[a private report](https://github.com/s4njee/xcaliburv2/security/advisories/new) if GitHub offers it, or open an issue
that only asks for a contact.

---

[All pages](README.md)
