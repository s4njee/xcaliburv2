# Backing up with xc

Keep backups somewhere other than the disk you are protecting. Take an application
snapshot or stop writes first if the files need to agree with each other. Archive
verification checks the written archive, not whether its sources were a consistent
snapshot.

## Make a full backup and try restoring it

The name placeholders use UTC. `{date}` expands to YYYY-MM-DD, `{time}` to HHMMSS, and
`{host}` to the local hostname. Keep the archive and its `.sha256` file together.

```sh
xc create 'backup-{date}-{time}-{host}.tar.zst' project --verify --checksum --strict
xc verify "$backup"
xc test "$backup"
xc extract "$backup" -C restore-drill
diff -r project restore-drill/project
```

Set `backup` to the actual path that create produced before running the restore drill,
and start with an empty restore directory. Restore to a scratch location rather than
over live data. `--verify` verifies the stored bytes and reads each member before replacing
any existing archive. `xc verify` compares the current archive to its checksum file.
A checksum detects changes but does not authenticate either file.

Without `--strict`, unreadable inputs are skipped and reported together on stderr.
A scheduled backup usually wants `--strict` so an unreadable input fails the run.

## Schedule it

A crontab entry can invoke a script with absolute paths and a stable working directory.

```cron
15 2 * * * cd /srv && /usr/local/bin/xc create '/backups/srv-{date}-{time}-{host}.tar.zst' project --verify --checksum --strict
```

Alternatively, put these units in `~/.config/systemd/user/` and enable the timer with
`systemctl --user enable --now xc-backup.timer`.

```ini
# xc-backup.service
[Service]
Type=oneshot
WorkingDirectory=/srv
ExecStart=/usr/local/bin/xc create /backups/srv-{date}-{time}-{host}.tar.zst project --verify --checksum --strict
```

```ini
# xc-backup.timer
[Timer]
OnCalendar=*-*-* 02:15:00
Persistent=true
[Install]
WantedBy=timers.target
```

Check cron mail or the systemd service log. Periodically run the restore drill against
a backup from your actual backup location.

## GNU tar incrementals through xct

Make a dedicated snapshot per backup chain. Preserve it between runs and restore the
full archive first, then the incrementals in order. GNU incremental extraction can
remove files from its destination, so use an empty scratch directory for the drill.

```sh
xct -c -f full.tar -g project.snar project
# Make a change to project before the next run.
xct -c -f incremental.tar -g project.snar project
mkdir restored-incremental
xct -x -f full.tar -g /dev/null -C restored-incremental
xct -x -f incremental.tar -g /dev/null -C restored-incremental
```
