# xnet — plan

[E14 in the utilities backlog](../../backlog-utilities.md#6-e14--xnet-the-network--p2--l)
owns the acceptance criteria. The [suite plan](../../plan.md#5-the-suite-contract) defines
command-line, configuration, output, and exit-code conventions.

## Scaffold

The `xnet` crate has a headless interface sampler and a thin CLI. The sampler accepts a
proc root for fixture-based work and preserves missing rates. The CLI takes a single
local snapshot in table or JSON form. The command definitions generate the man pages
and shell completions.

## Milestones

| Story | Work |
|---|---|
| XNET-1 | Use the shared E10 socket reader (BLK-3) with Linux `sock_diag` TCP counters and `/proc/PID/fd` ownership joined by inode. Identify processes by PID and start time, as xtop does, and show how many processes were unreadable. Add the live table with download, upload, connection count, and peers. Reverse DNS requires `--names`. The interface total includes brief connections that can be missed between polls. The remainder includes traffic from other users and UDP, including QUIC. |
| XNET-2 | Add a ten-second default link test with a preflight data estimate and `--limit`. Measure both directions, one and several streams, CPU at both ends, and response time under load. Use `x-hosts` and the suite's `hosts.toml` to start a run-scoped peer over SSH or xsh, with an ephemeral port and teardown on disconnect or completion. Check scheduling class and validate throughput within 5% of `iperf3` on an idle link. See the [xsh tuning notes](../xsh/tuning-notes.md). |
| XNET-3 | Report adapter speed and duplex at both ends, path MTU, Wi-Fi signal, loss and retransmits, CPU saturation, and offloads. Include measured evidence and list unavailable checks. |
| XNET-4 | Add `xnet path HOST` via unprivileged ICMP sockets where permitted. Explain intermediate-hop loss that does not persist downstream. |
| XNET-5 | Resolve `xnet test --hosts @lan` through `x-hosts`. Estimate the full runtime and ask for confirmation before testing pairs sequentially. |
| XNET-6 | Revisit UDP and QUIC attribution with a kernel-access trial of its own (XTOP-D6's is done, and that story was dropped) and the backlog's decision on a privileged helper. |

Remote monitoring should follow xtop's `--hosts` model. End the remote sampler when its
stdin closes and escape remote text before terminal rendering. Obtain measurements with
ordinary user access and represent unavailable readings as missing. Linux is the primary
collection target; macOS traffic collection is now available through the system's ordinary
user tools (see the status and decisions below), while macOS path probing and Linux-specific
link diagnostics remain unavailable as listed.

## Status and decisions (2026-12-15)

| Story | State | Notes |
|---|---|---|
| XNET-1 | Implemented | Linux: `sock_diag` TCP counters + `/proc/PID/fd` ownership, `(pid, start_time)` identity, shared-socket billing, `/proc/net/dev` interface totals. macOS: `netstat -anv -p tcp` rx/tx counters + owning PID, `ps -o lstart` start-time identity, `lsof` full IPv6 endpoints, `netstat -ibn` interface totals. Both: remainder row, unreadable count, `--names` PTR lookups only on request, live and static JSON/table views; brief connections remain in the interface total. |
| XNET-2 | Implemented | Four phases share the duration (ten seconds by default; one and several streams, both directions); receiver-counted bytes, process CPU both ends, response time via separate PING/PONG connection under load; preflight estimate and `--limit`; peer over ssh/xsh/x-hosts with ephemeral port and per-run token; scheduling-class warning; teardown on quit, disconnect or stdin EOF. |
| XNET-3 | Implemented | Adapter speed/duplex/MTU/state, path MTU, Wi-Fi signal, interface drops/errors, TCP retransmits, CPU saturation and offloads at both ends, with measured findings and an explicit unavailable list. |
| XNET-4 | Implemented | `xnet path HOST` via unprivileged `SOCK_DGRAM` ICMP/ICMPv6 sockets and `IP_RECVERR`; explains intermediate-hop loss that does not persist downstream. |
| XNET-5 | Implemented | `xnet test --hosts SELECTOR` via `x-hosts`: unordered pairs, runtime estimate, confirmation prompt (with `--yes`), sequential execution, per-pair failure rows and non-zero exit. Remote-to-remote pairs run the client on the first endpoint and the peer on the second. |
| XNET-6 | Closed — deferred | No per-process UDP/QUIC attribution in 0.1; those bytes stay in the "other users and UDP" remainder (including QUIC) and are documented rather than guessed. This is the recorded kernel-access decision: xnet stays unprivileged and adds no privileged helper. Revisit only if the owner answers question 3 in `backlog-utilities.md` §9 and a kernel-access trial of its own approves a privileged helper. |

**XNET-2 iperf3 validation (2026-12-15):** release build on an idle 5 Gbit/s shaped link
(Docker Linux arm64, `tc qdisc replace dev lo root tbf rate 5gbit burst 2mbit latency 20ms`):
three default 10-second xnet runs measured 4.990–4.993 Gbit/s across all four phases and
iperf3 measured 4.99 Gbit/s in every matching direction and stream count — maximum
difference ≤ 0.1%, within the required 5%. The full environment, commands and numbers are in
[`docs/iperf3-validation.md`](docs/iperf3-validation.md). Data-stream chunks were raised to
256 KiB during tuning; the first debug-build loopback run was CPU-bound and was not used as
the acceptance measurement.

Decisions made while building:

- The live table and reports use the xxplorer Blackbird dark palette (see `src/ui.rs`), with
  truecolor/256-colour backgrounds when the terminal supports them, striped rows, chrome
  header/status bars and amber accent; `--color` and `NO_COLOR` are respected through
  `x-term`.
- Interface-only output is kept behind `--interfaces` (JSON stays the original array shape)
  so `--json` without it can carry the full process traffic report.
- Reverse DNS is a small bounded UDP PTR client in safe Rust (`src/resolver.rs`), queried
  only with `--names`, cached per run and testable against a local responder.
- `--limit` rates are bits per second by default (`100M`, matching `iperf3 -b`); byte units
  are requested explicitly with `B` (`10MB/s`, `1MiB/s`).
- Linux syscall access (`getifaddrs`, `IP_MTU`, ICMP sockets/error queue) is confined to
  `#[allow(unsafe_code)]` modules `diag::linux` and `path::linux`; the rest of the crate
  keeps `unsafe_code = "deny"`.
- **macOS traffic collection (2026-12-15):** the formerly open macOS socket item is
  implemented without unsafe/libproc by parsing the system's own `netstat -anv -p tcp`,
  `ps -o lstart` and `lsof -F pcnT` output as an ordinary user. It shares the Linux report
  model and missing-owner accounting; path probing remains Linux-only and macOS link-test
  diagnostics list the unavailable Linux-specific checks. Interface sampling on macOS comes
  from `netstat -ibn` and is tested in the CLI integration suite.
- **XNET-6 kernel-access decision (2026-12-15):** xnet 0.1 stays unprivileged and ships no
  setuid/root helper. Per-process attribution remains TCP-only via Linux `sock_diag`; UDP and
  QUIC stay in the clearly labeled remainder row ("other users and UDP", incl. QUIC). The
  story is closed as deferred, not implemented, until the owner decides backlog question 3 and
  a trial of its own approves it; the wording in the app does not suggest per-process UDP numbers exist.
