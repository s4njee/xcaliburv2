# xsh backlog: one daemon per machine, a transport to replace ssh, and a shell

xsh is a new member of the suite: a long-running service on every machine the owner uses. It
gives each machine one identity, one list of trusted peers, one port and one transport, and it
hosts the network side of every tool that reaches another machine.

The main work is the transport. It is a modern alternative to ssh:
- **Post-quantum key exchange,** always.
- **Peers dialled by key,** through NAT, with no port forward and no VPN.
- **Typed services for tools,** so a tool gets only the operation it needs.
- **A shell for people:** `xsh apollo` opens a login shell, as `ssh apollo` does. The session
  survives a network change and a laptop's sleep, and can be detached and resumed.
- **Several parallel data streams** where ssh has one.
- **Pairing instead of passwords.**

The first thing it must do, and the thing every test measures, is carry `xs-rs` file transfers
with no ssh at all, faster than ssh does. The shell comes next, on the same transport.

**How it relates to existing plans.** This backlog gathers stories already written elsewhere and
references them by ID instead of repeating them:
- **[xs/backlog.md](../../xs/backlog.md), security:** K8 to K14, K27 to K29 and K38 to K43.
- **[xs/backlog.md](../../xs/backlog.md), transports:** FEAT-F8 to FEAT-F11 and FEAT-F19.
- **[xs/mc.md](../../xs/mc.md):** §3.5 and §3.9.
- **[xs/rs/xs-helper](../../xs/rs/xs-helper/README.md),
  [xsend](../xsend/README.md) and [tools/xv/plan.md](../xv/plan.md):** pairing (E3).
- **[tools/xdis2/plan.md](../xdis2/plan.md):** D5, one agent per machine.
- **[plan.md](../../plan.md):** XQ-7, XTOP-H1 and H2, XSUM-3 and XON-1.

---

## Why

Today every multi-machine tool opens its own ssh session, and most of them run their own listener
beside it.

| Tool | How it reaches another machine today |
|---|---|
| `xs-rs` | `ssh HOST xs-rs --server`, one stream; or `xs-helper listen` over iroh, started by hand |
| `xdis` | `ssh HOST xdis worker --stdio`, plus one `xs-rs` over ssh per batch; xdis2 plans `ssh HOST xdis agent --stdio` |
| `xdis video` (production) | `ssh` per worker, and progress polled through a new ssh command per machine every 1.5 s |
| `xq --on` | `ssh` through x-hosts' shared ControlMaster |
| `xon` | the same shared ControlMaster |
| `xsum diff` | an ssh session running xsum's read-only peer |
| `xtop --host` (planned) | a sampler started over ssh |
| `xsend` / `xrecv` | iroh, but `xrecv --listen` runs in the foreground; xv certificates for pairing |
| `xv` | its own QUIC server on UDP 47810 and 47811, its own pairing |

**What that costs:**

- **Speed.**
  - On a Pi, sshd is a large share of the CPU per byte (PI-4).
  - At 10 GbE, one ssh stream with AES-GCM caps the C++ engine at 8.1 to 8.7 Gb/s.
  - ssh picks ChaCha20 even where AES-GCM is 3× cheaper (docs/crypto.md).
  - The `XS_HELPER_TCP=aes` experiment already beat ssh on the direct cable: 380 and 710 MB/s
    against 365 and 396 to 693 MB/s.
- **Fragility.** Port 22 on apollo began timing out on 2026-12-08, and every tool lost the
  machine at once. A dropped ssh session loses whatever hung off it (xdis2 plan, §1).
- **Polling.** Live progress and telemetry come from new ssh commands every 1.5 s per machine,
  where a push stream would do.
- **Three identities, three trust stores.**
  - ssh keys and `known_hosts`;
  - xv's certificates, which xsend reuses;
  - xs-helper's `secret.key` and `--allow` list.

  Pairing a machine for one tool does not pair it for the others.
- **Reach.** Machines behind NAT, phones and Windows without OpenSSH can't be reached at all
  (F10). iroh solves this for xsend and xs-helper, but only for them.
- **Surface.** ssh gives every tool a full login shell on the far side. The suite's tools only
  ever need a handful of typed operations. People need the shell, and should be the only ones who
  get it.
- **Sessions that die.** An ssh session dies when the Wi-Fi changes, the laptop sleeps or the
  network drops for longer than its timeouts. mosh fixes that but still needs ssh to start, and
  tmux on the far side is a habit people have to remember.

**What xsh changes:**

- **One daemon per machine,** started by systemd at boot.
- **One identity** (a key pair) and **one trust store** of paired peers, shared by every tool.
- **One port,** UDP and TCP.
- **One warm connection to each peer,** shared by every tool on the machine, as ssh's
  ControlMaster is today but for everything.
- **The transport:**
  - QUIC for control, dialled by key, with LAN discovery, hole punching and relays;
  - parallel TLS lanes over TCP for bulk data;
  - X25519MLKEM768 required between suite peers.
- **Services for tools, a shell for people.** Each tool's remote side is a named service,
  granted per peer. The shell is one more service, granted only to peers allowed to log in.
- **A drop-in for ssh at the prompt and in scripts.** `xsh apollo`, `xsh apollo -- uptime`,
  `rsync -e xsh`, `GIT_SSH_COMMAND=xsh` and `scp -S xsh` all work.

ssh stays. It is the fallback when no daemon answers, the way to bootstrap pairing on machines that
already trust each other, and the way into machines that don't run xsh.

---

## How to read it

- **Groups.**
  - **TR:** the transport. This is the main epic.
  - **DM:** the daemon itself.
  - **ID:** identity and pairing.
  - **SV:** the services it hosts for the rest of the suite.
  - **SH:** the interactive shell and ssh's other jobs for people: commands, forwarding, sessions.
  - **OP:** running it as a systemd service.
  - **TS:** testing, which is mostly about file transfers.
- **IDs.** An epic has an ID (`TR3`) and a goal. Each story has an ID (`TR3.2`), a user story,
  sometimes a why, and the condition for done.
- **References.** Stories written elsewhere keep their IDs: `K9` and `F10` from xs, `XQ-7` from
  plan.md, `D5` from tools/xdis2/plan.md, `PI-4` from xs/research-performance.md.
- **Rules that hold for every story:**
  - **No home-made cryptography.** The transport composes TLS 1.3 (rustls with `aws-lc-rs`, as
    K8 decided), iroh's QUIC endpoint and HKDF. It designs no handshake, cipher or KEM combiner of
    its own.
  - **No clear text.** There is no unencrypted mode outside a benchmark build (K39).
  - **Nothing before authentication.** An unknown key reaches no service, no parser past the
    handshake, and no log line beyond "refused".
  - **ssh keeps working.** Every tool that gains an xsh path keeps its ssh path, and says
    which one it used.

---

## Where things stand (2026-12-11)

| Area | Today | Missing |
|---|---|---|
| Transport | ssh everywhere. `xs-helper` carries xs-wire over iroh QUIC, with X25519MLKEM768 preferred and `--require-pq`. `--direct` (F9, K9) carries data over AES-256-GCM TCP keyed through ssh | A transport that needs no ssh, carries several streams, and is as fast as ssh on every link |
| Measured | ssh: 107–113 MB/s at 1 GbE; 365–374 MB/s push on the Mac–mars cable. iroh QUIC: 32–97 MB/s there (CPU-bound in the UDP path), 24–28 MB/s on a Pi 4. iroh control with TCP data: 380–383 push, 710–718 pull | 10 GbE; a Pi 5 with AES; small files; lossy and long links |
| Identity | ssh keys; xv certificates (xsend uses them); xs-helper and xsend iroh keys | One machine identity |
| Pairing | xv and xsend: SPAKE2 with a four-digit PIN; xsend one-time codes; mc.md sketches QR pairing for phones | One pairing for every tool; pairing a fleet over existing ssh trust |
| Daemons | `xq` (per-user, Unix socket, systemd user units, socket activation); `xv server`; `xrecv --listen` and `xs-helper listen` in the foreground | One network daemon that starts at boot |
| Crates in the workspace | `iroh =1.4.1` (no default features), `rustls =0.23.46`, `aws-lc-rs =1.19.0`, `tokio`, `ring` (to be removed, K8) | kTLS, sd-notify, Landlock |

### Phase 1 implementation

The [transport ADR](adr/0001-transport.md) records the first service boundary.
`x-link` authenticates pinned peers with hybrid-only QUIC. `xshd` routes
versioned streams to xs-engine in process. The `xs-rs` client uses an explicit
`xsh:PEER/PATH` address and needs only the `xsh` connector on the sending
machine. The [README](README.md) covers pairing, installation and transfers.

In a Linux guest, host-key-checked SSH pairing added both peers and was
idempotent. After stopping SSH, push and pull worked through the installed
systemd user service. An isolated smoke test also covered dry-run, delete,
metadata, key migration, and unknown, guest and revoked peers. The QUIC tests
covered classical-only refusal in both directions and independent streams
after a refusal. All six everyday integration tests passed with xsh push and
pull enabled. The first differential run on a shared build passed 53 of 72
cases on each transport. Both failed the same 19 cases.

The daemon now binds TCP and UDP on its configured port. Fixed
`--lanes N` transfers use TLS 1.3 with hybrid key exchange, raw key pins,
and a proof from both the QUIC and TCP exporters. The TCP handshake resumes
after the first lane. TCP setup failure selects separate data streams on the
authenticated QUIC connection. A namespace test measured more than 6 MiB of
TCP traffic during byte-identical push and pull, then verified both directions
again with TCP rejected.

The Linux installer enables `xsh.socket` and writes `xsh.service`. The
daemon adopts both systemd listeners. A Linux guest woke it independently
with UDP and TCP, then pushed and pulled over hybrid TCP lanes with sshd
stopped. The guest also migrated an older `xshd.service`, switched ports
after a configuration edit, and uninstalled. Firewall changes require
confirmation. UFW was exercised in a private network and mount namespace.
The firewalld command fixture checked runtime and permanent rules, keeping
pre-existing rules and rolling back a partial install. The Linux guest
observed the 10-second watchdog heartbeat and restarted a stopped daemon
under a shortened watchdog deadline.

`xsh`, `xrecv`, `xv`, and `xs-rs` now share the short fingerprint display.
The JSON surfaces carry the full Ed25519 key for xsh and xrecv identities
and xsh transfers. xv's local server status includes its certificate public
key. The local Streetlight integration also saves the authenticated
certificate of paired servers and viewers. xv displays their public keys
in the saved-host and paired-device JSON. A Linux loopback test verified
fresh pairing, certificate backfill on a trusted reconnect after both
sides restarted, and rejection of a different certificate. Updating
the pinned Streetlight dependency remains part of MONO-12.

