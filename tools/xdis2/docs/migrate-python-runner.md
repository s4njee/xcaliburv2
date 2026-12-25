# Moving a title from the Python runner to xdis2

> [!NOTE]
> This page is old and kept for the record. It is about a program that was never released. If you are new to xdis2, start
> with the [quick start](../QUICKSTART.md).

The Python runner is `runner.py`, `worker.py` and `job.json` in one folder, started as a single xq
job for a whole title. These steps move the episodes it has not
published to xdis2. Published episodes stay where they are and are not read or encoded again.

## What maps to what

| Python runner | xdis2 |
|---|---|
| `buffer_episodes = 3`: the current episode and two more | `[queue.NAME]` with `open = 3`, `prepare_ahead = 0` |
| `index.workers`, then a copy to the others | Always on. One host reads the source, the others copy its index |
| A worker's `slots` and `min_free_mib` | `[host.xdis]` in `hosts.toml`, or live with `xdis2 fleet` |
| `mux.worker = "workstation1"` | `[fleet] mux_host = "workstation1"` |
| `video.pixel_format`, `video.svt_av1_params` | The same keys. With `svt_av1_params` set, the keyframe interval is the encoder's, as in the runner |
| English 5.1 and commentary titles | `track_names = "clean"` |
| Text subtitles when there are any, else OCR | `subtitles.prefer_text = true` |
| The `XDIS_ENCODE_SETTINGS` tag | `video.settings_tag = true` |
| The rate repair for a few VC-1 files | Any source whose packets lack timestamps, after every decode timestamp is checked |

`xdis2 migrate` writes the last four itself when `job.json` has a `pixel_format`.

The runner also stops if the first audio track isn't English 5.1, or if another track isn't stereo
commentary. xdis2 names whatever is there, so read the `xdis2 plan` output before adding.

## Before the cutover

These steps don't touch a running job.

1. Build the tools, and the runtime bundle from the same pinned FFmpeg:

   ```bash
   cargo build --release --locked -p xdis-cli -p xq
   ```

   ```bash
   target/release/xdis2 runtime build
   ```

2. Copy the program to each remote host under its new name, then the bundle. The agent and the
   file transfers both use it: The first host's installed `xs-rs` is a different build, and refuses
   transfers from this one. `install` also works while an older agent is running from that path,
   where `scp` can stop with "Text file busy".

   ```bash
   ssh workstation1 'install -D -m755 /dev/stdin ~/.local/bin/xdis2' < target/release/xdis2
   ```

   ```bash
   ssh workstation2 'install -D -m755 /dev/stdin ~/.local/bin/xdis2' < target/release/xdis2
   ```

3. Write `~/.config/xcalibur/xdis2.toml`:

   ```toml
   [fleet]
   mux_host = "workstation1"
   coordinator_scratch = "/fast-disk/xdis2"

   [tools]
   tessdata = "/media/setup/tessdata"

   [queue.tv]
   open = 3
   prepare_ahead = 0
   ```

   Three open episodes are what keeps every slot busy: while one is being joined on another host, the
   next two still have chunks to hand out. Earlier episodes always go first.

4. Make a copy of `hosts.toml` for the fleet. Change the live one at the cutover, because other
   tools read it. The local host gets `slots = 4` and `min_free_mib = 7000`. Each remote host gets
   the program from step 2 in place of `xs_rs_path`; the second had 3 slots:

   ```toml
   [host.xdis]
   scratch = "~/.cache/xdis"
   agent = "~/.local/bin/xdis2"
   xs = "~/.local/bin/xdis2"
   slots = 4
   min_free_mib = 4500
   ```

   To push the bundle now, point `XCAL_HOSTS` at the copy:

   ```bash
   XCAL_HOSTS=$HOME/hosts-xdis2.toml target/release/xdis2 runtime push workstation1
   ```

   ```bash
   XCAL_HOSTS=$HOME/hosts-xdis2.toml target/release/xdis2 runtime push workstation2
   ```

## The cutover

Do this when the Python job has finished an episode, or has stopped.

1. Stop the Python job. Its receipts and finished episodes stay. Chunks of the episode in progress
   are not carried over, so stopping just after an episode is published wastes the least.
2. Install the new `xdis2` and `xq` in `~/.local/bin`, then restart the xq daemon. xdis2 needs the
   matching xq. **Restarting the daemon stops every job it runs**, which is why the Python job goes
   first.
3. Put the new `hosts.toml` in place and check the hosts. This encodes a two-second sample on each:

   ```bash
   xdis2 doctor
   ```

4. Make the recipe now, not earlier, so that it leaves out everything published until this moment:

   ```bash
   xdis2 migrate /fast-disk/my-show/job.json -o my-show.toml
   ```

   It refuses if a file exists that none of the job's receipts vouch for.
5. Read the plan, then add it:

   ```bash
   xdis2 plan my-show.toml
   ```

   ```bash
   xdis2 add -q tv my-show.toml
   ```

6. Watch the first episode go through:

   ```bash
   xdis2 monitor
   ```

## Going back

The Python runner's folder, receipts and job stay untouched. Stop the xdis2 jobs and start the
Python job again. It refuses to replace a file that it has no receipt for, so first move any
episode that xdis2 published out of the output folder, or take it out of `job.json`.
