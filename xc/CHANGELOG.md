# Changelog

## Unreleased

These change what existing commands do.

- **Stored names.** `xc create` stores an absolute input under its last component: `/srv/data/p`
  becomes `p/`, not `srv/data/p/`. `--absolute-names` keeps the whole path. Relative inputs are
  stored as before. Two different inputs that would be stored under one name are now refused.
- **Permissions.** A new archive, its sidecars and other output files get the permissions the umask
  allows, usually 0644; they were always 0600. An output made from one file (`compress`,
  `decompress`, `convert`, `recompress`) gets no permission that file lacks, except that its owner
  can always read and write it. A replaced file keeps its permissions.
- **Exit status.** Every command uses the statuses `xc verify` had: 2 usage, 3 not found,
  4 unsupported, 5 damaged, 6 conflict or refused, 7 stopped by `--strict`. Most failures used to
  exit 1. See [docs/errors.md](docs/errors.md#exit-status).

New options for `xc create`:

- `-C DIR` finds the inputs in DIR.
- `--as SRC=DST` adds SRC under the name DST.

New elsewhere:

- `xc test` goes on past a damaged member and names every one, or says that the rest could not
  be checked, as when a compressed tar breaks. It used to stop at the first.
- `xc list` reads only names, so it lists an encrypted ZIP or 7z without the password, and is quicker on
  large archives. It asks for the password when the names are encrypted too.
- Empty input is named as such: "no input: the archive is empty" from `xc … -` and from `xct`, which
  said "This does not look like a tar archive". `xct --test-label` keeps GNU tar's words.
- The engine reports that ZIP archives can be written encrypted.
- A damaged index cache could make xc ask for gigabytes of memory; it is rebuilt instead.
- `xc test ARCHIVE [MEMBER…]` and `--glob` check only those members.
- 7z archives with encrypted data or headers can be read with a password.
- ZIP and 7z archives keep the exact Unicode form of file names and link targets. An `é` stored as
  one character became an `e` and an accent on macOS, and the other way round elsewhere.
- `xct` applies the umask to `--mode` on systems without `/proc`.
- The engine can plan an extraction, roll a planned one back, and create an archive from sources
  with their own names. See [docs/jobs.md](docs/jobs.md).
