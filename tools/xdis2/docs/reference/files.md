# Files, variables and exit codes

## On the coordinator

These are the usual places. When you have set `XDG_CONFIG_HOME`, `XDG_STATE_HOME`, `XDG_CACHE_HOME` or `XDG_DATA_HOME`,
they take the place of `~/.config`, `~/.local/state`, `~/.cache` and `~/.local/share`.

| Path | What it is | May it be deleted? |
|---|---|---|
| `~/.config/xcalibur/xdis2.toml` | [Your settings](xdis2-toml.md) | It is yours |
| `~/.config/xcalibur/hosts.toml` | [Your machines](hosts-toml.md) | It is yours |
| `~/.config/xcalibur/xq.toml` | The settings of [xq](../../../xq/README.md), the job queue | It is yours |
| `~/.local/state/xcalibur/xdis2/fleet.db` | **The ledger.** It knows every job, chunk and finished file | No. With it go the queue and the proof of what xdis2 made |
| `…/xdis2/fleet.db-wal`, `fleet.db-shm` | A part of the ledger while it is in use | No |
| `…/xdis2/backups/` | The last 7 daily copies of the ledger, and `receipts.jsonl`, a line for each finished file | Better not. `backup` in `[fleet]` names another folder |
| `…/xdis2/fleet.db.replaced-…` | The ledger that `ledger restore` replaced | Yes, once the restored one is right |
| `…/xdis2/subtitles/` | What the readers saw in picture subtitles, and your corrections | Your corrections go with it |
| `~/.cache/xcalibur/xdis2/probes/` | What xdis2 learned about your sources | Yes |
| `$XDG_RUNTIME_DIR/xcalibur/xdis2.sock` | The coordinator's socket, for you alone | While no coordinator runs |
| `~/.config/systemd/user/xdis2.socket`, `xdis2.service`, `xdis2-watch.service` | Made by `xdis2 service install` | After you have disabled them |
| `~/.local/bin/xdis2`, `xq` | The programs, where you installed them | |

**In the output folder**, a file that is being published is called `.NAME.xdis2-part` until it is complete and checked.
The next start of the coordinator finishes or removes one that a power cut left. On a disk without hard links, such as
ExFAT, there is also an empty file with the final name for a moment.

An old file that `--replace` takes the place of goes to your trash, or to the folder of `--keep-old`.

## On every machine

The scratch folder is `scratch` in [hosts.toml](hosts-toml.md#hostxdis), and on the coordinator `coordinator_scratch`.
xdis2 keeps everything in a folder `xdis2` inside it:

| Path | What it is | May it be deleted? |
|---|---|---|
| `xdis2/jobs/` | Chunks, audio and subtitles of unfinished episodes | No. What is there is encoded again |
| `xdis2/pieces/` | The parts of sources that belong to its chunks | xdis2 does it when a chunk is done |
| `xdis2/sources/` | Copies of whole sources, and their indexes | xdis2 does it when room runs out |
| `xdis2/source-uploads/`, `incoming/`, `mux-uploads/`, `moving/` | Copies that are on their way | No, while the fleet works |
| `xdis2/agent/` | What runs there now | No |
| `xdis2/bin/` | Programs that the coordinator sent to a worker without an `agent` line | No, while the fleet works |
| `xdis2/runtime/` | The scripts and fonts of this version | They are written again |

Outside of the scratch folder:

| Path | What it is |
|---|---|
| `~/.local/share/xdis-runtime` | **The runtime:** FFmpeg, SVT-AV1, the filters and the subtitle reader. A link to one of the versions beside it, in `.xdis-runtime.versions` |
| `~/.local/bin/xdis2` and `xdis2.previous` | The program, and the one before the last `fleet upgrade` |

`xdis2 fleet remove workstation1` deletes what xdis2 made in the scratch folder of a worker.

## Environment variables

| Variable | Meaning |
|---|---|
| `XCAL_XDIS2_CONFIG` | The settings file, as `--config` |
| `XCAL_XDIS2_DB` | The ledger, as `--db` |
| `XCAL_XDIS2_SOCKET` | The coordinator's socket, as `--socket` |
| `XCAL_XDIS2_XQ` | The `xq` program to use |
| `XCAL_HOSTS` | The file with the machines, in place of `hosts.toml` |
| `XCAL_COLORS`, `XCAL_XDIS2_COLORS` | Colours of the monitor, for all tools of the suite or for this one |

An option on the command line wins over its variable. A variable of your terminal does not reach a coordinator that
systemd starts; `xdis2 service install` writes the paths that count at that moment into the service.

## Exit codes

| Code | Meaning | For example |
|---|---|---|
| 0 | Everything was done | |
| 1 | Something failed; the message says what | `doctor` found a fault, `verify` a changed file, `plan` a file that cannot be encoded, an encode failed, or `add` found an episode that failed before and is not queued |
| 2 | The command line is wrong | An option that does not exist |
| 3 | Refused, so that nothing is lost | The output has a file that xdis2 did not make |
| 20 | Interrupted | You pressed Ctrl-C |
| 65 | A source cannot be encoded | `add` refused a file. Nothing was queued |
| 66 | Not found | A file, folder or job number that does not exist, or a folder without videos |
| 69 | A tool is not the right one | `job run --local` with another FFmpeg than the episode was planned with |
| 75 | Try again later | The coordinator does not answer |

`queue` still lists what the ledger knows when xq does not run, and exits with 0. It says so on standard error, and
`queue --json` has `"xq_available": false`.

---

[All pages](../README.md)
