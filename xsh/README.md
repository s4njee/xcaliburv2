# xsh

`xsh HOST` logs in to a paired machine, as `ssh HOST` does, with sessions that
survive a lost network. `xshd` serves those logins, file transfers, host
telemetry and configured stdio commands for paired machines. The `xsh` connector uses Iroh QUIC and requires X25519MLKEM768. The receiver
checks the client's full pinned key before it accepts a service request.

Build the three binaries together:

```sh
cargo build --locked -p xsh -p xs-rs --bins
```

Install `xsh`, `xshd`, and `xs-rs` on the hosts that need them. Keep
`xsh` beside `xs-rs` or on PATH. Set `XS_XSH_BIN` to select a different
connector executable.

## Pair and transfer

On each Linux receiver, run `xsh install` to enable `xsh.socket` and start
`xsh.service`. The user manager listens on both UDP and TCP and starts the
daemon on demand. The daemon signals readiness after both listeners are
available and sends a watchdog heartbeat every 10 seconds while running.
The installer asks before enabling user lingering and before opening the
port in firewalld's default zone or in UFW. UFW may require `sudo`.
Without a terminal, installation leaves lingering and new firewall rules
alone. `xsh install --dry-run` prints the two unit files.

The systemd service starts in the user's home directory. Run `xshd serve`
to serve in the foreground, where relative paths resolve from its working
directory.

Run `xsh reload` to validate `xsh.toml` and `hosts.toml` and apply the daemon's
peer policy, service commands for new streams and idle timeout. It reports
configuration errors and indicates when listener or discovery changes require
a restart. `SIGHUP` performs the same reload and writes its result to the
daemon log. The daemon also watches
`xsh.toml` for peer edits so removals take effect even when the host catalog
needs repair. Outgoing commands read the host catalog when they run.

`xsh status` shows the daemon's fingerprint, port, uptime, version, active
connections, services, and cumulative traffic. `--json` emits a snapshot
for scripts. `--watch` refreshes once a second and can be combined with
`--json` for one snapshot per line. Stream counts cover authorized service
requests. Traffic counts bytes crossing the service streams, including data
lanes, once per handoff to or from the service.

`xsh peers` lists every pin with its role, last-seen time, path, and last
advertised version. An authenticated connection in the local daemon gives
a current reachability result. Otherwise reachability is unknown until
`xsh peers --probe` checks the pins in parallel. Older daemons can answer
the reachability check without reporting a version. Use `--json` for a
machine-readable list. `reachable` is `null` when the current state is
unknown. `last_seen_unix_secs` records the most recent authenticated
observation. A failed probe includes an `error` and preserves prior history.

`xsh stats PEER` streams one JSON sample per second from a Linux daemon.
Each sample contains `host` measurements and a `gpus` list. The stream
uses the suite's shared host sampler for CPU load and clocks, temperatures,
memory, network and disk rates, and GPU telemetry available from the driver.
Owners can subscribe directly. Guests need `grants = ["stats"]` in their
peer entry. Use `--count N` to collect a finite series.

For hosts in the suite's `hosts.toml`, `xsh pair --ssh @all` pins each
selected host on every other host using the SSH host keys already trusted
on the machine doing the pairing. It reports each pair's result. You can
also pair two hosts by running `xshd identity --json` on each and
exchanging the full keys over a trusted channel. Pin each key on the
opposite host:

```sh
xshd peers add apollo FULL_KEY --address 192.168.1.22:47820
xshd peers list
xshd peers list --json
```

An explicit address is optional when discovery can find the peer.
The list shows short fingerprints. `--json` includes each peer's full pinned public key.
`xshd peers remove NAME` revokes a pin and closes that peer's active
connections when the daemon reloads the configuration. Guest peers require an
authorized service. The raw `xs` service is available to owner peers.

```sh
xs-rs -av src/ xsh:apollo/backups/src/
xs-rs -av xsh:apollo/backups/src/ restored/
xs-rs -av --lanes 4 src/ xsh:apollo/backups/src/
xs-rs --list-only xsh:apollo/backups/src/
xs-rs -a src/ xsh:apollo:/absolute/destination/
```

The machine doing the transfer can dial without a local daemon. A plain
`apollo:backups/src/` uses xsh if the `apollo` pin answers within 300 ms.
Otherwise it uses SSH. Set a per-host policy in
`$XDG_CONFIG_HOME/xcalibur/hosts.toml` (or `$XCAL_HOSTS`).

```toml
[[host]]
name = "apollo"
ssh = "apollo"
transport = "auto"
address = "192.168.1.22"
port = 47820
```