The Rust receiver now implements `--safe-links`. All eight remote symlink
cases that previously failed pass over xsh and the SSH fixture. The shared
engine also expands remote source patterns, restores directory timestamps
after relinking hardlinks, and skips nested destinations on the same host in
both directions. `--inplace` updates regular files through their existing
inodes and replaces destination symlinks. Sparse and delta updates preserve
hardlink aliases. A TCP-lane test interrupted an in-place write and verified
that retry completed the file through the same inode. A single-stream pull
verified an existing 3 MiB prefix of an 8 MiB file and received about 5 MiB
while preserving the inode.

All 228 local and SSH rsync comparison cases pass, including all 72 remote
cases that also run over xsh. The receiver creates missing ancestors only
with `--mkpath`, and the filter file options preserve rule order and honor
`--from0`. `--prune-empty-dirs` waits for the full listing before deciding
which directories to copy. An xsh run pruned 33,000 empty directories and
delivered the populated branch. The xsh CI smoke step runs six xs-rs
integration binaries with xsh enabled and the 72 remote rsync comparison
cases. A Linux guest
verified push and pull across separate network namespaces and UIDs over one
QUIC stream, TCP lanes, and QUIC fallback.

Phase 1 remains open for the rest of the xs-rs integration suite over xsh
and the pinned Streetlight update for saved xv peer keys. Adaptive lane
counts, kTLS, lab measurements, and the remaining phases below are open.

### Phase 4 implementation (2026-12-13)

