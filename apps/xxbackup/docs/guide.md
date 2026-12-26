# User guide

## Words

- A **repository** is where backups are stored: a folder, a server or cloud storage. It has one key.
- A **snapshot** is what one backup saved. Each looks like a full copy, but content that is there already is
  not stored again.
- A **plan** says what is backed up when, to which repositories, and how long it stays.

## A first backup

Choose a place that does not share the fate of the computer. [Where a repository can be](storage.md) has all kinds.
`XXB_REPO` saves typing `--repo` each time.

```sh
export XXB_REPO=/mnt/disk/backups  # yours
xxbackup init --recovery-kit kit.html
```

It asks for a new password. Print the recovery kit, keep the paper somewhere else than the computer, and delete the
file. **Without the password or the kit nobody can read the backups**, and nobody can reset it.

```sh
xxbackup backup ~/Documents ~/Pictures --exclude '**/node_modules/' --exclude-caches
xxbackup snapshots
```

The second backup reads only what changed. `-n` shows what a backup would do. Patterns are those of `.gitignore`.

## Get files back

```sh
xxbackup find 'report*.odt'
xxbackup ls latest
xxbackup restore latest --target ~/restored --include 'report*.odt'
old=20261224T020000Z-1f0c9e8d7b6a5943    # yours
xxbackup diff "$old" latest
```

- A restore keeps files that are there. `--overwrite if-changed` replaces those that differ.
- `latest` can be the start of any snapshot's ID, and `latest:/home/me/Documents` is one folder in it.
- On Linux `xxbackup mount /mnt/backups` shows all snapshots as folders.
- `xxbackup dump latest /etc/fstab` writes one file to the screen.

## Let it run by itself

[The backup service](daemon.md) takes plans from the desktop app or from files. In the app, the guide that comes up the
first time goes from the repository to the first backup and a test restore. With files:

```text
systemctl --user enable --now xxbackupd
xxbackup --password-file ~/.config/xxbackup/disk.password daemon add disk
xxbackup plan validate home.toml && xxbackup plan import home.toml
xxbackup daemon plans
```

Let the service tell you when something is wrong ([messages](daemon.md#messages)). A backup that stopped months ago
is the usual way to lose data. A plan with `rpo = "2d"` sends a message when the last good backup is older.

## How many copies

The app counts them by the rule 3-2-1-1-0: three copies of the data, on two kinds of storage, one of them somewhere
else, one that nobody can delete, and no errors in a test restore.

- **Somewhere else:** give the plan a second `[[destination]]`, or let `xxbackup replicate DEST` copy the repository.
- **That nobody can delete:** `init --object-lock compliance --retain 30d` on S3 with Object Lock, or a server that
  only takes new backups. `xxbackup role print backup` has the rights for it.
- **No errors:** `[drill]` in a plan, or `xxbackup drill`.

## How long backups stay

Nothing is deleted unless you say so. Rules decide what stays, and `prune` frees the space.

```sh
xxbackup forget --keep-daily 14 --keep-weekly 8 --keep-monthly 24 --dry-run
xxbackup forget --keep-daily 14 --keep-weekly 8 --keep-monthly 24 --prune
```

Data goes a day after a prune found it to be of no use, so the first prune frees little.

## Does it still work?

```sh
xxbackup check
xxbackup check --read-data-subset 5%
xxbackup drill
```

`check` looks whether everything is there. With `--read-data` it reads all of it. `drill` restores some files to a
temporary folder, compares and deletes them. Do that by hand once too: go through [the runbook for a lost
computer](runbooks.md#a-computer-is-gone) with a folder of your choice, before you need it.

## Passwords and keys

- Programs read the password from `--password-file` or `--password-command`, never from an argument. The command
  can ask Vault or the [key service of a cloud](daemon.md#from-a-key-service).
- `xxbackup key add` lets another person in, with a password or an age key of their own.
- `xxbackup key export kit.html` prints a new recovery kit.
- `xxbackup key passwd` changes the password. If somebody else knew the old one, [change the key
  too](runbooks.md#change-the-key).

## When something goes wrong

Exit code 0 is success, 1 is a failure, and 3 means that some files could not be read or written. The messages name
them. The [runbooks](runbooks.md) have what to do step by step.
