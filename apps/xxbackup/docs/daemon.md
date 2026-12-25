# The backup service

`xxbackupd` runs backups in the background, when their time has come or when somebody asks.
`xxbackup daemon` speaks to it. One daemon serves a user, or with `--system` the whole computer.

| | For a user | For the computer |
|---|---|---|
| Start it | `systemctl --user enable --now xxbackupd` | `systemctl enable --now xxbackupd` |
| Settings | `~/.config/xxbackup/` | `/etc/xxbackup/` |
| What ran | `~/.local/state/xxbackup/` | `/var/lib/xxbackup/` |
| Who may use it | the user and root | root, and whom polkit allows |

## Set it up

Save where a repository is and where its password comes from, under a name:

```
xxbackup --repo sftp://me@nas/backups --password-file ~/.config/xxbackup/nas.password daemon add nas
```

Then write a plan, such as `~/.config/xxbackup/plans/home.toml`. The daemon reads it within ten
seconds, and `xxbackup daemon plans` says when it runs or what is wrong with it.

```toml
description = "My files"
sources = ["/home/me"]          # paths from the root
one-file-system = true
rpo = "2d"                      # how old the last good backup may get

[exclude]                       # the options of `xxbackup backup` with these names
patterns = ["**/node_modules/", "re:\\.tmp$"]
caches = true
larger-than = "20GB"

[schedule]
every = "1h"                    # or cron = "0 2 * * *"
windows = ["18:00-08:00"]       # start only then
jitter = "5m"                   # start up to this much later
full-scan = "02:00"             # the first run after this reads every file
catch-up = true                 # make up for runs that were missed

[conditions]                    # a scheduled run waits for these
ac-power = true
unmetered = true
idle = "10m"

[hooks]
before = "/usr/local/bin/pause-sync"
timeout = "5m"

[retention]                     # without it all snapshots stay
last = 24
daily = 14
monthly = "unlimited"
prune = true                    # and delete what nothing needs any more

[[destination]]
repository = "nas"
role = "primary"                # or offsite, immutable
```

- Each destination gets its own backup. They carry the tag `plan:NAME`. Retention looks only at the
  snapshots with this tag from this computer.
- Leave out `[retention]` for a repository to which this computer can only add.
- Several missed runs are made up for by one. A backup that a stop or a power cut interrupted starts
  again with the daemon and goes on from its checkpoint, unless `catch-up` is off.
- What cannot be found out counts as fulfilled: a computer without NetworkManager is never metered,
  and a Mac cannot tell.
- `xxbackup daemon run home` runs a plan at once, whatever its schedule and conditions.

## Jobs

A repository has one job at a time that writes, and a prune has it alone. A restore or a check may run
beside a backup. What people ask for comes before what is scheduled. `daemon.toml` has the limits:

```toml
concurrent-jobs = 2    # that write at the same time, in different repositories
history-days = 365     # how long `xxbackup daemon history` goes back
```

The daemon reads `daemon.toml` when it starts.

## Passwords

The daemon asks nobody for a password. It reads it from the file or the command that `daemon add` got, or
from a systemd credential named `xxbackup.NAME` for the repository, or `xxbackup.password` for all.
