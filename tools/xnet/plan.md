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
ordinary user access and represent unavailable readings as missing. Initial collection
targets Linux. macOS socket collection remains an open item in the utilities backlog.
