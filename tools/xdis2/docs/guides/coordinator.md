# The coordinator and its ledger

The coordinator is the machine that has your videos and leads the fleet. It is also the name of the program that does
this, in the background, on that machine. It starts by itself when you encode something, so you may never have to think
about it.

## Start it with your session

With systemd, this lets it start whenever something needs it:

```bash
xdis2 service install
```

It installs a socket and a service for your user, and `xdis2 watch` when `xdis2.toml` names
[folders to watch](queues.md#queue-new-files-by-themselves). If a coordinator runs already, stop that one first.

xq has a service of its own, which starts the queued jobs again after a restart of the computer:

```bash
xq service install
```

To have both work without anybody logged in, allow your user's services to run at any time, once:

```bash
loginctl enable-linger
```

## Restart it

After you installed a new xdis2 on it, or changed one of the few settings that are read only at its start:

```bash
systemctl --user restart xdis2.service
```

Encodes on all machines carry on, and the new coordinator finds them. The same is true when it crashes or is killed. When
the whole computer restarts, the chunks that it was encoding itself are done again. Everything else is kept.

## The ledger

It is one file, `~/.local/state/xcalibur/xdis2/fleet.db`. It knows every title, chunk and finished file. Your videos are
safe without it, but the queue is gone, and xdis2 no longer knows which finished files are its own: it cannot verify or
replace them.

The coordinator copies the ledger every day, and keeps 7 copies in the folder `backups` beside it. **Name a folder on
another disk**, which must exist:

```toml
[fleet]
backup = "/other-disk/xdis2"
```

A list of all finished files, `receipts.jsonl`, is there too. It grows with every file, and not once a day.

A copy now, and a list of all:

```bash
xdis2 ledger backup
```

```bash
xdis2 ledger list
```

## After a lost disk

1. Install xdis2, xq and the runtime on the new disk, as in [Install](../install.md).
2. Put `xdis2.toml` and `hosts.toml` back. `backup` in `xdis2.toml` must name the folder with the copies.
3. Do not start a coordinator yet. If one runs, stop it:

   ```bash
   systemctl --user stop xdis2.socket xdis2.service
   ```

4. Restore the newest copy. Another one goes at the end of the command:

   ```bash
   xdis2 ledger restore
   ```

5. Start the socket again, if you use it:

   ```bash
   systemctl --user start xdis2.socket
   ```

6. Add the folders again that you had added after the copy was made.

In step 4, xdis2 also looks up every file that was finished after the copy, and takes it over when it is unchanged. So
nothing is encoded twice. A ledger that was there is kept as `fleet.db.replaced-…`.

## Move to another machine

When another machine should lead the fleet, for example because this one is switched off at night. The other machine needs:

- its own `hosts.toml`, where it has no `ssh` line, and this machine has one
- its own `xdis2.toml`
- your videos and the output folders, under the same paths

First ask whether it can. This changes nothing:

```bash
xdis2 coordinator move workstation1 --check
```

Then move:

```bash
xdis2 coordinator move workstation1
```

The ledger, the checked chunks and the queue go there, and running chunks carry on. From then on, use `xdis2` on the
other machine. With systemd, turn the socket off here, and run `xdis2 service install` there:

```bash
systemctl --user disable --now xdis2.socket
```

To come back, move again from the other side.

**If the connection breaks in the middle**, give the same command again. If the other machine does not have the ledger
yet, you can also stay here:

```bash
xdis2 coordinator keep
```

## What cannot be undone

- **`coordinator keep --force`** takes the ledger back without asking the other machine. Use it only when that machine is
  lost. If it has the ledger and still runs, two coordinators give work to the same machines.
- **Deleting `fleet.db`** without a copy.
- `ledger restore` can be undone: stop the coordinator, and restore the `fleet.db.replaced-…` file.

---

Next: [Files, variables and exit codes](../reference/files.md) · [All pages](../README.md)
