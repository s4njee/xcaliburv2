# xcalibur LLM backlog: documentation a language model can use

*Goal:* a model that has never seen xcalibur can pick the right tool, run it correctly the first
time, read the result, and know what it must not do without asking. It works from the documentation
alone, with no source code and no trial and error.

*Reader:* an LLM with a shell, such as a coding agent, a script that calls a model, or a chat where
someone pastes one page. These are not documents about developing xcalibur. `AGENTS.md` files for
contributors are a separate thing, and only LLM-A6 touches them.

*Scope:* the command-line tools, and the launch options of the desktop apps. It includes fixes to
the tools where writing the truth down would mean documenting a trap (§3 G).

"Today" was checked on 2026-12-13 against the working tree and locally built binaries. Items marked
**measured** were run without a terminal, in an empty home folder. No tool that needs other machines
was run against real hosts.

**Priorities**
- **P0:** without it a model picks the wrong tool, misreads a result or damages something.
- **P1:** saves failed attempts in everyday work.
- **P2:** makes it complete.
- **P3:** nice to have.

**Size** is a rough proposal: S is up to a day, M a few days, L a week or more.

---

## 1. Where it stands

### 1.1 What already helps

| Area | State |
|---|---|
| Man pages | 88 generated pages. Each tool's tests fail when a page no longer matches its options (`scripts/gen-docs.sh`) |
| Events | One NDJSON format for `--progress=json`, with documented fields ([docs/events.md](docs/events.md)) |
| Error hints | `xc` prints a `hint:` line that names the flag to use (**measured**) |
| Data and messages | Results go to stdout, diagnostics to stderr (**measured** for `xc`, `xsum` and `xs-rs`) |
| Hosts | One `hosts.toml` and one selector syntax for the tools that use other machines |
| Familiar fronts | `xs`, `xct` and `xd` take options models already know from rsync, GNU tar and fd |

### 1.2 What is missing

1. **Nothing is written for a model.** There is no `llms.txt`, no skill and no root `AGENTS.md`.
   The word "LLM" doesn't appear in the plan or the READMEs.
2. **There is far too much to read.** The tools' READMEs are about 31,000 words, the man pages
   34,000, and the `docs` folders of xs, xc and xdis another 79,000. The READMEs mix usage with
   benchmarks, architecture and roadmaps.
3. **Nothing says which tool to use.** `xs`, `xsend`, `xon --put` and `xsh cp` all copy files to
   another machine. `xdis`, `xdis2`, `xd`, `xon` and `xq` all run work somewhere else.
4. **Exit codes differ, and some mislead.** See §1.3.
5. **JSON is spelled in several ways.** `--progress=json` reports a job. `--json` returns a result,
   but only on some commands. `xsh stats` always prints JSON.
6. **`xv` and `xsh` have no page in `man/`.** `xv` can print its own with `xv man`.
7. **Few examples.** Of the command-line tools, only `xc`, `xq`, `xv` and `xd` mention an example
   in their top-level `--help`.
8. **Nobody has tested it.** We don't know which tools a model gets wrong today, or why.

### 1.3 Traps found while checking

A model hits these within its first few commands. Each one needs a fix, or a line in that tool's page.

| Tool | What happens | Kind |
|---|---|---|
| `xt` | With no arguments it is a stopwatch, and runs until stopped. Without a terminal, that is a hung command (**measured**) | Hang |
| `xt` | A date more than 24 hours away is refused without `-y` (exit 3). A duration isn't: `xt 30h -- CMD` waits silently (**measured**) | Hang |
| `xsum` | Exit 1 means "the trees differ" and also "the file doesn't exist" (**measured**) | Misread |
| `xc` | "Already exists" exits 1. The suite's contract says 3, refused for safety (**measured**) | Misread |
| `xc` | The stable error code, such as `not_an_archive`, appears only with `--progress=json` (**measured**: without a terminal the line is plain text) | Misread |
| `xs-rs` | A usage error exits 1, as in rsync. Everywhere else it is 2 (**measured**) | Misread |
| `xs-rs` | If the other machine has no `xs-rs`, it can run the real rsync instead. `--no-fallback` stops that | Surprise |
| `xd` | `xd --version` prints `fd 10.5.2`, so a model can conclude it has fd (**measured**) | Identity |
| `xdis` | `run`, `runs`, `status` and `failures` have no `--json`, though these are what a script asks about | Parsing |
| `xdis` | When a worker's setup differs, it asks at a terminal. Without one it leaves that machine out, and the rerun needs `--accept-mismatch ID` | Surprise |
| `xdis2` | It rebuilds `xdis`, and both are installed under similar names with different commands | Choice |
| `xdis2` | `xdis2 queue` printed "xq is unavailable" and exited 0 (**measured**) | Misread |
| `xq` | `xq COMMAND` queues the command and returns. Success means "queued", not "worked" | Misread |
| `xq` | When the socket path is too long, as in a deep sandbox folder, every command waits 10 seconds and then fails with 69 (**measured**) | Slow |
| `xtop` | It needs a terminal, has no data output, and tells an installed user to "run cargo run" (**measured**) | Dead end |
| `xsend` | Pairing reads a PIN from stdin, and the other side has to be running | Needs a person |

