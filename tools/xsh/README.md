<div align="center">

# xsh

**A modern replacement for `ssh`.**<br>
Post-quantum encryption, sessions that survive a lost network, and no open login prompt.

[![Version](https://img.shields.io/badge/version-0.1.0-DC143C?style=flat-square)](Cargo.toml)
[![Status](https://img.shields.io/badge/status-experimental%2C%20not%20audited-e67e22?style=flat-square)](#this-is-an-experiment)
[![Rust](https://img.shields.io/badge/Rust-1.100%20%C2%B7%202024%20edition-b7410e?style=flat-square&logo=rust&logoColor=white)](../../rust-toolchain.toml)
[![Platform](https://img.shields.io/badge/platform-Linux-555?style=flat-square&logo=linux&logoColor=white)](#limits)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue?style=flat-square)](#license)
<br>
[![Key exchange](https://img.shields.io/badge/key%20exchange-X25519MLKEM768-6f42c1?style=flat-square)](#security)
[![Transport](https://img.shields.io/badge/transport-QUIC%20%C2%B7%20TLS%201.3-0a7bbb?style=flat-square)](#how-it-works)
[![Identity](https://img.shields.io/badge/identity-Ed25519-0a7bbb?style=flat-square)](#security)
[![systemd](https://img.shields.io/badge/systemd-socket%20activation-30D475?style=flat-square&logo=systemd&logoColor=white)](#install)

[Why upgrade](#why-upgrade-from-ssh) ·
[An experiment](#this-is-an-experiment) ·
[Install](#install) ·
[Pair two machines](#pair-two-machines) ·
[Guide](#guide) ·
[Configuration](#configuration) ·
[How it works](#how-it-works) ·
[Security](#security) ·
[Limits](#limits) ·
[Architecture](ARCHITECTURE.md)

</div>

---

## Why upgrade from ssh?

`ssh` dates from 1995. It replaced `telnet` and `rsh`, and it has protected remote logins ever since. But it was
designed for a computer that stays on one network, and for attackers who cannot store your traffic and
break it later. Both have changed.

**Traffic recorded today can be read later.** Someone can save an encrypted connection now and decrypt it
once a large enough quantum computer exists. Recent OpenSSH versions protect against this when both ends are
new enough, and fall back to older methods when one is not. xsh has no fallback: every connection uses
post-quantum key exchange or does not open.

**Your laptop moves, and ssh does not.** Change Wi-Fi or close the lid, and an ssh connection dies, often with
the program it was running. An xsh session keeps running. The connection moves to the new network, or
reconnects and shows the output you missed. You do not need `tmux` or `mosh` for that.

**An ssh server talks to everyone.** Anyone who finds the port reaches the login step, so servers collect
password guesses all day. xsh has no passwords. It refuses an unpaired key during the handshake, before any
service sees a byte.

**Trust should not be a yes/no prompt.** On a first connection, ssh shows a fingerprint and most people type
"yes". With xsh, pairing puts each machine's full key on the other one, so there is nothing to guess.

**Access should be granted, not assumed.** By default, an ssh key opens a shell, copies files and forwards ports.
xsh asks separately about logins and forwards, and a peer paired as a `guest` gets nothing until you say so.

**Not every machine has a public address.** ssh needs an open port, a jump host or a VPN. xsh finds your
machines on the local network, goes through NAT, and uses a relay when nothing else works. The relay cannot
read the traffic.

**One connection is not enough for a fast network.** `scp` sends everything through one encrypted stream.
xsh copies over several. Between two busy machines on a 10 Gb/s link, a 2 GiB copy ran at 346 MiB/s,
against 292 MiB/s with `scp`. This is not won yet: with the faster AES-GCM cipher, `scp` reached 428 MiB/s
([measurements](tuning-notes.md#ssh-and-rsync-baselines-xs)).

Your habits still work. xsh takes ssh's command line for logins, commands and forwards, and `git`, `rsync`,
`scp` and `sftp` run through it.

## This is an experiment

**OpenSSH is battle tested, and xsh is not.** OpenSSH has been public since 1999. It runs on most of the world's
servers, researchers and attackers have studied it for all that time, and its developers have fixed what they
found. No new program can match that record, however modern its design. xsh has had no outside audit, and it has
few users.

**"Don't roll your own crypto" is good advice, and xsh tries to follow it.** It does not invent ciphers, key
exchange or a secure transport:

| Part | Where it comes from |
|---|---|
| Ciphers, signatures, X25519 and ML-KEM-768 | [AWS-LC](https://github.com/aws/aws-lc-rs) |
| TLS 1.3 | [rustls](https://github.com/rustls/rustls) |
| QUIC, NAT traversal and relays | [iroh](https://github.com/n0-computer/iroh) |

But good parts can be put together badly, and the assembly is this project's own: pairing, checking pinned
keys, tying the extra TCP connections to their transfer, deciding what a peer may do, and replaying a
session after a reconnect. Security bugs tend to hide in code like that, and only its authors have reviewed it.

So treat xsh as an experiment:

- Use it between machines you own, where a mistake would not be a disaster.
- Keep `sshd` running, and know that you can get in without xsh.
- On a private network, set `lan_only = true` and keep port 47820 closed to the internet.
- For anything that must be secure today, use OpenSSH. Version 10 or later already uses post-quantum key
  exchange by default.

## What it looks like

```console
$ xsh server                                  # a login shell
$ xsh server 'df -h | head -3'                # a command
$ xsh server --session build                  # a named session; lose the network, keep the build
$ xsh laptop -N -L 8080:localhost:80          # a port forward
$ xs-rs -av src/ xsh:server/backups/src/      # a copy, with parallel data connections
$ rsync -a -e xsh src/ server:dst/            # programs that expect ssh
```

xsh is part of the [xcalibur](../../README.md) suite.

## Install

You need Linux, Rust 1.100 (the repository pins it) and a C compiler. `xs-rs` does the file copies.

```sh
git clone https://github.com/s4njee/xcaliburv2
cd xcaliburv2
cargo install --locked --path xsh
cargo install --locked --path xs/rs/xs-rs
```

Until xsh is merged into `main`, add `--branch xsh` to the clone.

That gives you `xsh`, the client, and `xshd`, the daemon. On each machine you want to reach, start the
daemon as a systemd user service:

```sh
xsh install --dry-run     # print the units
xsh install
xsh status
```

The installer asks before it opens the port in firewalld or UFW, and before it lets the service run while
you are logged out. `xsh uninstall` reverses both and keeps your identity. To run the daemon in the
foreground, use `xshd serve`.

A machine that only connects to others does not need the daemon. With it, `xsh` starts faster: see
[Faster starts](#faster-starts).

## Pair two machines

Each machine has one key. Pairing puts each key on the other machine.

**If you already use ssh between them**, list the machines in
[`hosts.toml`](../../docs/hosts.example.toml) and let xsh use that trust once:

```sh
xsh pair --ssh all
```

**By hand**, run this on both machines, and carry the keys over a channel you trust:

```sh
xshd identity --json
```

Then pin each key on the other machine:

```sh
xshd peers add server FULL_KEY --address 192.0.2.10:47820
```

`--address` is optional when the machines can discover each other.

Pairing does not allow logins. `xsh pair` asks about them, and the default is no. To allow them later, on
the machine to be logged in to:

```sh
xshd peers grant laptop login
xshd peers grant laptop forward
```

Check the result:

```sh
xsh ping server
xsh trace server      # which paths work: direct, hole punched, relayed, TCP
xsh peers --probe
```

| Role or grant | What the peer may do |
|---|---|
| `owner` (the default) | Read and write any of this account's files, and use its configured services. [Full trust](#security) |
| `--role guest` | Nothing but connection checks, until you grant more |
| `login` | Open shells and run commands as the daemon's user |
| `forward` | Forward ports |
| `stats` | Read the machine's statistics |

`xshd peers revoke NAME GRANT` ends that peer's sessions at once, and `xshd peers remove NAME` closes all its
connections.

## Guide

### Log in and run commands

```sh
xsh server                          # a login shell
xsh server 'df -h | head -3'        # through the login shell
xsh server --argv -- prog arg       # a program, without a shell
xsh -- status                       # a host that has the name of an xsh command
```

A host is a paired peer, a name from `hosts.toml`, or a `Host` from `~/.ssh/config` whose address is a paired
peer's. Without a terminal, stdin, stdout and stderr stay separate.

| Exit status | Meaning |
|---|---|
| The command's own | It ran and ended |
| 128 + N | Signal N ended it |
| 255 | `xsh` itself failed |

### Faster starts

When the daemon runs on your own machine too, it connects to a peer once and keeps that connection for the
next command, until nothing has used it for `idle_timeout_secs`. Only your own account can use it. On a busy
10 GbE link, `xsh server true` takes about 10 ms this way, and about 20 ms with a new connection, where ssh takes
about 160. A command that moves more than 16 MiB changes to a connection of its own on the way, because that is
faster.

A new connection is that quick only if xsh was built with this repository's settings. They choose where
[random numbers](#security) come from. Without them it takes about 60 ms.

`xsh status` shows these connections with the words `from here`, and `xsh -v` says which kind a command
uses. Commands with `-L`, `-R` or `-D` make a connection of their own. `-S none` does so for any command. For a
connection of its own it also says how long the start, the socket and the first packet took.

When two machines share several networks, `xsh` uses the fastest one, such as a 10 GbE cable before Wi-Fi.
Only Linux tells it how fast a network is.

### Sessions

When the connection is lost, the program keeps running. `xsh` reconnects and shows what you missed. Each
session has its own process outside the daemon, so restarting or upgrading `xshd` does not end it.

```sh
xsh server --session build          # create a named session, or attach to it
xsh server --attach build           # attach, from any machine that may log in
xsh server --attach build --view    # watch without typing
xsh server --sessions
```

After a newline, `~d` detaches, `~.` closes the session, `~^Z` suspends `xsh` and `~?` lists the escapes.
Closing the terminal window ends a plain login and leaves a named session running.

### Copy files

```sh
xsh cp -v src/ server:dst/
xs-rs -av src/ xsh:server/backups/src/
xs-rs -av xsh:server/backups/src/ restored/
```

`xs-rs` copies only what changed, as rsync does. It starts with one data connection and adds others while
each one helps. `--lanes N` fixes the number.

A plain `server:path` also uses xsh when the paired daemon answers within 300 ms, and ssh otherwise. Set
`transport = "xsh"` or `"ssh"` for a host in `hosts.toml` to decide it yourself. `--direct`, or `direct = true`
under `[host.xs]` there, chooses ssh with data connections of its own. On a fast link that is the quickest way
([example](../../docs/hosts.example.toml)).

### Forward ports

`-L`, `-R`, `-D` (SOCKS5) and `-W` take ssh's arguments. `-R` listens on loopback only. If the connection between the
machines is lost, the program at either end of a forward gets an error, so a cut transfer does not look complete.

```sh
xsh -N -L 8080:localhost:80 server
xsh -N -D 1080 server
```

### Use it in place of ssh

```sh
rsync -a -e xsh src/ server:dst/
GIT_SSH_COMMAND=xsh git clone server:repo.git
scp -S xsh file server:
sftp -S xsh server
```

Options that make no sense here, such as `-p` and `-i`, are accepted and ignored. `-v` lists them.

### See who used a machine

```sh
xsh log --peer laptop --since 1d
```

The log records logins, commands with their arguments, copies and refusals, and never contents. It is kept in
`~/.local/state/xcalibur/xsh/audit.jsonl`, which only its owner can read.

### Offer a program as a service

A paired owner can run a fixed command on this machine without the `login` grant. Add it to `xsh.toml` and
run `xsh reload`:

```toml
[services.report]
exec = ["/usr/local/bin/report"]
args = [[], ["--format", "json"]]     # the argument lists a client may send
```

`xsum` comparisons with another machine work this way.

### xq remote queues

To let a paired machine queue [`xq`](../xq/README.md) jobs here, name the local queue's socket in `xsh.toml` and
run `xsh reload`. The peer needs the `owner` role and the `login` grant, because a job can run any command.

```toml
[xq]
socket = "/run/user/1000/xcalibur/xq.sock"
```

### Commands

| Command | What it does |
|---|---|
| `xsh [USER@]HOST [COMMAND]` | Log in, or run a command |
| `xsh cp SRC... DST` | Copy files with `xs-rs` |
| `xsh install`, `uninstall`, `reload` | Manage the local daemon |
| `xsh status`, `peers`, `fleet`, `log` | Show the daemon, the peers, their health and their use |
| `xsh ping`, `trace` | Test a connection |
| `xsh stats PEER` | Stream a Linux machine's CPU, memory, disk, network and GPU figures as JSON. `--count N` stops after N |
| `xsh pair --ssh HOSTS` | Pair machines that already trust each other over ssh |
| `xsh relay` | Run your own relay |
| `xsh --help-llm` | Print a guide for language models |
| `xshd serve` | Run the daemon in the foreground |
| `xshd identity`, `xshd peers` | Show this machine's key, edit the trusted ones |

`--json` gives `status`, `peers` and `log` a form for scripts.

## Configuration

`~/.config/xcalibur/xsh.toml`, or the file named by `XCAL_XSH_CONFIG`. Run `xsh reload` after a change.

```toml
[net]
bind = "0.0.0.0"
port = 47820               # both UDP and TCP
lan_only = false           # true: no relays and no public discovery
mdns = true                # find peers on the local network
idle_timeout_secs = 600    # how long an unused connection is kept

[shell]
keep = "24h"               # how long a session waits for a client
buffer = "1MiB"            # output kept for a client that returns
```

A change to the address or port needs a restart: `xsh install` again, or `xshd serve` again.

To use your own relay, start one and name it on both machines. A custom list replaces the public relays and
the public discovery service.

```sh
xsh relay --listen 0.0.0.0:8443 --cert fullchain.pem --key privkey.pem
```

```toml
[net]
relays = ["https://relay.example:8443"]
relay_ca = "relay-ca.pem"  # only for a private certificate authority
```

## How it works

```mermaid
flowchart LR
  subgraph A["Your machine"]
    X["xsh"]
    R["xs-rs"]
  end
  subgraph B["Server"]
    D["xshd"]
    H["one process per session"]
    P["shell or command"]
    S["xs engine"]
  end
  X -- "QUIC: shells, commands, forwards" --> D
  R -- "QUIC: listings and control" --> D
  R -- "TLS 1.3 over TCP: file data" --> D
  X -- "TLS 1.3 over TCP: large pipes and forwards" --> D
  D --> H --> P
  D --> S
```

- **The connection** is QUIC, from [iroh](https://github.com/n0-computer/iroh). iroh also finds peers, crosses
  NAT and falls back to a relay.
- **The daemon** accepts a paired key, checks the requested service against that peer's role and grants, and
  only then reads the request.
- **Sessions** number their bytes in both directions. A reconnect neither loses nor repeats any, up to
  `buffer`.
- **File data** goes over TCP where TCP connects, because the kernel moves bulk data with less work than QUIC
  needs. So does a command without a terminal, or a forwarded connection, once it has carried 4 MiB. Each TCP
  connection proves that it belongs to its transfer. Without TCP, the data uses QUIC.

[ARCHITECTURE.md](ARCHITECTURE.md) explains the choice of QUIC, post-quantum key exchange and the libraries, and
what each costs. [backlog-daemon.md](backlog-daemon.md) lists what is done and planned.

## Security

| | |
|---|---|
| Key exchange | X25519MLKEM768 only: X25519 and ML-KEM-768 together, on QUIC, on TCP and on the relay |
| Identity | One Ed25519 key for each machine's account, kept in a file that only you can read |
| Trust | The full public key, pinned when you pair. Discovery and relays supply addresses, never trust |
| Encryption | TLS 1.3, with AES-256-GCM when both processors accelerate it and ChaCha20-Poly1305 otherwise. `xsh -v` shows which |
| Cryptography library | [AWS-LC](https://github.com/aws/aws-lc-rs), through [rustls](https://github.com/rustls/rustls) |

**What post-quantum means here.** Traffic recorded today stays secret even if someone later builds a quantum
computer, as long as either X25519 or ML-KEM-768 holds. Signatures are still Ed25519. Someone who already had
such a computer during a connection could impersonate a machine. Post-quantum signatures are planned.

**Random numbers.** Keys are only as good as the random numbers behind them. By default, AWS-LC makes the seed
for its generator by timing the processor, which costs every process about 35 ms before it can connect. This repository
turns that off, so the seed comes from the operating system, where OpenSSH gets its own. AWS-LC mixes in numbers from
the processor's own generator if it has one. What you give up is a source that does not depend on the operating
system, and some extra processor randomness in every later request. AWS-LC provides the switch for this, and
the key exchange and the ciphers stay the same.

The setting is `AWS_LC_SYS_NO_JITTER_ENTROPY` in [`.cargo/config.toml`](../../.cargo/config.toml). It applies to every
program built from this repository that uses AWS-LC, such as `xs-rs`, `xc` and `xdis`, and not only to xsh. Cargo reads it
when you build inside the repository or use `cargo install --path`. To build with AWS-LC's default instead, set the
variable to 0:

```sh
AWS_LC_SYS_NO_JITTER_ENTROPY=0 cargo install --locked --path xsh
```

**An owner is fully trusted.** An `owner` may read and write every file that the daemon's account can, including
ssh keys and your shell's start-up files. That is as good as a login, with or without the `login` grant. Pair a
machine you do not fully trust with `--role guest`.

**What others can see.** With the default settings, iroh's public discovery and relays learn your machines'
public keys and addresses, and a relay sees how much is sent and when. `lan_only = true`, or your own relay,
avoids that.

**The timing of your keystrokes.** Encryption hides what you type but not when, and the gaps between keys can help
someone guess a password. At a password prompt, where the far terminal stops echoing (sudo, passwd, `read -s`), xsh
sends your keys every 20 ms in packets of one size, with empty ones between, until a random 1–2 s after the last key.
Someone watching sees that you typed and for how long, not which packets held keys. Elsewhere keys go at once and their
timing shows; ssh hides all typing, at about 10 ms a key. Both ends need a build from 2026-12-15 or later.

To report a vulnerability, open an [issue](https://github.com/s4njee/xcaliburv2/issues) that asks for a private
contact, without the details.

## Limits

- **It is [an experiment](#this-is-an-experiment).** Nobody outside the project has audited it.
- **Linux only.** Nothing has been run on macOS.
- **One account per daemon.** Sessions run as the user who runs `xshd`. There is no system-wide daemon and no
  root login.
- **Large pipes cost more processor time than ssh's where TCP is blocked** and QUIC has to carry them. Over TCP they
  cost about as much as with ssh on AES-GCM, and are faster. See the [measurements](backlog-tuning.md).
- **No agent forwarding and no X11.** `-A` and `-J` print a warning, and `-X` is refused.
- **Both ends need xsh.** It does not talk to `sshd`.

## Develop

```sh
cargo build --locked -p xsh -p xs-rs --bins
cargo test --locked -p xsh -p x-link
```

The end-to-end tests run daemons in network namespaces, without root and without touching your configuration:

```sh
unshare -Urn sh -c 'ip link set lo up && python3 tools/xsh/tests/phase1.py target/debug'
unshare -Urn sh -c 'ip link set lo up && python3 tools/xsh/tests/shell.py target/debug'
unshare -Urn -- python3 tools/xsh/tests/migration.py target/debug --lanes 3
unshare -Urnm -- python3 tools/xsh/tests/failures.py target/debug
```

[`tests/`](tests) has the others: relays, retries, poor links and memory under load.

## License

[MIT](../../LICENSE-MIT) or [Apache-2.0](../../LICENSE-APACHE), as you prefer.
