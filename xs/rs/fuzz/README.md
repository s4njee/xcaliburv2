# Fuzzing what xs reads from another machine

These targets send hostile input to every decoder that reads from a peer, and to whole sessions
(`xs/backlog.md`, K27). A crash, a panic, an input that takes over 10 seconds, more than 4 GiB of memory
or a write outside the destination is a failure.

```sh
./fuzz.sh 60                            # every target for a minute, one per processor at a time
./fuzz.sh 3600 receiver sender          # two targets for an hour
./fuzz.sh repro receiver artifacts/receiver/crash-…
```

It needs only the pinned toolchain and what xs itself needs; `cargo fuzz` is not required.

| Target | What it decodes |
|---|---|
| `wire` | Frame headers and payloads in `xs-wire`, and `xs-browse`'s requests and replies. What decodes must encode and decode to the same value |
| `stream` | A sender's frames as a receiver reads them: files, directories, DATA, xattr streams, IDs, compressed or not |
| `configuration` | The session's configuration and feature negotiation |
| `filters` | Filter rules |
| `payload` | One payload at a time: delta signatures, xattrs, ACLs, listings, direct copies, source guards, watch batches, and the index files read back from a destination or a bucket |
| `receiver` | A whole receiving session against a hostile sender |
| `sender` | A whole sending session against a hostile receiver |

An input starts with ten bytes that choose the features and options
([`xs-engine/src/fuzz.rs`](../xs-engine/src/fuzz.rs)). Frame checksums are corrected before decoding,
because a hostile peer would send right ones. `seeds` writes the starting inputs by recording real transfers.
When you add a frame type or a feature, add a transfer that uses it there.

**Containment.** The session targets do what the peer asks, in a temporary directory. On a Mac
`sandbox-exec` stops writes anywhere else, on Linux `bwrap` does. Without `bwrap` they make no links and
delete nothing. In CI the runner is thrown away.

**CI.** `.github/workflows/xs-fuzz.yml` runs each target for a minute when `xs/rs` changes, and for two
hours every week. The weekly run keeps the inputs it found for the later runs. Failing inputs are attached
to the run; add a unit test with the fix. When the weekly run fails or runs out of time, it opens an issue,
or adds to the open one.

**Not covered:** the browse server's request loop, two-host relays, change journals, destination
indexes from another connection, device files and `--remove-source-files`.
