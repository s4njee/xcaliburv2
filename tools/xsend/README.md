# xsend and xrecv

Send a file, a directory tree, or a Wayland clipboard between machines. Build both commands with
`cargo build --locked -p xsend --bins`, or install them with `cargo install --path xsend --locked`.
The optional `xcalibur` multicall binary also exposes both commands.

## Paired transfers

If this sender already paired with the receiver's `xv server`, start `xrecv --listen` on the receiver.
Use the receiver's advertised name or an alias in `hosts.toml`. xsend uses the saved xv certificates
to authenticate that direction of the pairing, including after an address change. `XV_CONFIG_DIR`
and `--xv-config-dir` select the same xv identity directory that `xv` uses.

To pair just for transfers, start `xrecv --pair --name studio` on the receiver and run
`xsend --pair studio` on the sender. Enter the receiver's four-digit PIN. Then start
`xrecv --listen --name studio` for subsequent transfers.

```sh
xsend file.mkv studio
xsend -r folder/ studio
xsend --clip studio
```

On Linux, `--clip` reads the regular Wayland clipboard and sets it in the receiver's Wayland session.
It supports UTF-8 text and PNG, JPEG, WebP, GIF, BMP, and TIFF images up to 16 MiB. Run
`xrecv --listen --no-clipboard` to accept only files.

The receiver saves to `~/Downloads/xsend/` by default. Use `xrecv --output DIR` or
`XCAL_XRECV_OUTPUT` for another directory. Transfer a directory with `-r` and its basename is
preserved. Existing destination names are refused. xrecv accepts regular files and directories and
publishes them only after the entire received item matches its BLAKE3 digest. Unfinished files are
kept in `.xsend-partials/` inside the receive directory. Retry the same command to reuse a verified
prefix. Remove abandoned staging directories once the receiver is stopped if you need the space.

### Named receivers away from the LAN

xrecv advertises its name via mDNS. When mDNS cannot reach the receiver, xsend can use its saved
endpoint ID from an earlier LAN transfer or PIN pairing. The receiver shows a short fingerprint
such as `xsh:7f3a-91c2`. Start `xrecv --listen --json` to get the complete endpoint ID in the
`key` field of the `listening` event. Set that key in the suite's `~/.config/xcalibur/hosts.toml`
or `$XCAL_HOSTS`.

```toml
[[host]]
name = "studio"

[host.xsend]
id = "RECEIVER_ENDPOINT_ID"
# Optional. Use if this alias differs from the name in xv hosts.
# xv_name = "Studio desktop"
# Optional direct route. Start xrecv with --bind 0.0.0.0:47812 for this example.
# address = "studio.local:47812"
```

Iroh uses direct QUIC, UDP hole punching, and relay fallback. `--lan-only` disables public discovery
and relays. It works with an mDNS or configured direct address, or the direct addresses in a code.

## One-time receive

Run `xrecv` on the receiver and share the displayed code privately. The sender runs
`xsend --code CODE file.mkv`. The code includes the receiver's endpoint address and a random secret.
It authorizes one file or tree, expires after ten minutes while waiting, and can resume the same
interrupted item from the same sender before expiry. When the transfer completes, xrecv exits.