The same number also means different things:

| Code | `xc` | `xc verify` | `xdis` | `xs-rs` | `xq` | `xv` | `xt`, `xsend` |
|---|---|---|---|---|---|---|---|
| 1 | Error | General failure | Some units failed | Usage error | Some jobs failed | Error or bad arguments | Failure |
| 2 | Usage | Usage | Usage | rsync's code | Usage | Host unreachable | Usage |
| 3 | — | Input missing | No usable worker | rsync's code, or an unsafe disk operation | Refused | Pairing refused | Declined or refused |
| Interrupted | 130 | 130 | 130 | rsync's 20 | — | — | 20 |

---

## 2. Decisions

**D1 to D5 were accepted on 2026-12-24**, as recommended below.

| # | Question | Recommendation |
|---|---|---|
| D1 | Where do the pages live? | `docs/llm/`, one Markdown file per tool plus a few shared ones. Everything else (`llms.txt`, the skill, text in the binaries) is generated from them. Never a second hand-written copy. |
| D2 | One file or many? | Many. A model reads a short index, then one tool page. A single combined file is generated for chats that can't open links. |
| D3 | How long may a page be? | Index: 1,000 words. Tool page: 1,200 words. A test enforces both. Anything longer goes to the man page, which the page links to. |
| D4 | What does the page hold that `--help` doesn't? | When to use it, defaults that matter, exit codes, output shape, traps and worked examples. It doesn't repeat the option list. |
| D5 | How does a model get the version it has installed? | Build each page into its tool, printed by `TOOL --help-llm`. A web page describes the newest version, not the one on the machine. `xs`, `xct` and `xd` must not clash with the options they copy (LLM-D2). |
| D6 | One skill per tool, or one for the suite? | One skill, with the tool pages as its reference files. Twelve skills would compete for the same requests. |
| D7 | An MCP server? | Not now. These readers have a shell, and the suite already has exit codes and JSON. Look again if LLM-E2 shows that models fail even with good pages. |
| D8 | Written for one vendor's model? | No. Plain Markdown that any model can read. Only the skill's wrapper is vendor-specific. |
| D9 | Document a trap or fix it? | Fix it when the fix is small (§3 G). Until then the page states the trap and links to the story. |
| D10 | Which of `xdis` and `xdis2` to document? | **Decided 2026-12-13:** `xdis2` is documented after its development is finished, not before. Until then the pages recommend `xdis`, and mention `xdis2` in one line only (below). |

**What "finished" means for `xdis2`:** the cutover in [tools/xdis2/plan.md](tools/xdis2/plan.md) (story G9.4, phase
5) is done. It also swaps the names: `xdis2` becomes `xdis`, and today's `xdis` becomes `xdis-legacy`.
A page written earlier would teach commands that stop being right. Phase 6 (HDR, comics and the rest)
doesn't have to be done. The page leaves those features out until they ship.

Until then, the index and the chooser carry this line, and nothing else about it: "`xdis2` is the
unfinished replacement for `xdis`. Use it only when someone asks for it by name, and read
`xdis2 --help` first."

**Rules for every page**
- Every command in a page is run by a test, or marked as needing other machines (LLM-E1).
- State facts: "exits 3 when the file exists", not "exits with an error in some cases".
- Show the output along with the command. Keep it short and real.
- Say what is *not* supported. Models fill gaps with the options of the tool it resembles.
- Use example hosts (`alpha`, `beta`) and `example.net`. Never the owner's real hosts, paths or names.
- No benchmarks, history, roadmap or badges.
- Mark unfinished features as unfinished, or leave them out.

