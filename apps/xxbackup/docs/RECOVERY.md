# Restore repository `{{repo_id}}`

The data compression setting is `{{compression}}` and encryption is
`{{encryption}}`. Use a read-only local copy and a new private directory.
You need sh, tar, b3sum 1.8.1 or newer, zstd and common Unix utilities. Encrypted backups
also require age or rage. Signed snapshots require minisign and a trusted
public key. No xxbackup software is required.

Use a fresh POSIX shell. Stop at any error. Never run a script from an
untrusted backup. Use an isolated account without privileges. Edit the two
paths below. Choose a snapshot directory containing `snapshot.json` or
`snapshot.json.age`. Ignore incomplete uploads.

```sh
set -eu
umask 077
repo=/absolute/path/to/repository
ls "$repo/snapshots"
id=YYYYMMDDTHHMMSSZ-0123456789abcdef
snap="$repo/snapshots/$id"
work=$(mktemp -d)
cd "$work"
cat "$repo/config.json"
```

## Open the snapshot

For **encryption off** use this block.

```sh
ext=''
open_object() { cp "$1" "$2"; }
```

For **age** use the following block instead. Put the paper identity in
`repo.key` or uncomment one unwrap command and substitute your actual
wrapper filename. If keys rotated, include each needed repository identity
on a separate line. Substitute `rage` for `age` when using rage. Never type a
password into the shell command.

```sh
# age -d -o repo.key "$repo/keys/KEY_ID.age"
# age -d -i /private/user.key -o repo.key "$repo/keys/KEY_ID.age"
identity="$work/repo.key"
ext=.age
open_object() { age -d -i "$identity" -o "$2" "$1"; }
```

For either setting read the commit and match the repository and snapshot IDs.

```sh
commit="$snap/snapshot.json$ext"
b3sum "$commit"
open_object "$commit" snapshot.json
cat snapshot.json
```

If signed or required by policy, verify the **stored** commit with a trusted
key obtained elsewhere. An unsigned backup requires independent trust in the
source or a known commit digest. Checksums alone cannot authenticate a backup.

```sh
open_object "$snap/snapshot.sig$ext" snapshot.sig
minisign -V -p /private/host.pub -m "$commit" -x snapshot.sig
```

Match the next four hashes to `manifest`, `files`, `parts` and `restore_kit`
in that order. Continue only if all match.

```sh
b3sum "$snap/manifest.jsonl.zst$ext" "$snap/files.b3$ext" \
      "$snap/parts.b3" "$snap/restore-kit.tar$ext"
```

## Check and restore

Check stored parts before decoding. Inspect kit names and types before
extracting. Expect only relative regular files and directories listed in
`XXBACKUP-FORMAT.md` §7. Review the script before running it.

```sh
(cd "$repo" && b3sum --check "$snap/parts.b3")
open_object "$snap/files.b3$ext" files.b3
open_object "$snap/manifest.jsonl.zst$ext" manifest.jsonl.zst
zstd -dq -o manifest.jsonl manifest.jsonl.zst
open_object "$snap/restore-kit.tar$ext" kit.tar
tar -tvf kit.tar
```

```sh
mkdir kit
tar -xf kit.tar -C kit
cat kit/restore.sh
```

```sh
if [ -n "$ext" ]; then
  sh kit/restore.sh --repo "$repo" --identity "$identity" "$work/restored"
else
  sh kit/restore.sh --repo "$repo" "$work/restored"
fi
printf 'Restored tree is in %s/restored\n' "$work"
if [ ! -s kit/verify.lst0 ]; then
  (cd restored && b3sum --check ../files.b3)
fi
```

The kit checks file bytes before removing temporary aliases for unusual
names. Compare counts with the commit and check metadata warnings. Keep
the restored tree and securely dispose of temporary plaintext and keys.

## Inspect a single part without running the kit

Choose a tar object from `parts.b3` and replace the value of `p` below.
Use a fresh directory per part. The commands cover all four combinations.
A GNU tar notice about `XXBACKUP.b3` is expected. Consult
`XXBACKUP-FORMAT.md` §§1 and 4–7 for member selection, chunk ordering,
links and verification. Extracting unrelated historical members over each
other can silently restore the wrong version.

```sh
p=parts/PP/P.tar
case "$p" in
  *.tar)         cp "$repo/$p" part.tar ;;
  *.tar.zst)     zstd -dq -o part.tar "$repo/$p" ;;
  *.tar.age)     age -d -i "$identity" -o part.tar "$repo/$p" ;;
  *.tar.zst.age) age -d -i "$identity" -o part.zst "$repo/$p"
                 zstd -dq -o part.tar part.zst ;;
  *) exit 1 ;;
esac
tar -tvf part.tar
tar -xOf part.tar .xxb/part.json
```
