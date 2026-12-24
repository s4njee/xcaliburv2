# GNU-style restore policies

```sh
xct -xf backup.tar --skip-old-files
xct -xf backup.tar --keep-newer-files -C project
xct -xf backup.tar --one-top-level=restored --backup=numbered
```

`--keep-old-files` (`-k`) leaves existing files alone, reports conflicts, and
continues extracting subsequent members before returning a failure status.
`--skip-old-files` does the same without treating existing files as errors.
`--keep-newer-files` keeps non-directory files that are newer than or the
same age as their archived copies. These choices concern the destination,
not member selection.

`--overwrite` updates an ordinary existing file in place, so another
hardlink to it can see the new contents. Default file replacement unlinks
the existing name and creates a new file. `--unlink-first` checks removal
before extraction, and `--recursive-unlink` can replace a nonempty directory,
including one whose old contents are not in the archive. Recursive removal
stays inside the extraction root. GNU tar rejects conflicting old-file
policies from the same option source.

`--no-overwrite-dir` does not apply archived metadata or temporarily widen
the permissions of existing directories. Adding children can still change
a directory's mtime through normal filesystem behavior. Directories created
by extraction still get their archived metadata. This follows patched GNU
tar, including Ubuntu 24.04, rather than the original GNU tar 1.35 behavior
that could restore an archived mtime. `--overwrite-dir` re-enables ordinary
directory restoration. [Ubuntu's GNU tar update](https://ubuntu.com/security/CVE-2026-5704)
`--delay-directory-restore` postpones directory attributes until extraction
is finished. `--no-delay-directory-restore` restores them as extraction leaves
the directory, except where delayed links or incremental restore require
waiting. `--keep-directory-symlink` follows an existing directory symlink
only if it resolves inside the extraction root.

`--one-top-level` derives a directory from a recognized archive suffix.
Use `--one-top-level=DIR` for a stream or an archive without a recognized
suffix. The explicitly chosen directory is a destination, like `-C`. Archive
member paths remain confined to it. Members already prefixed with the chosen
directory are not nested a second time. Combining one-top-level extraction
with incremental restore is not implemented.

`--backup` can make simple backups (`file~`), numbered backups (`file.~1~`),
or use numbered backups only where numbered versions already exist. Choose
`simple`, `numbered`, `existing`, or `none` with `--backup=CONTROL`, or supply
a default with `VERSION_CONTROL`. `--suffix=SUFFIX` enables backups and changes
the suffix for simple backups. `SIMPLE_BACKUP_SUFFIX` sets the default suffix.
A failed regular-file extraction attempts to restore the backup rather
than leaving a partial replacement. When creating a named archive with
backups enabled, `xct` finalizes a temporary archive before moving the
existing destination aside. For [multi-volume archives](multi-volume.md),
each existing local volume is backed up just before its replacement opens.

The Linux fixtures compare file contents, directory metadata, inode reuse,
and conflict status with GNU tar 1.35. Not every interaction with extended
metadata, extraction filters, or platform permissions is covered. See
[GNU tar's extraction options](https://www.gnu.org/software/tar/manual/tar.html#extract-options).

## GNU tar's security patches

Distributions patch GNU tar 1.35 against two faults. `xc` and `xct` have neither, and `xct` gives the
safe result where 1.35 itself doesn't:

- [CVE-2025-45582](https://nvd.nist.gov/vuln/detail/CVE-2025-45582): one archive leaves a symbolic link
  to a folder outside, and a second archive writes through it. Here the link is refused, and a link that
  was there already isn't followed out of the destination, also with `--overwrite`,
  `--keep-directory-symlink` and `--one-top-level`. `xct -P` does follow it, because leaving the
  destination is what `-P` asks for: use it only with archives you trust.
- [CVE-2026-5704](https://www.openwall.com/lists/oss-security/2026/04/11/10): a link, device or pipe that
  claims to have data hides entries in it, which `tar -x` creates and `tar -t` doesn't show. Here such
  data is skipped in both, for folders and hard links too.

GNU tar 1.35 without patches stays what `xct` is compared with. Where a patch changes only what a
harmless archive gives, `xct` keeps to 1.35, except for `--no-overwrite-dir` above.
`tests/tar_cves.rs` in xc-cli has an archive for each case.
