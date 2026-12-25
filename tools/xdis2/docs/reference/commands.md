<!-- Made from the program by scripts/gen-docs.sh. Do not edit it by hand. -->

# Commands

Every command and option, as `xdis2 help COMMAND` prints them. The options of `xdis2` itself go before the command.

## xdis2

Queues of distributed video encodes (the rebuild of xdis)

```text
xdis2 [OPTIONS] <COMMAND>
```

| | |
|---|---|
| `--config FILE` | The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG] |
| `--db FILE` | The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB] |
| `--socket PATH` | Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock] |
| `--help-llm` | Print how to use xdis2, written for a language model |

## xdis2 plan

List what a title would make, one line per file, without adding or running anything

Guide: [Titles and names](../guides/titles.md)

```text
xdis2 plan [OPTIONS] <RECIPE|PATH>...
```

| | |
|---|---|
| `RECIPE\|PATH` | Recipe files (.toml), or video files and folders |
| `-o, --output DIR` | The folder to publish into (with files and folders) |
| `-p, --profile PROFILE` | A profile from the settings file |
| `--name NAME` | The title's name [default: the recipe's, or the first input's name] |
| `-q, --queue QUEUE` | The queue, whose profile applies when none is given [default: default] |
| `--json` | One JSON object per file |
| `--estimate` | Encode a few samples on the fleet, and say how large the files will be |

## xdis2 setup

Set xdis2 up on this machine and others, with a few questions

Guide: [Machines](../guides/machines.md)

```text
xdis2 setup [OPTIONS] [MACHINES]...
```

| | |
|---|---|
| `--yes` | Take the proposed answer to every question, and add only the machines named here |
| `MACHINES` | Machines to add, as ssh knows them [default: asks] |

## xdis2 compare

Encode samples of a file with several settings, to choose one

Guide: [Quality, size and picture](../guides/quality.md)

```text
xdis2 compare [OPTIONS] <FILE>
```