`auto` is the default. `xsh` requires the paired daemon and `ssh` always
uses the remote shell. `-e`, `XSYNC_RSH`, `RSYNC_RSH`, and `--rsync-path`
keep plain addresses on the remote-shell path. The transport appears in
verbose output and JSON progress. You can always address the daemon
explicitly with `xsh:apollo/PATH`.

The optional `address` is an IP address or DNS name for the paired daemon.
`port` defaults to 47820. Set it to the external port when forwarding UDP
and TCP to a daemon on a different port. xsh first dials this address using
the pinned key. If the peer is unreachable there, xsh tries the saved
addresses and the configured discovery methods. Automatic selection for
plain `host:path` still has a total budget of 300 ms before it uses SSH.

Transfers start with one TCP data lane. xsh tries another after measuring
throughput at the receiver and continues growing the active set while each
trial improves throughput by more than 10%. The maximum follows the
sender's `-j` value, with a default of 8 and a cap of 16. A rejected trial
finishes any data already queued on its socket.

`--lanes N` fixes the count. `--lanes 0` carries the data on the QUIC
control stream alone. TCP lanes authenticate the same keys with hybrid
TLS 1.3 and are bound to their own transfer. If the first TCP lane is
unavailable, the requested lanes use separate encrypted QUIC streams.
A daemon that predates adaptive lanes uses one data lane with a current
client. Verbose output reports changes to the active lane count. In JSON,
`requested_lanes` is the cap when `adaptive` is true, and `lanes` is
the active count at the time of the event.
`--bwlimit` caps the combined rate across the control stream and all lanes.

With current clients and daemons, QUIC can follow a change in network
address while the transfer is running. On a detected TCP failure or path
change, xsh opens a fresh authenticated socket and resends unconfirmed
records. The receiver acknowledges each complete record that it hands
to xs-engine. Each sending lane retains up to 8 MiB of data for replay. This
recovery uses the original QUIC connection and the running receiver.

## Log in and run commands

A peer needs the `login` grant on the machine it logs in to. No role implies
it. `xsh pair` asks whether the newly paired hosts may log in to each other,
and the default is no. Allow or stop it later on the target machine:

```sh
xshd peers grant laptop login
xshd peers revoke laptop login
```

A revoked grant ends that peer's sessions at once. Sessions run as the
daemon's user.

```sh
xsh apollo                     # a login shell
xsh apollo 'df -h | head -3'   # a command, through the login shell
xsh apollo --argv -- prog arg  # a program, without a shell
xsh cp -v src/ apollo:dst/     # a copy, with xs-rs -a
```

Without a terminal, stdin, stdout and stderr stay separate. `xsh` exits with
the command's status, with 128 plus the number of the signal that killed it,
or with 255 when `xsh` itself failed. `xsh -- HOST` reaches a host that has the
name of an `xsh` command, such as `status`.

A host is a paired peer, a name from `hosts.toml`, or a `Host` alias from
`~/.ssh/config` whose address is that of a paired peer. If the target does not
know your terminal, `xsh` installs its description in the target's
`~/.terminfo`.

### Sessions

When the connection is lost, the program keeps running and `xsh` reconnects.
It replays what was missed, up to `buffer`, and says so when more was lost.
Each session has its own process, outside the daemon, so restarting or
upgrading `xshd` does not end it.

```sh
xsh apollo --session build     # create a named session, or attach to it
xsh apollo --attach [NAME]     # attach again, from any paired machine
xsh apollo --attach build --view
xsh apollo --sessions
```

After a newline, `~d` detaches, `~.` closes the session, `~^Z` suspends `xsh`
and `~?` lists the escapes. `-e none` turns them off. Closing the terminal
window ends a plain login and leaves a named session running. A session
without a client ends after `keep`; a command without a terminal ends after
10 minutes.

```toml
[shell]
keep = "24h"
buffer = "1MiB"
```

### Forward ports

`-L`, `-R`, `-D` (SOCKS5) and `-W` take ssh's arguments and need the `forward`
grant. `-R` listens on loopback only.

```sh
xsh -N -L 8080:localhost:80 apollo
```

### In place of ssh

```sh
rsync -a -e xsh src/ apollo:dst/
GIT_SSH_COMMAND=xsh git clone apollo:repo.git
scp -S xsh file apollo:
sftp -S xsh apollo
```

`-p`, `-i`, `-F` and most `-o` settings have no effect, and `-v` says so. `-A`
and `-J` are not implemented and print a warning. `-X` is refused.