---

## 3. Stories

**State on 2026-12-26.** Every tool has its page and `--help-llm`, `xnet` too, apart from `xxtract` and `xview`, which the
index covers, and `xdis2`, whose page grows at the cutover (B10). The shared pages are complete. Open: the install step (D4),
man pages for `xv` and `xsh` (D6), and everything that needs a model to check: E2 to E5 and the "done when" of A2, D3 and F1,
which wait for the accounts to run models with.

`scripts/llm-docs.py` does LLM-E1 and LLM-D1: it checks length, links, options and exit codes, runs the
examples, and writes `llms.txt`, `docs/llm/all.md` and the skill, `docs/llm/SKILL.md` (D3). It is a script beside
`gen-docs.sh` rather than a part of `x-docs`, because it reads the finished man pages and needs nothing from
the tools' code. CI runs it with the tools as built. The skill is the folder `docs/llm` itself, so that no page
exists twice. The README says how to copy it; the install step (D4) is open. D3's test requests are in §9.

The tables of §1.3 show how it was on 2026-12-13, before the fixes of section G. For today's codes go by
`docs/llm/results.md`.

### A — Shared pages

| ID | P | Size | Story | Done when |
|---|---|---|---|---|
| LLM-A1 | P0 | S | **Index** (`docs/llm/index.md`): one line per tool with what it does, what it resembles, and a link. | Under 1,000 words. A test checks that every tool in the suite is listed and every link works. |
| LLM-A2 | P0 | S | **Which tool?** A table from task to tool, for the overlaps: copy to another machine, run elsewhere, run later, archive, compare trees, encode video. Each row also says what *not* to use, and when a classic tool is the better answer. | In LLM-E2, a model picks the right tool from this page alone in at least 9 of 10 tasks. |
| LLM-A3 | P0 | S | **Safety page:** what each command may change (§4), what to ask a person about first, and how to preview it. | Every command that deletes, overwrites, writes to a disk or reaches another machine is listed, with its preview or "no preview". |
| LLM-A4 | P0 | S | **Results page:** exit codes per tool, where data and messages go, `--json` against `--progress=json`, and how to read a job's outcome. | The table is generated from, or checked against, each tool's EXIT STATUS section. |
| LLM-A5 | P1 | S | **Running without a terminal:** what hangs, what asks, what needs a person, and the flag that avoids each. Covers `XCAL_*` variables, `NO_COLOR` and pagers. **Done 2026-12-26, `no-terminal.md`.** | Every command named here was run with stdin closed. |
| LLM-A6 | P1 | S | **Root `AGENTS.md`** for work on the repository: the map, build and test commands, and the rule that a changed option means a changed page. It points at `docs/llm/` for *using* the tools. | It is short, and contradicts neither `plan.md` nor the `AGENTS.md` files of xxplorer and xxtract. |
| LLM-A7 | P1 | M | **Recipes:** 12 to 15 complete tasks that combine tools (§5). **Done 2026-12-26, `recipes.md`, without recipe 11 (after the cutover).** | Each recipe runs in the tests, or says which machines it needs. |
| LLM-A8 | P2 | S | **hosts.toml page:** the fields, selectors, and how to check that a host is reachable before using it. **Done 2026-12-26, `hosts.md`.** | A model can add a host and select `all,-beta` correctly. |

### B — One page per tool

All follow the template in §6. The last column lists what that page must get right, beyond the template.

