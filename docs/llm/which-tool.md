# Which tool?

Find the task, then read that tool's page. "Not" names the tool that looks right but isn't. When
the classic tool is already installed and the job is small, use the classic tool.

## Copy or move files

| Task | Use | Not |
|---|---|---|
| Copy or sync a folder, here or over ssh | `xs -a SRC/ DST/` | `xsend`: it needs someone at the other end |
| Make a folder identical to another, deleting extras | `xs mirror SRC/ DST/` | `xs --delete`, which has fewer guards |
| Keep dated backups | `xs backup SRC/ DST/` | `xxbackup`: its format can still change |
| Move files and check the copy first | `xs mv SRC DST/` | |
| Fetch the same path from many machines | `xs get HOST:PATH... FOLDER` | |
| Send one small script to many machines and run it | `xon HOSTS --put FILE -- ./FILE` | |
| Send a file to a person without ssh access | `xsend`, with a person at both ends | `xs`: it needs ssh |
| Download a large file and check its hash | `xs --checksum=sha256:HEX URL DIR/` | |
| Copy one or two local files | `cp` | |

## Archives

| Task | Use | Not |
|---|---|---|
| Create, list, test or extract an archive | `xc` | `xct`, unless you need tar's exact options |
| Run an existing script that calls GNU tar | `tar` | `xct`: it is a preview |
| Put a folder into an archive on another machine, or unpack one from there | `xs pack SRC HOST:FILE.tar.zst`, `xs unpack HOST:FILE.tar.zst FOLDER` | `xc create - \| ssh`, which leaves a cut archive when the connection drops |
| Read one file from an archive | `xc cat ARCHIVE MEMBER` | Extracting everything |
| Compress a single file | `xc compress FILE` | `xc create`, which wraps it in an archive |
| Back up a folder that changes, again and again | `xs backup` | A new archive each time |

## Compare and check

| Task | Use | Not |
|---|---|---|
| List what differs between two folders | `xs diff A/ B/` | |
| Prove that two trees have the same contents, also over ssh | `xsum diff A/ HOST:/B/` | `xs diff`: by default it trusts size and time |
| Record hashes now and check them later | `xsum -r DIR > FILE`, then `xsum -c FILE --root DIR` | |
| Check an archive for damage | `xc test ARCHIVE` | |
| Hash one file against a published SHA-256 | `sha256sum`, or `shasum -a 256` on macOS | |

## Run something later, or in the background

| Task | Use | Not |
|---|---|---|
| Run a long command that outlives this shell, and read its output later | `xq COMMAND` | `xt`: without `--detach` it stays in the foreground |
| Run several jobs in order | `xq --after JOB COMMAND` | |
| Run a command at a time of day | `xq --at 02:00 COMMAND` | |
| The same, without `xq` | `xt --detach 02:00 -- COMMAND` | |
| Limit how long a command may take | `xt -k 10m -- COMMAND`, or `timeout`, which macOS lacks | |
| Repeat a command a few times, or until it succeeds | `xt every 5s --count 10 --exit-on-success -- COMMAND` | `xt every` without a limit: it never ends |
| Run a command when files change | `xt on DIR --count 1 -- COMMAND` | |
| Keep a server running | `xq start NAME -- COMMAND` | `xq COMMAND`: it holds up the queue |

Two ways to hang on `xt`: `xt 9h -- COMMAND` holds your shell for 9 hours, and `xt on DIR` waits for a change. Add
`--detach` for a long wait, and `--count` to a repeat. [Without a terminal](no-terminal.md) lists the others.

## Use other machines

| Task | Use | Not |
|---|---|---|
| Run one command on one machine | `ssh HOST COMMAND` | |
| Run the same command on several, and compare the output | `xon HOSTS -- COMMAND` | `xd`: that is one command for each *file* |
| Check which version of a tool each machine has | `xon HOSTS --check TOOL` | |
| Run one queued job on another machine | `xq --on HOST COMMAND` | |
| Run a command on each of many files, over several machines | `xd PATTERN -x COMMAND {}`. It needs `fd` | |
| The same for hundreds of files or many hours, resumable | `xdis run command --job FILE` | `xd`, unless a rerun from the start is fine |
| Convert comic archives to AVIF | `xdis run comics-avif` | |
| Encode one video over several machines | `xdis av1 --host HOST` | `xdis2`, unless it is asked for by name |
| Run a command on each of many files on this machine | `fd -x`, `xargs -P`, or `xq --each GLOB COMMAND {}` | `xdis` |

## See what a machine is doing

| Task | Use | Not |
|---|---|---|
| Find what fills a disk | `du`, or `xdu -o FILE DIR` for a scan as JSON | `xdu DIR`: it needs a terminal |
| Find what uses the processor or memory | `xtop --json`, or `ps` | `xtop` without `--json`: it needs a terminal |
| Find which program uses the network | `xnet --json` | |
| Measure how fast the link to a machine is | `xnet test HOST` | Copying a file: the disks count too |
| Find where packets get lost | `xnet path HOST` on Linux, otherwise `traceroute` | |
| Search the output of queued jobs | `xq grep PATTERN` | |
