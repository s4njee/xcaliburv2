# xt

Run a command at a time, after a delay, at regular intervals, or when files
change. Linux is the reference platform. Build with `cargo build --locked -p xt`
or install with `cargo install --locked --path xt`.

```sh
xt 00:00 -x make release
xt +1h30m -- ./backup
xt 02:00 -k 1h -- ./long-job
xt every 15m --count 4 -- ./poll
xt every 2s --diff -- df -h
xt on src/ tests/ --restart -- cargo test
xt on incoming/ -- process-files '{}'
xt --detach 02:00 -x ./backup
xt ls
xt log TIMER_ID
xt cancel TIMER_ID
xt -n 25m -- ./brew-tea
xt --notify=ntfy:my-topic -- ./backup
xt 10m
xt
```

- Use `x-time` syntax such as `25m`, `tomorrow 09:00`, or
  `2026-12-25T09:00-06:00`. A time of day alone selects its next occurrence.
  A date more than 24 hours away requires confirmation or `--yes`.
- Durations include sleep by default. Use `--awake` to count awake time
  only. An absolute timer missed during sleep or a forward clock step runs
  late unless `--skip-missed` is set.
- `-k` sends TERM to the command's process group and KILL after `--grace` if
  necessary. A timed-out command returns 124.
- `every` starts immediately and schedules from the previous start. It skips
  busy ticks unless `--overlap` is set. `--count` counts actual launches.
  `--until` stops new launches and lets active runs finish.
- `--diff` redraws combined output on a terminal. Use `--exit-on-change` or
  `--exit-on-success` to stop automatically. Captured output is limited to
  16 MiB per run. Exceeding the limit stops the command and reports an error.
  Redirected output is emitted as-is.
- `on` waits for the first change and watches directory trees recursively. It
  respects ancestor `.gitignore` files unless `--all` is set. Each standalone
  `{}` argument expands to the sorted, absolute paths in the batch.
- Detached timers use the Linux systemd user manager or macOS LaunchAgents.
  Linux requires systemd user lingering to run before the next login. Otherwise
  missed jobs catch up when the user manager starts. macOS catches up at login.
  Preserve the original executable path and the private timer records in
  `$XDG_STATE_HOME/xcalibur/xt/timers`. Those records include the working
  directory, arguments, and environment. `xt cancel ID` also stops a running
  detached job. On Linux its journal remains available.
- Desktop notifications use `notify-send` on Linux or `osascript` on macOS.
  Phone notifications use `curl` and default to ntfy.sh. Set
  `XCAL_XT_NTFY_URL` for a different server.
- A standalone countdown rings on the terminal and sends a notification at
  zero. In the stopwatch, Space marks a lap and `q` prints the laps and quits.

See [xt(1)](../../man/xt.1) for options and exit statuses.
