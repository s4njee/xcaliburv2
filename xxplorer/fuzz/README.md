# Fuzzing what xxplorer reads

These targets send damaged and hostile input to the code that reads files, answers and names from
others (`xxplorer/backlog.md`, WIN-CI06). A crash, a panic, an input that takes over 10 seconds, more
than 4 GiB of memory, or a file written beside an archive's destination is a failure.

```sh
./fuzz.sh 60                          # every target for a minute, one per processor at a time
./fuzz.sh 3600 archive text           # two targets for an hour
./fuzz.sh repro text artifacts/text/crash-…
```

It needs the pinned toolchain; `cargo fuzz` is not required.

| Target | What it reads |
|---|---|
| `paths` | Paths and addresses that are typed, dropped or given on the command line, and saved path tokens, which must be written back the same |
| `config` | Settings, views, hidden items, tags and access lists |
| `desktop` | Places, recent files, apps, menus and thumbnailers of the desktop |
| `system` | Answers of mount, git, ZFS, Btrfs and Time Machine, and of computers nearby |
| `models` | STL, glTF and GLB |
| `text` | Text, tables, JSON, YAML, TOML, MIME magic and ncdu's exports |
| `archive` | An archive's list, then a whole extraction. Either all of it appears at the destination, or nothing |
| `drops` | Windows only: the list of files dropped or pasted from another program, and shortcuts |

`seeds.rs` writes the starting inputs. When xxplorer learns to read something new, call it from a target
and add an example there.

**Containment.** `archive` writes files. It works in a temporary directory; on a Mac `sandbox-exec`
stops writes anywhere else, on Linux `bwrap` does. In CI the runner is thrown away. On Windows the
script runs only in CI.

**CI.** `.github/workflows/xxplorer-fuzz.yml` runs each target for a minute on Linux and Windows when its
code changes, and for an hour every week. The weekly run keeps the inputs it found for later runs. When it
fails it opens an issue, or adds to the one that is open. Add a test with the fix.

**Not covered:** the C libraries (libarchive, liblzma, SQLite) and Windows' own reader of shortcuts have no
coverage to steer by. Windows runs without AddressSanitizer. Pictures and fonts, SQLite previews and the
app's own options are not run.