### See who used a machine

`xsh log` reads `~/.local/state/xcalibur/xsh/audit.jsonl`, which only its owner
can read. It holds logins, commands with their arguments, transfers and
refusals, but no contents. Filter with `--peer laptop` and `--since 1d`, or use
`--json`. The journal gets the same records without the commands:
`journalctl --user -t xshd`.

## Check the connection

```sh
xsh ping apollo
xsh trace apollo
xsh trace --lan-only apollo
```

`ping` shows the peer fingerprint, selected path, connection setup time,
and round-trip time for a one-byte echo. `trace` probes direct QUIC using
configured addresses and mDNS, direct QUIC after a relay introduction,
relay-only QUIC, and one authenticated TCP lane. It prints the reason for
each unavailable path and succeeds if any QUIC probe worked. A paired
guest can run QUIC probes. The TCP probe requires the owner role. Both
commands require a daemon that supports the diagnostic service.

## Stdio services

Register a fixed command in the receiving account's `xsh.toml` and run
`xsh reload`. For remote checksums, install `xsum` on the receiving host and
register its read-only peer.

```toml
[services.xsum]
exec = ["xsum", "__peer"]
```

The daemon starts one process per accepted stream. Only owner peers can open
configured services. Each process receives the daemon's `HOME` and `PATH`,
plus `XSH_PEER` with the configured peer name and `XSH_PEER_ROLE`. The command
runs in the daemon's working directory. Use an absolute executable path if
the daemon cannot find it on `PATH`. The daemon forwards its stdin and stdout
over the connection and writes its stderr to the daemon log. The `exec` array
supplies the command and its fixed arguments.

With both hosts paired, `xsum diff src/ apollo:src/` uses the service.

Add `args` to declare which argument lists a client can append to `exec`.
Each entry is one complete list in order. Include `[]` to allow a request
with no extra arguments. Omitting `args` also allows an empty list.

```toml
[services.report]
exec = ["/usr/local/bin/report"]
args = [[], ["--format", "json"]]
```

The daemon compares arguments byte for byte and passes them directly to the
program. A non-UTF-8 argument can be declared as an array of bytes in place
of a string. NUL bytes are rejected when loading the configuration.

## xq remote queues

Start the target account's `xq` daemon or enable its systemd user socket. Add
the local queue socket to the worker's `xsh.toml`, then run `xsh reload`.

```toml
[xq]
socket = "/run/user/1000/xcalibur/xq.sock"
```