`xsh HOST` opens a login shell or runs a command, with ssh's command line and
sessions that survive. The [README](README.md#log-in-and-run-commands) covers
its use. Each session has a holder process (`xshd __hold`) that owns the
terminal, the program and the replay buffer. The daemon authenticates the peer,
checks the `login` grant and carries bytes between the two. Both directions
number their bytes, so a reconnect neither loses nor repeats any. A TCP lane
goes to the holder itself ([backlog-tuning.md](backlog-tuning.md), RS3). Under systemd
the holder gets a scope of its own in `xsh.slice`, with a CPU share of its own, as an ssh login has.

`tests/shell.py` and `tests/shell_migration.py` run in CI. They use namespaces
on one machine. The build was then installed on freya and apollo, over 10 GbE
with both busy encoding. Between them these passed: a login shell, a 60-second
daemon outage with every line once, detach and attach, rsync, git, scp, xs-rs,
and 1 GiB through `-L`.

| Story | State | Checked, or missing |
|---|---|---|
| SH1.1 login shell | Done | Login shell, environment, terminal modes after exit. Scope and restart checked with a real systemd user unit |
| SH1.2 commands | Done | Separate streams, argv, exit statuses, 48 MiB each way |
| SH1.3 signals | Done | Resize, Ctrl-C, Ctrl-Z, forwarded INT and TERM, escapes |
| SH1.4 fast to a prompt | Nearly | On the busy LAN about 140 ms with a new connection, where ssh takes 204, and 55–65 with a warm one, where ssh takes 58–59. The bar is 50; bash's own start takes 28–41 of it. A keystroke takes 2 ms during a copy on the same connection. Host names complete in bash, zsh and fish. [backlog-tuning.md](backlog-tuning.md) has the measurements and the plan |
| SH2.1 roaming | Done | An address change keeps the connection. A five-minute dead link, with every line once |
| SH2.2 detach and attach | Done | Named sessions, take-over, `--view`, a killed client, a restarted daemon |
| SH3.1 ssh's options | Done | Except `-A` and `-J`, which warn |
| SH3.2 other programs | Mostly | rsync, git, scp, sftp, xs-rs and the C++ xs. ansible is untested |
| SH3.3 `xsh cp` | Done | |
| SH4.1 ports | Done | `-L`, `-R`, `-D`, `-W` with 32 MiB through each, and 1 GiB through `-L` |
| SH5.1 logins | Done | `xsh pair` asks, default no |
| SH5.4, ID4.3 audit log | Mostly | File, journal and `xsh log`. Recording needs system mode (SH5.2) |
| SH6.1 terminfo | Done | |
| TS8 | Mostly | All of TS8.1 and TS8.2. The measurements between lab machines are open |

Pipes and forwards now use TCP once they carry a lot, and beat ssh's default cipher
([backlog-tuning.md](backlog-tuning.md), BW1).
On macOS nothing has run. `xsh pair` names each host as `hosts.toml` does, so a
machine listed as `local` becomes `local` to its peers; freya and apollo were
paired with `xshd peers add` for that reason. SH2.3,
SH4.2–SH4.4, SH5.2, SH5.3 and SH6.2 are open, as phases 6 and 7 plan.

`xsh fleet` (OP3.3) now reports protocol and uptime, and marks daemons that
speak only the older version. Iroh 1.4.2 moved to netwatch 0.20.2, so the two
project patches (the systemd socket hand-over and `XS_APPLE_FAST`) were ported
to `xs/rs/vendor/netwatch-0.20.2`.

---

## The bar

| Measure | Target |
|---|---|
| `xs-rs -a SRC/ apollo:DST/` with sshd stopped on apollo | works, via hosts.toml `transport = "xsh"` |
| Large file at 1 GbE (freya ↔ neo, Pi 5) | line rate (≥ 112 MB/s) both ways, with at least 25% less CPU on neo than ssh |
| Large file on a Pi 4 (orion), no AES hardware | at least ssh's 72–89 MB/s, with ChaCha20 |
| Large file on the Mac–mars direct cable | at least 380 MB/s push and 700 MB/s pull; ssh is 365–374 and 396–693 |
| Large file at 10 GbE | at least 9.0 Gb/s with lanes; one ssh stream tops out at 8.1–8.7 |
| 100,000 small files, 1 GbE | no slower than ssh, within noise |
| No-op sync of a 100,000-file tree | no slower than ssh with a warm ControlMaster |
| Time to first byte, warm connection | under 30 ms on a LAN |
| Time to first byte, cold connection | 1 round trip plus key work; never more than ssh |
| 100 ms round trip, 0.1% loss | at least ssh's throughput; at least 2× with lanes |
| Interrupted transfer | resumes from the verified prefix (xs's resume), never publishes a partial file |
| Key exchange | X25519MLKEM768 on every connection between suite peers; a classical offer is refused |
| An unknown key | refused in the handshake; no service, parser or log detail reached |
| Idle daemon | under 30 MiB RSS; no wakeups beyond the keepalive interval |
| Daemon crash or upgrade | systemd restarts it in under 1 s; clients reconnect and transfers resume; shells stay alive |
| `xsh apollo` to a prompt, warm connection | under 50 ms on a LAN |
| A keystroke's echo | under 1 ms more than the network's round trip |
| A shell across a Wi-Fi change or 10 minutes of laptop sleep | still there, with the output it missed |
| `rsync -e xsh`, `git` over `GIT_SSH_COMMAND=xsh`, `scp -S xsh`, C++ `xs -e xsh` | all work unchanged |
| `tar c DIR \| xsh apollo tar x` on 1 GbE | line rate, as with ssh |

---

## Design sketch

The epics below assume this design. The decisions at the end can change it.

```
 machine A                                                  machine B
┌──────────────────────────────┐                     ┌──────────────────────────────┐
│ xs-rs xsend xdis xq xon xsh  │                     │          xsh daemon          │
│      │  local socket         │                     │  services: xs  xsend  xdis   │
│      ▼                       │                     │  agent  xq  stats  fs  shell │
│          xsh daemon          │   control: QUIC     │            ▲                 │
│  identity · peers · pool  ───┼──(iroh, by key,  ───┼──► authorize per stream      │
│                              │   LAN/punch/relay)  │            │                 │
│  lanes for bulk data ────────┼── TLS 1.3 over TCP ─┼──► same session, N lanes     │
└──────────────────────────────┘   × N, kTLS         └──────────────────────────────┘
```

**Layers:**

1. **Identity.** Each machine has an Ed25519 key, which is also its iroh endpoint ID.
   - Pairing pins the peer's key.
   - An ML-DSA-65 key is added beside it, and bound to each session over the TLS exporter
     (ID3), so authentication is hybrid post-quantum without waiting for rustls.
2. **Control.** One QUIC connection per peer, from iroh's endpoint:
   - dialled by key, with mDNS on the LAN, hole punching, relays and connection migration;
   - TLS 1.3 with raw public keys and X25519MLKEM768 only, as `xs-helper --require-pq` does today.

   Each request is a QUIC stream that opens with a service name, a version and arguments, and is
   authorized on its own.
3. **Lanes.** Bulk data goes over N TCP connections, one per sending worker, when the peer is
   reachable directly.
   - Each lane is a TLS 1.3 handshake with the same raw keys.
   - Each is bound to the control session by an exporter-derived token, so a lane can't be
     moved to another session.
   - After the handshake, keys go to kernel TLS where the kernel supports it (K11).
   - The cipher is AES-256-GCM where both ends have AES instructions, and ChaCha20-Poly1305
     otherwise (K38).

   iroh's QUIC carries data only when no lane can connect, and the relay is the last resort.
4. **Services.** A service is either:
   - **built in,** a crate linked into the daemon (xs-engine for transfers, the stats sampler,
     the shell); or
   - **a stdio service,** a command the daemon starts as the user, with the stream as its stdin
     and stdout. That is exactly what `ssh host tool --stdio` gives the tool today, so a tool
     moves to xsh without changing its protocol.

**Why not the alternatives:**

| Option | Why not, on its own |
|---|---|
| ssh with a better cipher (K1) | One stream per session; sshd's CPU per byte on a Pi; no NAT traversal; a shell for every tool; three trust stores remain |
| iroh QUIC for everything | Measured CPU-bound: 32–97 MB/s on the Mac's UDP path and 24–28 MB/s on a Pi 4, against ssh's 365 and 72–89 |
| `--direct` (F9), data on TCP keyed through ssh | Still needs sshd to start; still no NAT traversal. Its AEAD framing stays as the fallback design if per-lane TLS loses (TR4.6) |
| WireGuard or Tailscale | Root, a kernel interface and network configuration on every machine, and still sshd on top. xsh runs fine over either |
| A protocol of our own on Noise | A new handshake to review. TLS 1.3 in rustls is reviewed, post-quantum and already in the tree |

---

## TR: the transport (the main epic)

The transport is a library crate, `x-link`, with no daemon in it. Its client side is linked into
`xs-rs` and the other tools, and its server side into xsh. Its only job is an authenticated,
post-quantum, multiplexed connection between two keys, with parallel lanes for bulk data.

### TR1 · A connection between two keys

**TR1.1 · Dial a peer by key.**
As a tool, I call `connect(peer_key)` and get an authenticated connection, whether the peer is on
the LAN, behind NAT or reachable only by relay.
- **Done when:**
  - The control connection uses iroh's endpoint, with LAN discovery, hole punching and relays
    (n0's by default, the owner's own relay as an option, TR6.4).
  - The peer's key is checked against the trust store (ID1) before the connection is returned.
    A key that isn't trusted fails the handshake.
  - Each connection reports its path (direct, punched or relayed), its round trip and the
    negotiated group.

**TR1.2 · Post-quantum, required.**
As the owner, every connection between my machines uses X25519MLKEM768, and nothing can
negotiate it down.
- **Done when:**
  - The provider offers only X25519MLKEM768 between suite peers, as `xs-helper --require-pq`
    does (K12).
  - A peer that offers only classical groups fails with a message naming the group it offered.
  - The negotiated group is checked again after the handshake and shown in every report.
  - A test shows the refusal in both directions.

**TR1.3 · Many requests over one connection.**
As a tool, I open a stream for each request (a transfer, a job, a stats feed) over the one
connection, and they don't block each other.
- **Done when:**
  - Each stream opens with a header: service name, service version, arguments as a typed map.
    The far side authorizes it (ID4) before the service sees a byte.
  - Up to 256 concurrent streams per peer by default.
  - Closing one stream, or a service failing, leaves the others running.

**TR1.4 · Survives a network change.**
As a laptop user, a transfer keeps going when I move from Wi-Fi to Ethernet or my address changes.
- A TCP lane can open a fresh authenticated socket inside the original QUIC
  transfer. The peer confirms complete records handed to xs-engine, so a
  replacement carries the unconfirmed bytes. The replay window is bounded
  to 8 MiB of data per sending lane.
- `tools/xsh/tests/migration.py` removed the client's old address while copying.
  Three active fixed lanes reconnected in 0.72 s on push and 0.89 s on pull.
  Adaptive push and pull also resumed in under one second. All four copies
  matched byte for byte and each used one authenticated QUIC connection.
  A separate QUIC-only copy moved to the new address on the same connection.
- **Done when:** iroh's connection migration carries the control connection across. Lanes that
  break are re-dialled within 2 s, and their unacknowledged data is resent from the last record
  the receiver confirmed. A test changes the client's address mid-transfer.

**TR1.5 · Keepalive and dead-peer detection.**
- Active requests use authenticated QUIC traffic to detect a disappeared
  peer, including transfers whose data uses TCP lanes. xs-rs reports exit
  code 30 and the daemon closes the affected service streams. The daemon
  closes connections with no open requests after `net.idle_timeout_secs`
  (600 by default). Connection-wide keepalives use a 25-second interval.
  Pinned Iroh 1.4.1 still probes each path every five seconds, so the
  overall idle packet-rate target remains open.
- **Done when:**
  - A peer that disappears is noticed within 15 s, and the waiting streams fail with a
    retryable error.
  - Idle connections send keepalives no more than every 25 s, enough to hold NAT mappings, and
    close after an idle time set in config (default 10 min).

### TR2 · xs-rs over the transport, no ssh

This is the story that proves the transport. Everything else can wait for it.

**TR2.1 · One stream, exactly where ssh's pipe was.**
As a user, `xs-rs -a SRC/ xsh:apollo/DST/` copies to apollo with sshd stopped.
- **Why:** xs-wire already runs over any byte stream: xs-helper carries it over one QUIC stream
  today. This is the same, with the daemon's service in place of `xs-helper listen`.
- **Done when:**
  - xs-rs opens a stream to the `xs` service.
  - The daemon runs xs-engine's server in process, as the daemon's user, with the same arguments
    `--server` would get.
  - Push and pull both work.
  - The whole xs-rs test suite passes over it (TS1).

**TR2.2 · Plain `host:path` uses it.**
As a user, I keep typing `xs-rs -a SRC/ apollo:DST/`, and it goes through xsh when apollo has
one.
- For a single remote host, xs-rs probes the paired identity for up to 300 ms
  and reuses the authenticated connection on success. The SSH path can still
  delegate to rsync when it cannot find xs-rs on the remote host. The Phase 1
  fixture covers default auto routing, both forced routes, explicit SSH
  overrides, authorization refusal, and timeout fallback.
- **Done when:**
  - hosts.toml gains `transport = "auto" | "xsh" | "ssh"` per host, default `auto`.
  - `auto` uses xsh if the peer is paired and answers within 300 ms, else ssh, and says which
    with `-v` and in `--progress=json`.
  - `-e` and `$XSYNC_RSH` force ssh, as today.
  - The rsync fallback (P1-6) uses ssh only.

**TR2.3 · Exports for machines that aren't mine.**
As the owner, a guest peer can push to or pull from a named export, and nothing else.
- **Done when:**
  - `xs-rs -a SRC/ studio::inbox/` (rsync's daemon form) addresses export `inbox`.
  - Paths resolve beneath the export with `openat2(RESOLVE_BENEATH)`, as mc.md §3.5 requires.
  - Read-only exports refuse a push before HELLO completes.
  - This is F10's server, folded into xsh.

**TR2.4 · Remote to remote.**
As a user on a laptop, `xs-rs nas:src/ backup:dst/` copies from the NAS to the backup host
directly.
- **Done when:**
  - The client asks the NAS's daemon to push to the backup host's daemon. The laptop only
    watches progress.
  - It works only if the backup host trusts the NAS, or the client delegates a one-transfer token
    (K14).
  - Otherwise the data is relayed through the client, with a warning. This is F11.

### TR3 · Lanes: parallel data where ssh has one stream

**TR3.1 · xs-wire learns several streams.**
As xs-engine, I send DATA frames over N lanes, and the receiver puts them back together.
- The data lanes and the control writer share the transfer's `--bwlimit`
  token bucket. The failure fixture verifies the limit in both directions
  over TCP and QUIC fallback lanes.
- **Why:** this is what F9 and K10 call "several streams". One stream is the ceiling at 10 GbE,
  and on a Pi one stream's cipher runs on one core.
- **Done when:**
  - A new feature bit says the peer accepts lanes.
  - Control frames (DIR, NEED, F_DONE) stay on the control stream. DATA records go on any lane,
    and each records which lane and sequence it came from.
  - A file split across lanes is reassembled in order.
  - The byte-exact interop with C++ xs over ssh is unchanged: lanes exist only between xs-rs
    peers over xsh.

**TR3.2 · Lanes over TCP with TLS 1.3.**
- **Done when:**
  - Each lane is a TCP connection to the peer's port, with a TLS 1.3 handshake using the same raw
    keys and X25519MLKEM768.
  - The lane's first record carries a token derived from the control session's exporter (RFC
    5705 keying material). The server drops a lane whose token doesn't match a live session.
  - Session tickets make lanes after the first a 1-RTT resumption.
  - A lane can't be replayed into another session (TS5.3).

**TR3.3 · How many lanes.**
- The sender starts on one TCP lane and uses the first active lanes for
  complete DATA frames. The receiver measures delivered bytes. A trial
  enters its sample window once the new lane carries data. A gain of 10%
  or less stops growth and the trial lane drains its queued frames.
- The network fixture verified a push growing from one to three lanes
  and a pull from one to two under a per-flow limit. A separate 1 GiB copy
  on an emulated shared 1 Gbit/s link ended with one active lane after
  testing a second and passed byte comparison. The fixture also checks
  the sender's worker cap and QUIC fallback in both directions.
- **Done when:**
  - The lane count follows the sender's workers (`-j`, default 8, at most 16, as `--direct`).
  - It starts at 1 and adds lanes only while throughput grows by more than 10% per lane, so a
    1 GbE link doesn't pay for eight handshakes.
  - `--lanes N` fixes it, and `--lanes 0` keeps data on the control connection.

**TR3.4 · The cipher fits the hardware.**
- Lane tests check the negotiated TLS cipher. Two AES-capable peers negotiate
  AES-256-GCM. A client that reports no AES receives a ChaCha20-Poly1305 offer
  from an AES-capable server. The suite also checks the opposite capability
  combination and verifies the cipher field in the transfer report.
- **Done when:** both ends report AES support in the service header. AES-256-GCM is used when
  both have it, ChaCha20-Poly1305 when either lacks it (a Pi 4, a Pi Zero 2 W). The choice is in
  the report (K1, K38).

**TR3.5 · Kernel TLS.**
As xs-engine on Linux, `sendfile` and `splice` send file data through a lane without a copy into
user space.
- **Done when:**
  - After the handshake, the lane's traffic secrets go to the kernel (`TCP_ULP tls`) through
    rustls's secret extraction.
  - Large files go out with `sendfile`, and the receiver uses `splice` where it can.
  - The bar's 10 GbE row is measured with and without it, and kTLS is used only where it wins.
  - Kernels without the `tls` module fall back to user-space TLS without an error (K11).

**TR3.6 · Fallbacks that never fall to clear text.**
- **Done when:** if no TCP lane can connect (a firewall, NAT), data moves to QUIC streams on the
  control connection, one per worker. Without a direct path it uses the relay. Each step down is
  reported. No step down is ever unencrypted.

### TR4 · As fast as the link

**TR4.1 · No global locks on the hot path.**
- **Done when:** a lane's sealing, writing and acknowledging run on the lane's own thread, with
  per-lane buffers. Profiling at 10 GbE shows no single lock above 2% of time (strace.md's lesson
  from C++ xs).

**TR4.2 · Bounded memory, end to end.**
- The sender checks each frame against its lane's remaining 48 MiB queue
  budget before enqueueing it. The receiver keeps each frame charged to
  its 16 MiB lane budget until the last disk worker releases the data.
  `tools/xsh/tests/backpressure.py` measures process RSS during four-lane copies
  and compares the resulting files byte for byte. A 100 GiB uncompressed
  copy passed at 221.8 MB/s in the isolated LAN. Sender and receiver RSS
  peaked at 228.8 MiB and 88.3 MiB, with no increase after warm-up.
- **Done when:** each lane's send and receive queues are bounded in bytes, as xs's are (48 MiB
  send, 16 MiB receive), and backpressure reaches the reader. A slow receiver slows the sender;
  memory stays flat on a 100 GiB transfer.

**TR4.3 · Better than QUIC's UDP path where QUIC is used.**
- **Done when:**
  - The QUIC fallback uses GSO, GRO and `recvmmsg` (Linux), and the same on macOS where
    possible.
  - The Mac–mars measurement of 32–97 MB/s is repeated and the cause recorded.
  - iroh's per-packet cost is reported upstream, or worked around, until QUIC reaches 300 MB/s on
    that cable.

**TR4.4 · Long, lossy links.**
As a user copying to a server across the country, the transfer fills the link.
- **Done when:**
  - Lanes use BBR where the kernel offers it.
  - On a 100 ms, 0.1% loss link (netem, TS2), throughput is at least twice one ssh stream's.
  - `xs-blast` is measured on the same link as the option for worse ones, and stays a separate
    decision.

**TR4.5 · Compression where it helps.**
- **Done when:** xs's adaptive zstd (`-z`) works per lane unchanged, and on by default only when
  the link measures under 200 MB/s.

**TR4.6 · Per-lane TLS against the `--direct` framing.**
- **Done when:** both are measured on every bar row. The slower is dropped, or kept only for the
  case it wins, with the numbers in docs/transport.md. TLS is preferred on a tie, because it's
  reviewed and kTLS can offload it.

### TR5 · Reports and diagnostics

**TR5.1 · Say what was used.**
- The `--stats` and JSON progress counters now include framed bytes on the
  data lanes. A lane smoke test verifies both directions over TCP and QUIC.
- **Done when:**
  - Every transfer's `-v` line and its `start` event give the peer, its key fingerprint, the
    path, the round trip, the group, the cipher, the lane count, kTLS on or off, and which
    transport was chosen and why.
  - This merges with K3's report.

**TR5.2 · `xsh ping` and `xsh trace`.**
- `ping` measures setup and a one-byte echo on the selected authenticated
  QUIC path. `trace` tests direct QUIC, a relay introduction followed by
  hole punching, relay-only QUIC, and a transfer-bound TLS lane. Each
  unavailable path includes the reason reported by the attempt.
- The LAN and private NAT fixtures verified the path reports with direct
  UDP and TCP available and with each blocked. The smoke test verified that
  a paired guest can probe QUIC, that TCP needs the owner role, and that
  an unpaired client is refused.
- **Done when:**
  - `xsh ping PEER` shows the connection setup time, the path and the round trip.
  - `xsh trace PEER` tries each path (LAN, punched, relay, TCP lane) and says which worked
    and why the others didn't.

**TR5.3 · A speed test.**
- **Done when:** `xsh bench PEER` runs a 10 s memory-to-memory test per lane count and
  cipher, and compares it with ssh on the same pair when ssh is available.

### TR6 · Reach

**TR6.1 · LAN first.**
- xsh daemons advertise `_xsh._udp` and put the short key fingerprint in
  the multicast TXT record. The LAN fixture verified the record and copied
  directly by pinned peer identity with no configured addresses or relay.
  The check passed in a Linux guest with separate UIDs for the two peers.
- `xsh --lan-only` applies the direct-only policy for the invocation.
  The private relay fixture verified that the flag rejects a relay-only
  peer. The LAN fixture verified that `ping` still succeeds via mDNS.
- **Done when:**
  - Peers on the same LAN find each other by mDNS (`_xsh._udp`, key fingerprint in TXT) and
    connect directly, with no relay or internet needed.
  - `--lan-only` and `[net] lan_only = true` refuse anything else, as xsend's `--lan-only`
    does.

**TR6.2 · Addresses from hosts.toml.**
- A host's optional `address` and `port` are tried with discovery disabled
  and the saved key pin. The LAN fixture blocked direct access to the
  daemon's private port and verified QUIC control and authenticated TCP
  data through a port forward for both `xsh:HOST/PATH` and `HOST:PATH`.
  It also passed in a Linux guest with separate UIDs for the two peers.
  The socket-activation smoke test also verified that a stale configured
  address falls back to the working saved address within automatic selection.
- **Done when:** a host's `address` and `port` in hosts.toml are tried first, so a server with a
  public address or a port forward is reached without discovery.

**TR6.3 · Works over a VPN.**
- **Done when:** with Tailscale or WireGuard, the VPN address is used as a direct path, and the
  bar's rows hold over it.

**TR6.4 · My own relay.**
As the owner, I can run the relay on my VPS, so no third party carries even encrypted traffic.
- `xsh relay` serves HTTPS and QUIC address discovery using TLS 1.3 with
  X25519MLKEM768. `net.relays` replaces the default relays and public
  discovery. `net.relay_ca` accepts a private CA. The two-router fixture
  successfully used the local relay. Separate TLS probes verified that
  both listeners accepted a hybrid-only client and rejected X25519-only.
- **Done when:**
  - `xsh relay` runs iroh's relay server.
  - `[net] relays = ["https://relay.example"]` uses it.
  - Every relay accepts hybrid-only TLS (the K12 check).

**TR6.5 · Wake a sleeping machine.**
- **Done when:** if a peer has a MAC address in hosts.toml and doesn't answer, any daemon on its
  LAN sends a Wake-on-LAN packet and the client waits up to 60 s, saying so.

---

## ID: identity, pairing and trust

### ID1 · One identity per machine

**ID1.1 · One key, made once.**
- **Done when:**
  - The machine's key lives in `~/.config/xcalibur/identity/` (mode 0600), or in
    `/var/lib/xsh/` in system mode (DM4).
  - On first start, xsh adopts xs-helper's `secret.key` or xsend's iroh key if one exists,
    so existing pairings keep working. It says which key it adopted.

**ID1.2 · A short fingerprint everywhere.**
- **Done when:** every place a key is shown uses one format: a short fingerprint (`xsh:7f3a-91c2`)
  with the full key in `--json`. It is the same in xsh, xsend, xv and xs-rs.

### ID2 · Pairing, once, for every tool

**ID2.1 · Pair a fleet over ssh.**
As the owner, `xsh pair --ssh @all` pairs every machine in hosts.toml with every other, using
the ssh trust I already have, with no PINs.
- **Done when:**
  - Over each existing ssh connection, the two daemons swap public keys and each adds the other
    as `owner` (ID4).
  - It is idempotent, and reports each pair as added, already paired or failed.
  - After it, sshd can be stopped.

**ID2.2 · Pair by PIN.**
As a user, two machines with no shared ssh trust pair with a four-digit PIN.
- **Done when:**
  - This uses the SPAKE2 exchange that xv and xsend already use (XSEND-1).
  - A machine paired for xsh is paired for xsend, and the other way round.
  - xv pairing stays separate until DM5.4 decides otherwise.

**ID2.3 · Pair a phone by QR code.**
- **Done when:** `xsh pair --qr --role guest --export movies` shows a QR code with the key and
  a one-time code valid for 10 minutes, as mc.md §3.9 describes.

**ID2.4 · Remove a key at once.**
As the owner, `xsh peers remove laptop` cuts off a lost laptop, including its live
connections.
- **Done when:** removal closes every connection from that key within 1 s, on every one of my
  machines that I run it against with `--all`. A test removes a peer mid-transfer.

**ID2.5 · Rotate keys.**
- **Done when:**
  - `xsh rotate` makes a new key and signs a hand-over with the old one.
  - Peers that see the hand-over accept the new key, and keep the old one valid for a grace
    period (default 7 days).

### ID3 · Hybrid post-quantum authentication

**ID3.1 · An ML-DSA key beside the Ed25519 one.**
As the owner, my machines prove who they are with keys that a future quantum computer can't forge
either.
- **Why:** the key exchange is post-quantum, but Ed25519 identities could be forged by a quantum
  computer during a live connection. That is a later and smaller risk than recorded traffic, but
  pairing should already carry the key that fixes it.
- **Done when:**
  - Each machine also has an ML-DSA-65 key, exchanged and pinned at pairing.
  - After every handshake, each side signs the TLS exporter value with it, and the other checks
    it before any service runs.
  - Authentication then needs both Ed25519 (in TLS) and ML-DSA (bound to the session).
  - The library is chosen by K8's rule: `aws-lc-rs` if it exposes ML-DSA stably.

**ID3.2 · Move inside TLS when rustls can.**
- **Done when:** when rustls and iroh support hybrid ML-DSA certificates or raw keys, the binding
  moves into the handshake. The ID3.1 exchange is then dropped, keeping the same pinned keys.

### ID4 · Who may do what

**ID4.1 · Roles and grants.**
As the owner, I say per peer which services and paths it may use.
- **Done when:** `~/.config/xcalibur/xsh.toml` has:
  - `[peers.NAME]` with a key, a role and grants;
  - `owner` (my own machines): every tool service, and every path the daemon's user can reach;
  - `guest`: listed exports and services only;
  - grants for people, never implied by a role: `login` (shells and commands, SH and SV5),
    `forward` (SH4.1), `agent` (SH4.3) and `relay` (SH4.4).

  Grants are checked per stream (TR1.3), and a refusal names the missing grant.

**ID4.2 · Exports.**
- **Done when:** `[exports.NAME]` gives a path, read-only or read-write, optional append-only
  (SV9), a size quota, and allowed peers. Exports are shared by every service that reads files
  (xs, xsend, fs, media).

**ID4.3 · An audit log.**
- **Done when:**
  - Every stream is logged to the journal and to an append-only file in the state folder: time,
    peer, service, export and path, bytes, result.
  - `xsh log --peer laptop --since 1d` reads it.
  - Contents and secrets are never logged.

---

## DM: the daemon

### DM1 · One process, many services

**DM1.1 · The service trait.**
- **Done when:**
  - Built-in services implement one trait: name, version, the grant they need, and
    `serve(stream, peer, args)`.
  - The daemon routes each authorized stream to its service, on a task with its own cancellation.

**DM1.2 · Stdio services.**
As a tool author, I register `xdis agent --stdio` as a service, and it runs over xsh exactly
as it ran over ssh.
- Daemon configuration registers `[services.NAME]` commands for owner peers.
  Commands run per stream under the daemon's user, with stderr inherited by the daemon
  and a clean environment carrying the peer name and role. Reloads update the commands
  available to new streams. The isolated test verified literal configured arguments,
  half-close, failure propagation and process cleanup on peer revocation.
- The `args` setting declares complete argument suffixes. The daemon matches every
  argument byte for byte before starting the process. The fixture verified text and
  non-UTF-8 arguments, rejection before spawn and rejection of NUL in configuration.
  A real `xdis2 agent --stdio` accepted a declared `--host apollo`, completed its
  handshake and ping, published host stats and exited after the stream closed.
- **Done when:**
  - `[services.NAME] exec = ["xdis", "agent", "--stdio"]` starts the command as the daemon's
    user, per stream, with the stream on stdin and stdout and stderr to the journal.
  - The peer can't change the command, only pass the arguments the service declares, as
    `xs-helper listen` ignores the client's program.
  - Its environment is clean, with `XSH_PEER` and `XSH_PEER_ROLE` set.

**DM1.3 · Services in their own cgroups.**
As the owner, an xdis encode started through xsh can't starve the daemon or the desktop.
- **Done when:**
  - Each stdio service runs in a transient systemd scope under a slice of its own (`xsh-xdis`,
    `xsh-exec`), with CPU and memory weights from config.
  - Killing a stream kills its scope.
  - The daemon itself has a higher weight than its services.

**DM1.4 · Versions that move apart.**
- **Done when:**
  - Each service header carries a version, and a daemon serves the current and the previous
    version of every built-in service.
  - A mismatch fails with both versions and the upgrade command (OP3.3). Mixed versions across
    the fleet are tested (TS6).

### DM2 · A connection pool for the whole machine

**State, 2026-12-14:** `xsh HOST` uses this (`src/shared.rs`). The daemon proxies the bytes: a QUIC stream is
part of the daemon's own connection, so there is no descriptor to pass. `xs-rs` and the other tools still dial
for themselves. `xsh` closes DM2.2 and DM2.3 for itself, with `idle_timeout_secs` (10 minutes by default) and
not an hour.

**DM2.1 · Tools ask the local daemon.**
As a tool, I connect to `$XDG_RUNTIME_DIR/xcalibur/xsh.sock`, ask for a stream to
`apollo:xs`, and get a file descriptor.
- **Done when:**
  - The local socket checks the client's uid (as xq's does).
  - Streams are passed back over `SCM_RIGHTS`, or proxied when they can't be.
  - Tools then share one warm connection per peer: ControlMaster for the whole suite.

**DM2.2 · Tools work without a local daemon.**
- **Done when:** `x-link`'s client dials the peer itself when there is no local daemon, using the
  same identity file. Only the pooling and the warm connection are lost.

**DM2.3 · Warm connections.**
- **Done when:** connections to peers used in the last hour stay open (TR1.5's idle time), so a
  second `xs-rs` to the same host starts in under 30 ms (the bar).

### DM3 · Configuration and control

**DM3.1 · One config, reloaded live.**
- `xsh reload` requests a synchronous reload over the owner's local Unix
  socket. It checks `xsh.toml` and `hosts.toml` and reports the daemon's
  response. `SIGHUP` writes the same result to the log. Peer policy and the
  idle timeout apply live. Listener and discovery edits report that they
  require a restart. Outgoing clients still read the host catalog when they run.
- The smoke tests verified the command and signal, continued access after a
  malformed reload, and a watched revocation while a listener change was
  pending and the host catalog was malformed. The daemon test changed the
  idle timeout on an existing connection with an open service.
- **Done when:** `xsh reload` (or SIGHUP) rereads `xsh.toml` and hosts.toml. New grants
  apply to new streams, and removed peers are cut off (ID2.4). A bad config is refused, and the
  old one stays in force with the error shown.

**DM3.2 · `xsh status`.**
- The local status command reports the daemon identity, bound port, uptime,
  and version, along with live connection paths, RTTs, and service stream
  counts. `--json --watch` emits a snapshot each second. Transfer counters
  include all service data lanes and retain totals after peers disconnect.
- The smoke tests watched byte totals increase during a transfer and verified
  both directions over fixed TCP and QUIC fallback lanes. The adaptive and
  migration tests verified counters during lane growth, TCP replacement,
  and IP changes, including single-stream QUIC.
- **Done when:** it shows:
  - the key fingerprint, the port, the uptime and the version;
  - connected peers with path, round trip and streams;
  - running services and their streams;
  - bytes in and out.

  `--json` gives all of it, and `--watch` refreshes it.

**DM3.3 · `xsh peers`.**
- The CLI lists all pins with their roles and last observations. Authenticated
  inbound activity and successful outbound probes update the local history,
  which survives a daemon restart. The JSON output carries a nullable current
  reachability result, the last-seen timestamp, route, and advertised version.
- The isolated fixture verified three simultaneous silent-peer timeouts,
  the legacy ping fallback, and history across restart. The private relay
  fixture verified relay reachability and rejection under `--lan-only`.
- The xdis2 coordinator reads `xsh peers --json` while a monitor is subscribed
  and publishes the matching remote host observations in its normal event
  stream. A live TCP transfer made the peer reachable by a direct path while
  the agent remained offline. Reachability returned to unknown after disconnect.
- The `xtop --hosts all` overview refreshes `xsh peers --json` for its paired
  roster and streams stats for the visible page.
- **Done when:** it lists every paired peer: role, last seen, reachable now, path, version.
  `xsh peers --probe` dials each and reports in parallel. xdis2's monitor and xtop's host
  overview read this instead of probing over ssh.

### DM4 · System mode

User mode (OP1) runs the daemon as the owner, and that is enough for the owner's own machines.
A NAS or a shared server needs a daemon that serves several users.

**DM4.1 · A privilege-separated system daemon.**
- **Done when:**
  - `xsh.service` runs as a dedicated `xsh` user, with no access to home folders. It
    holds the listener and does the handshake.
  - Each authenticated peer mapped to a local user is handed to a per-user worker
    (`xsh-session@USER`), started by systemd with `User=`. The worker runs the services.
  - Nothing that parses a peer's requests runs as root (K29).

**DM4.2 · Peers mapped to users.**
- **Done when:** in system mode, `[peers.NAME] user = "sanjee"` maps a key to a local account.
  A key with no mapping reaches only exports.

### DM5 · Daemons that already exist

**DM5.1 · `xrecv --listen` becomes a service.**
- **Done when:** with xsh running, xsend delivers to the `xsend` service with no foreground
  `xrecv`. `xrecv --listen` keeps working without a daemon (SV2).

**DM5.2 · `xs-helper listen` retires.**
- **Done when:**
  - `iroh:ID/path` addresses are served by xsh.
  - xs-helper becomes a thin client for `-e` use with the C++ xs.
  - Its README points here.

**DM5.3 · xq stays its own daemon, and is reachable through xsh.**
- The `xq` service forwards the native protocol to the configured per-user Unix socket.
  It requires an owner pin with `login`. Removing that grant closes existing queue streams.
  `xq --queue-host PEER` addresses the peer's ledger, as does an exact `--on PEER`
  submission when the host selects `transport = "xsh"`.
- A Linux namespace test verified the remote ledger, job output and exit code, event
  streaming and refusal for peers without both privileges. It recorded no SSH invocation.
- **Done when:** xq's daemon keeps its Unix socket and its ledger. xsh's `xq` service proxies
  a paired peer's `xq --on` request to it. This answers plan.md's open question 2 for now: two
  processes, one network door.

**DM5.4 · xv's pairing and xsh's.**
- **Done when:** a decision is recorded (see the decisions table) on whether xv adopts the
  machine identity. xv's media path (FEC, AES per packet, UDP 47811) stays its own in either
  case, because it is real-time.

---

## SV: services for the rest of the suite

Every service gets one end-to-end smoke test (TS7). Only the `xs` service gets the full test and
benchmark matrix.

**SV1 · `xs`: file transfers.**
- **Done when:** TR2 and TR3 are done, and xdis, xon, xq and xxbackup move bytes through this
  service instead of `xs-rs` over ssh (XS-LIB).

**SV2 · `xsend`: always ready to receive.**
As a user, `xsend file.mkv studio` works whenever studio is on, with nobody running `xrecv`.
- **Done when:**
  - The service writes to the receiver's `~/Downloads/xsend/` with xrecv's staging, BLAKE3 check
    and resume.
  - From `owner` peers it accepts without asking. From others it asks on the desktop
    (a notification with Accept and Decline), or refuses when nobody is logged in.
  - `--clip` sets the clipboard in the user's Wayland session.

**SV3 · `xdis-agent`: an agent that is already there.**
As xdis2, every machine already runs its agent, so a coordinator restart reattaches to running
tasks instead of losing them.
- A fleet host with `transport = "xsh"` uses the worker's registered `xdis-agent`
  stdio service and the same pinned peer's `xs` service for staging and returning files.
  The [xdis2 configuration](../xdis2/plan.md#47-configuration) records the matching
  service arguments and host settings.
- A Linux namespace smoke test received host stats from the paired agent, staged a source,
  killed the coordinator during an encode, and restarted it. The coordinator reattached
  to the running task and published the job with all three chunks at epoch 1. The fixture
  recorded no SSH invocation.
- **Done when:**
  - The agent from xdis2 D5 runs as a long-lived stdio service.
  - It streams progress and `HostStats` instead of being polled through ssh.
  - Chunks move through SV1.
  - xdis2's plan gains `transport = "xsh"` per host.

**SV4 · `xq`: jobs on other machines.**
- Direct submissions to a paired queue run under the remote xq daemon. The local scheduler's
  `--on any` and group selectors can also delegate to paired xsh queues. The local ledger keeps
  the job ID and reserves a host slot until the worker confirms the attempt has ended.
- A two-worker Linux namespace test verified slot selection, local log streaming, pause,
  resume and kill over xsh, and coordinator recovery. Recovery settled the old attempt
  before retrying. A kill issued while the worker was unreachable suppressed that retry.
- XQ-7 input and output staging with `xs-engine` remains open. The worker needs the working
  directory at the same path for now.
- **Done when:** XQ-7's remote jobs run through DM5.3, and kill and pause reach the remote
  process group as they do over ssh today.

**SV5 · `exec`: run a command for a tool, if allowed.**
As the owner, `xon @lan -- uptime` works through xsh.
- **Why:** xon and quick xq jobs need to run arbitrary commands. That is a shell by another name,
  so it needs the same `login` grant as the shell (SH), and shares SH1.2's code.
- **Done when:**
  - A command runs as the daemon's user with argv as bytes, no shell unless asked, and no
    terminal.
  - Every run is in the audit log with its argv.
  - XON-1 and XON-2 pass over it.

**SV6 · `stats`: live machine statistics.**
- `xsh stats PEER` streams the shared `HostStats` and available GPU readings
  from a Linux daemon. One sampler serves all subscribers and publishes each
  second. Owners may subscribe and guests need the `stats` grant.
- The isolated test checked equal samples for simultaneous subscribers,
  cadence, service status, refusal for an ungranted guest and an unknown peer,
  graceful subscription shutdown, and interruption when a peer key was removed.
- Both xtop remote views draw from the authenticated stream. The fleet view
  opens a full-screen host with Enter and returns with Escape. A terminal test
  with two Linux daemons verified that the detail view kept only the selected
  subscription, Escape restored the fleet subscriptions, and quitting closed
  the streams and restored the terminal.
- The xdis2 coordinator shares one authenticated stats stream per paired remote
  fleet host across its monitor clients. The monitor uses fresh xsh machine and
  GPU readings with agent telemetry as a fallback. A live Linux test saw CPU
  readings on the offline agent's row, one remote subscription for two event
  readers, and no subscription after the last reader left. The fixture also
  verified stale readings disappear from the monitor's event stream.
- **Done when:**
  - A built-in sampler streams xdis's `HostStats` (load per core, clocks, temperatures, memory,
    network, disk, GPUs) once per second to any subscriber.
  - `xtop --host apollo` (XTOP-H1), `xtop --hosts all` (XTOP-H2) and xdis2's monitor draw from
    it.

**SV7 · `xsum`: hash on the far side.**
- The configured `xsum` stdio service launches the existing read-only peer. The normal
  `xsum diff LOCAL apollo:REMOTE` comparison tries xsh in automatic mode. The host's
  transport policy can require xsh or SSH.
- The isolated fixture compared equal and changed 1 MiB files with no SSH invocation
  and measured less than one file's worth of response data. It also verified guest
  refusal and automatic SSH fallback after the service was removed by reload.
- **Done when:** XSUM-3's read-only peer runs as a stdio service, and `xsum diff src/ apollo:src/`
  uses it with no ssh.

**SV8 · `fs`: browse another machine's files.**
As a user, xxplorer, xxtract and `xc list apollo:/archives/x.tar.zst` read files on another
machine without copying them first.
- **Done when:**
  - A read-only file service lists directories, stats files and reads ranges, within the peer's
    grants.
  - It is mc.md's access session, so mpimc and rpimc use it as their media source.
  - Writes go through SV1, not through this service.

**SV9 · Backup targets that can't be erased.**
As the owner, a machine that holds my backups accepts new data from a client, but refuses to let
that client delete or overwrite it.
- **Done when:**
  - An export marked `append_only` accepts new files and refuses deletes, overwrites and renames.
  - xxbackup writes repository parts through it.
  - Ransomware on the client can add junk but can't destroy history.

**SV10 · Events across the fleet.**
- **Done when:**
  - Each daemon relays its tools' suite events (plan.md §5.2) to subscribed peers.
  - `xsh events --all` shows every machine's jobs and transfers in one stream.
  - xq's notifications can fire on the owner's desktop for a job that finished on another
    machine.

**SV11 · Start `xv server` on demand.**
- **Done when:** `xv apollo` asks apollo's daemon to start `xv server` if it isn't running, and
  waits for it, so xv's server needn't run all the time.

---

## SH: the shell

xsh does what people use ssh for, over the same transport, identities and daemon as the rest of
the suite. It aims for ssh's command line where it can, so habits, scripts and other tools keep
working, and adds what ssh lacks: sessions that survive the network, and keys that are paired
instead of copied.

Every shell story needs the `login` grant (ID4.1). Tools never get it by being tools.

### SH1 · Log in and run commands

**SH1.1 · A login shell.**
As a user, `xsh apollo` gives me my login shell on apollo.
- **Done when:**
  - The far side opens a pseudo-terminal and starts the user's login shell from the password
    database as a login shell, in the user's home folder.
  - `TERM`, the window size, and an allowlist of locale variables (`LANG`, `LC_*`,
    `COLORTERM`, `TERM_PROGRAM`) are sent from the client.
  - The local terminal goes to raw mode and comes back exactly as it was, even after a crash of
    the client (a guard restores it on panic and on signals).
  - The client exits with the shell's exit status.
  - Each session runs in its own systemd scope, so it outlives the daemon (SH2.2) and can be
    limited like any other service.

**SH1.2 · Run a command.**
As a user, `xsh apollo -- df -h` runs a command and gives me its output and exit status.
- **Done when:**
  - Without `-t`, there is no terminal: stdin, stdout and stderr are three separate streams, so
    `xsh apollo cmd 2>err.log` works as with ssh.
  - The command is given as argv. Like ssh, `xsh apollo 'a | b'` runs it through the user's
    shell; `xsh apollo --argv -- prog arg` runs it with no shell.
  - Exit status 255 means xsh itself failed, as ssh does, so scripts can tell the two apart.
  - A remote process killed by a signal is reported with the signal's name.

**SH1.3 · Signals and window changes.**
- **Done when:**
  - A window resize reaches the far side's terminal within one round trip.
  - With a terminal, Ctrl-C and Ctrl-Z go through it.
  - Without one, SIGINT, SIGTERM and SIGHUP to the local `xsh` are forwarded to the remote
    process group.
  - `~.` closes the session and `~?` lists the escapes, after a newline as in ssh. `-e none`
    turns them off.

**SH1.4 · Fast to a prompt.**
- **Done when:**
  - With a warm connection (DM2.3), the prompt appears in under 50 ms on a LAN (the bar).
  - Keystrokes and screen output travel on their own QUIC stream with priority over bulk streams,
    so a running `xs-rs` on the same connection doesn't slow typing.
  - Host names complete from hosts.toml and the paired peers, in bash, zsh and fish.

### SH2 · Sessions that survive

**SH2.1 · Roaming.**
As a laptop user, my shell on apollo is still there after I change networks or wake from sleep.
- **Done when:**
  - The connection migrates across address changes (TR1.4).
  - If the connection is lost, the session stays alive on the far side for a set time (default
    24 hours, `[shell] keep = "24h"`).
  - The client reconnects by itself, and the output produced while it was away is replayed from
    a bounded buffer (default 1 MiB). If more was lost, the client says so and redraws the screen.
  - While reconnecting, the client shows the state on its status line and keeps the last screen.

**SH2.2 · Detach and attach.**
As a user, I detach from a long-running shell and attach to it later, from any of my machines.
- **Done when:**
  - `~d` detaches, and `xsh apollo --attach [NAME]` reattaches. `xsh apollo --sessions` lists
    them with name, start time, last attached, and the command running.
  - `xsh apollo --session build` creates or attaches to a named session.
  - Sessions live in a small holder process of their own, outside the daemon, so restarting or
    upgrading the daemon never kills a shell (TS3).
  - Attaching from a second client either takes over the session or shares it read-only (`--view`).

**SH2.3 · Typing ahead on slow links.** P3
- **Done when:** on links with a round trip over 100 ms, `--predict` echoes typed characters
  locally and underlines them until the far side confirms them, as mosh does. It is off by default,
  and turns itself off in full-screen programs that don't echo.

### SH3 · A drop-in for ssh

**SH3.1 · ssh's command line.**
As a user, `xsh` accepts the ssh options I and my tools already use.
- **Done when:**
  - These work with ssh's meanings: `-l USER` and `USER@HOST`, `-t` and `-T`, `-n`, `-N`, `-f`,
    `-q`, `-v`, `-s` (subsystems, for `sftp`), `-L`, `-R`, `-D` (SH4), `-J` (SH4.4) and `-A`
    (SH4.3).
  - `-p`, `-i`, `-o` and `-F` are accepted and ignored with a warning under `-v`, since keys and
    ports are xsh's own. `-o BatchMode=yes` is honoured: nothing is ever prompted.
  - Hosts are names from hosts.toml or paired peers, and fall back to `Host` aliases in
    `~/.ssh/config` mapped to a paired peer by address.

**SH3.2 · Other programs use it as their ssh.**
- **Done when:** each of these works with xsh in place of ssh, in a test:
  - `rsync -e xsh`;
  - `git` with `GIT_SSH_COMMAND=xsh` (clone, fetch and push);
  - `scp -S xsh` and `sftp -S xsh` (against the far side's `sftp-server`, run as a subsystem);
  - the C++ `xs -e xsh` and `xs-rs -e xsh`;
  - `ansible` with `ansible_ssh_executable=xsh` for a ping and a copy.

**SH3.3 · Copying files.**
- **Done when:** `xsh cp SRC HOST:DST` is a short form of `xs-rs -a` over the xs service (TR2),
  so the fast path for copies is the transfer engine, not a pipe through a shell.

### SH4 · Forwarding

**SH4.1 · Ports.**
- **Done when:**
  - `-L`, `-R` and `-D` (SOCKS5) forward TCP over QUIC streams, one stream per forwarded
    connection. Since BW1, one that carries more than 4 MiB goes on over a TCP lane.
  - They need the `forward` grant. `-R` binds only to loopback on the far side unless the
    peer's grant allows more.
  - `xsh apollo -N -L 8080:localhost:80` holds the forward with no shell.

**SH4.2 · Graphical programs.**
- **Done when:** `xsh -W apollo firefox` runs a Wayland program on apollo and shows it here, by
  carrying `waypipe` over a stream. X11 forwarding (`-X`) is not offered.

**SH4.3 · Agents, carefully.**
- **Done when:**
  - `-A` forwards the local ssh-agent socket, for `git push` on the far side to a server that
    only knows ssh. It needs the `agent` grant, warns once per session, and is off in config by
    default.
  - xsh's own machine key is never forwarded. Work that needs this machine's authority on another
    machine uses a one-transfer delegation token instead (K14, TR2.4).

**SH4.4 · Jumping through a peer.**
- **Done when:** `xsh -J bastion target` reaches a target that only `bastion` can reach.
  - The client opens a stream on bastion that bastion connects to the target. The client then runs
    its own handshake with the target through that stream, as ssh's ProxyJump does, so bastion
    carries only ciphertext.
  - It needs the `relay` grant on bastion.
  - Hole punching and relays make this rare, but it covers private networks.

### SH5 · Who logs in, and as whom

**SH5.1 · Logins on my own machines (user mode).**
- **Done when:** in user mode the shell runs as the daemon's user, and only peers with the `login`
  grant get it. `xsh pair` asks whether the new peer may log in, and the default is no.

**SH5.2 · Logins on shared machines (system mode).**
- **Done when:**
  - In system mode (DM4), a session for a key mapped to a local user opens through PAM: account
    checks, limits, the motd, and `pam_systemd`, so the session has a logind session and its
    own `XDG_RUNTIME_DIR`.
  - utmp, wtmp and lastlog are written, so `who` and `last` show xsh logins.
  - `-l USER` picks among the users the key is mapped to. Root logins are refused unless a peer
    is explicitly mapped to root.

**SH5.3 · A second factor for sensitive machines.**
As the owner, a login to the NAS needs more than a stolen laptop's key.
- **Done when:** a host's `[shell] confirm = "fido2"` needs a touch of a security key on the
  client, and `confirm = "device"` needs an approval on another paired device (a notification
  with Allow and Deny). Both apply to shells and commands, not to tool services.

**SH5.4 · What happened, and when.**
- **Done when:**
  - Every login and command is in the audit log (ID4.3): peer, user, start, end, exit status,
    and the command's argv.
  - In system mode, `[shell] record = true` also records sessions in asciicast format, readable
    only by root.

### SH6 · A terminal that looks right

**SH6.1 · Terminal descriptions travel.**
As a user of kitty, Ghostty or WezTerm, programs on the far side know my terminal.
- **Done when:** if the far side has no terminfo entry for my `TERM`, xsh sends the local entry and
  installs it in the far side's `~/.terminfo` on first use, instead of falling back to
  `xterm-256color`.

**SH6.2 · Clipboard and colours.**
- **Done when:** OSC 52 clipboard writes, true colour, hyperlinks (OSC 8) and the kitty keyboard
  protocol pass through unchanged. `[shell] osc52 = "write" | "off"` controls the clipboard.

---

## OP: a systemd service

### OP1 · Install and run

**OP1.1 · `xsh install`.**
As the owner, one command sets up the daemon on a machine.
- **Done when:**
  - It writes the systemd user units (`xsh.service`, and `xsh.socket` for activation) as
    `xq service install` does.
  - It enables lingering (`loginctl enable-linger`) so the daemon starts at boot without a login,
    saying so and asking first.
  - It opens the port in firewalld or ufw if present, again asking first.
  - It makes the identity, and prints the fingerprint and the next step (pairing).
  - `xsh uninstall` reverses each step it took.

**OP1.2 · `--system` for shared machines.**
- **Done when:** `xsh install --system` (as root) creates the `xsh` user and the system
  units of DM4, with `/var/lib/xsh` and `/etc/xcalibur/xsh.toml`.

**OP1.3 · One port.**
- **Done when:**
  - The daemon listens on UDP and TCP 47820 by default: QUIC on UDP, lanes on TCP. This sits
    beside xv's 47810 and 47811 and xsend's example 47812.
  - The port is set in config, and is also open to socket activation.

**OP1.4 · Packaged.**
- **Done when:** the Arch package and the Debian package install the binary, the units (disabled),
  the man page and completions. The multicall binary carries `xsh` too (CONTRACT-3).

### OP2 · A well-behaved service

**OP2.1 · Readiness and watchdog.**
- Verified with a transient systemd user unit using `Type=notify` and a 30 s watchdog.
  After readiness, the instance accepted TCP and had its identity on disk. Watchdog
  notifications arrived 9.999 s apart. Suspending the daemon triggered a watchdog
  restart and the replacement listened on the same port.
- **Done when:** the unit is `Type=notify`. The daemon reports ready only once its listener and
  identity are up, and pings the watchdog every 10 s. A hung daemon is restarted by systemd.

**OP2.2 · Hardening.**
- **Done when:**
  - The units set what systemd allows for a user or system service: `NoNewPrivileges`,
    `ProtectSystem=strict` with the state folder writable, `PrivateTmp`, `RestrictAddressFamilies`,
    `SystemCallFilter=@system-service`, `MemoryMax`.
  - Built-in services that only read (`fs`, `stats`, `xsum`) also restrict themselves with
    Landlock to their exports.
  - Shells and commands (SH, SV5) are not children of the sandboxed daemon. They start in
    transient scopes created by the systemd manager (or through PAM in system mode), so `sudo`,
    package managers and anything else a login needs work in them, and the daemon's own
    restrictions stay tight.
  - `systemd-analyze security` scores the system unit under 3.0.

**OP2.3 · Logs in the journal.**
- **Done when:** the daemon logs structured fields (`PEER=`, `SERVICE=`, `EXPORT=`) to journald.
  `journalctl --user -u xsh PEER=laptop` works, and levels follow `-v` and config.

**OP2.4 · Restart without dropping transfers.**
- **Done when:**
  - On restart or upgrade, clients see a retryable error.
  - xs-rs reconnects and resumes from the verified prefix.
  - Stdio services that can reattach (the xdis agent) do.
  - A test restarts the daemon mid-transfer (TS3).

### OP3 · A fleet of daemons

**OP3.1 · Install everywhere.**
- **Done when:** `xsh install --ssh @all` copies the binary and runs `install` on every host
  in hosts.toml over ssh, then pairs them (ID2.1). This is the last time ssh is needed for the
  suite.

**OP3.2 · Upgrade over itself.**
As the owner, `xsh upgrade --all` moves every machine to my version through xsh, not ssh.
- **Done when:**
  - The binary is sent over SV1 and checked against a signed `SHA256SUMS` (K20).
  - It is swapped atomically, and the daemon restarts (OP2.4).
  - A host that fails to come back within 30 s is rolled back by its own systemd (the previous
    binary is kept).

**OP3.3 · Health at a glance.**
- **Done when:** `xsh fleet` lists every host: version, uptime, reachable, path, last error.
  A host on an older protocol version is flagged.

### OP4 · Beyond Linux

**OP4.1 · macOS.**
- **Done when:** `xsh install` on macOS writes a launchd agent. The transport, the `xs`
  service and the bar's Mac–mars row pass. kTLS and cgroups are absent and reported as such.

**OP4.2 · Windows, later.**
- **Done when:** a Windows service build passes the `xs` service's smoke tests. This is what F10
  needs for machines without OpenSSH. It follows the Windows ports of xs-rs (F13).

---

## TS: testing, with file transfers as the measure

The transport is judged by `xs-rs` transfers. Correctness, speed and failure behaviour are all
measured by copying files. The shell gets functional tests of its own (TS8), and its data path is
measured by copying files too: through `rsync -e xsh` and a `tar` pipe. The other services get
one smoke test each.

Every suite here runs in network namespaces on one machine unless it says otherwise. Corpora stay
small in CI. The large corpora and the benchmarks live on disk, never in `/tmp`, which is a RAM
tmpfs on the owner's machine. Tests run per crate (`cargo test -p`), never the whole workspace at
once.

### TS1 · Every xs-rs test, over xsh

**TS1.1 · The suite runs twice.**
- The Phase 1 CI fixture runs the attributes, dry-run, everyday, layout,
  listing and type-change binaries with both the SSH stand-in and xsh routes.
  The listing checks cover missing-source diagnostics as well as the status
  code. CI also runs these binaries with two paired daemons in separate
  network namespaces and under UIDs 65533 and 65534. The worker has an
  ID-mapped view of the scratch directory so that the same assertions can
  check contents, permissions and errors on either side. A Linux guest
  passed all six binaries and the LAN smoke checks with that setup.
  A separate run passed all 72
  remote rsync comparison cases. Coverage of the remaining binaries is open.
- **Done when:**
  - xs-rs's integration tests take a transport parameter. CI runs them over ssh (an ssh stand-in,
    as today) and over two xshs in separate network namespaces, with separate identities and
    users.
  - Both runs pass the same tests.
  - The difftest scenarios against rsync pass over xsh too.

**TS1.2 · What a copy carries.**
- `tools/xsh/tests/lan.py` checks both directions over the three direct transport
  modes. It uses `xsum diff` for regular-file contents and checks symlinks,
  hard links, sparse allocation, xattrs and ACLs separately. The full run
  verified 100,000 small files and a 20 GiB sparse file in both directions
  over single-stream QUIC, TCP lanes, and QUIC fallback lanes. The full
  `tools/xsh/tests/relay.py` run verified the same corpus in both directions with
  inter-router UDP blocked and the private relay carrying the traffic.
- **Done when:** each of these arrives byte-identical over every transport mode (one stream,
  lanes, QUIC fallback, relay), checked with `xsum diff`:
  - empty files, a 1-byte file, exact multiples of 1 MiB, a file one byte over a lane's record
    size;
  - a 20 GiB sparse file;
  - non-UTF-8 names;
  - symlinks, hard links, xattrs and ACLs where negotiated;
  - 100,000 small files;
  - deep trees.

**TS1.3 · Push, pull, export and remote to remote.**
- **Done when:** each direction and each addressing form (`xsh:host/`, plain `host:` with `auto`,
  `host::export/`, TR2.4) has its own test, including the refusals: a read-only export, a path
  outside an export, a guest without the grant.

### TS2 · Links that aren't a LAN

**TS2.1 · An emulated network.**
- `tools/xsh/tests/netem.py` completed the eight isolated veth profiles below with
  8 MiB transfers. Each profile prints a transfer time, rate, and byte check.
- **Done when:** a test harness builds two namespaces joined by a veth pair with `tc netem`, and
  runs a fixed transfer under each profile:
  - round trips of 0, 20 and 100 ms;
  - loss of 0, 0.1 and 1%;
  - rate caps of 100 Mb/s, 1 Gb/s and none;
  - a reordering profile.

  Throughput and correctness are recorded per profile.

**TS2.2 · NAT and relays.**
- `tools/xsh/tests/relay.py` verified 24 MiB in each direction behind two
  masquerading routers. Packet counters confirmed that most bytes traveled
  directly after hole punching. Blocking all UDP between the routers
  produced zero forwarded UDP bytes and kept both copies on the relay.
  The final progress reports matched each path.
- **Done when:**
  - Each end sits behind a masquerading namespace router (nftables), with a local iroh relay in a
    third namespace.
  - The transfer completes through hole punching, and again with UDP between the routers blocked,
    through the relay.
  - The path reported matches the path taken.

**TS2.3 · A firewall that drops TCP.**
- The TCP-drop profile completed an 8 MiB transfer in 3.323 s and the
  progress event reported `tcp_unavailable` with QUIC data lanes.
- **Done when:** with TCP to the port dropped, lanes fail fast, data moves to QUIC (TR3.6), and
  the transfer completes with the step down reported.

### TS3 · Failures in the middle

**TS3.1 · Kill and resume.**
- `tools/xsh/tests/retries.py` completed all 100 trials at 2 GiB with seed 221.
  Faults were injected with roughly 535 to 1,537 MiB allocated in the receiver's
  staging file. Inotify recorded one atomic publication per trial, and the
  retried directory tree matched the source, including file bytes, mode, and
  modification time.
- TCP resets replaced their lane in 26–86 ms. Client address changes
  replaced it in 344–926 ms. Both finished on the original QUIC connection.
  Either daemon kill or a QUIC packet drop returned exit 30 and the explicit
  retry succeeded. Both attempts used `--delete` and default atomic writes.
  Every receiver kill left a hidden staging file that the retry removed.
- The CI workflow includes a reduced matrix with one 96 MiB trial per fault.
- **Done when:** each of these happens at random points in a 2 GiB transfer, 20 times each, and
  every run ends with an identical tree after a retry, with no partial file ever under its real
  name:
  - the sending daemon is killed;
  - the receiving daemon is killed;
  - one lane's TCP connection is reset;
  - the control connection is dropped;
  - the client's address changes.

**TS3.2 · Revoke during a transfer.**
- `tools/xsh/tests/failures.py` removes a peer after the receiver begins writing.
  Single-stream QUIC, TCP lanes, and fallback QUIC lanes all stopped within
  0.4 s in the isolated run and left no output file. The daemon closes both
  the authenticated connection and its associated transfer tasks on revocation.
- **Done when:** removing the sender's key mid-transfer stops it within 1 s. The receiver keeps
  nothing published from the interrupted file.

**TS3.3 · Full disk and slow disk.**
- `tools/xsh/tests/failures.py` pushes 8 MiB over three TCP lanes into a 1 MiB
  tmpfs and checks for exit code 11 and cleanup. The four-lane slow-disk
  fixture copied 2 GiB with a 10 MB/s cgroup write limit and `--fsync`.
  It verified the destination byte for byte at 9.998 MB/s. Sender and
  receiver RSS peaked at 228.1 MiB and 91.2 MiB. Neither grew after warm-up.
- **Done when:** a receiver that runs out of space fails cleanly with exit code 11, as rsync does.
  A receiver throttled to 10 MB/s holds the sender's memory flat (TR4.2).

### TS4 · Benchmarks against ssh, on real machines

**TS4.1 · The lab matrix.**
- **Done when:**
  - xs's lab harness (`benchmarks/lab`) gains xsh as a transport.
  - It runs the bar's rows on these pairs:
    - freya ↔ neo (1 GbE, Pi 5 with AES);
    - freya ↔ orion (Pi 4, no AES);
    - the Mac ↔ mars direct cable;
    - freya ↔ apollo at 10 GbE once apollo and a 10 GbE path are available.
  - It uses these corpora: one large file, `mixed-bimodal`, 100,000 small files, and a no-op
    over 100,000 files.
  - For each it reports xsh (one stream, lanes, lanes with kTLS) against ssh (ChaCha20, and
    AES-GCM by K1), with wall time and CPU on both ends, and the lab's usual repetitions and
    margins.

**TS4.2 · CPU per byte.**
- **Done when:** each benchmark reports CPU seconds per GB on both ends, so the Pi rows show
  whether sshd's cost is gone, not just whether wall time moved.

**TS4.3 · Results kept, regressions caught.**
- **Done when:** results go where the lab keeps its results (the `bench-data` branch), and a
  loopback version of the large-file and small-files rows runs in CI and fails on a 15%
  regression.

### TS5 · Security tests

**TS5.1 · Strangers get nothing.**
- **Done when:** tests show the following:
  - an unknown key, a revoked key and a guest without a grant are refused, with no service
    started;
  - the daemon's log carries no detail beyond the refusal and the fingerprint;
  - a TCP lane without a valid session token is dropped before its first record is parsed.

**TS5.2 · No downgrade.**
- **Done when:** a peer that offers only X25519, or that tries to resume a session with a
  classical group, is refused in both directions. The ML-DSA binding (ID3.1) fails if a byte of
  the exporter value or the signature changes.

**TS5.3 · No replay, no lane theft.**
- **Done when:** a recorded lane handshake replayed against the server fails. A lane token from
  session A is refused on session B. 0-RTT data is never accepted for any service.

**TS5.4 · Fuzzing.**
- **Done when:** the service header, the lane token record, the stdio service framing and xs-wire
  with lanes are fuzzed nightly (K27), with crashes kept as fixtures. Limits a peer can't push
  past (K28) are tested: header size, streams per peer, lanes per session.

**TS5.5 · Paths never escape.**
- **Done when:** for every export kind, transfers that use `..`, absolute paths, symlinks out of
  the export, and races that swap a directory for a symlink mid-transfer are all refused, with
  `openat2` on Linux.

### TS6 · Versions apart

- **Done when:** CI runs the TS1 transfer subset between the current build and the previous
  release, both ways. A protocol bump without a compatibility path fails the job.

### TS7 · One smoke test per service

- **Done when:** SV2 to SV11 each have one end-to-end test through two daemons in namespaces,
  covering:
  - a file sent with xsend;
  - an xdis agent task run, then reattached after a daemon restart;
  - an `xq --on` job;
  - an `exec` command, refused and then allowed;
  - one second of stats;
  - an `xsum diff`;
  - an `fs` listing and range read;
  - an append-only refusal;
  - an event seen from the other side;
  - `xv server` started on demand.

### TS8 · The shell

**TS8.1 · Through a real terminal.**
- **Done when:** a test harness drives `xsh` in a pseudo-terminal between two daemons in
  namespaces, and checks:
  - a prompt appears, typed commands run, and `exit 3` gives exit status 3;
  - a resize reaches `stty size` on the far side;
  - Ctrl-C stops `sleep 100` and leaves the shell running;
  - `~.` and `~d` work, and the local terminal's modes are restored afterwards;
  - stdout and stderr stay separate without `-t`;
  - a peer without the `login` grant gets no shell, and no process starts on the far side.

**TS8.2 · Sessions survive.**
- **Done when:** a shell running `seq 1 1000000 | pv -qL 10000` survives each of these, and shows
  the output it missed:
  - the client's address changes;
  - the link drops for 5 minutes;
  - the client is killed and `--attach` is run;
  - the daemon on the far side is restarted.

**TS8.3 · Other programs, and their file transfers.**
- **Done when:**
  - SH3.2's list runs as tests: `rsync -e xsh`, `git` clone and push, `scp -S xsh`,
    `sftp -S xsh`, `xs -e xsh`, `xs-rs -e xsh`.
  - The TS1.2 tree arrives byte-identical through each of them.
  - TS4's large-file and small-files rows are measured for `rsync -e xsh` against `rsync -e ssh`,
    and for a `tar` pipe through each, on freya ↔ neo.

**TS8.4 · Forwards.**
- **Done when:** a 1 GiB download through `-L` arrives intact, `-D` serves a SOCKS5 client, and a
  peer without the `forward` grant is refused.

---

## Order of work

| Phase | Stories | At the end of it |
|---|---|---|
| 0. Decide | The decisions below; an ADR for the transport stack that builds on K8 | The design sketch is agreed or changed |
| 1. No ssh | TR1.1–TR1.3, TR2.1, ID1, ID2.1, ID4.1, DM1.1, DM2.2, OP1.1, OP1.3, TS1.1, TS5.1 | `xs-rs -a SRC/ xsh:apollo/DST/` with sshd stopped, through a systemd user service; xs-rs's test suite passes over it |
| 2. Faster than ssh | TR3, TR4.1, TR4.2, TR4.6, TR5.1, TS1.2, TS4 | Lanes, kTLS and cipher by hardware; the bar's speed rows met on the lab pairs |
| 3. Everyday | TR2.2, TR1.4, TR1.5, TR3.6, TR6.1, TR6.2, DM2.1, DM2.3, DM3, OP2, TS2, TS3, TS5.2–TS5.5 | Plain `host:path` uses xsh; warm shared connections; failures and odd networks tested |
| 4. A shell | SH1, SH2.1, SH2.2, SH3.1, SH3.2, SH3.3, SH4.1, SH5.1, SH5.4, SH6.1, ID4.3, TS8 | `xsh apollo` replaces `ssh apollo` day to day, with sessions that survive; rsync, git and scp run over it |
| 5. The suite moves over | DM1.2, DM1.3, DM5, SV2–SV7, ID2.2, ID2.4, OP3.1, TS7 | xsend, xdis2 agents, xq, xon, xtop and xsum work with no ssh |
| 6. Beyond my machines | TR2.3, TR2.4, ID2.3, ID2.5, ID3, ID4.2, DM4, SH5.2, SH5.3, SH4.3, SH4.4, SV8, SV9, TR6.4 | Exports for guests and phones; append-only backups; hybrid PQ authentication; a system daemon with PAM logins for the NAS |
| 7. The rest | TR4.3–TR4.5, TR5.2, TR5.3, TR6.3, TR6.5, DM1.4, SH2.3, SH4.2, SH6.2, SV10, SV11, OP1.2, OP1.4, OP3.2, OP3.3, OP4, TS6 | Fleet upgrades, relays of my own, events across machines, typing ahead, Wayland apps, macOS |

Phase 1 copies with one stream, exactly as xs-helper does today, so the daemon, identity and
pairing are proven before the harder lane work begins. The shell waits for phase 3, because it
needs warm connections, roaming and the failure tests to be worth switching to.

---

## Decided

| Date | Decision |
|---|---|
| 2026-12-11 | The project is named **xsh** (it began as "xdaemon"). The binary, the systemd units, the folder and the mDNS service all use `xsh`. The name fits plan.md §2.1 (`x` + 1–4 letters). Checked: no `xsh` in Arch's official repositories and no Homebrew formula. The only other `xsh` found is the XML editing shell in CPAN's XML::XSH2, which no distribution installs by default |
| 2026-12-11 | plan.md principle 5 becomes "ssh or xsh". Every tool keeps working over ssh with no daemon; xsh is recommended, and installed only by `xsh install` |
| 2026-12-11 | xsh is also an interactive shell for people: `xsh HOST` logs in, as `ssh HOST` does, with roaming and resumable sessions (SH). Shells and commands need the `login` grant, which no role implies |
| 2026-12-13 | `xsh` keeps its admin commands, and any other first word is a host. `xsh -- NAME` reaches a host named like a command |
| 2026-12-13 | A terminal session without a client lives 24 hours (`[shell] keep`), a command 10 minutes. Closing the terminal window ends a plain login, not a named session |
| 2026-12-13 | `login` is asked at pairing, default no. Revoking a grant ends that peer's sessions at once |
| 2026-12-14 | The daemon proxies shared streams and passes no descriptors. Commands with forwards keep a connection of their own, because they open many streams and nobody waits for them to begin |
| 2026-12-14 | The holder serves a client's TCP lane itself, with the TLS keys that the daemon gives it. The daemon still accepts and authorizes it, and the lane ends with the daemon's connection to the holder |
| 2026-12-14 | Version 2 of the `forward` service numbers its bytes, so a connection can move between QUIC and TCP. Version 1 stays for older peers. A forward that is cut ends in a reset, not in a regular end |
| 2026-12-13 | The audit file holds commands with their arguments and is private to its owner. The journal, which more accounts may read, gets the same records without them |

## Decisions for the owner

| Question | Options | Suggested |
|---|---|---|
| The crate name for the transport | `x-link` in `crates/common` / `xsh-link` beside the daemon | `x-link` in `common/`, since xs-rs, xsend, xdis and xq all link its client side |
| User or system service by default | User service with linger / system service with privilege separation | User for v1 (the owner's machines); system mode, with PAM logins, in phase 6 for shared machines |
| Control plane | iroh QUIC / plain QUIC (quinn) with our own discovery / TLS over TCP only | iroh: dial by key, LAN discovery, hole punching and relays, already in xs-helper and xsend |
| Data plane | Per-lane TLS 1.3 over TCP / `--direct`'s AEAD framing (K9) / QUIC streams only | Per-lane TLS 1.3 with kTLS, chosen finally by TR4.6's numbers |
| Address syntax | `xsh:HOST/PATH` / `xsh://HOST/PATH` / only plain `HOST:PATH` with hosts.toml | Plain `HOST:PATH` with `transport = "auto"` for everyday use; `xsh:HOST/PATH` to force it; `HOST::EXPORT/PATH` for exports |
| Port | 47820 / 22 for an "ssh replacement" look / random | 47820 UDP and TCP, beside xv's 47810–47811 |
| Relays | n0's public relays / only my own / none | n0's by default (they see only ciphertext, with hybrid-only TLS); `lan_only` and my own relay as options |
| xv's identity | xv adopts the machine identity / stays separate | Adopt it after phase 5, so one pairing covers every tool; xv's media path stays its own |
| xq's daemon and xsh | Merge / separate processes, xsh as the network door | Separate (DM5.3); revisit when xdis2's daemon settles |
| ssh-agent forwarding (`-A`) | Never / with a grant and a warning / as ssh does | With the `agent` grant and a warning; off in config by default |
| Interactive logins on macOS | Through launchd as the user / not offered | The same as Linux user mode once OP4.1 lands; no system mode on macOS |