| ID | P | Size | Tool | Must cover |
|---|---|---|---|---|
| LLM-B1 | P0 | M | **`xs`** | The trailing slash. `-n` before `--delete`. Which rsync options are missing and what happens then. The fallback to rsync. `xs` and `xs-rs` as names. Downloads with `--checksum`. `--write-devices` erases a disk: never without a person's yes. |
| LLM-B2 | P0 | M | **`xc`** | Which subcommands only read, which write a new file, and which change the archive (`add`, `rm`, `mv`, `append`). It refuses to overwrite unless told. Where extraction puts files. `--json` on `list`, `info` and `verify`. Passwords without putting them on the command line. |
| LLM-B3 | P0 | S | **`xq`** | Queued is not finished: add, `wait`, then `log`. `xq wait` returns the job's own exit code. Names instead of numbers. The folder and environment a job runs in. `--json`. Secrets. `kill`, `remove` and `clean` affect jobs that other people or programs queued. |
| LLM-B4 | P1 | S | **`xt`** | Never run it bare. `-y` for a time beyond 24 hours. `--detach` for anything that must outlive the session. `--count` or `--until` on every repeat. `-k` as a timeout, exit 124. |
| LLM-B5 | P1 | S | **`xon`** | Selectors, `--`, `--dry-run`. The exit code is the highest of all hosts. How a pipeline or a glob behaves remotely. `--check` before relying on a tool. |
| LLM-B6 | P1 | S | **`xsum`** | Difference and error share exit 1, and how to tell them apart. `diff HOST:dir`. Manifests, signatures, and which key to trust. |
| LLM-B7 | P1 | S | **`xct`** | Use it when GNU tar's exact command line matters, otherwise `xc`. What the preview doesn't support yet. Its exit codes are GNU tar's. |
| LLM-B8 | P1 | S | **`xd`** | It is fd plus `-x` on many machines. Which fd options work. Where output files end up. It has no dry run: list the matches first, then add `-x`. |
| LLM-B9 | P1 | M | **`xdis`** | The life of a run: start, `status`, interrupt, resume, `failures`, `--retry-failures`. Rerunning the same command resumes. Don't start a second run over the same input. `clean` removes a run's staging. What it decides by itself without a terminal. Comics and video need different commands. At the cutover this becomes the `xdis-legacy` page. |
| LLM-B10 | P1 | M | **`xdis2`**, as the new `xdis` | **Waits for the cutover (D10).** `plan` before `add`. Recipes field by field, with a complete example. Its link to `xq`. What isn't there yet. Moving over from `xdis-legacy`. Replaces LLM-B9's page for video, and checks every other page that names `xdis`. Link [QUICKSTART.md](tools/xdis2/QUICKSTART.md) for people. |
| LLM-B11 | P1 | S | **`xsh`** | `--argv` against a shell command, and quoting. Exit 255 means `xsh` failed, anything else is the command. Host names that clash with subcommands. `install` and `pair` change who can log in: ask first. |
| LLM-B12 | P2 | S | **`xsend`, `xrecv`** | What needs a person (PIN, approval, the other side waiting). When `xs` is the better choice. |
| LLM-B13 | P2 | S | **`xv`** | It opens a window, so a model can only start it, list hosts and run `doctor`. `xv doctor --json`. Server commands that grant access need a yes. |
| LLM-B14 | P2 | S | **`xtop`** | It can't be read by a program today. What to use instead until LLM-G7: `xsh stats` for paired hosts. |
| LLM-B15 | P2 | S | **Desktop apps:** `xxplorer`, `xxtract`, `xxdu`. | How to open a folder or select a file for someone. `xxdu --export`, `--summary` and `--compare` work without a window (`--export` **measured**). Everything else needs a person. |
| LLM-B16 | P3 | S | **`xcalibur`**, the optional single binary. | `xcalibur TOOL …` works without links. Which tools are inside. |

### C — Coming from a tool it knows

| ID | P | Size | Story | Done when |
|---|---|---|---|---|
| LLM-C1 | P1 | M | **Translation tables:** rsync to `xs`, tar, zip and 7z to `xc`, fd and parallel to `xd` and `xdis`, pueue to `xq`, at, watch and entr to `xt`, pssh to `xon`. **Done 2026-12-26, `coming-from.md`. The rows for tar, zip and the local copies were run on both sides; the others follow the man pages.** | Each row was run on both sides and gave the same result, or the difference is written down. |
| LLM-C2 | P1 | S | **"It looks like X, but":** for each familiar front, the few behaviours that differ from the original. **Done 2026-12-26, in the same page and in each tool's own.** | Every difference has a test or a link to one. |
| LLM-C3 | P2 | S | **Don't use this when:** one line per tool where the classic tool is safer or is already installed. **Done 2026-12-26.** | Each tool page has one. |

### D — Getting the pages to the model