Use the actual absolute socket path for the account. xsh requires the paired
owner role and the explicit `login` grant to open the queue. Removing that
grant closes active queue streams. The local xq daemon owns its ledger, logs
and jobs. [xq commands](../xq/README.md#remote-queues-over-xsh)

## Configuration

The default configuration is `$XDG_CONFIG_HOME/xcalibur/xsh.toml`, or
`~/.config/xcalibur/xsh.toml`. `XCAL_XSH_CONFIG` selects another file. By
default the daemon binds UDP and TCP 47820 and uses mDNS and Iroh discovery. The
daemon's account owns the configuration file and controls write access. For
a private LAN and explicit addresses:

```toml
[net]
bind = "0.0.0.0"
port = 47820
lan_only = true
mdns = false
idle_timeout_secs = 600
```

When the daemon has no requests on a connection, it closes that connection
after `idle_timeout_secs`. Restart the daemon after changing the value. A
peer that disappears during a transfer causes xs-rs to return exit code 30.
With `mdns = true`, daemons advertise the `_xsh._udp` service and their short
fingerprint on the LAN. Transfers still verify the peer's full pinned key.
Set `lan_only = true` to disable relays and public peer discovery. The
`xsh --lan-only` flag applies the same policy to peer connections made by
one invocation.

Run `xsh install` again after changing the address or port of an installed
service. For a foreground daemon, restart `xshd serve`. The 0600 identity
seed is stored in `identity/secret.key` beside the configuration. On first
use, `xshd` can adopt an existing xs-helper or xsend seed. `xsh uninstall`
removes the installed units and reverses installer-owned firewall and
lingering changes. It retains the identity and trust store.

## Run your own relay

Supply the PEM certificate chain and private key. The relay serves HTTPS
on the chosen TCP port and QUIC address discovery on UDP 7842. Both use
TLS 1.3 with X25519MLKEM768.

```sh
xsh relay --listen 0.0.0.0:8443 --cert fullchain.pem --key privkey.pem
```

Set the same relay on both paired machines. A custom list replaces the
default Iroh relays and public discovery service. If the certificate uses
a private CA, set `relay_ca` to its PEM file. Relative CA paths resolve
beside `xsh.toml`.

```toml
[net]
relays = ["https://relay.example:8443"]
relay_ca = "relay-ca.pem"
```

Transfer reports show `relayed` while the control connection uses a relay
and `punched` if it establishes a direct path after starting over the relay.

## Run the isolated smoke test

```sh
unshare -Urn sh -c 'ip link set lo up && python3 xsh/tests/phase1.py target/debug'
python3 xsh/tests/install.py target/debug/xsh
```

Pass `--integration-test PATH` with a built `xs-rs` integration test binary
to run its cases with xsh enabled. The flag can be repeated. Pass
`--difftest /usr/bin/rsync` to compare the remote cases with rsync.
Pass `--inherited-sockets` on Linux to test transfer using the systemd
descriptor handoff.

## Test two peers on a private network

```sh
cargo build --locked -p xsh -p xs-rs -p xsum --bins
unshare -Urn -- python3 xsh/tests/lan.py target/debug
unshare -Urn -- python3 xsh/tests/netem.py target/debug
unshare -Urn -- python3 xsh/tests/adaptive.py target/debug
unshare -Urn -- python3 xsh/tests/migration.py target/debug --lanes 3
unshare -Urn -- python3 xsh/tests/migration.py target/debug --adaptive --pull
unshare -Urnm -- python3 xsh/tests/failures.py target/debug
unshare -Urn -- python3 xsh/tests/relay.py target/debug
unshare -Urn sh -c 'ip link set lo up && python3 xsh/tests/shell.py target/debug'
unshare -Urn -- python3 xsh/tests/shell_migration.py target/debug
```

The shell test drives `xsh` in a real terminal. Select checks with `--only NAME`,
set the length of the dead link with `--outage SECONDS`, and add the C++ `xs`
with `--cpp-xs PATH`.

The LAN test runs two daemons in separate network namespaces and verifies
push and pull with `xsum diff`. CI runs the peers under separate Linux UIDs.
The small corpus run also checks `ping`, `trace`, and port forwarding
from `hosts.toml` with discovery disabled.
Pass `--full --scratch /path/on/disk` to use 100,000 small files and a 20 GiB
sparse file. The `netem` test prints verified transfer times and rates as
JSON and checks that dropping TCP selects QUIC data lanes.
The adaptive lane test checks growth in each direction, the worker cap,
rollback on a shared bottleneck, and the fallback when TCP is blocked.
The migration test replaces the client's live address and compares the
copy. Pass `--reset` on Linux to destroy a single TCP socket while leaving
the client's address and the QUIC connection intact. Add `--full` and
`--scratch /path/on/disk` to reset at a random point in a 2 GiB transfer.
The failure test revokes a peer mid-write on each data transport and checks
that the client stops within one second without publishing the file. It
also checks dead-peer detection, the combined bandwidth limit across lanes,
and cleanup when a full disk returns exit code 11.
The relay test uses two masquerading routers and checks transfer bytes and
reported paths before and after inter-router UDP is blocked. The small
corpus run checks that `trace` can distinguish hole punching from a
relay-only path.
Use its `--full --scratch /path/on/disk` mode to verify the full corpus
with the relay as the only path.

The randomized retry test interrupts a 2 GiB copy 20 times per fault.
It kills each daemon in turn, resets a TCP lane, drops QUIC control traffic,
and changes the client's address. It watches the receiver with inotify and
compares the directory tree after repeating the same `--delete` mirror.
Use an on-disk scratch directory with room for the shared 2 GiB source and
one 2 GiB destination per concurrent run.

```sh
unshare -Urn -- python3 xsh/tests/retries.py target/debug --scratch /path/on/disk --seed 221
```

Use `--skip-runs N` with the same seed and file size to resume after completing `N`
repetitions of each fault.

For the 100 GiB four-lane memory check, use a scratch filesystem with
space for the dense destination. The fixture samples sender and receiver
RSS, then compares the complete copies.

```sh
unshare -Urn -- python3 xsh/tests/backpressure.py target/debug \
  --scratch /path/on/disk --gib 100
systemd-run --user --scope -p 'IOWriteBandwidthMax=/path/on/disk 10M' \
  unshare -Urn -- python3 xsh/tests/backpressure.py target/debug \
  --scratch /path/on/disk --gib 2 --slow-disk
```

See the [backlog](backlog-daemon.md) for the status of TCP lanes, service
migration, roaming, and the interactive shell.
