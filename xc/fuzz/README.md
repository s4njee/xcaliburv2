# Fuzzing what xc reads

These targets send damaged and hostile input to every reader of archives other people made
(`xc/backlog.md`, SEC-1). A crash, a panic, an input that takes over 10 seconds, more than 4 GiB of
memory, or a write outside the destination is a failure.

```sh
./fuzz.sh 60                          # every target for a minute, one per processor at a time
./fuzz.sh 3600 index extract          # two targets for an hour
./fuzz.sh repro index artifacts/index/crash-…
```

It needs the pinned toolchain and libarchive; `cargo fuzz` is not required.

| Target | What it reads |
|---|---|
| `manifest` | Manifests. What parses must be written back as the same bytes |
| `signature` | Signature files and signing public keys |
| `codec` | gzip, bzip2, xz and Zstandard streams |
| `frames` | The list of frames at the end of a Zstandard or xz stream, and single frames |
| `verify` | Checking a compressed tar for damage, and finding members after it |
| `index` | Format detection and the index: tar with PAX and sparse records, seek tables, ZIP, and 7z and RAR through libarchive. Then every member, the tree and the archive's facts |
| `cache` | An index read back from the cache |
| `stream` | An archive from its start to its end, as `xc list` and `xc test` read it |
| `extract` | A whole extraction. Nothing may appear or change beside the destination |
| `age` | age headers, recipients and identities, before there is a key |

`seeds` writes the starting inputs: archives xc makes, and the tests' fixtures. When xc learns to read
something new, add an example there.

**Containment.** `extract` writes files. It works in a temporary directory; on a Mac `sandbox-exec`
stops writes anywhere else, on Linux `bwrap` does. In CI the runner is thrown away.

**CI.** `.github/workflows/xc-fuzz.yml` runs each target for a minute when xc changes, and for an hour
every night. The nightly run keeps the inputs it found for later runs. When it fails it opens an issue,
or adds to the one that is open. Add a test with the fix.

**Not covered:** the C libraries (libarchive, liblzma, libzstd, libbz2) run under the memory checks for
what they allocate, but have no coverage to steer by. bzip3, tape devices, and `xct`'s own options are
not run.
