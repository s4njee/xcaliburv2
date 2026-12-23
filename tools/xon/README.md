# xon

Run the same command on several machines over the suite's shared SSH
connections. Install with `cargo install --locked --path xon` or use
`xcalibur xon` from the multicall build.

```sh
xon all -- uptime
xon @lan --prefix -- df -h
xon all,-laptop --progress=json -- uname -sr
xon @lan --put script.sh --put inputs.txt -- ./script.sh inputs.txt
xon all --check xs-rs ffmpeg
xon --dry-run @lan --put script.sh -- ./script.sh
```

A selector uses the shared `hosts.toml` (`$XCAL_HOSTS` or
`$XDG_CONFIG_HOME/xcalibur/hosts.toml`, with `~/.config` as the default). It can contain a host name, `@group`,
`all`, or a comma-separated expression. A host without `ssh` means this
machine. SSH uses the configured user, keys, and known hosts.

```toml
[[host]]
name = "local"
groups = ["lan"]

[[host]]
name = "apollo"
ssh = "me@apollo"
groups = ["lan"]
xon = { xs_rs = "/usr/local/bin/xs-rs" }
```

Pass a command and its arguments after `--`. For pipelines or shell
expansion, call `sh -c` explicitly. Standard input is closed for each
command. The local command runs in the current directory and remote
commands start in the SSH user's home directory.

By default, xon groups combined output under each host's name in
configuration order. `--prefix` streams it as it arrives and labels
stderr separately. `--progress=json` makes stdout an NDJSON stream
with host, stream, and output data, encoding non-UTF-8 chunks as base64.
In text modes, the exit summary goes to stderr. The highest host exit status
becomes xon's exit status. An interrupted invocation returns 20. xon closes the SSH control input to
stop the remote foreground command. Where `setsid` is available, it signals
that command's process group.

`--put` snapshots regular files and places their basenames in a private
working directory on each host. Basenames must be unique. A peer needs
xs-rs for transfer. Set `XCAL_XON_REMOTE_XS_RS` or the host's `xon.xs_rs`
for a nonstandard location. xon removes the scratch directory after the
command or transfer finishes. Loss of SSH connectivity can prevent cleanup,
in which case xon reports the remote path. A command takes responsibility
for any processes it deliberately backgrounds.

`--check` uses xdis's fingerprint fields and doctor output to show
installed paths and versions. It tries `--version` and then `-version`.
A missing executable or unavailable version fails that host's check.
Hosts with different versions are listed against the first host in configuration order
that returns a fingerprint. The tool probe runs through the system shell and awk on each host.

See [xon(1)](../../man/xon.1) for options.
