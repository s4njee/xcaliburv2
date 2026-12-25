# Work on xdis2

You can build and test nearly everything without a second computer, the runtime or a video: the tests bring small
stand-ins for ssh, FFmpeg and VapourSynth.

## Build and test

You need [Rust](https://rustup.rs) and Python 3. From this folder:

```bash
./scripts/check.sh
```

That checks the format, runs Clippy with warnings as errors, and then all tests. For one part, name its crate:

```bash
cargo test -p xdis-sched
```

The end-to-end tests start a real coordinator with agents, in temporary folders:

```bash
cargo test -p xdis-cli --test e2e a_paused_host
```

**Linux is the reference.** The tests run on macOS too, but four end-to-end tests need Linux (CPU affinity, systemd, xq's
service and GNU `mv`). Say in your pull request where you ran them. `scripts/smoke.sh` rehearses on real machines; you do
not need it.

After you changed an option or a help text, make the man page, the completions and
[commands.md](docs/reference/commands.md) again, from the top of the repository:

```bash
scripts/gen-docs.sh
```

When the monitor looks different, this draws its picture again:

```bash
XCAL_BLESS=1 cargo test -p xdis-monitor picture
```

## Where do I change …

| What | Where |
|---|---|
| a setting, a recipe, a file name, what `plan` decides or refuses | `xdis-core`. No files and no network in there |
| which machine gets which chunk | `xdis-sched`: one function from the state of the fleet to a list of actions |
| a message between the parts | `xdis-wire` |
| what is remembered | `xdis-store`, with a new migration at the end of its list |
| the FFmpeg commands, reading sources, checking results, subtitles | `xdis-pipeline` |
| how a task runs on a machine, its limits and readings | `xdis-agent` |
| the coordinator: connections, copies, limits, schedules, publishing | `xdis-fleet` |
| the monitor's screen | `xdis-monitor`, and its keys in `xdis-cli/src/monitor` |
| a command | `xdis-cli` |

[Architecture](ARCHITECTURE.md) explains why it is divided like this.

## An example: a new picture setting

1. Add the field to `Video` in `crates/xdis-core/src/settings.rs`, with a default that changes nothing.
2. If it changes the encoded picture, add it to `video_key` in `crates/xdis-core/src/spec.rs`, **only when it is not the
   default**. Otherwise all finished chunks of everybody would be encoded again.
3. Use it in `crates/xdis-pipeline/src/commands.rs`, where a test compares the whole command line.
4. Show it in `plan`: `describe` in `crates/xdis-cli/src/title.rs`.
5. Add an end-to-end test, such as `a_picture_is_scaled_and_denoised`.
6. Write it into [xdis2.toml](docs/reference/xdis2-toml.md#video). A test fails until you do. If people will look for it by
   what it does, add a line to [the guide](docs/guides/quality.md#picture-settings).

## What a change must keep

- **Never half a file.** A file gets its name in the output folder only when it is complete and checked.
- **Never write to a source,** and never replace a file that xdis2 did not make.
- **Never use an old result.** Every result carries the number of its lease.
- **Finished chunks stay valid.** An update must not change their keys without a reason.
- **An old ledger opens in the new program.** Migrations are only added.
- **No passwords or keys** in arguments, logs or messages.

## Pages

- Each fact has one place. Lists of settings and defaults stand in the [reference](docs/README.md#look-something-up), and
  guides link to it.
- Tests check every link, every TOML example and every `xdis2` command in the pages.
- Use invented names: `main`, `workstation1`, `My Show`. This repository is public.

[plan.md](plan.md) has the design and its decisions, [backlog.md](backlog.md) the open stories, and
[backlog-docs.md](backlog-docs.md) those for the pages. Mark a story as done in the change that completes it.

---

[All pages](docs/README.md)
