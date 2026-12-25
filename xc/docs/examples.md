# What xc prints

Each command here is run by a test (`tests/examples.rs`), which compares what it prints with this page. So the
page is right for this version, and a change of the wording shows up as a change here. After such a change,
`XC_BLESS=1 cargo test -p xc-cli --test examples` writes the page again; read the difference before you commit it.

The commands follow each other in one folder, which has a small project in `project/`. Times, speeds,
free space and user numbers are replaced by fixed ones, and a last line such as `(exit status 6)` is not part of the output.

## Making an archive

Nothing is printed when all is well and the output is no terminal:

```console
$ xc create backup.tar.zst project --reproducible
```

`--progress plain` prints the summary that a terminal has:

```console
$ xc create again.tar.zst project --reproducible --progress plain
Creating again.tar.zst: scanning.
✓ Created again.tar.zst, 30 B → 216 B, 3.0 KiB/s, ratio 720.0%.
```

An archive that exists is kept:

```console
$ xc create backup.tar.zst project
xc: /home/ann/backup.tar.zst already exists
xc: hint: Use --overwrite to replace the output, or choose another output path.
(exit status 6)
```

A single file is compressed beside itself, and the original is kept:

```console
$ xc compress project/README.md --progress plain
Compressing project/README.md.zst: scanning.
✓ Compressed project/README.md.zst, 17 B → 30 B, 3.0 KiB/s, ratio 176.5%.
```

## Looking inside

```console
$ xc backup.tar.zst
Archive:      backup.tar.zst
Format:       tar.zst, seekable (1 frame)
Entries:      4 (2 files, 2 directories)
Unpacked:     30 bytes
Archive size: 216 bytes, 720.0% of unpacked
Encrypted:    no
Tar dialect:  GNU

project/
project/README.md
project/src/
project/src/main.rs
$ xc list backup.tar.zst
project/
project/README.md
project/src/
project/src/main.rs
$ xc list -l backup.tar.zst
Mode       Owner                   Size     Packed   Ratio Modified (UTC)   Name
drwxr-xr-x 0/0                        0          -       - 1970-01-01 00:00 project/
-rw-r--r-- 0/0                       17          -       - 1970-01-01 00:00 project/README.md
drwxr-xr-x 0/0                        0          -       - 1970-01-01 00:00 project/src/
-rw-r--r-- 0/0                       13          -       - 1970-01-01 00:00 project/src/main.rs

4 entries, 2 files, 2 directories, 30 total, 720.0% archive
$ xc info backup.tar.zst
Archive:      backup.tar.zst
Format:       tar.zst, seekable (1 frame)
Entries:      4 (2 files, 2 directories)
Unpacked:     30 bytes
Archive size: 216 bytes, 720.0% of unpacked
Encrypted:    no
Tar dialect:  GNU
Frame size:   4096 bytes (4.0 KiB) maximum decoded
Expansion:    0.1× archive size
Extraction:   keeps the top-level folder project/
Limits:       1000× the archive's size past 1 GiB, 1000000 members, 256 levels deep, the destination's free space
Largest members:
  17 bytes  project/README.md
  13 bytes  project/src/main.rs
Size by file type:
  .md  17 bytes (1 file)
  .rs  13 bytes (1 file)
$ xc cat backup.tar.zst project/src/main.rs
fn main() {}
$ xc test backup.tar.zst --progress plain
Testing backup.tar.zst: scanning.
✓ Tested backup.tar.zst (4 entries), 216 B read, in 0.01 s.
```

## Extracting

```console
$ xc extract backup.tar.zst -C restored --progress plain
Extracting backup.tar.zst: scanning.
✓ Extracted 4 entries (30 B) into restored in 0.01 s
$ xc extract backup.tar.zst -C restored
xc: project/README.md: Cannot open: File exists
xc: hint: Use --overwrite to replace existing files, --skip-existing to keep them, or -C another/dir to extract elsewhere.
(exit status 6)
$ xc extract backup.tar.zst project/README.md --dry-run --overwrite
Would replace project/README.md (17 B)
Dry run: 1 entry (17 B) into ., 1 replaced; 100.0 GiB free. Nothing was written.
```

## Changing and converting

```console
$ xc convert backup.tar.zst backup.zip
$ xc rm backup.zip project/src
$ xc list backup.zip
project/
project/README.md
```

## Comparing

