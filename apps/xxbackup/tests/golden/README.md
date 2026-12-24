# Frozen repositories (FMT-7)

One directory for each version of the format, with small repositories as tar files. The HTML
pages are recovery kits with the keys of these test repositories, which protect nothing.

Never change or replace a file here. The readers have to pass with all of them, and
`the_writer_still_writes_the_frozen_format` compares what is written now with the newest set.
An intended change of the format needs a decision in plan.md §13, an update of docs/format.md
and a new directory:

1. Set `GOLDEN` in `crates/xb-store/tests/restore_kit.rs` to the new directory.
2. `cargo test --locked -p xb-store --test restore_kit write_golden -- --ignored`
3. `cargo test --locked -p xxbackup --test golden write_the -- --ignored` exports the plain one
   to `standalone.tar`.
4. `XCAL_BLESS=1 cargo test --locked -p xxbackup --test golden` writes its `ls.json`.
5. `scripts/doomsday.sh debian` restores all of them with stock tools.