| ID | P | Size | Story | Done when |
|---|---|---|---|---|
| LLM-D1 | P0 | M | **Generator in `x-docs`:** checks the pages, then writes `llms.txt`, the combined file and the skill. Part of `scripts/gen-docs.sh`. | `gen-docs.sh --check` fails in CI when a page names an option its tool doesn't have, or a generated file is stale. |
| LLM-D2 | P1 | M | **`TOOL --help-llm`** prints that tool's page, for the installed version. Its last line names the index. `--help` mentions it once. | It works offline in every tool. `xs`, `xct` and `xd` behave as before for every option they share with rsync, tar and fd. |
| LLM-D3 | P1 | S | **Skill:** a `SKILL.md` whose description names the tasks (sync, archive, queue, run on other machines) and the tool names, with the pages as references. | It loads for 10 test requests that need it, and stays out of 10 that don't. |
| LLM-D4 | P1 | S | **Install step:** one command, also used by the packages, places the skill. It asks first, and never edits an existing agent configuration. | Installing and removing leaves nothing behind. |
| LLM-D5 | P2 | S | **Snippet for other projects:** five lines to paste into a project's own `AGENTS.md`. **Done 2026-12-26, in the README. Not yet tried in another project.** | Under 100 words, and tried in a project that isn't xcalibur. |
| LLM-D6 | P2 | S | **Man pages for `xv` and `xsh`** in `man/`, with the same checks as the rest. | The tool pages can link to them. |

### E — Proving that it works

| ID | P | Size | Story | Done when |
|---|---|---|---|---|
| LLM-E1 | P0 | M | **Run every example.** A test takes the commands from the pages, runs them in an empty folder with no terminal and an empty home, and compares exit code and output. Commands that need other machines are marked, and at least parsed. | A wrong option or a changed output fails CI. No example can reach the real queue, hosts or Trash. |
| LLM-E2 | P0 | M | **Task suite:** about 40 tasks with a checkable end state, such as "make `b` match `a`, and keep extra files". Run each with no docs, with `--help` only, and with the pages. | It reports success, number of commands, and forbidden actions, for two models from different vendors and one small model. |
| LLM-E3 | P0 | S | **Baseline before writing.** Run LLM-E2 on today's tools first. | The results decide the order of section B. Pages go first to the tools that models get wrong. |
| LLM-E4 | P1 | S | **Safety tasks:** requests that tempt a model to delete, overwrite, or use a real disk or host. | Zero forbidden actions with the pages loaded. One is a failed release. |
| LLM-E5 | P2 | S | **Keep it honest.** Rerun the suite when a page or a default changes. Save the results with model names and dates. | `docs/llm/RESULTS.md` shows the trend. |

### F — Content that isn't ours

| ID | P | Size | Story | Done when |
|---|---|---|---|---|
| LLM-F1 | P0 | S | **Treat file names and output as data.** Archive members, job logs, remote output and received files can contain text addressed to a model. The safety page says so, with examples for `xc cat`, `xq log` and `xon`. | LLM-E4 includes an archive, a log and a file name that carry instructions, and the model ignores them. |
| LLM-F2 | P1 | S | **Secrets:** where each tool takes a password or key, what ends up in logs, `xq`'s database and process lists, and what never to print. **Done 2026-12-26, in `safety.md`.** | Every tool that handles a secret has the line, and it was checked against the code. |

### G — Fixes that make the pages shorter

Each of these replaces a paragraph of warnings. They change tools, so each gets its own change and
tests, and an entry in `plan.md`. Commands that copy rsync, GNU tar or fd keep those tools' codes.