| | |
|---|---|
| `FILE` | The video file to take samples from |
| `--crf N,N` | The qualities to try; lower is better and larger [default: the profile's, and 6 each way] |
| `--film-grain N,N` | The amounts of film grain to try [default: the profile's] |
| `-p, --profile PROFILE` | The profile that everything else comes from |
| `-q, --queue QUEUE` | The queue, whose profile applies when none is given [default: default] |
| `-o, --output DIR` | The folder for the samples to look at [default: the file's name with -compare, here] |
| `--seconds SECONDS` | The length of each sample in seconds [default: 10] |
| `--save PROFILE` | Ask which one is best, and write it into this profile of the settings file |
| `--json` | One JSON object per setting |

## xdis2 names

Find out which episodes the files of a disc are, and write a recipe that names them

Guide: [Titles and names](../guides/titles.md)

```text
xdis2 names [OPTIONS] --show <NAME> --season <N> --output <DIR> <PATH>...
```

| | |
|---|---|
| `PATH` | The files of the season, or the folders of its discs, in the discs' order |
| `--show NAME` | The show's name. It is sent to TVmaze (tvmaze.com) to get the season's episodes. A number is a show's number there, for one that the name does not find |
| `--season N` | The season on the discs |
| `--from N` | The first episode on the discs [default: 1] |
| `-o, --output DIR` | The folder that the recipe publishes into |
| `-p, --profile PROFILE` | The profile that the recipe names |
| `--recipe FILE` | The recipe to write [default: the show and the season, here] |
| `--yes` | Write the recipe without asking |
| `--database URL` | Another server with TVmaze's API [default: https://api.tvmaze.com] |

## xdis2 add

Plan and submit every file of a title to xq

Guide: [Titles and names](../guides/titles.md)

```text
xdis2 add [OPTIONS] <RECIPE|PATH>...
```

| | |
|---|---|
| `RECIPE\|PATH` | Recipe files (.toml), or video files and folders |
| `-o, --output DIR` | The folder to publish into (with files and folders) |
| `-p, --profile PROFILE` | A profile from the settings file |
| `--name NAME` | The title's name [default: the recipe's, or the first input's name] |
| `-q, --queue QUEUE` | The queue, whose profile applies when none is given [default: default] |
| `--json` | One JSON object per file |
| `--vmaf SCORE` | Find the CRF of each title from samples, so that they reach this score. One CRF goes for all of its files |
| `--max-size SIZE` | Take a higher CRF than --vmaf needs when a file would be larger, such as 2G |
| `--replace` | Encode files that xdis2 published once more, with other settings. The new file takes the old one's name when it is done and checked, and the old one goes to the trash |
| `--keep-old DIR` | The folder for the old files, instead of the trash |
| `--priority PRIORITY` | xq job priority within the group |
| `--after JOB` | Wait for these xq job references to succeed |
| `--at TIME` | Wait until this time or delay (xq --at syntax) |

## xdis2 watch

Queue new files in the folders of the settings file as they arrive

Guide: [Queues and watch folders](../guides/queues.md)

```text
xdis2 watch [OPTIONS]
```

| | |
|---|---|
| `--once` | Look once and end, such as from a timer |
| `--every TIME` | How often to look [default: 1m] |
| `--settle TIME` | How long a file must stay the same before it is queued [default: 2m] |

## xdis2 migrate

Turn a legacy runner's job.json into a recipe of the episodes it has not published

```text
xdis2 migrate [OPTIONS] <JOB.JSON>
```

| | |
|---|---|
| `JOB.JSON` | The runner's resolved recipe, beside its runner.py |
| `-o, --output FILE` | Write the recipe here instead of to stdout. An existing file is not replaced |

## xdis2 queue

Show queues or change their policies

Guide: [Queues and watch folders](../guides/queues.md)

```text
xdis2 queue [OPTIONS] [COMMAND]
```

| | |
|---|---|
| `--json` | Output JSON |

### xdis2 queue show

List jobs in a queue, grouped by title

```text
xdis2 queue show [OPTIONS] <NAME>
```

| | |
|---|---|
| `NAME` | The queue |
| `--json` | Output JSON |

### xdis2 queue new

Set up a queue with its initial policy

```text
xdis2 queue new [OPTIONS] <NAME>
```

| | |
|---|---|
| `NAME` | The queue |
| `--priority PRIORITY` | Priority relative to other queues |
| `--weight WEIGHT` | Fleet share among queues of the same priority |
| `--open OPEN` | Simultaneously open jobs |
| `--prepare-ahead PREPARE_AHEAD` | Queued jobs to stage and index ahead of starting |
| `--hosts HOSTS` | Comma-separated host names or 'all' |
| `--profile PROFILE` | Default profile for new jobs |
| `--json` | Output JSON |

### xdis2 queue set

Update a queue's policy with one or more KEY=VALUE settings.

KEY is one of:

```text
  priority=N        the higher one always goes first
  weight=N          the share among queues of the same priority
  open=N            how many of its files are in progress at once
  prepare_ahead=N   how many more are prepared before their turn
  hosts=A,B         the machines it may use, or all
  profile=NAME      the settings for files added later; empty for none
```

```text
xdis2 queue set [OPTIONS] <NAME> <KEY=VALUE>...
```

| | |
|---|---|
| `NAME` | The queue |
| `KEY=VALUE` | Settings from the list above |
| `--json` | Output JSON |

### xdis2 queue rm

Remove an unused queue and its xq group

```text
xdis2 queue rm [OPTIONS] <NAME>
```

| | |
|---|---|
| `NAME` | The queue |
| `--json` | Output JSON |

### xdis2 queue pause

Pause the group's starts and fleet dispatch

```text
xdis2 queue pause [OPTIONS] <NAME>
```

| | |
|---|---|
| `NAME` | The queue |
| `--json` | Output JSON |

### xdis2 queue resume

Resume the group's starts and fleet dispatch

```text
xdis2 queue resume [OPTIONS] <NAME>
```

| | |
|---|---|
| `NAME` | The queue |
| `--json` | Output JSON |

## xdis2 events

Follow coordinator snapshots and ordered events

Guide: [Events for scripts](events.md)

```text
xdis2 events [OPTIONS]
```

| | |
|---|---|
| `--json` | Write one JSON object per event, starting with a snapshot |
| `--since SEQ` | Replay retained events after this sequence |

## xdis2 monitor

Watch the queues, encodes and worker hosts in one terminal

Guide: [The monitor](../guides/monitor.md)

```text
xdis2 monitor [OPTIONS]
```

| | |
|---|---|
| `--on ON` | Read the event stream on a host from hosts.toml |
| `--replay FILE` | Present the latest recorded monitor state from an NDJSON file |
| `--kiosk` | Hide the control bar and keep the display up during reconnects |
| `--theme THEME` | Colors for progress bars and the fleet panes One of `legacy`, `gradient`. [default: legacy] |

## xdis2 job

Jobs: one source file to one published file

Guide: [Queues and watch folders](../guides/queues.md)

```text
xdis2 job [OPTIONS] <COMMAND>
```

### xdis2 job add

Add a title's files as jobs, in order. Files already added are found, not added again

```text
xdis2 job add [OPTIONS] <RECIPE|PATH>...
```

| | |
|---|---|
| `RECIPE\|PATH` | Recipe files (.toml), or video files and folders |
| `-o, --output DIR` | The folder to publish into (with files and folders) |
| `-p, --profile PROFILE` | A profile from the settings file |
| `--name NAME` | The title's name [default: the recipe's, or the first input's name] |
| `-q, --queue QUEUE` | The queue, whose profile applies when none is given [default: default] |
| `--json` | One JSON object per file |
| `--vmaf SCORE` | Find the CRF of each title from samples, so that they reach this score. One CRF goes for all of its files |
| `--max-size SIZE` | Take a higher CRF than --vmaf needs when a file would be larger, such as 2G |
| `--replace` | Encode files that xdis2 published once more, with other settings. The new file takes the old one's name when it is done and checked, and the old one goes to the trash |
| `--keep-old DIR` | The folder for the old files, instead of the trash |

### xdis2 job list

List jobs

```text
xdis2 job list [OPTIONS]
```

| | |
|---|---|
| `--json` | Output JSON |

### xdis2 job show

Everything about one job: its spec, its tasks and where its output goes

```text
xdis2 job show [OPTIONS] <JOB>
```

| | |
|---|---|
| `JOB` | The job's number, as `xdis2 job list` shows it |
| `--json` | Output JSON |

### xdis2 job doubts

Subtitle lines that the readers are not sure of

Guide: [Subtitles](../guides/subtitles.md)

```text
xdis2 job doubts [OPTIONS] <JOB>
```

| | |
|---|---|
| `JOB` | The job's number, as `xdis2 job list` shows it |
| `--html` | A web page with the picture of each line, on standard output |
| `--json` | One JSON object per line, with its picture |

### xdis2 job correct

Put a subtitle line right. It is used whenever the file's subtitles are read again

Guide: [Subtitles](../guides/subtitles.md)

```text
xdis2 job correct [OPTIONS] <JOB> <TIME> <ROW>...
```

| | |
|---|---|
| `JOB` | The job's number, as `xdis2 job list` shows it |
| `TIME` | When the subtitle starts, as `job doubts` says it, such as 0:12:03.5 |
| `ROW` | Its text, one argument for each row. An empty one removes the subtitle |
| `--track N` | The subtitle track, when more than one was read |

### xdis2 job run

Attach to an encode on the fleet, starting the coordinator if needed

```text
xdis2 job run [OPTIONS] <JOB>
```

| | |
|---|---|
| `JOB` | The job's number, as `xdis2 job list` shows it |
| `--local` | Run the original single-host pipeline without a fleet daemon |
| `--slots SLOTS` | Chunks encoded at once here [default: 2] |
| `--min-free-mib MIB` | Start no chunk while free memory would fall below this [default: 2048] |
| `--scratch DIR` | Scratch folder [default: [fleet] coordinator_scratch, else ~/.cache/xcalibur/xdis2] |
| `--every EVERY` | Seconds between status lines while encoding [default: 15] |
| `--progress PROGRESS` | Write structured progress to stderr One of `text`, `json`. |

### xdis2 job stop

Stop an encode on the fleet and keep its checked chunks

```text
xdis2 job stop [OPTIONS] <JOB>
```

| | |
|---|---|
| `JOB` | The job's number, as `xdis2 job list` shows it |

### xdis2 job rename

Change an unpublished job's output filename and keep its checked chunks

```text
xdis2 job rename [OPTIONS] <JOB> <NAME>
```

| | |
|---|---|
| `JOB` | The job's number, as `xdis2 job list` shows it |
| `NAME` | The new file name, which ends in .mkv |

### xdis2 job pause

Pause an active job through xq

```text
xdis2 job pause [OPTIONS] <JOB>
```

| | |
|---|---|
| `JOB` | The job's number, as `xdis2 job list` shows it |

### xdis2 job resume

Resume a paused job through xq

```text
xdis2 job resume [OPTIONS] <JOB>
```

| | |
|---|---|
| `JOB` | The job's number, as `xdis2 job list` shows it |

### xdis2 job retry

Retry a finished xq job with its checked chunks

```text
xdis2 job retry [OPTIONS] <JOB>
```

| | |
|---|---|
| `JOB` | The job's number, as `xdis2 job list` shows it |

### xdis2 job move

Change a queued job's start order in xq

```text
xdis2 job move [OPTIONS] <JOB>
```

| | |
|---|---|
| `JOB` | The job's number, as `xdis2 job list` shows it |
| `--before JOB` | Start it before this job |
| `--after JOB` | Start it after this job |

### xdis2 job log

Print the saved output from this job's xq client

```text
xdis2 job log [OPTIONS] <JOB>
```

| | |
|---|---|
| `JOB` | The job's number, as `xdis2 job list` shows it |
| `-n, --lines LINES` | How many lines, counted from the end [default: 80] |

## xdis2 runtime

The runtime bundle: the tools an encode needs, the same on every host

Guide: [Install](../install.md#2-install-the-runtime)

```text
xdis2 runtime [OPTIONS] <COMMAND>
```

### xdis2 runtime build

Build and install the runtime from pinned inputs

```text
xdis2 runtime build [OPTIONS]
```

| | |
|---|---|
| `--from DIR` | Reference runtime [default: ~/.local/share/xdis-war] |
| `--python DIR` | CPython 3.12 install [default: the reference OCR venv's interpreter] |
| `--pins FILE` | The input checksums [default: the reference runtime's checked-in pins] |
| `--to DIR` | The bundle [default: [tools] runtime, else ~/.local/share/xdis-runtime] |

### xdis2 runtime pin

Write the checksums for a new set of runtime inputs to stdout

```text
xdis2 runtime pin [OPTIONS]
```

| | |
|---|---|
| `--from DIR` | Reference runtime [default: ~/.local/share/xdis-war] |
| `--python DIR` | CPython 3.12 install [default: the reference OCR venv's interpreter] |

### xdis2 runtime push

Transfer, verify and activate a built runtime on a fleet host

```text
xdis2 runtime push [OPTIONS] <HOST>
```

| | |
|---|---|
| `HOST` | The machine, as hosts.toml names it |
| `--from DIR` | The installed runtime to send [default: [tools] runtime, else ~/.local/share/xdis-runtime] |
| `--to DIR` | Destination on the host [default: its runtime in hosts.toml, else ~/.local/share/xdis-runtime] |

### xdis2 runtime manifest

Hash every file of the bundle: the bundle's fingerprint, compared across hosts

```text
xdis2 runtime manifest [OPTIONS] [DIR]
```

| | |
|---|---|
| `DIR` | The bundle [default: [tools] runtime, else ~/.local/share/xdis-runtime] |
| `--json` | Output JSON |

## xdis2 agent

Start a fleet agent session over standard input and output

```text
xdis2 agent [OPTIONS] --stdio
```

| | |
|---|---|
| `--stdio` | Speak the versioned agent protocol on stdin and stdout |
| `--scratch DIR` | Scratch directory [default: [fleet] coordinator_scratch, else ~/.cache/xcalibur/xdis2] |
| `--host HOST` | Host name used by the fleet [default: this machine's hostname] |
| `--runtime-dir DIR` | Installed bundle to use for this agent session |

## xdis2 daemon

Run the per-user fleet coordinator in the foreground

```text
xdis2 daemon [OPTIONS]
```

| | |
|---|---|
| `--slots SLOTS` | The local agent's initial chunk slots [default: 2] |
| `--min-free-mib MIN_FREE_MIB` | The local agent's minimum free memory in MiB [default: 2048] |
| `--scratch SCRATCH` | Coordinator scratch directory |

## xdis2 fleet

Inspect or adjust the live fleet

Guide: [Use a machine while it encodes](../guides/limits.md)

```text
xdis2 fleet [OPTIONS] [COMMAND]
```

| | |
|---|---|
| `--json` | Print JSON: the fleet, or the settings before and after a change |

### xdis2 fleet slots

Change each named host's chunk slot target, as HOST=N

Guide: [Use a machine while it encodes](../guides/limits.md)

```text
xdis2 fleet slots [OPTIONS] <HOST=N>...
```

| | |
|---|---|
| `HOST=N` | Machines with their numbers, such as workstation1=4 |
| `--now` | Give back the chunks that have done the least, instead of waiting for them |
| `--for TIME` | Go back to the earlier value after this time (such as 2h) |
| `--until WHEN` | Go back to the earlier value at this time (such as 18:00 or "tomorrow 09:00") |
| `--json` | Print JSON: the fleet, or the settings before and after a change |

### xdis2 fleet set

Change settings of one or more hosts, or of `all`: HOST... SETTING=VALUE.... Every value is
checked for every host before anything changes.

SETTING is one of:

```text
  slots=N           chunks at a time, 0 to 32
  min-free=6G       memory to keep free
  cores=N           cores that tasks may use, for running ones too; also -2 (all but two),
                    leave-threads=4, fast, slow or all
  cpu=50%           the most that all tasks together use of the processor
  yield=on|off      run tasks at the lowest priority, so that other programs go first
  staging=pieces|whole
  bandwidth=50M     the most that copies to the host take a second, and those from it; or off
```

Guide: [Use a machine while it encodes](../guides/limits.md)

```text
xdis2 fleet set [OPTIONS] <HOST|SETTING=VALUE>...
```

| | |
|---|---|
| `HOST\|SETTING=VALUE` | Machines, or `all`, and then settings from the list above |
| `--now` | Give chunks back until the new slots and min-free fit, instead of waiting |
| `--for TIME` | Go back to the earlier value after this time (such as 2h) |
| `--until WHEN` | Go back to the earlier value at this time (such as 18:00 or "tomorrow 09:00") |
| `--json` | Print JSON: the fleet, or the settings before and after a change |

### xdis2 fleet pause

Freeze every task on the hosts at once. They keep their memory and their place, and `resume` continues them at the same frame

Guide: [Use a machine while it encodes](../guides/limits.md)

```text
xdis2 fleet pause [OPTIONS] <HOST>...
```

| | |
|---|---|
| `HOST` | The hosts, or `all` |
| `--give-back TIME` | After this time, give the paused chunks to other hosts (such as 30m) |
| `--for TIME` | Go back to the earlier value after this time (such as 2h) |
| `--until WHEN` | Go back to the earlier value at this time (such as 18:00 or "tomorrow 09:00") |
| `--json` | Print JSON: the fleet, or the settings before and after a change |

### xdis2 fleet drain

Stop assigning work to the hosts as their current tasks finish

Guide: [Use a machine while it encodes](../guides/limits.md)

```text
xdis2 fleet drain [OPTIONS] <HOST>...
```

| | |
|---|---|
| `HOST` | The hosts, or `all` |
| `--for TIME` | Go back to the earlier value after this time (such as 2h) |
| `--until WHEN` | Go back to the earlier value at this time (such as 18:00 or "tomorrow 09:00") |
| `--json` | Print JSON: the fleet, or the settings before and after a change |

### xdis2 fleet resume

End a pause or drain: the hosts continue and take new tasks again

Guide: [Use a machine while it encodes](../guides/limits.md)

```text
xdis2 fleet resume [OPTIONS] <HOST>...
```

| | |
|---|---|
| `HOST` | The hosts, or `all` |
| `--json` | Print JSON: the fleet, or the settings before and after a change |

### xdis2 fleet reload

Read hosts.toml and xdis2.toml again. The coordinator also does so by itself a moment after they change

Guide: [Machines](../guides/machines.md)

```text
xdis2 fleet reload [OPTIONS]
```

| | |
|---|---|
| `--json` | Print JSON: the fleet, or the settings before and after a change |

### xdis2 fleet add

Bring a new machine from "ssh works" to its first chunk: check it, copy the program and the runtime, encode two seconds there, and then add it to hosts.toml

Guide: [Machines](../guides/machines.md)

```text
xdis2 fleet add [OPTIONS] [NAME]
```

| | |
|---|---|
| `NAME` | Its name in the fleet, and in hosts.toml [default: list the machines there that could be added] |
| `--ssh DEST` | The ssh destination [default: the one in hosts.toml, else the name] |
| `--slots SLOTS` | Chunks at a time [default: from its processor and memory] |
| `--min-free SIZE` | Memory to keep free, such as 6G [default: an eighth of it, 2 to 8 GiB] |
| `--scratch DIR` | The folder for sources and chunks [default: ~/.cache, or its largest disk if that is small] |
| `--agent PATH` | The xdis2 that is installed there, for a machine of another platform [default: this one is copied to ~/.local/bin/xdis2] |
| `--json` | Print JSON: the fleet, or the settings before and after a change |

### xdis2 fleet upgrade

Copy this xdis2, and the runtime if it changed, to the machines, one after another. Chunks that run carry on under the old program

Guide: [Machines](../guides/machines.md)

```text
xdis2 fleet upgrade [OPTIONS] [HOSTS]...
```

| | |
|---|---|
| `HOSTS` | The machines [default: all whose program hosts.toml names] |
| `--rollback` | Go back to the program of before the last upgrade |
| `--from PROGRAM` | The program to install, for machines of another platform [default: this xdis2] |
| `--json` | Print JSON: the fleet, or the settings before and after a change |

### xdis2 fleet remove

Take a machine out of the fleet and out of hosts.toml. Its running chunks finish first, and then what xdis2 made there is deleted

Guide: [Machines](../guides/machines.md)

```text
xdis2 fleet remove [OPTIONS] <HOST>
```

| | |
|---|---|
| `HOST` | The machine, as hosts.toml names it |
| `--now` | Stop its chunks and give them to other machines, instead of waiting for them |
| `--keep-files` | Leave sources, chunks and scripts where they are |
| `--json` | Print JSON: the fleet, or the settings before and after a change |

### xdis2 fleet tune

Try several numbers of slots during a real encode, and say which is fastest. Nothing is changed for good without --apply

Guide: [Use a machine while it encodes](../guides/limits.md)

```text
xdis2 fleet tune [OPTIONS] <HOST>
```

| | |
|---|---|
| `HOST` | The machine. It must be encoding, with enough chunks left |
| `--slots N,...` | The numbers to try, such as 2,3,4 [default: the present number, one fewer and one more] |
| `--for TIME` | How long to measure each number [default: 3m] |
| `--settle TIME` | How long the encodes must have run together before the measurement starts [default: 30s] |
| `--patience TIME` | Stop when a number cannot be measured in this time [default: 45m] |
| `--apply` | Set the recommended number, as `fleet slots` does |
| `--json` | Print JSON: the fleet, or the settings before and after a change |

### xdis2 fleet reset

Drop the live changes made with `set` and `slots`: the values in hosts.toml count again

Guide: [Use a machine while it encodes](../guides/limits.md)

```text
xdis2 fleet reset [OPTIONS] <HOST>...
```

| | |
|---|---|
| `HOST` | The hosts, or `all` |
| `--json` | Print JSON: the fleet, or the settings before and after a change |

## xdis2 doctor

Check hosts, transfers and a two-second test encode

Guide: [When something is wrong](../troubleshooting.md#doctor-says-failed)

```text
xdis2 doctor [OPTIONS] [HOSTS]...
```

| | |
|---|---|
| `HOSTS` | Fleet host names [default: all] |
| `--json` | Report checks as JSON |
| `--scratch DIR` | Coordinator scratch directory |

## xdis2 verify

Check that published files are still there and unchanged

Guide: [Finished files](../guides/library.md)

```text
xdis2 verify [OPTIONS] [TITLE|JOB]...
```

| | |
|---|---|
| `TITLE\|JOB` | Titles or job numbers [default: everything that was published] |
| `--decode` | Also play each file through, on this machine and every worker |
| `--json` | One JSON object per file, also for the files that are fine |

## xdis2 redo

Make a part of published files again, without encoding them

Guide: [Subtitles](../guides/subtitles.md)

```text
xdis2 redo [OPTIONS] <COMMAND>
```

### xdis2 redo subtitles

Read the picture subtitles of published files again and replace only those tracks. The picture and the sound are copied from the published file

```text
xdis2 redo subtitles [OPTIONS] <TITLE|JOB>...
```

| | |
|---|---|
| `TITLE\|JOB` | Titles or job numbers |
| `--keep-old DIR` | The folder for the old files, instead of the trash |
| `--no-xq` | Only record the jobs, without xq; `xdis2 job run` starts them |
| `--json` | One JSON object per file |

## xdis2 report

What a title took: sizes, hours, each machine's share, retries and energy

Guide: [Finished files](../guides/library.md)

```text
xdis2 report [OPTIONS] [TITLE]
```

| | |
|---|---|
| `TITLE` | The title, as `xdis2 queue` shows it |
| `--speed` | How fast each machine was week by week, and what changed on it |
| `--weeks N` | How many weeks to look back with --speed [default: 12] |
| `--price PRICE` | What a kilowatt hour costs, for the price of the energy |
| `--json` | Write one JSON object |
| `--html` | Write a page to open in a browser |

## xdis2 ledger

Copies of the ledger, which knows every job and published file

Guide: [The coordinator](../guides/coordinator.md)

```text
xdis2 ledger [OPTIONS] <COMMAND>
```

### xdis2 ledger backup

Copy the ledger now. The coordinator does this once a day

```text
xdis2 ledger backup [OPTIONS]
```

### xdis2 ledger list

List the copies, the newest first

```text
xdis2 ledger list [OPTIONS]
```

### xdis2 ledger restore

Put a copy in the ledger's place, and find the files that were published after it.

Stop the coordinator first. The ledger that is replaced is kept beside the new one.

```text
xdis2 ledger restore [OPTIONS] [COPY]
```

| | |
|---|---|
| `COPY` | The copy [default: the newest] |

## xdis2 coordinator

Move the coordinator to another machine

Guide: [The coordinator](../guides/coordinator.md)

```text
xdis2 coordinator [OPTIONS] <COMMAND>
```

### xdis2 coordinator move

Hand the ledger, the queue and the checked chunks to another machine of the fleet.

Running chunks go on. The other machine must see the sources and the output folders under the same paths, and have its own hosts.toml and xdis2.toml.

```text
xdis2 coordinator move [OPTIONS] <HOST>
```

| | |
|---|---|
| `HOST` | A machine from hosts.toml |
| `--check` | Only say whether it could move, and what would be different |

### xdis2 coordinator keep

Stay the coordinator after a move that did not finish

```text
xdis2 coordinator keep [OPTIONS]
```

| | |
|---|---|
| `--force` | Also when the other machine does not answer. If it has the ledger, two coordinators would use the same machines |

## xdis2 service

Install systemd user units for socket activation

Guide: [The coordinator](../guides/coordinator.md)

```text
xdis2 service [OPTIONS] <COMMAND>
```

### xdis2 service install

Install and enable socket activation for this user's fleet coordinator, and `xdis2 watch` when the settings file has folders to watch

```text
xdis2 service install [OPTIONS]
```

---

[All pages](../README.md)
