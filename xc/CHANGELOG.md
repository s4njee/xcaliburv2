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
- **Encrypted archives from a pipe.** `xc extract -` opens an age archive with a key that xc keeps. On macOS, and
  on Linux with Landlock, the sandbox had shut the key out before xc read it.
- **Hardware keys.** `xc key new`, `protect` and `import` take `--plugin FILE` to encrypt a private key to
  a YubiKey, a TPM or another device with an age plugin. Archives can also go to `age1NAME1…` recipients
  themselves, with `--classic-ok`, and `--identity` reads a plugin's identity file. See
  [Hardware keys](docs/encryption.md#hardware-keys).
- **`xc doctor`** lists the optional parts of this xc, on or off and why, what it knows about the terminal, and
  where it keeps files. `--json` has no paths, for bug reports. `xc --version` now says that encryption is a
  preview; `xc -V` has only the version.
- **LZ4.** xc creates and reads `.tar.lz4`, and `compress` and `decompress` take `.lz4`, without the `lz4`
  program. It is fast in both directions and makes the largest files.
- **ZIPs from other tools.** Extraction reads members compressed with Deflate64 or Zstandard also where the
  system's libarchive can't, as on macOS.
  LZMA members with an end marker no longer count as damaged in the Linux builds.
- **Formats that xc only reads.** `.tar.lzma` and `.tar.Z` open too. A single `.lzma`, `.Z` or `.lz` file is
  refused as no archive; before, it could look like a damaged list of files. The complete list is in
  [Formats](docs/formats.md#what-each-format-can-do).
- **`xc FILE`** shows what an archive is and the beginning of its listing, `xc -x FILE` extracts it, and
  `xc -c PATH` makes `PATH.tar.zst` from a folder or `PATH.zst` from a file. Anything unclear is refused.
- **Tab completes paths in an archive**, in bash, zsh and fish: `xc cat backup.tar.zst pro<Tab>`.
- **`xc grep`** searches on all processors, at about the speed at which the archive is decompressed.
- `xct` refuses `-C ''` and `--clamp-mtime` without `--mtime`, as GNU tar does, and more of its messages
  name the option and the value that are wrong.
- `xct` stores `../dir` as `dir/`, as GNU tar does. It refused such names. An exclusion pattern sees the name
  as it was given.
- `xct` goes on after a damaged header with the next good one, and ends with status 2. It stopped there.
- `xct` treats a file that is deleted during a backup as a change (status 1), not as a failure. The snapshot
  of `--listed-incremental` now goes on from a backup during which files changed or vanished.
- `xct -xwG` asks before it deletes what an incremental backup no longer has, and `-v` lists it. It
  deleted without asking.
- `xct -cW` no longer calls hard links under an absolute path "Not linked".
- `xct` writes and restores incremental archives with `--transform` and `--one-top-level`, and moves
  directories with `--strip-components`. It refuses names with which a restore would delete files.
- `xc append` brings the manifest and the checksum of the archive up to date. They were left as they
  were, and `xc verify` called the archive damaged.
- `xc recompress` and `xc append` take `--json` and `--jsonl`.
- `xc create a.7z DIR --encrypt aes` writes encrypted 7z archives, with the names hidden too.
- Creating a 7z uses all processors.
- Extracting a large encrypted 7z decodes it once instead of once for each file. Its links are
  restored, and files next to an empty one no longer get each other's contents or an error.
- `xc info` takes the password of a 7z with hidden names.
- `xc create --long` makes a `.tar.zst` smaller by finding repetitions up to 128 MiB apart: 16% to 32%
  on the source code and programs that were measured.
- `xc add`, `rm` and `mv` change archives that are encrypted with age, and the same people or the same
  passphrase open them afterwards. The three take `--json` and `--jsonl` too.
- `xc create --budget 30s` measures the files and chooses the level that compresses best in that time.
  With `--dry-run` it compares the formats.
- `xc desktop install` puts "Extract here" and "Compress" into the menus of Finder, Dolphin and GNOME
  Files, and `--open-archives` makes xc open archives on Linux. Nothing is replaced from a menu, and
  passwords are asked for in a dialog.
- `letter.tar.zst.age` extracts into a folder called `letter`. It was `letter.tar.zst`.
- `--password-fd` opens archives in an age file. It said that the password was empty.
- A sound 7z is no longer called truncated when one of its files is taken out, or when it is listed and has
  symlinks. libarchive's reader does so for some file sizes, and xc now reads such an archive another way.
- `xc rm` of a file that hard links name leaves the links linked to each other. Each became a copy before.
- `xc list --json` of an archive that cannot be read no longer leaves an array without an end, and the error
  names the file.
- **`xc catalog`** lists the archives in a folder: date, size, number of files, and who signed them.
- **`xc sum`** writes SHA-256, SHA-512, SHA3-256, BLAKE3 or CRC-32 checksums of the files in an archive, or of
  some of them, in the form that `sha256sum -c` and its like check.
- **`xc diff`** compares two archives in any formats, or an archive and a folder: what was added, removed,
  renamed and changed, and with `--content` the lines of text. Manifests make it instant. **`xc find`** says which
  archives below a folder hold a file, by its contents or name, from their manifests. See
  [Comparing and finding](docs/compare.md).
- **Split archives.** `backup.7z.001`, `backup.z01` with its `backup.zip`, and `backup.part1.rar` open from any of
  their volumes, and a missing one is named. `xc create --volume-size 2G` writes volumes that 7-Zip opens too.
  See [Split archives](docs/formats.md#split-archives).
- **Self-extracting 7z files** open as 7z archives, as self-extracting ZIPs did already.
- **Tested archives.** After `xc test` found a whole archive in order, `xc info` says when, until the file
  changes. The index cache now deletes what was not used for the longest time when it passes 512 MiB.
- **One file of a tar.xz or tar.bz2.** `xc cat`, `view`, `browse` and extraction of a selection read a member
  of a `.tar.bz2`, or of a `.tar.xz` of several blocks, without decoding what is before it.
- **File names in older encodings.** `--encoding` reads the names of ZIP and tar archives in the encoding
  given, in every command that shows or extracts them.
- **JSON for scripts.** `create`, `extract`, `test` and `convert` take `--json` for one document that says
  what was done, and `--jsonl` for a line per entry. `list` has `--jsonl`, `--format '{path}\t{size}'`
  and `-0`. `--error-format=json` writes the error that ends any command as JSON. Every document has a
  `schema_version` and a schema; see [JSON for scripts](docs/json.md).
- **Engine: frames and hashes for other programs.** `xc_core::stream::frame` compresses in independent
  zstd frames or xz blocks, with a level for each, and `SeekableDecoder` reads from anywhere in the result
  and decodes only what it touches. `xc_core::stream::tap` hashes what is read or written.
- **Engine: tars member by member.** `xc_core::stream::tar::TarWriter` writes the tar that `xc create`
  does, with members from files, readers and memory, PAX records of the caller's own, and a record of where
  each one is and whether its source changed meanwhile. `MemberReader` reads one from its offset.
  `xc_core::stream::meta::MemberMeta` describes a member completely and can be serialized.
- **Engine: restoring files one at a time.** `xc_core::restore::Restorer` puts members below a folder in any
  order and under any names, with the same protections and conflict policies as extraction. It can also
  restore owners, exact permissions, setuid bits, labels, pipes and devices, and counts what the system
  didn't allow. A file that doesn't get its owner doesn't get its setuid or setgid bit.
  `RestorePolicy::links_out` restores symlinks that are absolute or lead out of the folder, which are
  otherwise refused; nothing is written through one.
- **Engine: the streaming layer is supported.** `stream` and `restore` are part of the stable API, with a
  guide in `docs/integration.md` and a backup program in small in `examples/mini_backup.rs`. A build with
  `--no-default-features` has all of it, without libarchive, and its tests run in CI.
- **Engine: macOS metadata for backups.** `Keep::All` and `RestorePolicy::everything` also keep ACLs, every
  file flag such as `uchg`, and when a file, folder or link was made, next to Finder tags and resource
  forks. bsdtar reads and writes the same records. `xc create` and `xc extract` leave these three out.
- **Engine: pause, and memory for one job.** `CancelToken`, `JobHandle` and `JobControl` have `pause` and
  `resume`, also for jobs in `xc worker`. `FrameSettings::memory` limits what compression takes, and
  `resources::scope` sets limits for one thread's work instead of the whole process.
- **Engine: checking a part.** `xc_core::stream::verify::verify` reads a compressed tar once and reports the
  frames that don't decode, which bytes of which members that damages, the members it can't find, and a
  digest of each good one.
- **Engine: finding files.** `xc_core::stream::walk::Walker` gives what is in a folder in the order of the
  bytes of its paths. It can leave out by gitignore patterns, ignore files, `CACHEDIR.TAG`, the `nodump`
  flag, size and filesystem, and says what it left out. What can't be read is an error in its place.
- **Engine: archives in parts.** `xc_core::stream::part::PartWriter` starts a new part between members at a
  size, adds members of the caller's own at the end of each, and publishes a part only when it is complete.
  It can divide a file that is larger than a part: `tar -xM` joins it, and so does `SpannedReader`.
- **Engine: a reference client.** `examples/reference_client` does what a file manager does with
  archives, in process or through `xc worker`, and `docs/integration.md` links each section to it.
- **Engine: message IDs for translation.** `xc_core::messages` lists every error, warning, question,
  phase and limit with a stable ID, its parameters and English text. See `docs/messages.md`.
- **Engine: what a file manager asks for.** `ExtractSelected::flatten` extracts files without their
  folders. `Resolution::Backup` renames the existing file in answer to a conflict.
  `SpecialPermissions::Ask` asks before a file keeps its setuid or setgid bit. `CreateEncoding::comment`
  and `Edit::comment` write the comment of a ZIP, and `Member::modified` is in listings.
- **`xc convert`, `add`, `rm` and `mv`** keep the comment of a ZIP archive that stays a ZIP.
- **Engine: reproducible archives and a chosen `rar`.** `CreateEncoding::reproducible` makes the archives
  that `xc create --reproducible` does. `CreateEncoding::rar` and `Convert::rar` name the program that
  writes RAR archives, and `Build::with_rar` tells its version.
- **Engine: editing and converting.** `Request::Edit` removes, renames and adds members of tar, ZIP and 7z
  archives. `Request::Convert` no longer unpacks to disk, and `JobResult::limitations` says what the new
  archive lacks. `Phase::StagingConversion` is gone.
- **`xc add`, `rm` and `mv`** refuse an archive with special files, which they dropped without a word,
  and say why they can't change an encrypted one instead of asking for its password. Other things that
  writing the archive again loses, such as user names, give a warning.
- **`xc extract --sync`** removes what the archive doesn't have from the folders that it holds, after
  everything was extracted. `--dry-run` lists it.
- **Damaged tar headers** are always reported as damage, with exit status 5. Some were an unknown error.
- **Extracting twice.** `xc extract --skip-identical` also leaves links alone that are as in the archive.
  They were a conflict before.
- **ZIP, 7z and RAR from a pipe.** `xc extract - -C DIR`, `list -` and `test -` now read them, through
  a temporary copy. They refused before. The result is the same as from a file.
- **More of each file is kept.** The tars that `xc create`, `append` and `add` write have times to the
  nanosecond, holes in files, extended attributes and ACLs, as `xct` could store. `xc extract` restores
  them, ACLs only with `--acls`. `--no-xattrs` leaves attributes out, in either command. Where a file
  was downloaded from is not stored. `convert`, `add`, `rm` and `mv` keep what an archive has. These
  tars have PAX headers, which every current tar program reads; `--reproducible` ones are as before.
- **Exit status.** Every command uses the statuses `xc verify` had: 2 usage, 3 not found,
  4 unsupported, 5 damaged, 6 conflict or refused, 7 stopped by `--strict`. Most failures used to
  exit 1. See [docs/errors.md](docs/errors.md#exit-status).
- **Weak passwords.** A new password for a ZIP, an age-encrypted archive or a protected key is
  refused when it is easy to guess (under about 80 bits). `--weak-ok` accepts it. Scripts that
  create archives with a short password need the option.
- **Downloaded files.** On macOS, files from a downloaded archive keep the mark that makes the
  system check them before they open.
- **`xc key` without `--sign`** now means an encryption key; it used to be an error. `xc key list`
  shows every kind of key, and `--sign` only signing keys, as before.
- **`--exclude` in `add`, `rm` and `mv`.** A pattern without a `/` now matches at any depth:
  `--exclude target` leaves out every `target`. Start it with `/` to match only at the top.
- **`xc list A B`** without `--json` lists the member `B` of the archive `A`; it used to be an error.
- A terminal now asks for a new ZIP password twice.

Choosing members:

- `extract`, `list` and `test` take the same names and patterns: members with everything below them,
  `--glob`, `--exclude`, `--exclude-from`, `-i` to ignore case, and `--allow-empty` to accept a
  pattern that matches nothing. The error for such a pattern names it.

Encryption, still a preview (see [docs/encryption.md](docs/encryption.md)):

- `xc key new NAME` makes a post-quantum key, which opens archives without `--identity`. Keys can be
  protected with a passphrase, kept in the system's keyring and backed up on paper, as signing keys
  can. The files are age's own.
- `-r` takes names. `xc key add-recipient` saves other people's keys, one or a group, and can check
  the fingerprint. `.xc-recipients` in a folder and the setting `encrypt.recipients` name who
  archives go to by default.
- `--armor` writes the archive as text, and armoured archives can be read.
- `--classic-ok` accepts X25519 recipients without the warning; `encrypt.require-pq` refuses them.
- `--identity` takes a key's name or an encrypted identity file, and `--identity-fd` a descriptor.
- `xc key passphrase` suggests a passphrase.
- A busy machine could refuse a passphrase file that it had just written, because the limit on
  scrypt's cost came from timing the machine. It is now 2^22, as in Go age, and `--work-factor`
  goes from 10 to 22.
- An encrypted ZIP comes with a note that its names, sizes and dates stay readable.
- A private key given to `-r` by mistake was repeated in the error message. It no longer is.
- Archives are encrypted and decrypted on up to four threads. 2 GB of random data took 1.1 s to encrypt
  instead of 4.8 s, and 1.3 s to test instead of 4.5 s, on an M1 Max. The file format is the same.
- An archive inside age is padded to one of a few sizes, 9% larger on average and 19% at most, so that
  the size of the file says little about what is inside. `--no-pad` or `encrypt.pad = false` turns
  that off ([details](docs/encryption.md#size-pq52)).
- `xc rekey` changes who can open an archive, or every archive in a folder, without encrypting it
  again, or under a new key with `--fresh-key`
  ([details](docs/encryption.md#changing-who-can-open-an-archive)).
- An archive inside age can have a manifest, and be signed and verified. The manifest beside it
  describes only the encrypted file, which anyone can check without the key. The list of members is
  inside. `--plain-hashes`, `xc manifest --inside` and keys for `xc verify` are new
  ([details](docs/encryption.md#manifests-and-signatures-mf5)).
- `xc convert` reads encrypted archives and writes into age, such as a password ZIP to `.tar.zst.age`.
- `NAME.zip.age` makes a ZIP inside age. Any archive that xc reads can also be extracted and tested
  from inside age; before, only tars could.
- Passwords are locked out of swap where the system allows it, and xc leaves no core file once it
  holds a password or a key.

New options for `xc create`:

- `-C DIR` finds the inputs in DIR.
- `--as SRC=DST` adds SRC under the name DST.
- `--exclude` and `--exclude-from` leave out names and globs, `--exclude-vcs` leaves out `.git` and
  the like, and `--gitignore` leaves out what `.gitignore` files say. A `.xcignore` file, in the
  same form, counts without an option; `--no-xcignore` turns that off. A note says how much was
  left out and why, and `-vv` names each one.

- `--files-from FILE` adds the names in a list, or from standard input with `-`; `-0` for names that end
  with NUL bytes. `--no-recursion` adds folders without what is in them.
- A file that is named twice, or beside its folder, is stored once.
- `--dry-run` shows what would go into the archive, without writing anything.

New elsewhere:

- **A sandbox for extraction.** `xc extract` and extractions by the worker can reach only the archive,
  the destination, temporary files and the system's own files, on Linux 5.19 or later and macOS. An
  archive that needs a decoder program outside `/usr`, `/bin`, `/opt` and `/nix/store` needs
  `--no-sandbox`. See [docs/security.md](docs/security.md#the-sandbox).
- **Compression on every core.** gzip, bzip2, xz and bzip3 use all processors, or `--threads`, as zstd
  did, in `create`, `compress` and `convert`. The output is still one ordinary stream, but its bytes
  differ from what older versions wrote. xz needs more memory for that; `--memory-limit` bounds it.
  `xc compress` to `.zst` also uses all processors, and adds a seek table to large files.
- **Faster archives of many small files.** xc looks up each owner's name once, not for every file, and
  makes fewer system calls. 46,715 files took 0.83 s instead of 1.39 s on Linux.
- **Reading one file of a large archive.** `xc cat` of an archive that was opened before reads only
  what it needs from the cached index: 0.01 s instead of 0.5 s with 1.8 million files. The first time,
  a seekable `.tar.zst` is decoded on up to four threads. `xc create --frame-size` sets how finely it is
  divided, and `--no-seekable` writes one stream. Indexes that older versions cached are made again.
- **Estimates.** `xc create --dry-run` says about how large a compressed tar will be and how long it
  takes, from samples of the input. For programs there are `codec::calibrate` and
  `codec::looks_incompressible`.
- **Presets.** `--fast`, `--balanced` and `--smallest` choose a level that suits the output's format, in
  `create`, `compress`, `convert`, `recompress` and `append`. `xc help presets` has the measurements.
- **Larger bzip3 blocks.** `--level` goes up to 511 MiB for bzip3, instead of 32, and xc reads such
  files. Blocks that don't fit in `--memory-limit` are refused.
- **Checked downloads.** `xc extract` can check the archive first. `--expect sha256:…` (or `sha512:`, `blake3:`) and
  `--sums SHA256SUMS` refuse an archive with another digest, with status 5. `--sig FILE --by KEY`
  refuses one without a good minisign or xc signature, with the new status 10. Pipes work too, and
  nothing appears in the destination before the check
  ([details](docs/security.md#checking-a-download)).
- **`xc extract https://…`** extracts straight from a URL, with the same checks. `--keep` keeps the
  archive ([details](docs/remote-archives-xc.md#extract-from-a-url)).
- **`xc extract` is all or nothing.** After an error, Ctrl-C or a crash, the destination goes back to
  what it was, replaced files included. Use `--keep-partial` in scripts that count on partial results.
  Engine `Extract` jobs do the same unless they keep going.
- Extracting many small files to an empty folder is three to four times as fast, with up to four
  threads writing them, and faster than `tar -xf` ([measurements](docs/performance.md)). An empty
  destination is filled at the end, in one step, unless `--keep-partial` is given.
- **`xc extract --salvage`** recovers what can be read of a damaged archive and names what is lost.
  Engines have the `Salvage` job.
- The summary of `xc extract` says how many entries lost setuid, setgid or sticky bits, extended
  attributes or ACLs, which it does not restore by default. Engine jobs list them, and foreign
  owners, in `limitations`.
- `xc extract` names every unsafe entry of an archive and why it is refused, not just the first.
  [Extracting safely](docs/security.md) tells what xc protects you from.
- `--exclude` takes names such as `../x` and `/etc/passwd`, so that the rest can be extracted.
- With `--overwrite`, an entry can no longer replace the archive that it comes from.
- `xc extract --dry-run` shows what would be written, replaced, skipped or refused, and ends with the
  status that the extraction would have.
- Stopping `xc create` (Ctrl-C, or a cancelled job) no longer waits for the zstd frame at hand. At
  level 19 that took most of a minute. Archives of level 6 and up are up to 0.2% larger for it.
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