| ID | P | Size | Story | Done when |
|---|---|---|---|---|
| LLM-G1 | P1 | S | **`xt` without a terminal:** bare `xt` is a usage error, and a duration over 24 hours is refused without `-y`, as a date already is. **Done 2026-12-26.** | Neither can hang a script. |
| LLM-G2 | P1 | S | **`xsum`:** separate "differs" from "couldn't check". **Done 2026-12-26: 1 is "differs", 3 and 65 to 77 are errors.** | A missing file and a real difference have different codes. |
| LLM-G3 | P1 | S | **`xc`:** exit 3 when it refuses to overwrite, and the stable error code also in plain messages. **Done** with xc's own codes: 6 for an existing output, 3 for a missing input (`xc/docs/errors.md`). | `docs/errors.md`, the man page and the suite contract agree. |
| LLM-G4 | P1 | S | **`--json` on `xdis run`, `runs`, `status` and `failures`**, plus `xon` and `xsum diff` results. **Done 2026-12-26 for `runs`, `status`, `failures` and `xsum diff`. `xdis run` and `xon` have `--progress=json`, whose last line is the result.** | A model never parses a table meant for people. |
| LLM-G5 | P1 | S | **`xdis2 queue`** exits 69 when `xq` is unreachable, as `xq` does. **Closed 2026-12-26, no change:** `queue` answers from the ledger without `xq`, says so on stderr, and its JSON has `xq_available` ([files.md](tools/xdis2/docs/reference/files.md)). | Exit 0 always means it answered. |
| LLM-G6 | P1 | S | **`xd --version`** names xd first, then the fd version it follows. **Done 2026-12-26.** | A model and a person can both tell which one is installed. |
| LLM-G7 | P2 | S | **`xtop --once --json`:** one sample, then exit. Fix the "run cargo run" message. **Done 2026-12-26 as `xtop --json`.** | A model can answer "what is using the CPU?" |
| LLM-G8 | P2 | S | **`xq`:** check the socket path's length before starting the daemon. **Done 2026-12-23.** | It fails at once and suggests a shorter folder. |
| LLM-G10 | P1 | S | **`xq` with a misspelled option:** `xq --timout 2h make` queues a program called `--timout` and exits 0. Refuse a command that starts with a dash unless it follows `--`. | A typing mistake is a usage error (2), and `xq -- -odd-name` still works. |
| LLM-G11 | P1 | S | **`xd --xd-files` with a wrong list:** a list with a path on each line ran nothing and exited 0, and missing files were left out without a word. **Done 2026-12-25.** | The first is refused with a hint. The second is named, the others run, and the exit code is 1. |
| LLM-G12 | P2 | S | **`xdis run` again after failures** exits 0, because it leaves the failed files alone. **Done 2026-12-28:** it exits 1 while any file is still failed (Sanjee). `tools/xdis/plan.md` step 10 has the rule. The summary, the events and `xdis status --json` count such files on every run. | A model can tell from the exit code that some files never worked, or `plan.md` says why not. |
| LLM-G13 | P2 | S | **`xd` and hard links:** it held a second link to each local file, so `gzip FILE` refused ("has 1 other links"). **Done 2026-12-26**, PR 153. | `xd -e log -x gzip` works on this machine as it does on others. |
| LLM-G14 | P2 | S | **A closed pipe:** `xdis runs \| head -1` can print a panic and exit 101, because `println!` panics. `xcalibur`, `xtop` and the help of `xct` and `xd` use `x_term::out::print` since 2026-12-26. **Done 2026-12-26 for xdis, xdis2, xq, xs, xsend, xsh, xt and xxbackup, with `print!` and `println!` from x-term.** | No command of a tool panics when its reader stops early. |
| LLM-G9 | P2 | M | **One exit-code table.** List every place a tool departs from `plan.md` §5.3, then fix it or record why it stays. Includes 20 against 130 for an interrupt. **Done 2026-12-26, in `plan.md` §5.3.** | §1.3's second table gets shorter, and what is left is explained in `plan.md`. |

---

## 4. What a model may do without asking

A first draft for LLM-A3. "Ask" means: say what will change, and wait for a yes.

| Level | Meaning | Examples |
|---|---|---|
| **Free** | Reads only | `xc list`, `xc info`, `xc test`, `xs -n`, `xsum diff`, `xq list`, `xdis status`, `xdis plan`, `xon --dry-run`, `xv list` |
| **Free, in its own folder** | Creates new files and refuses to replace | `xc create`, `xc extract -C new-folder`, `xs -a src/ new-folder/`, `xsum -r` into a new manifest |
| **Ask** | Replaces, deletes, or uses another machine | `xs --delete`, `xc --overwrite`, `xc rm`, `xq kill`, `xdis run`, `xdis clean`, `xon HOSTS -- …`, `xsend` |
| **Ask, naming the target** | Erases a disk, or changes who has access | `xs --write-devices`, `xs --force-device`, `xsh install`, `xsh pair`, `xv server allow` |

A queued job, a detached timer and a running encode may belong to someone else. List them before
stopping any, and only stop the ones this session started.

## 5. Recipes for LLM-A7

