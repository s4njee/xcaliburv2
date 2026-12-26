# Fuzzing what xxbackup reads

These targets send damaged and hostile input to the readers of repositories, servers and tars
([plan.md](../plan.md), QA-2). A crash, a panic, an input that takes over 10 seconds, more than 4 GiB of
memory, or a write outside the allowed directory is a failure.

```sh
./fuzz.sh 60                      # every target for a minute, one per processor at a time
./fuzz.sh 3600 part restore       # two targets for an hour
./fuzz.sh repro part artifacts/part/crash-…
```

It needs the pinned toolchain only; `cargo fuzz` is not required. The setup is that of `xc/fuzz`. On Linux
install LLVM too: leaks are reported as well, and `llvm-symbolizer` finds the name of the one function in
`leaks.txt` whose memory only looks lost while a thread ends.

| Target | What it reads |
|---|---|
| `part` | A part without its index beside it: tar headers, PAX records and the index in the part |
| `index` | The index beside a part, and the part with it |
| `records` | The configuration, commits, lists of what may be deleted, and locks |
| `manifest` | The entries of a snapshot. What parses must mean the same when it is written again |
| `checkpoint` | What an interrupted backup leaves |
| `restore` | Entries as they are, without the checks of a manifest. Nothing may appear or change beside the target |
| `server` | What a client sends to `xxbackup serve`. Nothing may appear or change beside the allowed directory |
| `client` | What a server answers |
| `tar` | `import-tar`. The repository is whole afterwards, whatever came in |
| `text` | Keys, and the rules that people type |
| `ipc` | What clients and `xxbackupd` say to each other, and the requests for jobs |

`seeds` writes the starting inputs: pieces of a real repository, and a conversation of a real client and
server. When xxbackup learns to read something new, add an example there.

**Containment.** `restore` and `server` write files. They work in a temporary directory; on a Mac
`sandbox-exec` stops writes anywhere else, on Linux `bwrap` does. In CI the runner is thrown away.

**CI.** `.github/workflows/xxbackup-nightly.yml` runs each target for a minute when xxbackup changes, and
for an hour every night. The nightly run keeps the inputs it found for later runs. Add a test with each fix.

**Not covered:** decryption, which age and `xc/fuzz` test, the desktop app's messages (DMN-2), and SQLite caches.
