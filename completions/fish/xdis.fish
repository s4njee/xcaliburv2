# Print an optspec for argparse to handle cmd's options that are independent of any subcommand.
function __fish_xdis_global_optspecs
    string join \n config= db= v/verbose help-llm h/help V/version
end

function __fish_xdis_needs_command
    # Figure out if the current invocation already has a command.
    set -l cmd (commandline -opc)
    set -e cmd[1]
    argparse -s (__fish_xdis_global_optspecs) -- $cmd 2>/dev/null
    or return
    if set -q argv[1]
        # Also print the command, so this can be used to figure out what it is.
        echo $argv[1]
        return 1
    end
    return 0
end

function __fish_xdis_using_subcommand
    set -l cmd (__fish_xdis_needs_command)
    test -z "$cmd"
    and return 1
    contains -- $cmd[1] $argv
end

complete -c xdis -n "__fish_xdis_needs_command" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_needs_command" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_needs_command" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_needs_command" -l help-llm -d 'Print how to use xdis, written for a language model'
complete -c xdis -n "__fish_xdis_needs_command" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_needs_command" -s V -l version -d 'Print version'
complete -c xdis -n "__fish_xdis_needs_command" -f -a "run" -d 'Start a run, or resume the unfinished run with the same input, output and options'
complete -c xdis -n "__fish_xdis_needs_command" -f -a "runs" -d 'List recorded runs, newest first'
complete -c xdis -n "__fish_xdis_needs_command" -f -a "status" -d 'Show a run\'s progress from the ledger, also while it runs [default: the newest active run]'
complete -c xdis -n "__fish_xdis_needs_command" -f -a "view" -d 'Show the running coordinator\'s full-screen view, at this terminal\'s size, from the frame it writes once a second: on another screen, or from another machine with `ssh -t host xdis view`'
complete -c xdis -n "__fish_xdis_needs_command" -f -a "failures" -d 'List the files that failed, with their xxh3, kept for processing later (runs skip them)'
complete -c xdis -n "__fish_xdis_needs_command" -f -a "doctor" -d 'Reach every worker: fingerprints, differences, and a push and pull over ssh'
complete -c xdis -n "__fish_xdis_needs_command" -f -a "clean" -d 'Remove a finished or abandoned run\'s staging, and its scratch on ssh workers'
complete -c xdis -n "__fish_xdis_needs_command" -f -a "probe" -d 'Probe video sources with ffprobe once, and keep what it finds in the ledger'
complete -c xdis -n "__fish_xdis_needs_command" -f -a "scenes" -d 'Find the scene cuts of video sources and keep them in the ledger (decodes each one: CPU work)'
complete -c xdis -n "__fish_xdis_needs_command" -f -a "plan" -d 'Show how video sources would be split into chunks for encoding, and why'
complete -c xdis -n "__fish_xdis_needs_command" -f -a "split" -d 'Cut one video source into checked segments for chunked encoding, with the chunk layout'
complete -c xdis -n "__fish_xdis_needs_command" -f -a "av1" -d 'Encode an MKV in verified AV1 chunks locally and on optional SSH hosts'
complete -c xdis -n "__fish_xdis_needs_command" -f -a "video" -d 'Run a video recipe or adjust its live worker targets'
complete -c xdis -n "__fish_xdis_needs_command" -f -a "queue" -d 'Add video recipes to the default xq queue'
complete -c xdis -n "__fish_xdis_needs_command" -f -a "ladder" -d 'Build a verified HLS or DASH rendition ladder across local and SSH workers'
complete -c xdis -n "__fish_xdis_needs_command" -f -a "report" -d 'Show the per-scene quality report for a published AV1 video'
complete -c xdis -n "__fish_xdis_needs_command" -f -a "worker" -d 'Run tasks for a coordinator over stdin and stdout (started by xdis itself)'
complete -c xdis -n "__fish_xdis_needs_command" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis -n "__fish_xdis_using_subcommand run; and not __fish_seen_subcommand_from comics-avif command help" -l progress -d 'Status display: auto (full screen on a terminal), always (summary lines even on a pipe), never, or json (the suite\'s NDJSON events on stderr, docs/events.md)' -r -f -a "auto\t'Full screen on a terminal, summary lines otherwise'
always\t'Summary lines even when stderr is not a terminal'
never\t'No status display'
json\t'The suite\'s NDJSON events on stderr, in place of the display'"
complete -c xdis -n "__fish_xdis_using_subcommand run; and not __fish_seen_subcommand_from comics-avif command help" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand run; and not __fish_seen_subcommand_from comics-avif command help" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand run; and not __fish_seen_subcommand_from comics-avif command help" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand run; and not __fish_seen_subcommand_from comics-avif command help" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xdis -n "__fish_xdis_using_subcommand run; and not __fish_seen_subcommand_from comics-avif command help" -f -a "comics-avif" -d 'Convert the JPEG and PNG pages of CBZ/ZIP archives to AVIF'
complete -c xdis -n "__fish_xdis_using_subcommand run; and not __fish_seen_subcommand_from comics-avif command help" -f -a "command" -d 'Run a command from a job file on every matching file, one task per file (plan.md E9)'
complete -c xdis -n "__fish_xdis_using_subcommand run; and not __fish_seen_subcommand_from comics-avif command help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -l output -d 'Write the results under this directory instead' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -l chunk-pages -d 'Pages per task (comics-avif)' -r
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -l open-units -d 'Most archives planned and staged at once (fewer are opened when the encoders have enough work)' -r
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -l cores -d 'Physical cores xdis may use on this machine, its encoders, packing and transfers included [default: `cores` in [coordinator], or all]' -r
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -s j -l jobs -d 'Pages encoded at once on this machine [default: the local worker\'s slots]' -r
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -l worker -d 'Use only this worker from the config; repeat for several [default: every worker]' -r
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -l accept-mismatch -d 'Accept a worker whose fingerprint differs from the baseline, by fingerprint ID; repeatable' -r
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -l exclude-worker -d 'Exclude this worker, without asking, if its fingerprint differs; repeatable' -r
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -l page-timeout -d 'Seconds a task may run per page before it is cancelled and retried' -r
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -l drain-timeout -d 'Seconds the first Ctrl-C waits for tasks in flight before aborting' -r
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -l progress -d 'Status display: auto (full screen on a terminal), always (summary lines even on a pipe), never, or json (the suite\'s NDJSON events on stderr, docs/events.md)' -r -f -a "auto\t'Full screen on a terminal, summary lines otherwise'
always\t'Summary lines even when stderr is not a terminal'
never\t'No status display'
json\t'The suite\'s NDJSON events on stderr, in place of the display'"
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -l in-place -d 'Replace each file at its own path once its replacement verifies (no backup); a command whose output has another extension writes beside its input instead'
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -l smaller-only -d 'Keep the original when the replacement is not smaller (requires --in-place)'
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -l fresh -d 'Abandon the unfinished run with these settings and start a new one'
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -l retry-failures -d 'Encode files that failed before again: those this run settled as failed, and those in the failure record (`xdis failures`), which are otherwise left alone'
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -l ignore-czbtoavif -d 'Start even though czbtoavif seems to be running'
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from comics-avif" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -l job -d 'The job file: match globs, the command, verify, tools (see docs/job.example.toml)' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -l output -d 'Write the results under this directory instead' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -l chunk-pages -d 'Pages per task (comics-avif)' -r
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -l open-units -d 'Most archives planned and staged at once (fewer are opened when the encoders have enough work)' -r
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -l cores -d 'Physical cores xdis may use on this machine, its encoders, packing and transfers included [default: `cores` in [coordinator], or all]' -r
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -s j -l jobs -d 'Pages encoded at once on this machine [default: the local worker\'s slots]' -r
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -l worker -d 'Use only this worker from the config; repeat for several [default: every worker]' -r
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -l accept-mismatch -d 'Accept a worker whose fingerprint differs from the baseline, by fingerprint ID; repeatable' -r
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -l exclude-worker -d 'Exclude this worker, without asking, if its fingerprint differs; repeatable' -r
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -l page-timeout -d 'Seconds a task may run per page before it is cancelled and retried' -r
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -l drain-timeout -d 'Seconds the first Ctrl-C waits for tasks in flight before aborting' -r
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -l progress -d 'Status display: auto (full screen on a terminal), always (summary lines even on a pipe), never, or json (the suite\'s NDJSON events on stderr, docs/events.md)' -r -f -a "auto\t'Full screen on a terminal, summary lines otherwise'
always\t'Summary lines even when stderr is not a terminal'
never\t'No status display'
json\t'The suite\'s NDJSON events on stderr, in place of the display'"
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -l in-place -d 'Replace each file at its own path once its replacement verifies (no backup); a command whose output has another extension writes beside its input instead'
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -l smaller-only -d 'Keep the original when the replacement is not smaller (requires --in-place)'
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -l fresh -d 'Abandon the unfinished run with these settings and start a new one'
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -l retry-failures -d 'Encode files that failed before again: those this run settled as failed, and those in the failure record (`xdis failures`), which are otherwise left alone'
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -l ignore-czbtoavif -d 'Start even though czbtoavif seems to be running'
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from command" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from help" -f -a "comics-avif" -d 'Convert the JPEG and PNG pages of CBZ/ZIP archives to AVIF'
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from help" -f -a "command" -d 'Run a command from a job file on every matching file, one task per file (plan.md E9)'
complete -c xdis -n "__fish_xdis_using_subcommand run; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis -n "__fish_xdis_using_subcommand runs" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand runs" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand runs" -l json -d 'Print them as one JSON document'
complete -c xdis -n "__fish_xdis_using_subcommand runs" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand runs" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_using_subcommand status" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand status" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand status" -l json -d 'Print it as one JSON document, or null when there is no run'
complete -c xdis -n "__fish_xdis_using_subcommand status" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand status" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_using_subcommand view" -l file -d 'The frame file [default: live.json beside the ledger]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand view" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand view" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand view" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand view" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_using_subcommand failures" -l job -d 'Only this job\'s failures, such as comics-avif [default: every job]' -r
complete -c xdis -n "__fish_xdis_using_subcommand failures" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand failures" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand failures" -l tsv -d 'Tab-separated, one file a line: job, xxh3, size, mtime_ns, failed_at, run, path, error'
complete -c xdis -n "__fish_xdis_using_subcommand failures" -l json -d 'Print them as one JSON document'
complete -c xdis -n "__fish_xdis_using_subcommand failures" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand failures" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_using_subcommand doctor" -l worker -d 'Check only this worker; repeat for several [default: every worker]' -r
complete -c xdis -n "__fish_xdis_using_subcommand doctor" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand doctor" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand doctor" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand doctor" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_using_subcommand clean" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand clean" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand clean" -s y -l yes -d 'Do not ask first'
complete -c xdis -n "__fish_xdis_using_subcommand clean" -l abandon -d 'Abandon the run first if it is still active (its committed archives stay)'
complete -c xdis -n "__fish_xdis_using_subcommand clean" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand clean" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_using_subcommand probe" -s j -l jobs -d 'Files probed at once (each read is a whole file, so this is mostly disk bandwidth)' -r
complete -c xdis -n "__fish_xdis_using_subcommand probe" -l ffprobe -d 'The ffprobe to run' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand probe" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand probe" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand probe" -l refresh -d 'Probe again even where the ledger has a probe of the unchanged file'
complete -c xdis -n "__fish_xdis_using_subcommand probe" -l json -d 'One JSON object a line instead of text'
complete -c xdis -n "__fish_xdis_using_subcommand probe" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand probe" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_using_subcommand scenes" -l threshold -d 'scdet\'s threshold, 0 to 100: higher finds fewer cuts' -r
complete -c xdis -n "__fish_xdis_using_subcommand scenes" -l height -d 'Lines to scale each frame to before detecting' -r
complete -c xdis -n "__fish_xdis_using_subcommand scenes" -l ffmpeg -d 'The ffmpeg to run' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand scenes" -s j -l jobs -d 'Files probed at once (each read is a whole file, so this is mostly disk bandwidth)' -r
complete -c xdis -n "__fish_xdis_using_subcommand scenes" -l ffprobe -d 'The ffprobe to run' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand scenes" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand scenes" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand scenes" -l refresh -d 'Probe again even where the ledger has a probe of the unchanged file'
complete -c xdis -n "__fish_xdis_using_subcommand scenes" -l json -d 'One JSON object a line instead of text'
complete -c xdis -n "__fish_xdis_using_subcommand scenes" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand scenes" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_using_subcommand plan" -l method -d 'auto, whole, keyframes or scenes (scenes falls back to keyframes until scene detection)' -r
complete -c xdis -n "__fish_xdis_using_subcommand plan" -l chunk -d 'Seconds a chunk aims for; the shortest is a third of it, the longest twice it' -r
complete -c xdis -n "__fish_xdis_using_subcommand plan" -s j -l jobs -d 'Files probed at once (each read is a whole file, so this is mostly disk bandwidth)' -r
complete -c xdis -n "__fish_xdis_using_subcommand plan" -l ffprobe -d 'The ffprobe to run' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand plan" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand plan" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand plan" -l explain -d 'Print each file\'s split and the reasons for it (the only mode until chunked jobs run)'
complete -c xdis -n "__fish_xdis_using_subcommand plan" -l refresh -d 'Probe again even where the ledger has a probe of the unchanged file'
complete -c xdis -n "__fish_xdis_using_subcommand plan" -l json -d 'One JSON object a line instead of text'
complete -c xdis -n "__fish_xdis_using_subcommand plan" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand plan" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_using_subcommand split" -l out -d 'Directory for the segments and chunks.json' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand split" -l method -d 'auto, whole, keyframes or scenes (scenes uses the list from xdis scenes)' -r
complete -c xdis -n "__fish_xdis_using_subcommand split" -l chunk -d 'Seconds a chunk aims for; the shortest is a third of it, the longest twice it' -r
complete -c xdis -n "__fish_xdis_using_subcommand split" -l ffmpeg -d 'The ffmpeg to run' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand split" -l ffprobe -d 'The ffprobe to run' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand split" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand split" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand split" -l dry-run -d 'Print the plan, the layout and the ffmpeg command, and cut nothing'
complete -c xdis -n "__fish_xdis_using_subcommand split" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand split" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l output -d 'Where to publish the new .av1.mkv files' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l host -d 'SSH destination to use alongside the coordinator; repeat for more hosts' -r
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l schedule -d 'Fleet scheduling [auto: files for a batch, chunks for a single input]' -r -f -a "auto\t'Schedule files for a batch and chunks for a single input'
files\t'Pin each file\'s video work to one worker. Run files concurrently'
chunks\t'Work on one file at a time and share its chunks across the fleet'"
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l cpus-per-task -d 'CPU slots reserved by each scheduled file or chunk. Does not change FFmpeg arguments' -r
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l local-slots -d 'Coordinator\'s slot budget [default: one task\'s worth]' -r
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l host-slots -d 'Slot budget for a selected SSH destination; repeat per host [default: one task\'s worth]' -r
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l host-prefetch -d 'Keep up to N future chunks staged on a selected SSH worker' -r
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l ffmpeg -d 'FFmpeg on the coordinator' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l ffprobe -d 'FFprobe on the coordinator' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l remote-ffmpeg -d 'FFmpeg executable on each SSH host (must report the same version)' -r
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l crf -d 'AV1 constant quality' -r
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l target -d 'Per-scene quality target, such as vmaf:93, xpsnr:35 or ssimulacra2:80' -r
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l percentile -d 'Frame percentile to target (5 is the low-quality tail)' -r
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l quality-probes -d 'Maximum CRF probes per scene [default: 4]' -r
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l zones -d 'TOML job settings with per-scene or frame range overrides' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l gpu-host -d 'Use CUDA VMAF on this selected host (or local); repeat for more hosts' -r
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l preset -d 'Encoder preset (smaller is slower; HDR10+ uses libaom presets 0–8)' -r
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l lp -d 'SVT-AV1 parallelism level or libaom thread count per chunk' -r
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l chunk -d 'Seconds a chunk aims for' -r
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l method -d 'scenes, keyframes, auto, or whole' -r
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l audio -d 'Encode audio to Opus or copy the original audio' -r -f -a "opus\t''
copy\t''"
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l estimate-fps -d 'Estimate dry-run encode time at this measured aggregate frame rate' -r
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l progress -d 'Live terminal view, periodic lines, no terminal status, or NDJSON on stderr' -r -f -a "auto\t'Full screen on a terminal, summary lines otherwise'
always\t'Summary lines even when stderr is not a terminal'
never\t'No status display'
json\t'The suite\'s NDJSON events on stderr, in place of the display'"
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l prepare-only -d 'Prepare verified source segments for a later encode, without connecting to workers'
complete -c xdis -n "__fish_xdis_using_subcommand av1" -l dry-run -d 'Plan only, without splitting, encoding, or connecting to workers'
complete -c xdis -n "__fish_xdis_using_subcommand av1" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand av1" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xdis -n "__fish_xdis_using_subcommand video; and not __fish_seen_subcommand_from run slots plan help" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand video; and not __fish_seen_subcommand_from run slots plan help" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand video; and not __fish_seen_subcommand_from run slots plan help" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand video; and not __fish_seen_subcommand_from run slots plan help" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_using_subcommand video; and not __fish_seen_subcommand_from run slots plan help" -f -a "run" -d 'Run a video recipe in the foreground'
complete -c xdis -n "__fish_xdis_using_subcommand video; and not __fish_seen_subcommand_from run slots plan help" -f -a "slots" -d 'Show or edit an output\'s live worker targets. Zero pauses new chunks on a worker'
complete -c xdis -n "__fish_xdis_using_subcommand video; and not __fish_seen_subcommand_from run slots plan help" -f -a "plan" -d 'Read a recipe and list exactly what it will encode, without running anything'
complete -c xdis -n "__fish_xdis_using_subcommand video; and not __fish_seen_subcommand_from run slots plan help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis -n "__fish_xdis_using_subcommand video; and __fish_seen_subcommand_from run" -l snapshot -r -F
complete -c xdis -n "__fish_xdis_using_subcommand video; and __fish_seen_subcommand_from run" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand video; and __fish_seen_subcommand_from run" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand video; and __fish_seen_subcommand_from run" -l first-episode-only -d 'Encode only the first input, keeping the full recipe\'s resume identity'
complete -c xdis -n "__fish_xdis_using_subcommand video; and __fish_seen_subcommand_from run" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand video; and __fish_seen_subcommand_from run" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_using_subcommand video; and __fish_seen_subcommand_from slots" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand video; and __fish_seen_subcommand_from slots" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand video; and __fish_seen_subcommand_from slots" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand video; and __fish_seen_subcommand_from slots" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_using_subcommand video; and __fish_seen_subcommand_from plan" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand video; and __fish_seen_subcommand_from plan" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand video; and __fish_seen_subcommand_from plan" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand video; and __fish_seen_subcommand_from plan" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_using_subcommand video; and __fish_seen_subcommand_from help" -f -a "run" -d 'Run a video recipe in the foreground'
complete -c xdis -n "__fish_xdis_using_subcommand video; and __fish_seen_subcommand_from help" -f -a "slots" -d 'Show or edit an output\'s live worker targets. Zero pauses new chunks on a worker'
complete -c xdis -n "__fish_xdis_using_subcommand video; and __fish_seen_subcommand_from help" -f -a "plan" -d 'Read a recipe and list exactly what it will encode, without running anything'
complete -c xdis -n "__fish_xdis_using_subcommand video; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis -n "__fish_xdis_using_subcommand queue; and not __fish_seen_subcommand_from add help" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand queue; and not __fish_seen_subcommand_from add help" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand queue; and not __fish_seen_subcommand_from add help" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand queue; and not __fish_seen_subcommand_from add help" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_using_subcommand queue; and not __fish_seen_subcommand_from add help" -f -a "add" -d 'Add video recipes to xq, in this order. Each starts after the previous one succeeds'
complete -c xdis -n "__fish_xdis_using_subcommand queue; and not __fish_seen_subcommand_from add help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis -n "__fish_xdis_using_subcommand queue; and __fish_seen_subcommand_from add" -l after -d 'Start after an existing xq job succeeds' -r
complete -c xdis -n "__fish_xdis_using_subcommand queue; and __fish_seen_subcommand_from add" -l xq -d 'Alternate xq binary' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand queue; and __fish_seen_subcommand_from add" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand queue; and __fish_seen_subcommand_from add" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand queue; and __fish_seen_subcommand_from add" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand queue; and __fish_seen_subcommand_from add" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_using_subcommand queue; and __fish_seen_subcommand_from help" -f -a "add" -d 'Add video recipes to xq, in this order. Each starts after the previous one succeeds'
complete -c xdis -n "__fish_xdis_using_subcommand queue; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis -n "__fish_xdis_using_subcommand ladder" -l spec -d 'TOML ladder specification' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand ladder" -l output -d 'Where to publish a .ladder directory for each input' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand ladder" -l host -d 'SSH destination to use alongside the coordinator; repeat for more hosts' -r
complete -c xdis -n "__fish_xdis_using_subcommand ladder" -l schedule -d 'Fleet scheduling [auto: files for a batch, chunks for a single input]' -r -f -a "auto\t'Schedule files for a batch and chunks for a single input'
files\t'Pin each file\'s video work to one worker. Run files concurrently'
chunks\t'Work on one file at a time and share its chunks across the fleet'"
complete -c xdis -n "__fish_xdis_using_subcommand ladder" -l cpus-per-task -d 'CPU slots reserved by each scheduled file or chunk. Does not change FFmpeg arguments' -r
complete -c xdis -n "__fish_xdis_using_subcommand ladder" -l local-slots -d 'Coordinator\'s slot budget [default: one task\'s worth]' -r
complete -c xdis -n "__fish_xdis_using_subcommand ladder" -l host-slots -d 'Slot budget for a selected SSH destination; repeat per host [default: one task\'s worth]' -r
complete -c xdis -n "__fish_xdis_using_subcommand ladder" -l host-prefetch -d 'Keep up to N future chunks staged on a selected SSH worker' -r
complete -c xdis -n "__fish_xdis_using_subcommand ladder" -l ffmpeg -d 'FFmpeg on the coordinator' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand ladder" -l ffprobe -d 'FFprobe on the coordinator' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand ladder" -l remote-ffmpeg -d 'FFmpeg executable on each SSH host (must report the same version)' -r
complete -c xdis -n "__fish_xdis_using_subcommand ladder" -l lp -d 'SVT-AV1 parallelism level or x264/x265 thread budget per chunk' -r
complete -c xdis -n "__fish_xdis_using_subcommand ladder" -l progress -d 'Live view, no terminal status, or NDJSON on stderr' -r -f -a "auto\t'Full screen on a terminal, summary lines otherwise'
always\t'Summary lines even when stderr is not a terminal'
never\t'No status display'
json\t'The suite\'s NDJSON events on stderr, in place of the display'"
complete -c xdis -n "__fish_xdis_using_subcommand ladder" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand ladder" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand ladder" -l dry-run -d 'Plan only without contacting workers'
complete -c xdis -n "__fish_xdis_using_subcommand ladder" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand ladder" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xdis -n "__fish_xdis_using_subcommand report" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand report" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand report" -l json -d 'Print the full report as JSON'
complete -c xdis -n "__fish_xdis_using_subcommand report" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand report" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_using_subcommand worker" -l slots -d 'Tasks to run at once [default: the CPU count]' -r
complete -c xdis -n "__fish_xdis_using_subcommand worker" -l scratch -d 'Scratch root for task files copied to this host' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand worker" -l xs-rs -d 'This host\'s xs-rs, reported in the fingerprint' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand worker" -l job -d 'The run\'s job, which decides what the fingerprint covers' -r
complete -c xdis -n "__fish_xdis_using_subcommand worker" -l tool -d 'A tool the job needs, for the fingerprint (exec jobs); repeatable' -r
complete -c xdis -n "__fish_xdis_using_subcommand worker" -l config -d 'Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand worker" -l db -d 'Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]' -r -F
complete -c xdis -n "__fish_xdis_using_subcommand worker" -l stdio -d 'Speak the control protocol on stdin and stdout (the only mode)'
complete -c xdis -n "__fish_xdis_using_subcommand worker" -s v -l verbose -d 'Debug detail in the run log (logs/RUN.log beside the ledger)'
complete -c xdis -n "__fish_xdis_using_subcommand worker" -s h -l help -d 'Print help'
complete -c xdis -n "__fish_xdis_using_subcommand help; and not __fish_seen_subcommand_from run runs status view failures doctor clean probe scenes plan split av1 video queue ladder report worker help" -f -a "run" -d 'Start a run, or resume the unfinished run with the same input, output and options'
complete -c xdis -n "__fish_xdis_using_subcommand help; and not __fish_seen_subcommand_from run runs status view failures doctor clean probe scenes plan split av1 video queue ladder report worker help" -f -a "runs" -d 'List recorded runs, newest first'
complete -c xdis -n "__fish_xdis_using_subcommand help; and not __fish_seen_subcommand_from run runs status view failures doctor clean probe scenes plan split av1 video queue ladder report worker help" -f -a "status" -d 'Show a run\'s progress from the ledger, also while it runs [default: the newest active run]'
complete -c xdis -n "__fish_xdis_using_subcommand help; and not __fish_seen_subcommand_from run runs status view failures doctor clean probe scenes plan split av1 video queue ladder report worker help" -f -a "view" -d 'Show the running coordinator\'s full-screen view, at this terminal\'s size, from the frame it writes once a second: on another screen, or from another machine with `ssh -t host xdis view`'
complete -c xdis -n "__fish_xdis_using_subcommand help; and not __fish_seen_subcommand_from run runs status view failures doctor clean probe scenes plan split av1 video queue ladder report worker help" -f -a "failures" -d 'List the files that failed, with their xxh3, kept for processing later (runs skip them)'
complete -c xdis -n "__fish_xdis_using_subcommand help; and not __fish_seen_subcommand_from run runs status view failures doctor clean probe scenes plan split av1 video queue ladder report worker help" -f -a "doctor" -d 'Reach every worker: fingerprints, differences, and a push and pull over ssh'
complete -c xdis -n "__fish_xdis_using_subcommand help; and not __fish_seen_subcommand_from run runs status view failures doctor clean probe scenes plan split av1 video queue ladder report worker help" -f -a "clean" -d 'Remove a finished or abandoned run\'s staging, and its scratch on ssh workers'
complete -c xdis -n "__fish_xdis_using_subcommand help; and not __fish_seen_subcommand_from run runs status view failures doctor clean probe scenes plan split av1 video queue ladder report worker help" -f -a "probe" -d 'Probe video sources with ffprobe once, and keep what it finds in the ledger'
complete -c xdis -n "__fish_xdis_using_subcommand help; and not __fish_seen_subcommand_from run runs status view failures doctor clean probe scenes plan split av1 video queue ladder report worker help" -f -a "scenes" -d 'Find the scene cuts of video sources and keep them in the ledger (decodes each one: CPU work)'
complete -c xdis -n "__fish_xdis_using_subcommand help; and not __fish_seen_subcommand_from run runs status view failures doctor clean probe scenes plan split av1 video queue ladder report worker help" -f -a "plan" -d 'Show how video sources would be split into chunks for encoding, and why'
complete -c xdis -n "__fish_xdis_using_subcommand help; and not __fish_seen_subcommand_from run runs status view failures doctor clean probe scenes plan split av1 video queue ladder report worker help" -f -a "split" -d 'Cut one video source into checked segments for chunked encoding, with the chunk layout'
complete -c xdis -n "__fish_xdis_using_subcommand help; and not __fish_seen_subcommand_from run runs status view failures doctor clean probe scenes plan split av1 video queue ladder report worker help" -f -a "av1" -d 'Encode an MKV in verified AV1 chunks locally and on optional SSH hosts'
complete -c xdis -n "__fish_xdis_using_subcommand help; and not __fish_seen_subcommand_from run runs status view failures doctor clean probe scenes plan split av1 video queue ladder report worker help" -f -a "video" -d 'Run a video recipe or adjust its live worker targets'
complete -c xdis -n "__fish_xdis_using_subcommand help; and not __fish_seen_subcommand_from run runs status view failures doctor clean probe scenes plan split av1 video queue ladder report worker help" -f -a "queue" -d 'Add video recipes to the default xq queue'
complete -c xdis -n "__fish_xdis_using_subcommand help; and not __fish_seen_subcommand_from run runs status view failures doctor clean probe scenes plan split av1 video queue ladder report worker help" -f -a "ladder" -d 'Build a verified HLS or DASH rendition ladder across local and SSH workers'
complete -c xdis -n "__fish_xdis_using_subcommand help; and not __fish_seen_subcommand_from run runs status view failures doctor clean probe scenes plan split av1 video queue ladder report worker help" -f -a "report" -d 'Show the per-scene quality report for a published AV1 video'
complete -c xdis -n "__fish_xdis_using_subcommand help; and not __fish_seen_subcommand_from run runs status view failures doctor clean probe scenes plan split av1 video queue ladder report worker help" -f -a "worker" -d 'Run tasks for a coordinator over stdin and stdout (started by xdis itself)'
complete -c xdis -n "__fish_xdis_using_subcommand help; and not __fish_seen_subcommand_from run runs status view failures doctor clean probe scenes plan split av1 video queue ladder report worker help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis -n "__fish_xdis_using_subcommand help; and __fish_seen_subcommand_from run" -f -a "comics-avif" -d 'Convert the JPEG and PNG pages of CBZ/ZIP archives to AVIF'
complete -c xdis -n "__fish_xdis_using_subcommand help; and __fish_seen_subcommand_from run" -f -a "command" -d 'Run a command from a job file on every matching file, one task per file (plan.md E9)'
complete -c xdis -n "__fish_xdis_using_subcommand help; and __fish_seen_subcommand_from video" -f -a "run" -d 'Run a video recipe in the foreground'
complete -c xdis -n "__fish_xdis_using_subcommand help; and __fish_seen_subcommand_from video" -f -a "slots" -d 'Show or edit an output\'s live worker targets. Zero pauses new chunks on a worker'
complete -c xdis -n "__fish_xdis_using_subcommand help; and __fish_seen_subcommand_from video" -f -a "plan" -d 'Read a recipe and list exactly what it will encode, without running anything'
complete -c xdis -n "__fish_xdis_using_subcommand help; and __fish_seen_subcommand_from queue" -f -a "add" -d 'Add video recipes to xq, in this order. Each starts after the previous one succeeds'