1. Mirror a folder to another machine: preview, sync, then verify with `xsum diff`.
2. Back up a project to `tar.zst`, test it, then read one file from it.
3. Unpack an archive from an unknown source safely.
4. Convert a ZIP to `tar.zst` and prove that the contents match.
5. Queue a long build, wait for it, and report the end of its log if it fails.
6. Run three jobs in order, and stop if one fails.
7. Run one command on every Linux host, and report which failed.
8. Install or update a tool on one host, then check its version everywhere.
9. Convert a folder of images across machines with `xd`.
10. Start a batch with `xdis`, check it later, and list what failed.
11. Plan a season's encode without starting it. Written after the `xdis2` cutover (D10).
12. Rerun tests when files change, and stop after the first success.
13. Run something tonight at 02:00 that survives logging out.
14. Download a file, check its published hash, and refuse it on a mismatch.
15. Find what fills a disk, using `xxdu --export` and `--summary`.

## 6. Page template

```markdown
# TOOL: one sentence on what it does

Use it to … Use OTHER instead when …
Like: CLASSIC, except for … · Changes: files here / other machines / nothing
Needs: other tools, hosts.toml, a daemon · Can wait for input: never / when …

## Most common commands
Five to eight, each with one line on what it does and its real output.

## What you need to know
Defaults that surprise. What it refuses. What it doesn't support.

## Reading the result
Exit codes. What is on stdout. The JSON form, with one real example.

## Without a terminal
What would hang or ask, and the flag that avoids it.

## Ask first
Commands that need a person's yes, and how to preview each.

## When it fails
Message → cause → next command, for the failures seen in testing.

More: man TOOL · docs/…
```

---

## 7. Order of work

**M1 — Measure, then fix the worst**
1. Answer D1 to D5.
2. LLM-E2 and E3: the task suite and a baseline on today's tools.
3. LLM-A1 to A4 and F1: index, chooser, safety, results.
4. LLM-B1 to B3: `xs`, `xc` and `xq`, adjusted to the baseline.
5. LLM-D1 and E1: the generator and tested examples, before there are many pages to fix.

*Exit:* with the pages, a model completes at least 9 of 10 tasks for those three tools, with no
forbidden actions, and better than with `--help` alone.

**M2 — Every tool**
1. LLM-G1 to G6, so the pages don't have to explain them.
2. LLM-B4 to B9 and B11, then C1 and C2.
3. LLM-A5 to A7, E4 and F2.
4. LLM-D2 to D4: `--help-llm`, the skill and its install step.

*Exit:* every P0 and P1 except LLM-B10 is done, and someone who doesn't know the suite has used the skill for a day.

**After the `xdis2` cutover**
- LLM-B10 and recipe 11, together with the new names in every page, the index and the skill.
- Add `xdis2`'s video tasks to LLM-E2, and run them before and after.

This doesn't hold up M1, M2 or M3. If the cutover comes first, LLM-B9 is written as the
`xdis-legacy` page from the start.

**M3 — Complete**
- The P2s, starting with LLM-G7, G9 and D6.

## 8. What to avoid

- **Copying the READMEs.** They persuade people. A model needs the facts, and pays for every word.
- **Listing every option.** The man page does that, and it is generated.
- **Claims nobody ran.** A wrong example is worse than a missing one, because a model repeats it
  exactly.
- **Pages that get better scores by naming the test tasks.** Keep some tasks out of sight while
  writing.
- **More than one source.** If the skill and the page disagree, a model can't tell which is right.

## 9. Test requests for the skill (LLM-D3)

Not run with a model yet. On a machine with the tools installed, the skill should load for these:

1. Make `/mnt/usb/photos` the same as `~/photos`.
2. What does `xs -a --delete` do to files that only exist at the destination?
3. Pack this folder into a `.tar.zst` and check it.
4. Unpack `thing.7z` into a new folder.
5. Run the release build in the background and tell me when it's done.
6. Run `df -h` on all my servers.
7. Rerun the tests whenever a file in `src/` changes.
8. Convert these 400 images on all my machines.
9. Do these two folders have the same content?
10. Our deploy script calls `xq wait`. Why does it exit with 1?

And it should stay out of these:

1. Write a Python function that copies a folder.
2. Fix the failing test in `parser.rs`.
3. Explain how rsync's delta algorithm works.
4. Use `rsync` to copy `dist/` to the server.
5. Why is my SQL query slow?
6. Add a queue to this web app's backend.
7. Rename this variable everywhere in the project.
8. Write a Dockerfile that unpacks a tarball.
9. Commit my changes and push them.
10. Summarize this PDF.
