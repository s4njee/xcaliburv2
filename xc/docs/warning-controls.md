# Warning controls

```sh
xct -tf archive.tar --warning=missing-zero-blocks
xct -xf archive.tar --skip-old-files --warning=existing-file
xct -cf archive.tar --ignore-failed-read --warning=no-failed-read source
```

`--warning=KEYWORD` enables a category. Prefix the name with `no-` to
disable it. `all`, `none`, and `verbose` control groups. An unambiguous
keyword prefix is accepted. Options apply in order. For example,
`--warning=none -v` re-enables the verbose warning group, while
`-v --warning=none` leaves that group disabled without turning off
verbose member output.

The filter does not change exit status or suppress errors. For example,
missing input is still an error unless `--ignore-failed-read` makes it a
warning. Block positions requested with `-R` are not warnings.
[`tar` warning reference](https://www.gnu.org/software/tar/manual/tar.html).

Currently connected categories include:

- Write and traversal warnings for cache tags, ignored sockets, unchanged
  files, detected attempts to include the archive itself, filesystem
  boundaries, and failed reads already downgraded by `--ignore-failed-read`.
  `file-shrank` and `file-changed` are separate categories. [Source read failures](source-read-failures.md)
- NUL detection in file lists and common directory additions and renames
  while creating incremental backups.
- `file-removed` for sources deleted while the archive is written.
- `record-size` for tapes and volumes with other records than expected.
- Read and extraction warnings for missing or lone end markers, unknown
  local PAX keywords, existing files, newer files, contiguous members,
  and unusual restored timestamps.
- `xattr-write` for extended attributes that can't be restored, and for
  [SELinux](selinux.md) relabel failures during extraction.

All GNU 1.35 selectors parse. Three never have anything to say in `xct`:
`decompress-program`, since the usual codecs are built in and no second
program is tried; `symlink-cast`, for systems without symbolic links; and
`bad-dumpdir`, since a malformed dump directory is an error here. The option does not make an unsupported archive
type or a malformed member recoverable.
