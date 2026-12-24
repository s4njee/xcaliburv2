# Comparing and finding

## Comparing two archives

`xc diff OLD NEW` lists what is different:

```text
$ xc diff monday.tar.zst tuesday.zip
removed  project/draft.txt
added    project/plan.md
renamed  project/a.txt → project/sub/a.txt
changed  project/run.sh: contents, 14 → 12 bytes, mode 0644 → 0755
1 removed, 1 added, 1 renamed, 1 changed, 212 the same.
```

- The formats can differ. What only one of the two records, such as the owner, is not compared. ZIP and 7z
  times are compared to within two seconds, and a hard link counts as the file that it names.
- A file is renamed when one with the same contents is gone from its old path.
- `--content` also shows the lines that changed in text files of up to 4 MiB.
- The exit status is 0 without differences and 1 with some.
- `--json` writes [one document](diff.schema.json).

Contents are compared by hash. Where a [manifest](manifest.md) describes an archive, beside it or inside a
`.tar.zst`, it is believed and the archive is not read; the last line says so. `--read` reads both archives in
any case. A `.manifest` file can also be named itself.

## Comparing an archive with a folder

NEW can be a folder: the one that the archive was extracted into, or that it was made in. An archive of
`project/` is compared with `project/` in that folder, and other things in the folder are left alone:

```bash
xc diff backup.tar.zst .
```

[`xc verify --tree`](manifest.md#verifying-a-restored-directory) is stricter. It takes a manifest, which can be
signed, and reports every difference as an error.

## Finding a file

`xc find` looks through folders of archives, and reads nothing but manifests:

```bash
xc find --hash photo.jpg ~/backups
xc find --name '*.jpg' ~/backups
```

`--hash` finds files with the same contents under any name. `--name` takes a glob for the last part of the
path, or for all of it when there is a `/` in the glob. Given both, a file has to match both. A manifest whose
archive is not beside it, perhaps because that is on another disk, counts too. How many archives were passed
over because they have no manifest is said on stderr. An archive inside age is searched only when a manifest of
its members is beside it. The exit status is 1 when nothing was found, and `--json` writes
[one document](find.schema.json).

## An overview of many archives

`xc catalog` lists the archives in a folder and below it:

```bash
xc catalog ~/backups
```

For each one it says when it was written, its size, how many files it has, their size, and who signed it. The
last three come from its manifest and signature, so they are `-` for an archive without them. A manifest
without its archive is listed too, as `not here`. No archive is read: a signer is named when the signature of
the manifest is good and the key is [trusted](manifest.md), and `xc verify` tells whether the archive is still
what was signed. `unknown key` and `BAD SIGNATURE` stand for the other cases, and a bad signature is an error with
its [exit status](errors.md#exit-status). `--json` writes [one document](catalog.schema.json).

There is no stored index to keep up to date: the manifests of 1,000 archives are read in a fraction of a
second.

## Checksums

`xc sum ARCHIVE [MEMBER...]` writes a checksum for each file, or for each one that is named or below a folder
that is named, in the order of the archive:

```bash
xc sum backup.tar.zst project > files.sha256
sha256sum -c files.sha256   # where the archive was extracted
```

`--hash` takes `sha256` (unless told otherwise), `sha512`, `sha3-256`, `blake3` and `crc32`. The lines are as
`sha256sum`, `sha512sum` and `b3sum` write them. The archive is always read, never its manifest; `xc manifest
--export` writes a list from a manifest. CRC-32 finds accidents, but anyone can make a file with a given CRC-32.
