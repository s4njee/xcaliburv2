# xs backlog 2

New work for xs, written 2026-12-27 at the owner's request. It is an exception to "one backlog per project": [backlog.md](backlog.md) stays the record of the first backlog, and of the rows there that are still open. By 2026-12-27 nearly everything in it that one Mac and GitHub's runners can do was done. What is left there waits for lab machines, real devices or the owner ([Still open in backlog.md](#still-open-in-backlogmd)).

The stories here come from reading xs as it is on `main` at f5d357e7: its code and tests, its documentation, the CI and release workflows, and what the other projects in the suite need from it. Nothing was built or run for this file. A row marked **confirm first** rests on reading the code only.

## How to read it

- **IDs** continue the first backlog's `XS-N` series, from `XS-N7`. A row that finishes an older story names it.
- **P**: P1 is wrong or dangerous behaviour, or a check that does not run. P2 is something a user or another project runs into. P3 is nice to have.
- **Size** uses the Rust backlog's scale: S is an hour or two, M a day, L several days.
- **Needs** says where the story can be done and checked. `Mac` means this Mac plus GitHub's ordinary Linux and macOS runners. Anything else is named.
- **Where** gives the file and line that show the gap, as of f5d357e7. Paths start at `xs/` unless they start with `.github/`, `man/` or `README.md`.
- **Status** is `open` for every row today. When you finish one, write `done DATE` and what was checked, as in backlog.md.

## Next

Wrong or dangerous behaviour comes first, then checks that do not run, then what users read, then new abilities.

1. **XS-N7 and XS-N8.** A listener that keeps strangers' connections, and uploads to a bucket that are left behind and billed.
2. **XS-N13 to XS-N17, XS-N70 and XS-N71.** Code that CI never builds, comparisons with rsync that exist but do not run, tests against an older xs that return at once, and lint warnings that do not fail. Most are a few hours and guard everything after them.
3. **XS-N21 to XS-N25.** `--help`, the man page and three documents say things that are no longer true, or leave out options that work.
4. **XS-N35, then XS-N9, XS-N66 and XS-N68.** 80 commits have touched xs since v0.1.0. Write the changelog, make `--install` work from a published release as far as it can without the owner's keys, put `xs-helper` in the archives and test the binary that is published.
5. **XS-N64, then XS-N36.** One table of options and of what does not go together. It makes the help complete by construction and gives the page of refusals for nothing.
6. **Things that should work together** (XS-N37 to XS-N53), starting with the short ones: XS-N37, XS-N45, XS-N38, XS-N48.
7. **Object storage** (XS-N54 to XS-N57), after XS-N65 splits its one large file.
8. **What the other projects need** (XS-N75 to XS-N83), as each project asks. XS-N75 and XS-N76 are xxbackup's, and it is the one that measures them.

## Faults

| ID | Story | Done when | P | Size | Needs | Status | Where |
|---|---|---|---|---|---|---|---|
| XS-N7 | `xs-helper`'s TCP data port keeps a connection from anyone who sends 17 bytes. The token it names is never checked against a transfer, and an entry leaves the table only when a real transfer claims it. A stranger can use up descriptors and memory. | Only tokens that an admitted QUIC connection announced are kept, entries expire, the two 15 s failures remove theirs, and a test opens thousands of bogus connections. | P1 | S–M | Mac | open | `rs/xs-helper/src/main.rs:593`, `:610`; the leaks at `:521`, `:545`, `:645` |
| XS-N8 | **Confirm first.** Ctrl-C during an upload to `s3://` leaves the parts of unfinished multipart uploads in the bucket, where they are billed. The clean-up runs only on a normal return, and the object store path does not ask for a cooperative stop. | A signal aborts every open upload within a few seconds, tested against the stand-in. A later run removes stale uploads of its own. | P1 | M | Mac | open | `rs/xs-engine/src/transfer/objstore.rs:820`; `rs/xs-engine/src/signals.rs:47` has no caller there |
| XS-N9 | `xs --install` and `--upgrade` cannot work from a published release. Three things are in the way beside the missing keys (`XS_RS_ALLOW_NO_KEYS`): xs downloads from the `xsyncv4` repository while releases are published in this one, it asks for `/download/VERSION` while tags are `vVERSION`, and it looks for `xs-rs-linux-amd64` while the release holds `xs-linux-x86_64.tar.gz`. The guide says "Both use signed releases". | A test release with the real layout, signed with test keys, installs and upgrades on Linux and macOS. Until the owner's keys exist (K20), the guides state the limit and name `XSYNC_RELEASE_DIR`. | P1 | M | Mac; signing needs the owner (K20, K24) | open | `rs/xs-engine/src/release.rs:14`, `:91`; `rs/xs-engine/src/remote.rs:215`, `:493`; `.github/workflows/release.yml:84`, `:342`; `docs/commands.md:292` |
| XS-N10 | A copy without `-r` or `-a` skips every folder it is given and exits 0, as rsync does. Nothing says that nothing was copied. | When every source was skipped, an `xs: hint:` line suggests `-a`. The exit code stays rsync's. | P2 | S | Mac | open | `docs/llm/xs.md`, "What you need to know" |
| XS-N11 | The xsfs server never closes a file it has once shown: each one holds a descriptor for the life of the server. A directory of 100,000 entries, gate 2's own test, would reach the descriptor limit. | The table is bounded and reopens or expires handles. A unit test looks up more files than the limit allows. | P2 | M–L | Linux CI for the unit test; the gate needs the QEMU VM (XSFS-2) | open | `rs/xsfs/src/server.rs:209`; `rs/xsfs/README.md:70` |
| XS-N12 | Temporary S3 credentials are read once. A copy that outlives its session token fails part-way. | An expired token is read again and the request retried once. Do it with XS-N54. | P2 | S–M | Mac | open | `rs/xs-engine/src/s3.rs`, `Client` |

## Checks that do not run

| ID | Story | Done when | P | Size | Needs | Status | Where |
|---|---|---|---|---|---|---|---|
| XS-N13 | CI never builds the `xs-helper` program or runs its tests. Its library is compiled as a dependency of others, the `iroh:` and `serve` binary is not. | A Linux and a macOS job run `cargo test -p xs-helper` when it or its dependencies change. This also does most of K12. | P1 | S | Mac | open | `.github/scripts/changed-projects.py:70`; no workflow names xs-helper |
| XS-N14 | Two of the three comparisons with rsync do not run in CI: `options_test.py` (464 argument vectors, Q-10) and `difffuzz.py` (random trees and options, Q-08). Only their tables of known differences are read. | `options_test.py` runs on every xs change. `difffuzz.py` runs with a fixed seed on a pull request and with a random one weekly. Their known differences hold for Ubuntu's rsync. | P1 | M | Mac | open | `.github/workflows/ci.yml:296` |
| XS-N15 | No job runs xs's ignored tests: the 4 GiB file that changes during a copy, the slow rsync options, the iroh round trip. | A weekly job runs them, the iroh one on loopback or with a local relay. The live-bucket test stays for FEAT-F12. | P2 | S–M | Mac | open | `rs/xs-rs/tests/changing.rs:155`, `rsync_options.rs:229`, `iroh.rs:81` |
| XS-N16 | The macOS job leaves out `xs-access`, `xs-blast` and `xs-download`, which have macOS code of their own, and the rsync comparison. P2-6 says "All the xs tests run on macOS in CI". | The job runs every xs crate and `difftest.py` against the Mac's rsync or Homebrew's, and lints the Mac-only code. | P1 | S | Mac | open | `.github/workflows/ci.yml:375` |
| XS-N17 | xs is tested on arm64 Linux only when a release is built. The receiver's sandbox has an arm64 branch that no test has run. | The xs tests, sandbox included, run on `ubuntu-24.04-arm`. K29's row is corrected: arm64 is written, and macOS and the default are what is left. | P2 | S | Mac | open | `rs/xs-engine/src/receiver_sandbox.rs:29`; backlog.md K29 |
| XS-N18 | The FAT and exFAT cases run on macOS only (UX-U14 says so). | The same cases run in Linux CI on vfat and exfat images mounted on a loop device. | P2 | M | Mac | open | `rs/xs-rs/tests/stick.rs:2` |
| XS-N19 | Disk imaging is tested on byte streams only. Nothing writes a block device, so the refusals for a busy or mounted disk are untested. | CI flashes a loop device, reads it back and makes a compressed backup, and tries both refusals. | P2 | M | Mac | open | `rs/xs-engine/src/disk_image.rs`; FEAT-F23 |
| XS-N20 | `benchmarks/README.md` has 19 links to a `results/` folder that moved to the `bench-data` branch. Nothing checks relative links. | The links point at that branch or are gone, and a CI step fails on a dead relative link or anchor in xs's documents. | P3 | S | Mac | open | `benchmarks/README.md:34` |
| XS-N70 | The tests against another version of xs need the C++ program in `XS_BIN`, which nothing sets: the tests that use it, spread over 24 files, return at once and pass. No test runs today's xs against the last released one, which is what xdis's workers, xxplorer's servers and any host that was not upgraded have. | CI downloads v0.1.0 and runs push, pull, delta, delete and browse with each version at each end. A test that did not run says so. | P1 | M–L | Mac | open | `rs/xs-rs/tests/interop.rs:1`; nothing in `.github` sets `XS_BIN` |
| XS-N71 | Clippy's warnings do not fail CI for xs: its entry has `"deny": False`. `just check` in `xs/` does fail on them. | `deny` is true and the job passes. | P2 | S | Mac | open | `.github/scripts/changed-projects.py:41`; `.github/workflows/ci.yml:230` |
| XS-N72 | The fuzz targets have a lock file of their own. When an xs crate gains a dependency the weekly run fails on `--locked`, and three commits so far only repaired it. | The ordinary xs job checks the lock file and names the command that fixes it, or the fuzz crate shares the workspace's. | P3 | S | Mac | open | `rs/fuzz/Cargo.lock` |
| XS-N73 | Several fixes since 2026-12-22 each took the timing out of one test after it failed on a busy runner. Two faults in xs-blast showed only under load. | A weekly job runs the suite twenty times under CPU load on Linux and macOS, and it passes. | P2 | M–L | Mac | open | `rs/xs-rs/tests/last_word.rs:111`, `local_copy.rs:164`, the last two to fail on `main` |
| XS-N74 | The kernel module `xsfs.ko` is built and tested by hand. A new kernel broke its build, found by hand on 2026-12-27. | A job builds the module against a long-term kernel and a current one, and runs gate 1's test in QEMU if the runner can. | P2 | M–L | A Linux runner; whether it has KVM was not checked | open | `rs/xsfs/README.md:15`; no workflow names xsfs |

## Releases

XS-N9 and XS-N35 belong here too.

| ID | Story | Done when | P | Size | Needs | Status | Where |
|---|---|---|---|---|---|---|---|
| XS-N66 | The release archives hold `xs`, its man page and completions, not `xs-helper`. An `iroh:` address then says "build it (cargo build --release -p xs-helper)". | The archives hold `xs-helper`, and a copy over `iroh:` on loopback passes from an unpacked archive. The static musl build of iroh is the risk. | P2 | M | Mac | open | `.github/workflows/release.yml:123`; `rs/xs-engine/src/lib.rs:1838` |
| XS-N67 | The tag's workflow publishes unsigned archives. Attestations are in a second, manual workflow with no runs listed. Nothing writes a list of what the release contains. | One workflow makes the archives, the bare files that `--install` reads (XS-N9), attestations and a list of contents, and leaves one manifest for the owner to sign. | P2 | M–L | Mac; the signature needs the owner (K20, K23) | open | `.github/workflows/release.yml:7`; `.github/workflows/xs-rs-release.yml:120` |
| XS-N68 | The published Linux program is a static musl build with its own allocator (XS-N5). The release tries it by copying one file. The rsync comparison and the memory guard run on the debug glibc build only. | `difftest.py` and `memory.py` pass against the packed program before it is published. | P2 | S | Mac | open | `.github/workflows/release.yml`, "Try the packed xs"; `.github/workflows/ci.yml:297` |
| XS-N69 | xs can be had by building it or by unpacking an archive. | A Homebrew formula, a deb and an rpm, and an install script. CI installs each on a clean system and copies a file. `xxbackup-packages.yml` is a model. | P3 | L | Mac | open | `README.md:48` |

## Help, man page and guides

| ID | Story | Done when | P | Size | Needs | Status | Where |
|---|---|---|---|---|---|---|---|
| XS-N21 | `--help` and the man page's option list lack options that work: `--watch`, `--journal`, `--dest-index`, `--bwlimit`, `--fileflags`, `--copy-devices`, `--skip-compress`. The README sends readers to both "for every option". | Every option the parser takes is in `--help` and the man page, or in a list of rsync's options that behave as rsync's. A test fails when one is missing. `xs help --watch` answers. | P1 | S–M | Mac | open | `rs/xs-engine/src/lib.rs:3394` (`HELP`), `:3634` (`OPTIONS`); `README.md:43` |
| XS-N22 | The man page has no section for `backup`, `mv`, `import`, `pack`, `unpack`, `get`, `diff` or `place`. | A COMMANDS section, made from the same source as each command's help, and `scripts/gen-docs.sh` writes it. | P2 | M | Mac | open | `man/xs.1`; `rs/xs-rs/man/xs.roff` |
| XS-N23 | `docs/features.md` calls shipped features planned: `--dedup` (line 207), the live dashboard (318), background mode (319), file flags (266), and a compression ladder that OPT-W1 closed (205). | One row per feature, and the test that already reads this file fails when an option is both Planned and Available. | P2 | S | Mac | open | `docs/features.md:205`–`319`; the test at `rs/xs-engine/src/lib.rs:3701` |
| XS-N24 | `docs/tuning.md` says xs "does not make reflinks or clones", that the send queue is a fixed 48 MiB and that personal defaults are missing. All three shipped (OPT-B1, `--memory`, P1-15). `docs/protocol.md` says the engine has no `--fileflags`. `--help` gives one default for `-j` where there are two. | Each passage says what xs does today. The list "does not do yet" holds open rows only. | P2 | S | Mac | open | `docs/tuning.md:64`, `:229`–`239`; `docs/protocol.md:250`; `rs/xs-engine/src/lib.rs:3513` |
| XS-N25 | The root README says "231 of 231" rsync cases, xs's own says 374, the differences page "over 600 copies", and PAR-1 619. The root README also says unsupported options fall back to rsync (they exit 1), lists downloads and `--write-devices` as "Next", and gives a CMake command that no longer works. | `difftest.py` writes the one number that every page quotes, and the root README's lines on xs are true. | P2 | S | Mac | open | `README.md:92`, `:124`, `:293`; `xs/README.md:67`; `docs/differences.md:5` |
| XS-N26 | The exit-code table in `docs/commands.md` lacks 2, 3, 15, 20, 30 and 255. The man page and `docs/llm/xs.md` each have some of them. | One table, kept in one place and shared by all three. | P3 | S | Mac | open | `docs/commands.md:322` |
| XS-N27 | The guide of tasks covers few of the options that shipped in December: `--dedup`, `--detect-renames`, `--immutable`, `--journal`, `--dest-index`, `--nice`, `--memory`, `--snapshot-dest`, `--then`, `--notify`, `--eject`, `--explain`. `xs diff`, `get`, `place` and `help` have no section, and the list of reserved first words is short by five. | Short sections by task ("Repeat a big copy quickly", "Save space", "After a copy", "Copy to a stick"), a section for each of the four commands, and a complete list of first words. | P2 | M | Mac | open | `docs/commands.md:3`, `:6`, `:34` |
| XS-N28 | xs's README starts with "Build it with the suite's workspace". The downloads are mentioned only in the root README. | One page: download, unpack, PATH, man page, completions, the macOS quarantine, the far end, removing it. | P2 | S | Mac | open | `README.md:48`; root `README.md:230` |
| XS-N29 | Advice for when a copy fails is spread over three files, one of them written for language models. | A page by message and exit code: no xs at the far end, ssh prompts, 12, 23, 25, a slow copy, a full disk, macOS permissions. | P2 | M | Mac | open | `docs/transports.md:13`; `docs/llm/xs.md` |
| XS-N30 | `s3://` has no guide: nothing on keys, endpoints, what a bucket keeps of a file, or cost. | A section in the guide, written with XS-N54 and XS-N56. | P2 | S | Mac | open | `docs/features.md:69` |
| XS-N31 | `--receiver-sandbox` is documented only in the cryptography notes. | A row in `features.md` and a how-to for whoever runs a server. | P3 | S | Mac | open | `docs/crypto.md:472` |
| XS-N32 | `xs-helper`'s README still calls the client `xs-rs`, offers the C++ xs and ends with "Next: measure on two idle Linux hosts". The guide has no walkthrough for a copy over iroh. | Today's commands, a walkthrough with two computers, and "Next" moved to a backlog row. | P3 | S | Mac | open | `rs/xs-helper/README.md:40`; `docs/transports.md:5` |
| XS-N33 | `rs/HANDOFF.md` begins "You are building xs-rs" and cites C++ files that are gone. `development.md` lists C++ branches as pending. There is no guide for a contributor. | The history goes to `docs/legacy/xs/`. A guide says how to build, test, add an option and add a feature bit. | P3 | M | Mac | open | `rs/HANDOFF.md:3`; `development.md:14` |
| XS-N34 | `mc.md` still allocates feature bits 41 to 44, which other features took, and names `xs-rs serve` where the program is `xs-helper serve`. `xs-kernel.md` shows `xs-rs --serve-fs`; the server is `xsfs-server`. | Both plans match what was built, and each of `mc.md` §8's five questions has an answer or a row. | P3 | S | Mac; the answers need the tablet and freya | open | `mc.md:310`, `:315`, `:375`; `xs-kernel.md:134` |
| XS-N35 | xs is still version 0.1.0, 80 commits after the tag of 2026-12-24. There is no changelog, and the documents do not say which version they describe. | `CHANGELOG.md` covers 0.1.0 to today, the version is raised, and the guides name it. The tag is the owner's. | P2 | M | Mac; the tag needs the owner | open | `rs/xs-rs/Cargo.toml:3` |
| XS-N36 | What xs refuses is known only to the code, in ten files. Three refusals (`--daemon`, batch files, `--copy-as`) say "is not supported by xs" and nothing more, though "Not planned" promises each will suggest rsync. A `planned()` helper is dead code. | One table of what does not go together, a page made from it and linked from `differences.md`, every refusal says what to use instead, and `planned()` is gone. Easier after XS-N64. | P2 | M | Mac | open | `rs/xs-engine/src/cli.rs:625`; refusals in `lib.rs:709`–`725`, `watch.rs:109`, `reconnect.rs:34`, `mv.rs:70`, `backup.rs:263`, `plan.rs:344` |

## Things that should work together

Each row lifts a refusal. None is urgent by itself. Take one when a user or another project meets it.

| ID | Story | Done when | P | Size | Needs | Status | Where |
|---|---|---|---|---|---|---|---|
| XS-N37 | `--reconnect` refuses `--progress=json`, so a program that watches xs cannot have retries. | One stream of events spans the attempts, with a `reconnecting` event and one `done`. | P2 | M | Mac | open | `rs/xs-engine/src/reconnect.rs:34` |
| XS-N38 | `xs get` takes ssh hosts only, and refuses `--progress=json`. | It takes every address a pull takes (`iroh:`, `xsh:`), and its events name the host they belong to. | P2 | M | Mac, on loopback | open | `rs/xs-engine/src/many.rs:92`, `:194` |
| XS-N39 | `xs backup`, `mv`, `pack` and `unpack` work "here and over ssh", not to `iroh:` or `xsh:`. | `backup` and `mv` work to `iroh:ID/PATH`, and the listener allows the keeper process by name. | P3 | L | Mac, on loopback; two networks need a second machine | open | `rs/xs-engine/src/backup.rs:95`; `rs/xs-helper/src/main.rs:75` |
| XS-N40 | A copy between two other hosts cannot mix `iroh:` with ssh or `s3://`, and `xsh:` needs a local end. | `xs host:src/ iroh:ID/dst/` goes through the relay that already picks a transport for each end. | P3 | M | Mac, on loopback | open | `rs/xs-engine/src/lib.rs:2808`, `:2746` |
| XS-N41 | `--plan`, `--apply` and `--confirm` work between folders and over ssh, not to `s3://`, `xs mv` or `xs backup` (FEAT-F18 left them out). | A plan for a bucket can be saved and applied, and is refused when the bucket changed. The bucket's server already counts a dry run. | P3 | M–L | Mac, with the stand-in | open | `rs/xs-engine/src/plan.rs` (`usable`); `mv.rs:226`; `backup.rs:66` |
| XS-N42 | `--immutable` refuses `s3://`: "nothing there checks what arrives". | The bucket's server checks each name against its content before it uploads, and a conditional PUT keeps it from replacing a key. | P3 | M–L | Mac, with the stand-in; real stores differ | open | `rs/xs-engine/src/lib.rs:712` |
| XS-N43 | `--gitignore` refuses a pull from `s3://`, and `--delete` there. | The bucket's `.gitignore` objects are read before the listing is filtered: the same files as from a folder. | P3 | M | Mac | open | `rs/xs-engine/src/lib.rs:715` |
| XS-N44 | `--watch` takes one source folder and refuses `--files-from` and `-R`. | It takes several sources or a list, and puts each change in its place. `--journal` has the same limit and needs ZFS to prove. | P3 | L | Mac for `--watch` | open | `rs/xs-engine/src/watch.rs:109`, `:112` |
| XS-N45 | `--notify` refuses `--watch` "which does not end". A watch that starts to fail is when a notice helps most. | One notice at the first failure and one when it works again, not one for each run. | P2 | S | Mac | open | `rs/xs-engine/src/after.rs:22` |
| XS-N46 | `--tui` refuses `--watch`. | The full-screen view stays up between runs and shows idle, the last run and the next. | P3 | M–L | Mac | open | `rs/xs-engine/src/cli.rs:654` |
| XS-N47 | `--fake-super` refuses `-A`. rsync takes the pair. | ACLs are kept in rsync's attributes, and either program restores what the other wrote. | P3 | M–L | Mac; Linux CI has `acl` | open | `rs/xs-engine/src/cli.rs:2027` |
| XS-N48 | `--dest-index` refuses `-N` and `--fileflags`. The reason given in the code applies to access times only. | The index keeps creation times and flags. `-U` stays refused. | P3 | M | Mac | open | `rs/xs-engine/src/lib.rs:2831`, `:2872` |
| XS-N49 | `xs import` works between folders on this computer only. | `xs import /Volumes/CARD nas:photos/` works, with the check for duplicates. | P3 | L | Mac, with the stand-in ssh | open | `rs/xs-engine/src/import.rs:630` |
| XS-N50 | `xs import` files a video, and a CR3 raw, under the day of the file's time, not the day it was taken. | The creation time of MP4 and MOV (`mvhd`) and CR3's metadata are read, with today's fallback. | P2 | M | Mac | open | `rs/xs-engine/src/import/taken.rs` |
| XS-N51 | `-M` passes only `--fake-super` and `--super` to the other end. | The options that can differ between ends are listed (`--log-file` and `--bwlimit` for a start), and those are passed. | P3 | S–M | Mac | open | `rs/xs-engine/src/cli.rs:620` |
| XS-N52 | `xs mv` works to or from another computer, not between two others. | `xs mv a:x b:y` copies, verifies, then removes. Or the refusal names the two steps. | P3 | L | Mac, with two stand-in hosts | open | `docs/commands.md:154` |
| XS-N53 | The config file's options apply to every copy. Settings for one host or path "are left". `xs place` already carries options per place. | Sections per host or path in the config file, or the guide points to `xs place` and this is closed. | P3 | M | Mac | open | `docs/tuning.md:239` |

## Object storage

FEAT-F12 lists only the test with a live bucket as left. These are the gaps the code shows beside it.

| ID | Story | Done when | P | Size | Needs | Status | Where |
|---|---|---|---|---|---|---|---|
| XS-N54 | Credentials for `s3://` come from static keys only: the environment or the credentials file. No `credential_process`, SSO, assumed role or instance role. | `credential_process` first, as it covers SSO through the AWS CLI. Then container and instance roles. | P2 | M | Mac, with stand-ins | open | `rs/xs-engine/src/s3.rs:4` |
| XS-N55 | A copy from one bucket to another always passes through this computer, and both buckets must take the same keys. | Within one endpoint the store copies by itself. Two endpoints or two profiles can be named. | P3 | L | Mac, with the stand-in; a live bucket to confirm | open | `rs/xs-engine/src/relay.rs:9`; `docs/features.md:69` |
| XS-N56 | A bucket keeps no hard links, xattrs, ACLs or devices. `-aH` is refused, and `xs mirror` drops them without a word. | One note says what was not kept. Later, xattrs and link groups are kept in the index. | P2 | S, then L | Mac | open | `rs/xs-engine/src/transfer/objstore.rs:36`; `rs/xs-engine/src/lib.rs:2785` |
| XS-N57 | `--journal` refuses `s3://`, "which a bucket cannot do yet". | The mark is kept in or beside `.xs-index`. | P3 | M–L | Mac with the stand-in `zfs`; proof needs a ZFS host (FEAT-F1) | open | `rs/xs-engine/src/lib.rs:724` |

## Platforms

| ID | Story | Done when | P | Size | Needs | Status | Where |
|---|---|---|---|---|---|---|---|
| XS-N58 | Writing a disk image works on Linux only. | macOS writes through `/dev/rdisk`, with the same refusals, tested on an `hdiutil` image. After XS-N19. | P2 | L | Mac; a real stick for the last check | open | `rs/xs-engine/src/disk_image.rs` |
| XS-N59 | A copy through `xs --browse` on a Mac reads and writes every byte. Only Linux has the in-kernel path. xxplorer copies this way. | A whole-file copy on APFS is a clone. | P2 | M | Mac | open | `rs/xs-browse/src/change.rs:68` |
| XS-N60 | `-N` keeps creation times from Mac to Mac only. Linux can read a file's birth time, and xs does not. | A push from Linux to a Mac keeps creation times. | P3 | M | Mac, with a Linux container as the sender | open | `rs/xs-engine/src/ffi.rs:1052` |

## Fuzzing

K27 still lacks two hours for the sender and the browse server's request loop. These decoders have no target at all.

| ID | Story | Done when | P | Size | Needs | Status | Where |
|---|---|---|---|---|---|---|---|
| XS-N61 | No fuzz target reaches `xs-access` (requests, pairing codes), `xs-blast` (UDP reports) or xsfs's wire format. Each reads what a peer sends. | A target for each, in the weekly run. XSFS-4 asks for the last one. | P2 | M each | Mac | open | `rs/fuzz/README.md:39` |
| XS-N62 | No fuzz target reaches the parser of a bucket's XML answers, or the names and headers of an HTTP download. Both read whatever a server sends. | A target for each, in the weekly run. | P2 | M each | Mac | open | `rs/xs-engine/src/s3.rs`; `rs/xs-download` |

## Code that is hard to change

| ID | Story | Done when | P | Size | Needs | Status | Where |
|---|---|---|---|---|---|---|---|
| XS-N63 | `xs-engine/src/lib.rs` is 4,029 lines: client, server, negotiation and help. `open_peer` repeats "the other end does not support X" fifteen times by hand, where `send_configuration` uses a table. | The checks are one table. Client, server and help are modules of their own. No behaviour changes. | P3 | M–L | Mac | open | `rs/xs-engine/src/lib.rs:2077`–`2195` |
| XS-N64 | `cli::parse` is one function of about 1,140 lines, and the rules for what does not go together are in ten files. | Options come from one table that also writes `--help`, the man page (XS-N21) and the page of refusals (XS-N36). | P2 | L | Mac | open | `rs/xs-engine/src/cli.rs` |
| XS-N65 | `transfer/objstore.rs` is 2,334 lines: upload, download, index and listing. | Four modules, before XS-N54 to XS-N57. | P3 | M | Mac | open | `rs/xs-engine/src/transfer/objstore.rs` |

## What the other projects need

xxbackup is not held up by xs: LIB-1 to LIB-5 are done and its interim copies are gone. What follows is what its plan, xxplorer's backlogs and xsh's still ask. Two older rows belong here as well: one session for many transfers (XDO-06.1, XDO-06.2), which xdis, xon and xq would use, and a mount of a browsed folder on a Mac (FEAT-F14), most of which is xxplorer's work.

| ID | Story | Done when | P | Size | Needs | Status | Where |
|---|---|---|---|---|---|---|---|
| XS-N75 | A copy over `iroh:` uses N0's public relays or none. xxbackup measured about 55 KB/s through them, and UX-U45 only warns. | An option and a library setting take the address of a relay of one's own, tested with a local relay and the direct path blocked. It also answers one of `mc.md` §8's questions. | P2 | M | Mac | open | `rs/xs-helper/src/lib.rs:16`; `apps/xxbackup/plan.md:2125` |
| XS-N76 | xs-blast treats more than 2 % loss as congestion and slows towards 1 Mbit/s, on a line that only loses packets. | At 100 ms and 5 % random loss it holds an agreed share of the line, and still backs off when a queue fills. | P2 | L | Mac; `netem` already runs on GitHub for xxbackup | open | `rs/xs-blast/src/send.rs:369`; `apps/xxbackup/plan.md:2155` |
| XS-N77 | On a line with delay and loss, xxbackup measured 25 MB/s over UDP, against 0.33 MB/s for ssh with CUBIC and 11 MB/s with BBR. xs itself cannot use that path: only xxbackup depends on xs-blast. See the decision below. | An option sends large files over UDP with a key agreed through ssh, and falls back to ssh. | P3 | L | Mac, with `netem` | open | `rs/xs-blast/README.md:50` |
| XS-N78 | A program that uses xs as a library still needs the `xs` program for a copy between two local folders. | `Transfer` copies between two local folders with no `xs` installed. | P2 | M–L | Mac | open | `rs/xs-engine/src/api.rs:22` |
| XS-N79 | xxplorer cannot ask a browsed server for a file's checksum. It would have to read the file over the network (its LAB-11). | The browse protocol has a request for a hash, an older server is recognised, and it is timed against reading the file. | P3 | M–L | Mac | open | `xxplorer/backlog-experimental.md:95` (from the repository's root) |
| XS-N80 | Some of xs's remote test suites run over `xsh:` in CI. xsh's first phase stays open "for the rest". | Every suite that can run remotely runs over xsh, or the reason it does not is written down. | P3 | M–L | Mac | open | `tools/xsh/backlog-daemon.md:201` (from the root) |
| XS-N81 | xxbackup's plan leaves open how xs-scan does on x86-64 and with a cold cache, which is what its budget is for. On Linux it reads with `readdir` and `fstatat`. | A million files timed warm and cold on x86-64, and a decision on `getdents64` and `statx`. | P3 | M | A runner for relative figures; xxbackup's reference PC for its budget | open | `rs/xs-scan/src/dir.rs:55`; `apps/xxbackup/plan.md:2084` |
| XS-N82 | xxplorer's DL-05 asks how xs's downloads compare with aria2. It is open: "aria2 not installed yet". | xs-download is within 5 % of aria2 in each local case, or each gap has a row. | P3 | M–L | Mac; one case names a LAN | open | `xxplorer/backlog.md:270` (from the root) |
| XS-N83 | Nothing of xs but xs-download is built for Windows. xxplorer on Windows has no copies through xs, and xsh's Windows work waits for it. FEAT-F13's port is on an old branch. | First step only: xs-wire, xs-scan and xs-browse's client build and pass their tests on a Windows runner. | P2 | L | Mac, with GitHub's Windows runner | open | `xxplorer/crates/xx-sys/src/network/xs_windows.rs:1` (from the root); `.github/workflows/xxplorer-windows.yml:42` |

## Decisions for the owner

| Question | Default or recommendation |
|---|---|
| **A second release.** Tag 0.2.0 once XS-N35's changelog exists? | Yes, after the faults and XS-N21 |
| **`legacy/`.** The README keeps the C++ engine "for one more release", and v0.1.0 already contains it. Delete it now (MONO-7)? Two documents still send readers to its option reference. | Delete it after the reference has moved |
| **Named jobs, background runs and verify** (FEAT-F17, UX-U29, FEAT-F5), asked 2026-12-26 and open in backlog.md. | Point the three rows of `features.md` to `xq`, `xt` and `xsum` with a recipe each, and close them |
| **xs-blast in xs** (XS-N77). Give it a key from an authenticated connection so xs can send large files over UDP, or say in its README that it is for xxbackup only? | xxbackup's figures speak for it on long, lossy lines. Do XS-N76 first |
| **Which refusals matter.** XS-N37 to XS-N53 are seventeen. Which have you met? | XS-N37, XS-N45 and XS-N50 first |
| **Packages** (XS-N69). Homebrew, deb and rpm now, or after the release is signed? | After |

## Still open in backlog.md

About 160 rows there are `open` or `partial`. They keep their rows and their detail in [backlog.md](backlog.md). This is a guide to what each group waits for, by what the rows themselves say. It was not checked row by row against the code.

| Waits for | Rows |
|---|---|
| A Linux lab machine, the Pi, a hard disk, NVMe or 10 GbE | Profiles and system calls: OPT-C1, OPT-C2, OPT-C7. Disk order and writeback: OPT-F1 to OPT-F3, XS-N4. Large files: OPT-B1 to OPT-B4, EXP2-B1, EXP2-B2, EX03, EX06. Memory checks: HW-H9.1, HW-H9.2, OPT-M2, OPT-M10, OPT-M12. Settings from the hardware: HW-H1.4 to HW-H14.3. Measurements: OPT-G3 to OPT-G6, OPT-§8, OPT-D3, OPT-E1 to OPT-E3, MX0 to MX2, EXP2-C1 to EXP2-C8, XS-Q1. Cryptography timings: K2, K37, K40 to K42, K46, K31. R-01 |
| A real ZFS or btrfs pool | FEAT-F1, FEAT-F4 |
| An NFS or SMB share | HW-H11.1 to HW-H11.3 |
| A live bucket | FEAT-F12 |
| The tablet, a phone and the Pi | MC2 to MC5, MC7, MC8 |
| Linux with KVM | XSFS-2 to XSFS-4 (XS-N11 here is part of gate 2) |
| The owner's keys or decision | K20, K24, K23, K26; FEAT-F6, FEAT-F7, FEAT-F15 with K15, K18, K19; OPT-M8; FEAT-F17, UX-U29, FEAT-F5 |
| Work on other branches | FEAT-F13 (Windows), HW-H1.1 to HW-H1.3, HW-H1.5, HW-H2.3, FEAT-F14, XDO-03 |
| Nothing but time: small gains or follow-ups | OPT-G2 (its row names a workflow that is gone; a version on GitHub's runners, after `xc-speed.yml`, needs no lab), OPT-M3, OPT-M4, OPT-M6, OPT-M7, EX12, EXP2-B3 to EXP2-B6, EXP2-B8, OPT-W2, OPT-W4, FEAT-F3 (one connection for a watch), XDO-06.1, XDO-06.2, UX-U14 (`--fat-names`), UX-U9 (small files), UX-U2, FEAT-F23 (delta), K27 (the browse loop), K29 (macOS, the default), K12, K25, K38, K39, K11, K34, K30, K33, K3, K13, FEAT-F10 |
| The benchmark site | BS-03 to BS-22. Nobody has taken these up |

## Found on the way, and not xs's

- **CI on `main`.** A push cancels the run before it, and the next run looks only at its own push. Of the 40 runs on `main` before this was written, 28 were cancelled. What a cancelled run would have checked is then checked on its pull request only. This is the suite's (`.github/workflows/ci.yml:23`, `:42`).
- **xxbackup's plan** still says XS-1 "waits for xs LIB-1" (`apps/xxbackup/plan.md:2643`). LIB-1 is done and its scan already uses xs-scan.
- **xq's README** says staging files through xs is not done (`tools/xq/README.md:834`). The code does it.
