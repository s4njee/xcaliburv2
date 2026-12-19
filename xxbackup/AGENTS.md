# xxbackup

Read plan.md §0 and work the current milestone in §11. Record dated decisions in §13.
Use the xcalibur workspace, Rust 1.100 and the root dependency pins. Keep GPUI versions
exact and change pins separately. Use the sibling xc and xs crates.

Keep repository objects write-once. Only prune deletes them. Changes to on-disk bytes
require a version decision, format spec update and new golden repositories. Keep the
stock-tool recovery suite green once FMT-6 lands.

Only xb-ui and xxbackup-desktop may use GPUI or mkit. The GUI uses xb-proto over IPC
and never links the engine. Keep backup policy in xb-core, archive behavior in xc and
scanning and transports in xs. Put temporary replacements behind traits tagged
`// interim until xc <ID>` or `// interim until xs <ID>`. Mark ports with their source
path and revision. Preserve filename bytes with OsStr and PathBuf. Use zeroizing Secret
types without Debug or Display. Keep secrets out of argv, logs and environment dumps.

From xxbackup/ run `just check`, `just test` and `just build`. For format changes run
`scripts/doomsday.sh` once available. Compare UI changes to the design artboards (§9.4).
Report checks run and any outstanding verification.
