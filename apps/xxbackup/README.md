# xxbackup

Backups with snapshots, deduplication and encryption, stored as tar files. If xxbackup is gone one day, `tar`,
`zstd`, `age` and `b3sum` are enough to get everything back.

- **`xxbackup`** makes, lists, checks and restores backups on the command line.
- **`xxbackupd`** runs them in the background, on a schedule.
- **`xxbackup-desktop`** is the app for it, and `xxbackup-tray` the icon in the tray (Linux).

It is in early development. The format can still change, and the desktop app was mostly used on macOS so far. Keep
another backup too.

## Start

```sh
xxbackup --repo /mnt/disk/backups init --recovery-kit kit.html
xxbackup --repo /mnt/disk/backups backup ~/Documents
xxbackup --repo /mnt/disk/backups snapshots
xxbackup --repo /mnt/disk/backups restore latest --target ~/restored
```

Print `kit.html` and delete the file. It opens the backups if the password is lost.

## Read on

| | |
|---|---|
| [User guide](docs/guide.md) | From the first backup to copies in several places |
| [Runbooks](docs/runbooks.md) | A computer is gone, the password is lost, ransomware, new keys, new storage, damage |
| [Restore without xxbackup](docs/RECOVERY.md) | Every repository has this page, filled in for itself |
| [Where a repository can be](docs/storage.md) | Disks, SSH, S3, Azure, Google Cloud, B2, Swift, WebDAV, rclone |
| [The backup service](docs/daemon.md) | Plans, messages, metrics |
| [Databases and containers](docs/apps.md) | PostgreSQL, MySQL, MariaDB, SQLite, Docker, Podman |
| [Threat model](docs/threat-model.md) | What is protected from whom, and what is not |
| [Performance](docs/performance.md) | Measurements |
| [Format](docs/format.md) | Every byte of a repository |

`man xxbackup`, `man xxbackupd` and `xxbackup COMMAND --help` describe all commands and options.

## Build

```sh
cargo build --release -p xxbackup -p xxbackupd -p xxbackup-desktop
```

[packaging/](packaging/) makes packages for Debian, Fedora and Arch, and an image for a server of your own.
[AGENTS.md](AGENTS.md) and [plan.md](plan.md) are for those who work on it.