```console
$ xc diff backup.tar.zst backup.zip --progress plain
removed  project/src
removed  project/src/main.rs
2 removed, 2 the same.
Comparing backup.tar.zst: scanning.
✓ Compared backup.tar.zst with backup.zip, 4 entries, 571 B archive, in 0.01 s.
(exit status 1)
$ xc sum backup.tar.zst
526f0c7f3f5b7537253f7798e5b19e0134aee9c402a8781722cbe87a5f4b4e3e  project/README.md
536e506bb90914c243a12b397b9a998f85ae2cbd9ba02dfd03a9e155ca5ca0f4  project/src/main.rs
$ xc manifest --dupes backup.tar.zst
No duplicate members (found by reading the archive).
```

## Mistakes

```console
$ xc list absent.zip
xc: opening absent.zip: No such file or directory (os error 2)
(exit status 3)
$ xc cat backup.zip project/READM
xc: backup.zip: no member named project/READM
xc: hint: Use xc list to see the archive's member names.
(exit status 3)
$ xc create backup.rar project
xc: RARLAB rar not found (install rar and put it on PATH to create RAR archives)
xc: hint: Install RARLAB rar and put it on PATH to create RAR archives.
(exit status 1)
$ xc extract backup.tar.zst nothing -C elsewhere
xc: no member named nothing
(exit status 3)
$ xc list project/README.md
xc: project/README.md is UTF-8 text, not an archive
xc: hint: Give xc a tar, ZIP, 7z, or RAR archive. For a raw compressed stream, use xc decompress INPUT.
(exit status 4)
```

## For scripts

Each `--json` output is described in [JSON for scripts](json.md).

```console
$ xc create other.tar.gz project --reproducible --json
{"schema_version":1,"command":"create","success":true,"exit_code":0,"dry_run":false,"archive":"other.tar.gz","output":null,"entries":5,"input_bytes":60,"output_bytes":234,"elapsed_ms":4,"warning_count":0,"warnings":[],"error":null}
$ xc test other.tar.gz --json
{"schema_version":1,"command":"test","success":true,"exit_code":0,"dry_run":false,"archive":"other.tar.gz","output":null,"entries":5,"input_bytes":234,"output_bytes":0,"elapsed_ms":4,"damaged":[],"warning_count":0,"warnings":[],"error":null}
$ xc list backup.zip --json
[
{"schema_version":1,"archive":"backup.zip","format":"ZIP","entries":[{"id":0,"raw_name":[112,114,111,106,101,99,116],"name":"project","kind":"directory","size":0,"packed_size":0,"method":{"method":"stored"},"crc32":0,"encrypted":false,"mode":493,"uid":1000,"gid":1000,"user":null,"group":null,"modified":{"seconds":0,"nanoseconds":0},"accessed":null,"changed":null,"created":null,"link_target":null,"sparse":false,"comment":null},{"id":1,"raw_name":[112,114,111,106,101,99,116,47,82,69,65,68,77,69,46,109,100],"name":"project/README.md","kind":"file","size":17,"packed_size":19,"method":{"method":"deflate"},"crc32":3384052683,"encrypted":false,"mode":420,"uid":1000,"gid":1000,"user":null,"group":null,"modified":{"seconds":0,"nanoseconds":0},"accessed":null,"changed":null,"created":null,"link_target":null,"sparse":false,"comment":null}]}
]
$ xc list backup.zip absent.zip --json
[
{"schema_version":1,"archive":"backup.zip","format":"ZIP","entries":[{"id":0,"raw_name":[112,114,111,106,101,99,116],"name":"project","kind":"directory","size":0,"packed_size":0,"method":{"method":"stored"},"crc32":0,"encrypted":false,"mode":493,"uid":1000,"gid":1000,"user":null,"group":null,"modified":{"seconds":0,"nanoseconds":0},"accessed":null,"changed":null,"created":null,"link_target":null,"sparse":false,"comment":null},{"id":1,"raw_name":[112,114,111,106,101,99,116,47,82,69,65,68,77,69,46,109,100],"name":"project/README.md","kind":"file","size":17,"packed_size":19,"method":{"method":"deflate"},"crc32":3384052683,"encrypted":false,"mode":420,"uid":1000,"gid":1000,"user":null,"group":null,"modified":{"seconds":0,"nanoseconds":0},"accessed":null,"changed":null,"created":null,"link_target":null,"sparse":false,"comment":null}]}
]
xc: opening absent.zip: No such file or directory (os error 2)
(exit status 3)
```
