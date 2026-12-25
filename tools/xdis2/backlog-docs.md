# xdis2 documentation backlog

The open work for xdis2's documentation, as epics and stories. The goal: somebody who finds xdis2 on GitHub can decide
whether it is for them, set it up, encode a season, look up any setting and get out of trouble, without reading the
code or [plan.md](plan.md).

What "today" says was read from the pages and the code on 2026-12-24. Work on the program itself stays in
[backlog.md](backlog.md).

**Priority:** P0 is wrong today, P1 is needed before others are invited, P2 completes the set, P3 is nice to have.
**Size:** S is one short page or less, M a long page or several short ones, L more than that or work on the program too.

| Epic | What | Priority | Size |
|---|---|---|---|
| [DOC1](#doc1-correct-what-is-wrong-today) | Correct what is wrong today | P0 | S |
| [DOC2](#doc2-a-structure-for-many-pages) | A structure for many pages | P1 | M |
| [DOC3](#doc3-start) | Start: install and the first encode | P1 | M |
| [DOC4](#doc4-guides) | Guides: one page for each thing you want to do | P1 | L |
| [DOC5](#doc5-reference) | Reference: every command and setting | P1 | L |
| [DOC6](#doc6-when-something-goes-wrong) | When something goes wrong | P1 | M |
| [DOC7](#doc7-how-it-works-and-how-to-change-it) | How it works, and how to change it | P2 | M |
| [DOC8](#doc8-pictures) | Pictures | P2 | M |
| [DOC9](#doc9-checks-that-keep-the-pages-true) | Checks that keep the pages true | P1 | M |

## What existed before

The state on 2026-12-24, when this backlog was written.

| Page | For | Verdict |
|---|---|---|
| [README.md](README.md) | Everybody | Good first half. The command table has grown long, and some limits are out of date |
| [QUICKSTART.md](QUICKSTART.md) | HandBrake users | Good, but it is also the only place for a dozen later features, so it is no longer quick |
| [ARCHITECTURE.md](ARCHITECTURE.md) | The curious, and contributors | Good. Written before sources were sent in pieces |
| [docs/events.md](docs/events.md) | Script writers | Holds the event stream, the monitor, sensors and notifications: four subjects |
| [docs/migrate-python-runner.md](docs/migrate-python-runner.md) | The owner | A procedure for one old program. No use to anybody else |
| [man pages](../../man/xdis2.1) | Everybody with a terminal | Generated and checked by a test. No page links to them |

What is missing altogether: a reference for `xdis2.toml`, `hosts.toml` and recipes, a page for queues, `watch`,
backups or reports, exit codes, what xdis2 puts on a machine and how to remove it, and a guide for contributors.

## The pages

The target. Each page has one kind of reader and one purpose. A page in *italics* exists and moves or is split.

```text
tools/xdis2/
├── README.md                 what it is, whether it is for you, a short start, links     (DOC2.2)
├── QUICKSTART.md             the first episode, then the first season                    (DOC3.2)
├── ARCHITECTURE.md           how it works, and why                                       (DOC7.1)
├── CONTRIBUTING.md           build, test, find your way                                  (DOC7.3)
└── docs/
    ├── README.md             the map of all pages                                        (DOC2.1)
    ├── install.md            requirements, the runtime, updates, removal                 (DOC3.1, DOC3.3)
    ├── coming-from-handbrake.md                                                          (DOC3.4)
    ├── guides/
    │   ├── machines.md       add, change, share and remove machines                      (DOC4.1)
    │   ├── limits.md         slots, memory, cores, heat, the clock                       (DOC4.2)
    │   ├── titles.md         recipes, names, tracks                                      (DOC4.3)
    │   ├── quality.md        compare, VMAF, size, grain, filters, HDR                    (DOC4.4)
    │   ├── subtitles.md      copy, read, style, doubts, corrections                      (DOC4.5)
    │   ├── queues.md         queues, order, pausing, watch folders                       (DOC4.6)
    │   ├── monitor.md        the screen and its keys                                     (DOC4.7)
    │   ├── library.md        verify, replace, redo, report                               (DOC4.8)
    │   └── coordinator.md    service, backups, a lost disk, moving                       (DOC4.9)
    ├── reference/
    │   ├── commands.md       generated from the program                                  (DOC5.1)
    │   ├── xdis2-toml.md     the settings file                                           (DOC5.2)
    │   ├── hosts-toml.md     the machines                                                (DOC5.3)
    │   ├── recipes.md        recipes and name templates                                  (DOC5.4)
    │   ├── events.md         the event stream                                            (DOC5.5)
    │   └── files.md          paths, environment variables, exit codes                    (DOC5.6)
    ├── troubleshooting.md    from the symptom or the message to the cure                 (DOC6.1)
    ├── faq.md                                                                            (DOC6.2)
    ├── security.md           what it does on your machines, and what it sends            (DOC6.3)
    └── glossary.md                                                                       (DOC7.2)
```

## Rules for every page

1. **The program is the authority.** Each command, option, default and message is checked against the code or a run of the
   program. What was not tried says so.
2. **One place for each fact.** Other pages link to it. Defaults and lists of settings stand in the reference only.
3. **A guide starts with what the reader wants,** then the shortest way there, then the choices, then what can go wrong.
4. **Examples can be copied.** One command for each block, with invented names: `main`, `workstation1`, `My Show`. No
   real machine, person or title: this repository is public.
5. **Plain language.** Short sentences. *Chunk*, *slot*, *lease*, *runtime* and *coordinator* are explained or linked
   where a page first uses them.
6. **It works on GitHub itself:** Markdown, Mermaid, relative links, and pictures that can be read in both the light and
   the dark theme. No site generator.
7. **A limit is named where the reader meets it,** not only in a list of limits.
8. **A change of the program changes its page** in the same pull request.

---

## DOC1: Correct what is wrong today

**P0 · S.** These pages already tell visitors something untrue.

**DOC1.1 Limits that no longer exist.** P0 · S · **done** 2026-12-24
- README's "What it cannot do" and QUICKSTART's comparison both say that resizing and denoising are missing. Both exist:
  `video.height` and `video.denoise`.
- README says that there is no target file size. `--max-size` limits each file, together with `--vmaf`; an exact size
  is still not possible.
- AC: each line of both lists is checked against the code. The list stands in one page, and the other links to it.

**DOC1.2 Pieces, not whole sources.** P0 · S · **done** 2026-12-24
- Machines without `library` get only the part of a source that they encode, since G27. README's step 2, QUICKSTART's
  steps and its "about four full source files" of disk space, and ARCHITECTURE's "Every machine needs the whole source"
  and "Moving bytes" describe the old way.
- ARCHITECTURE lists "Sending only a chunk's part" as a rejected method, and it is now the usual one.
- AC: all three say what is sent by default, when whole sources still go (QTGMC, `staging = "whole"`, files that cannot
  be cut), and how much disk space each way needs. How a cut stays exact is explained.

**DOC1.3 Help texts that leave things out.** P0 · S · **done** 2026-12-24
- `xdis2 fleet set --help` does not list `cpu=50%`, which works. `xdis2 queue set --help` names no key at all; it takes
  `priority`, `weight`, `open`, `prepare_ahead` and `hosts`.
- AC: both list every key that the program accepts, and a test compares them. The man pages are generated again
  (`scripts/gen-docs.sh`).

**DOC1.4 Old pointers and private names.** P0 · S · **done** 2026-12-24
- README calls backlog.md "first of all changing the fleet while it runs", which is built.
- docs/events.md and docs/migrate-python-runner.md use the names of the owner's machines and of a real title.
- AC: the pointers are right, and the examples follow rule 4.

## DOC2: A structure for many pages

**P1 · M.** First, so that later stories have a place to write to.

**DOC2.1 A map.** P1 · S · **done** 2026-12-24, and it grows with each page
- AC: `docs/README.md` lists every page under *Start*, *Guides*, *Reference*, *Help* and *How it works*, with one line
  each on what the reader gets there.
- AC: every page links back to the map, and names the next useful page at its end.
- AC: old addresses still lead somewhere. A page that moves leaves a short one with the new link.

**DOC2.2 A README that decides.** P1 · M · **done** 2026-12-24
- AC: the first screen says what xdis2 does, for whom, on which systems, and how finished it is.
- AC: it keeps the comparison, the six steps, the picture and the table of failures. The long command table goes to the
  guides, and at most eight commands stay.
- AC: the status is short and dated, and names what a visitor cannot do yet (see DOC3.1).
- AC: a reader who should use HandBrake or Av1an instead learns it before the installation.

**DOC2.3 A link from the suite.** P2 · S · **done** 2026-12-24
- The top README of the repository names xdis2 only in its folder tree.
- AC: it has a line on xdis2 with links to the README and the map.

## DOC3: Start

**P1 · M.** From nothing to a finished episode.

**DOC3.1 Install.** P1 · M
- `docs/install.md` is written (2026-12-24) and says which step fails. It changes with G18.1.
- AC: requirements for the coordinator and for a worker, apart: system, processor, memory for each slot, disk, ssh. WSL2
  has its own part, with keeping it running (`keepalive`).
- AC: building `xdis2` and `xq`, and `xdis2 service install`.
- AC: the runtime: what is in it, why it must be the same everywhere, and `runtime build`, `push`, `pin` and `manifest`.
- *Waits for* G18.1. Until then the page opens by saying that a visitor cannot complete it, and which step fails. When
  G18.1 or G18.3 is done, this page changes with it.

**DOC3.2 The first encode.** P1 · M
- QUICKSTART is that page now, in 153 lines (2026-12-24). A new user has not tried it.
- QUICKSTART has grown to more than 500 lines.
- AC: it goes from the installed programs to one finished episode on one machine, then on two, then a season. Everything
  else moves to a guide. It takes at most 200 lines.
- AC: each step shows what the reader should see, and what to do if it is something else.
- AC: somebody who has not used xdis2 follows it without help. This is the open part of G18.2 too, and needs that person.

**DOC3.3 Update and remove.** P1 · S · **done** 2026-12-24
- AC: a new build on the coordinator and on the workers (`fleet upgrade`, `--rollback`), and what happens to encodes that
  run.
- AC: removing a machine, and removing xdis2 altogether: each file, folder and service that it made, and which of them
  hold the record of finished work.

**DOC3.4 Coming from HandBrake.** P2 · S · **done** 2026-12-24
- AC: QUICKSTART's table of terms, with a HandBrake preset turned into a profile, and what works differently or not at all.

## DOC4: Guides

**P1 · L.** Every feature that is built, by what the reader wants. Most of the text exists in QUICKSTART and moves.

**DOC4.1 Machines.** P1 · M · **done** 2026-12-24
- AC: `setup`, `fleet add`, `remove`, `upgrade` and `reload`, with what each one copies, changes and deletes.
- AC: writing `hosts.toml` by hand, a machine that is often off (`optional`), a shared folder (`library`), pieces or whole
  sources, copies between workers (`peer`), and `bandwidth`.

**DOC4.2 Use a machine while it encodes.** P1 · M · **done** 2026-12-24
- AC: a table that leads from the wish to one of `slots`, `cores`, `cpu`, `yield`, `pause` and `drain`, and says what
  each does to encodes that run.
- AC: how many slots, and `fleet tune`. The clock, stepping back for other programs, heat and power.
- AC: who wins: `hosts.toml`, the schedule, the rule for other programs, a change by hand, and `--for` and `--until`.

**DOC4.3 Titles and names.** P1 · M · **done** 2026-12-24
- AC: a folder, a file or a recipe, and when a recipe is worth it. Choosing tracks.
- AC: name templates, with a table of sources and results, and `names` for discs, including what it sends to TVmaze.
- AC: how to read the output of `plan`, line by line.

**DOC4.4 Quality, size and picture.** P1 · M
- `docs/guides/quality.md` is written (2026-12-24). Its outputs are invented and say so; the real numbers and pictures are open.
- AC: `crf` and `preset` for beginners, then `compare`, `plan --estimate`, `--vmaf` and `--max-size`, each with a real
  output and what to conclude from it.
- AC: deinterlacing, black bars, smaller pictures, denoising, film grain, 8 and 10 bits, and a script of your own.
- AC: HDR10, HLG and Dolby Vision: what is kept, dropped and refused.
- *Needs* the runtime and a film that may be shown, for real numbers and pictures.

**DOC4.5 Subtitles.** P1 · M · **done** 2026-12-24
- AC: copy, read as text, or leave out; `prefer_text` and the two styles; installing a language or the reader.
- AC: the whole round: `job doubts`, `job correct`, `redo subtitles`.

**DOC4.6 Queues and watch folders.** P1 · M · **done** 2026-12-24
- No page explains `queue new`, `queue set`, `queue rm`, `job rename` or `job pause`.
- AC: what xq does and what xdis2 does, in one short part. Priority, weight, `open` and `prepare_ahead`, with an example
  of two queues that share the machines.
- AC: order, pausing, stopping and trying again, start times (`--at`, `--after`), `watch` and its service.

**DOC4.7 The monitor.** P1 · M · **done** 2026-12-24
- docs/events.md describes it between the event stream and the notifications.
- AC: a picture with the parts named, what each number means, every key, `--on`, `--kiosk` and `--replay`.
- AC: sensors and notifications, each with a complete example. A reader who only wants a message when a season is done
  finds it at once.

**DOC4.8 Finished files.** P2 · S · **done** 2026-12-24
- AC: `verify`, `add --replace` with `--keep-old`, `redo`, and `report` with `--price`, `--html` and `--speed`.

**DOC4.9 The coordinator.** P1 · M · **done** 2026-12-24
- AC: the service, what happens when it is killed or restarted, and where the ledger is.
- AC: `ledger backup`, `list` and `restore`, step by step for a lost disk, and `coordinator move` and `keep`.
- AC: it says plainly which steps cannot be undone.

## DOC5: Reference

**P1 · L.** Complete, short and dry. A reader comes here with a name and wants its meaning.

**DOC5.1 Commands.** P1 · M · **done** 2026-12-24
- AC: one page with every command and option, generated from the program as the man pages are, by `scripts/gen-docs.sh`,
  with a test that fails when it is old.
- AC: each command links to its guide. The list is `GUIDES` in `crates/xdis-cli/src/pages.rs`.

**DOC5.2 `xdis2.toml`.** P1 · M · **done** 2026-12-24
- `chunk_seconds`, `mono_kbps` and `[tools] ocr_python` are in no page, and most defaults are not either.
- AC: every key of `[fleet]`, `[queue]`, `[profile]`, `[tools]`, `[[sensor]]` and `[[watch]]` with its type, default,
  limits and one line of meaning. For keys of a profile: whether a change makes finished chunks useless.
- AC: how the default, the profile, the recipe and the command line are put on top of each other.

**DOC5.3 `hosts.toml`.** P1 · M · **done** 2026-12-24
- `cpus` and `keepalive` are explained in no page for users.
- AC: every key of `[[host]]` that xdis2 uses, `[host.xdis]`, `[[host.xdis.schedule]]` and `[host.xdis.busy]`, as in
  DOC5.2, and whether a change counts at once, for new chunks, or after a new connection.
- AC: a complete example for a desktop, a server and a WSL2 machine.

**DOC5.4 Recipes and names.** P1 · S · **done** 2026-12-24
- AC: every key of a recipe, and every field of a name template with its format (`{season:02}`) and where its value
  comes from.

**DOC5.5 Events.** P2 · M · **done** 2026-12-25
- `docs/reference/events.md`. Test: `the_scripts_of_the_events_page_follow_a_fleet`, which also compares the records with
  real ones.
- AC: docs/events.md without the monitor, sensors and notifications. One real, shortened record for each kind.
- AC: what a script may rely on: which fields stay, and how to go on after an interruption. Two short example scripts
  that a test runs.

**DOC5.6 Files, variables and exit codes.** P1 · S · **done** 2026-12-24
- No xdis2 page has the exit codes.
- AC: every path that xdis2 reads or writes, on the coordinator and on a worker, and whether it may be deleted.
- AC: the environment variables for users, and the exit codes that xdis2 uses with an example of each.

## DOC6: When something goes wrong

**P1 · M.**

**DOC6.1 Troubleshooting.** P1 · M · **done** 2026-12-24
- AC: it starts with three commands that find most causes: `fleet`, `doctor` and `job show`.
- AC: by symptom (a machine does nothing, free slots stay empty, it is slow, the disk fills up, a file is refused, a job
  failed, it does not connect), and by message. The messages come from the code, and each entry has the cause and the
  cure.
- AC: every line that `doctor` can print as `failed`, and every reason for which `plan` refuses a file.
- AC: what to attach to a bug report, and what to take out of it first.

**DOC6.2 Questions.** P2 · S · **done** 2026-12-24
- AC: short answers with links, among them: why not HandBrake or Av1an, whether the joins can be seen, why no graphics
  card, why the same type of processor, whether one machine is enough, macOS and Windows, and what happens when I turn a
  machine off.

**DOC6.3 Security and privacy.** P1 · S · **done** 2026-12-24
- AC: what it needs (ssh with a key, no root, no open port), what it runs and writes on a worker, and who may reach the
  coordinator's socket.
- AC: what goes to the internet, and when: the name of the show to TVmaze with `names`, and any other download or
  request that the code makes.
- AC: that settings files name commands which xdis2 runs (`[[sensor]]`, `video.script`), so they must come from somebody
  you trust.

## DOC7: How it works, and how to change it

**P2 · M.**

**DOC7.1 ARCHITECTURE.** P2 · M · **done** 2026-12-24
- *After* DOC1.2.
- AC: parts on pieces, on live settings and rules, on moving the coordinator and on copies of the ledger, each with what
  it costs.
- AC: every claim that a test proves names the test, and measurements name their date and machines.

**DOC7.2 A glossary.** P2 · S · **done** 2026-12-24
- plan.md has one, for its own use.
- AC: one sentence for each term, with the page that explains it. Commands, monitor and pages use the same words.

**DOC7.3 Contributing.** P2 · M · **done** 2026-12-24
- AC: building, `scripts/check.sh`, the tests and their stand-ins for ssh and FFmpeg, and what runs only on Linux.
- AC: the nine crates by "where do I change …", and one change followed through all of them, such as a new setting.
- AC: the rules that a change must keep (never half a file, never an old result, finished chunks stay valid), and how
  backlogs, plan.md and these pages divide the work.

**DOC7.4 The old runner's page.** P3 · S · **done** 2026-12-24
- The owner keeps it, marked as old. It says so at its top, and no map or README links to it.

## DOC8: Pictures

**P2 · M.** Each one shows something that the text cannot, and has a description for people who don't see it.

**DOC8.1 Pictures from the program.** P2 · M · **done** 2026-12-25
- Done: `assets/monitor.svg`, `monitor-small.svg` and `monitor-settings.svg` (2026-12-25) are drawn by tests from an
  invented recording, and the tests fail when the screen has changed. `XCAL_BLESS=1 cargo test -p xdis-monitor picture`
  and `XCAL_BLESS=1 cargo test -p xdis-cli --bin xdis2 picture` draw them again. `plan` is text in the guide to titles.
- `doctor`, `fleet` and `report` are text in the guides, and `assets/report.svg` is the page of `report --html`. They come
  from the program's own code with invented data: `XCAL_BLESS=1 cargo test -p xdis-cli --bin xdis2 the_guide_shows`.
- AC: the monitor wide and narrow, a machine's settings in it, `plan`, `doctor`, `fleet` and the page of `report --html`.
- AC: a script makes them again from recorded or invented data, so that a changed screen needs one command. No real names.

**DOC8.2 Diagrams.** P2 · S · **done** 2026-12-25
- The order of settings and the states of a chunk are in ARCHITECTURE, and what is on which machine in the guide to
  machines.
- AC: in Mermaid: a chunk from plan to checked, what is on which machine, and which setting wins (DOC4.2).

**DOC8.3 A short recording.** P3 · S
- AC: under a minute, for the README: add a season, watch it, pull a machine out and see the work move. Needs two real
  machines, and a film that may be shown.

## DOC9: Checks that keep the pages true

**P1 · M.** DOC1 exists because nothing noticed that the program had moved on.

**DOC9.1 Links.** P1 · S · **done** 2026-12-24
- AC: a test finds broken relative links and anchors in all pages of `tools/xdis2`.
- Done: `crates/xdis-cli/src/pages.rs`, as DOC9.2.

**DOC9.2 Examples.** P1 · M · **done** 2026-12-24
- AC: the program's own parser reads every `toml` block, and checks every `xdis2 …` command line in the pages. Nothing is
  run. A block that is only a part says so in a hidden comment.

**DOC9.3 Nothing left out.** P1 · M · **done** 2026-12-24
- AC: a test fails when a key of the settings files, a recipe field, a kind of event or an exit code is missing from its
  reference page.

**DOC9.4 In CI.** P1 · S · **done** 2026-12-24
- AC: DOC9.1 to DOC9.3 run with xdis2's other tests, on Linux and macOS, without the network.

---

## Order of work

1. **DOC1**: small, and visitors read these pages now.
2. **DOC2.1** and **DOC9.1**, so that pages can move safely.
3. **DOC5.2 to DOC5.4** and **DOC5.6**, with **DOC9.2** and **DOC9.3**. Guides can then link to them and leave out lists.
4. **DOC5.1**.
5. **DOC4** in this order: DOC4.1, 4.2, 4.6, 4.7, 4.3, 4.5, 4.9, 4.4, 4.8. QUICKSTART gets shorter with each one, which
   completes **DOC3.2**.
6. **DOC3.1**, **DOC3.3**, **DOC6** and then **DOC2.2**, which needs pages to link to.
7. **DOC7**, **DOC8** and the rest.

One pull request for each step, or for each guide in step 5.

**What waits for something else:** the end of DOC3.1 for G18.1; the last AC of DOC3.2 for G18.1 and a new user; the
numbers of DOC4.4 for the runtime and a film; DOC8.3 for two machines.

## Not planned

- **A website or the GitHub wiki.** Pages beside the code change with it, in one review.
- **Pages in other languages.**
- **Pages for language models.** They are a separate project of the suite, in `docs/llm`.

## Decisions for the owner

All were decided on 2026-12-24, as proposed.

1. **The name.** The pages are written before G18.4 renames `xdis2` to `xdis`.
2. **The runtime.** The pages are written before G18.1, with the limit at the top of README and install.md.
3. **A film for examples.** A free Blender film may be downloaded for DOC4.4 and the pictures.
4. **The old runner's page.** It stays, marked as old.
