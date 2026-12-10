# xs-rs

A Rust implementation of xs that is compatible with the C++ xs on the wire, so a C++ client can push
to or pull from a Rust server and the other way round. Developed by the VPS lab's engineer
(backlog-vps-lab.md, P5) against the lab's measurements and the mars lab's results.

## Releases

Version tags such as `0.1.0` trigger the release workflow. It builds and
smoke-tests Linux amd64, Linux arm64 and a universal macOS binary, then
publishes all three with `SHA256SUMS` on the
[GitHub release](https://github.com/s4njee/xsyncv4/releases). After downloading
the binary for your platform, run `chmod +x` on it before use.

## Source and development

The C++ protocol lives in `src/remote.cpp` and `src/common.h`; there is no separate written
specification, so the C++ source and its wire tests (`tests/*wire_test.py`) are the reference.

| Crate | What it holds |
|---|---|
| `xs-wire` | Frames, LEB128 and zigzag integers, strings, frame types, feature bits, HELLO and `F_MSG` |
| `xs-engine` | The engine: the `xs-rs` client and `--server` (DIR/NEED/DATA transfer, source walk, destination write), and the library API below |
| `xs-rs` | The `xs-rs` program: `xs_engine::main()` |

### xs-engine as a library

xdis pushes and pulls with xs-engine in its own process instead of running `xs-rs` (plan.md
XS-LIB). A [`Transfer`](xs-engine/src/api.rs) is one `xs-rs` command line:

```rust
use xs_engine::{Cancel, Transfer};

let cancel = Cancel::new(); // cancel.cancel() from another thread stops the run
let report = Transfer::new("staging/", "worker:/scratch/in/")
    .archive()
    .rsh("ssh -F /home/me/.cache/xdis/ssh/worker.conf")
    .rsync_path("~/.local/bin/xs-rs")
    .files(["7/tasks/3/page-001.png"]) // --files-from, in memory
    .jobs(8)
    .run(&cancel, |message| eprintln!("{}", message.text));
if !report.success() {
    eprintln!("{}", report.describe()); // xs-rs exited 23: file has vanished: "..."
}
```

- **Several at once.** Each run keeps its own counters, exit code, messages and remote shell
  (`xs-engine/src/context.rs`), so a caller can run several on its own threads. xdis runs up to
  two per worker.
- **What it reports.** The exit code `xs-rs` would have exited with, files and bytes moved,
  bytes on the wire, and the diagnostics it printed. Each message also goes to the callback as it
  happens.
- **Cancel.** The run's ssh gets SIGTERM, so its reads and writes fail. The far end's `xs-rs`
  removes its temporary files, and the run returns, reporting itself cancelled.
- **The far end.** It is the `xs-rs --server` installed on the other host, over the same
  version 4 protocol, so an engine build talks to an installed `xs-rs` of any recent version.
- **What a library run leaves out.** It draws no progress, does not ask on a terminal, does not
  fall back to rsync, and does not install, watch or serve. Its ssh gets a process group of its
  own, so a Ctrl-C in the caller's terminal is the caller's to handle. A local copy needs the
  `xs-rs` program as its peer (`Transfer::program`).

```sh
cargo test --manifest-path rs/Cargo.toml                         # unit tests
XS_BIN=build/xs cargo test --manifest-path rs/Cargo.toml        # also against a C++ xs --server
cargo build --manifest-path rs/Cargo.toml                       # rs/target/debug/xs-rs
```

The order of the port (`benchmarks/lab/engineer.py`, `PORT_STEPS`), each step proven against the C++
binary before the next:
1. `config-frames`: the configuration frames after HELLO, in xs-wire;
2. `mvp`: one long session, planned by [HANDOFF.md](HANDOFF.md): the rest of the codec, a server that
   receives and sends, and a client, interoperating with the C++ xs and at least as fast as it;
3. features in order of value: ZSTD, IDMAP, IO_CONTROL, OUTPUT, HLINK, RESUME, DELTA, filters, xattrs,
   POSIX ACLs.
