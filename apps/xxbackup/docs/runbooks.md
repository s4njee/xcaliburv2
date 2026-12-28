# Runbooks

What to do when something went wrong, step by step. Read them once before that, and keep this page and the recovery
kit where you can get at them without the computer.

Set these first. Lines that end with `# yours` are different for everyone. Storage in the cloud also needs
[its credentials](storage.md).

```sh
export XXB_REPO=sftp://me@nas/backups          # yours
export XXB_PASSWORD_FILE=/root/backup.password  # yours
umask 077
```

If you have only the recovery kit, type its key into a file, compare the checksum that is printed beside it, and give
`--identity repository.key` to each command in the place of the password.

- [A computer is gone](#a-computer-is-gone)
- [The password is lost](#the-password-is-lost)
- [Ransomware](#ransomware)
- [Change the key](#change-the-key)
- [Move to other storage](#move-to-other-storage)
- [The repository is damaged](#the-repository-is-damaged)
- [xxbackup is gone](#xxbackup-is-gone)

## A computer is gone

The disk failed, or the computer was lost or stolen. **If it was stolen**, block its access to the storage first, and
[change the key](#change-the-key) afterwards, because the thief may have the password.

1. Install the system and xxbackup on the new computer. Run the next steps as root if owners of files matter.
2. Look for the last snapshot of the old computer. It is the last line.

   ```sh
   host=laptop                             # yours
   xxbackup snapshots --host "$host"
   ```

3. See that it can be restored, and what it has.

   ```sh
   id=20261224T020000Z-1f0c9e8d7b6a5943    # yours
   xxbackup drill "$id"
   xxbackup ls "$id"
   ```

4. Restore into an empty folder on a disk with enough room. Paths stay whole below it, such as
   `/restore/home/me`. If it is interrupted, run it again with `--overwrite if-changed`.

   ```sh
   new=/restore                            # yours
   xxbackup restore "$id" --target "$new" --verify
   ```

   Exit code 3 means that some files or attributes could not be written. The messages name them.

5. Put things where they belong. Home folders and data can move as they are. Take single files from `/etc` and not
   all of it, because the new system has other disks and users. Databases come from their dumps
   ([Databases and containers](apps.md#restore)).

6. Back up again, under the same name of the computer. The new snapshots follow the old ones, and nothing that is
   stored already is stored again. Add the repository and the plans to the service, or put back `~/.config/xxbackup`.

   ```sh
   folder=/home/me                         # yours
   xxbackup backup "$folder" --host "$host"
   ```

## The password is lost

Any of these still opens the repository:

- **The recovery kit.** Type its key into `repository.key`.
- **A computer that still backs up.** Its service has the password in a file, which `repositories/NAME.toml` in its
  settings names (`~/.config/xxbackup` or `/etc/xxbackup`).
- **Another person** with a password or a key of their own. `xxbackup key add` lets them give you a new one.

If there is none of them, the backups cannot be read by anyone. Start a new repository while the data is still on the
computers.

With the recovery kit:

```sh
umask 077
printf '%s\n' 'a new and long password' > new.password   # yours
xxbackup --identity repository.key key add --new-password-file new.password
xxbackup --password-file new.password snapshots
```

If the kit is said to be replaced, the key was changed after it was printed. Look for a newer one.

Then see who else can open it, and remove the password that is lost. IDs are in the list.

```sh
xxbackup --password-file new.password key list
lost=3ae64bf28b4c2c3c926d85ba63698cbb      # yours
xxbackup --password-file new.password key remove "$lost"
```

Give the new password to every computer that uses the repository, and keep it in a password manager.

## Ransomware

Files were encrypted or deleted by somebody else. Snapshots from before are still good, so the first thing is to keep
them.

1. **Take the computer off the network.** Do not start it again from its own disk.
2. **From a clean computer, take its access to the storage away:** its line in `authorized_keys`, or its access key
   at the cloud service. Stop everything that forgets or prunes, on all computers:

   ```text
   systemctl stop xxbackupd
   systemctl --user stop xxbackupd
   ```

3. Do not run `forget` or `prune` until all is back. If snapshots are missing and the storage keeps old versions or
   has Object Lock, they are still there. Bring them back with the tools of the storage, first of all what is in
   `snapshots/`, `indexes/` and `keys/`.
4. See when it began. In the snapshots from the attack nearly all files are changed, and they added much more data than
   usual.

   ```sh
   xxbackup snapshots
   xxbackup stats --by snapshot
   good=20261223T020000Z-5b1d0c4e9f8a7632   # yours
   bad=20261224T020000Z-1f0c9e8d7b6a5943    # yours
   xxbackup diff "$good" "$bad"
   ```

5. Read all that is stored. This shows whether anything was changed there.

   ```sh
   xxbackup check --read-data
   ```

   If snapshots are signed, `--signatures FILE` also shows whether somebody else made one.

6. Install the computer anew, and restore the last good snapshot as [above](#a-computer-is-gone).

   ```sh
   new=/restore                             # yours
   xxbackup restore "$good" --target "$new" --verify
   ```

   An attacker may have been there for weeks. Restore data and not programs, and look at what starts by itself.

7. [Change the key](#change-the-key), and all passwords that were on the computer.
8. When all is back, remove the snapshots with the encrypted files, and start the services again.

   ```sh
   xxbackup forget "$bad" --prune
   ```

For the next time: a computer that can only add backups cannot delete them
(`xxbackup role print backup`), and with Object Lock nobody can.

## Change the key

Do this when somebody knows the password, a kit or a computer with them who should not. Whoever had the old key keeps
what they have copied. A new key protects what comes now, and with `rewrite` also what is stored already.

1. Make the new key and a new password. `--remove-others` takes all other ways in. Without it the owners of
   other keys have to be let in again.

   ```sh
   printf '%s\n' 'another long password' > next.password   # yours
   xxbackup key rotate --new-password-file next.password --remove-others
   ```

2. Print a new recovery kit, and destroy the old one.

   ```sh
   xxbackup --password-file next.password key export kit.html
   ```

3. Give the new password to every computer that uses the repository. Backups with the old one fail from now on.
4. Encrypt again what is stored. This reads and writes everything, so see first how much it is. The IDs of snapshots
   change. Signed ones need `--sign FILE`.

   ```sh
   xxbackup --password-file next.password key rewrite --dry-run
   xxbackup --password-file next.password key rewrite
   xxbackup --password-file next.password prune
   ```

5. A day later let prune run again. Only then are the parts gone that the old key opens. With Object Lock
   they stay until the lock ends.

   ```text
   xxbackup --password-file next.password prune
   ```

6. Do the same for each replica. It is another copy, with the old key.

## Move to other storage

The new place gets the same repository, with all snapshots and keys. The old one stays as it is.

1. Copy it. This needs no password. If it is interrupted, run it again.

   ```sh
   to=s3://bucket/backups                   # yours
   xxbackup replicate "$to"
   ```

2. Stop the backups to the old place, and copy what came since.

   ```sh
   xxbackup replicate "$to"
   ```

3. Read everything in the new place, and try to restore.

   ```sh
   xxbackup --repo "$to" check --read-data
   xxbackup --repo "$to" drill
   ```

4. Tell each computer the new address. The service takes it under the old name:

   ```text
   xxbackup daemon remove nas
   xxbackup --repo s3://bucket/backups --password-file FILE daemon add nas
   ```

5. Make a backup there. Keep the old place for some weeks before you delete it.

For a new key and password, or only some of the snapshots, use `xxbackup copy DEST` with `--dest-password-file` in the
place of `replicate`.

## The repository is damaged

`check` found something, or a backup or restore said so.

1. Find out what is damaged. If the disk is failing, [copy it](#move-to-other-storage) to a good one first.

   ```sh
   xxbackup check --read-data || true
   ```

2. If there is a replica that is whole, use it, and make a new replica from it. Nothing more has to be done.
3. Otherwise save what can be saved. Damaged snapshots are replaced by some without the files that are lost, and
   these are listed. Signed ones need `--sign FILE`.

   ```sh
   xxbackup repair index
   xxbackup repair snapshots --read-data --dry-run || true
   xxbackup repair snapshots --read-data --forget || true
   ```

   `--read-data` also finds data that has changed. `--forget` removes the damaged snapshots, whose other files are all
   in the new ones.

4. Back up all computers. Files that they still have are stored again.
   Then let prune look for what nothing needs any more. It waits a day before it deletes that, and `check` names
   the damaged parts until then.

   ```sh
   xxbackup prune
   ```

5. A day later, prune again and read all of it once more.

   ```sh
   xxbackup prune
   xxbackup check --read-data
   ```

## xxbackup is gone

Every repository has a page `RECOVERY.md` with the commands for `age`, `zstd`, `tar` and `b3sum`, and
`XXBACKUP-FORMAT.md` with the format. You need the recovery kit and these four programs. This is [the same
page](RECOVERY.md) before it was filled in.
