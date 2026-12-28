# AGENTS.md: working in xcalibur

xcalibur is a suite of system utilities and desktop apps in one Cargo workspace. The main apps are
`xs`, `xc` and `xxplorer`. `plan.md` is the source of truth for the suite; each project keeps its
own plans. A more specific `AGENTS.md` (`xxplorer/`, `apps/xxbackup/`, `apps/xxv/`) adds to this one.

## Where things are

| Path | What |
|---|---|
| `xs/` | File sync and copy. The Rust engine is in `xs/rs/`. Work: `backlog.md`, `backlog-2.md`, `plan-mixed-order.md`, `plan-xdo.md` |
| `xc/` | Archiver (`xc`, `xct`, the `xc-core` engine). Work: `backlog.md`, `plan.md`, `plan-library.md` |
| `xxplorer/` | File manager. Work: `backlog.md`, `backlog-ui.md`, `backlog-experimental.md`, `plan.md`, `plan-*.md` |
| `apps/` | The other desktop apps: xxtract, xxbackup, xview, xxv (plan and design only) |
| `tools/` | The other tools: xdis, xdis2, xdisk (plan only), xdu, xnet, xon, xq, xsend, xsh, xsum, xt, xtop, xv |
| `crates/` | Shared code: `common/` (the `x-*` libraries), `gui/blackbird`, `xcalibur` (all tools in one binary) |
| `backlog-*.md` | Suite backlogs: LLM work, planned utilities, the xv app |
| `docs/llm/` | How to *use* the tools, for language models. `llms.txt` and `docs/llm/SKILL.md` are made from it |
| `docs/legacy/`, `legacy/` | Old backlogs and the retired C++ xs. History only |

Text written before 2026-12-22 may name `apps/` and `tools/` projects without their parent folder.

## Building and testing

- The toolchain is pinned in `rust-toolchain.toml`. Dependency versions are pinned in the root
  `Cargo.toml`; there is one `Cargo.lock` and one `target/`.
- Work on one project at a time: run `just build`, `just test` or `just check` in its folder, or pass
  `-p` for its crates. A plain `cargo build` builds nearly everything.
- Linux x86-64 is the reference platform. Some features and end-to-end scripts are Linux-only
  (Wayland, KDE, network namespaces). Say which platform you tested on.
- Man pages and completions are generated. After changing a tool's options run `scripts/gen-docs.sh`.
- `docs/llm/` explains the tools to language models. After changing an option, an exit code or a message
  named there, change the page and run `scripts/llm-docs.py --write`, and `--run BIN_DIR` for the examples.
- When you add, move or rename a project, update the root `Cargo.toml` and `PROJECTS` in
  `.github/scripts/changed-projects.py`, which chooses what CI checks.

## Rules

- Projects depend on each other by path: xxplorer and the xdis tools use `xs/rs`, xxtract uses
  `xc-core`, and `xs-engine` uses `xx-image` from xxplorer. Test the dependents of what you change.
- Keep engines headless. Only desktop apps and `crates/gui` may depend on GPUI or mkit.
- These tools write people's files. Keep staging, no-overwrite defaults, path checks and recovery.
- Keep passwords and keys out of arguments, logs and debug output.
- Keep backlog story IDs when you move or edit a story. Record suite decisions in `plan.md` §9.
- Check `git status` first and leave changes you did not make alone. Stage only your own files.
- Do not commit build output, test corpora or benchmark results; results go on the `bench-data`
  branch.
