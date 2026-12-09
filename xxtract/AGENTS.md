# xxtract

Read plan.md §0 and work the current milestone in §9. Record decisions with dates in §11.
Only xt-ui and xxtract can depend on GPUI or mkit. Use exact GPUI pins and synchronize
Git revisions with the fetch scripts. Keep patches to mkit upstream.

The engine decides archive behavior. Use its capabilities and show unavailable controls
disabled with an explanation. Preserve filenames as OsStr/PathBuf. Passwords only travel as
xc_core::questions::Secret and must never appear in logs, arguments, or environment variables.

Use the Palette global for chrome colors. Ported code starts with its xxplorer path and revision.
Run cargo fmt --all --check, cargo clippy --workspace --all-targets -- -D warnings, and
cargo test --workspace. For UI changes compare a KWin screenshot with the relevant local
artboard per plan.md §7.3. Report any verification still outstanding.
