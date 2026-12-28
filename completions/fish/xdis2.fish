# Print an optspec for argparse to handle cmd's options that are independent of any subcommand.
function __fish_xdis2_global_optspecs
    string join \n config= db= socket= help-llm h/help V/version
end

function __fish_xdis2_needs_command
    # Figure out if the current invocation already has a command.
    set -l cmd (commandline -opc)
    set -e cmd[1]
    argparse -s (__fish_xdis2_global_optspecs) -- $cmd 2>/dev/null
    or return
    if set -q argv[1]
        # Also print the command, so this can be used to figure out what it is.
        echo $argv[1]
        return 1
    end
    return 0
end

function __fish_xdis2_using_subcommand
    set -l cmd (__fish_xdis2_needs_command)
    test -z "$cmd"
    and return 1
    contains -- $cmd[1] $argv
end

complete -c xdis2 -n "__fish_xdis2_needs_command" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_needs_command" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_needs_command" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_needs_command" -l help-llm -d 'Print how to use xdis2, written for a language model'
complete -c xdis2 -n "__fish_xdis2_needs_command" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_needs_command" -s V -l version -d 'Print version'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "plan" -d 'List what a title would make, one line per file, without adding or running anything'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "setup" -d 'Set xdis2 up on this machine and others, with a few questions'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "compare" -d 'Encode samples of a file with several settings, to choose one'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "names" -d 'Find out which episodes the files of a disc are, and write a recipe that names them'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "add" -d 'Plan and submit every file of a title to xq'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "watch" -d 'Queue new files in the folders of the settings file as they arrive'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "migrate" -d 'Turn a legacy runner\'s job.json into a recipe of the episodes it has not published'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "queue" -d 'Show queues or change their policies'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "events" -d 'Follow coordinator snapshots and ordered events'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "monitor" -d 'Watch the queues, encodes and worker hosts in one terminal'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "job" -d 'Jobs: one source file to one published file'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "runtime" -d 'The runtime bundle: the tools an encode needs, the same on every host'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "agent" -d 'Start a fleet agent session over standard input and output'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "daemon" -d 'Run the per-user fleet coordinator in the foreground'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "fleet" -d 'Inspect or adjust the live fleet'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "doctor" -d 'Check hosts, transfers and a two-second test encode'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "verify" -d 'Check that published files are still there and unchanged'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "redo" -d 'Make a part of published files again, without encoding them'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "report" -d 'What a title took: sizes, hours, each machine\'s share, retries and energy'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "ledger" -d 'Copies of the ledger, which knows every job and published file'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "coordinator" -d 'Move the coordinator to another machine'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "service" -d 'Install systemd user units for socket activation'
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "agent-worker"
complete -c xdis2 -n "__fish_xdis2_needs_command" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis2 -n "__fish_xdis2_using_subcommand plan" -s o -l output -d 'The folder to publish into (with files and folders)' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand plan" -s p -l profile -d 'A profile from the settings file' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand plan" -l name -d 'The title\'s name [default: the recipe\'s, or the first input\'s name]' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand plan" -s q -l queue -d 'The queue, whose profile applies when none is given' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand plan" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand plan" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand plan" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand plan" -l json -d 'One JSON object per file'
complete -c xdis2 -n "__fish_xdis2_using_subcommand plan" -l estimate -d 'Encode a few samples on the fleet, and say how large the files will be'
complete -c xdis2 -n "__fish_xdis2_using_subcommand plan" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand setup" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand setup" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand setup" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand setup" -l yes -d 'Take the proposed answer to every question, and add only the machines named here'
complete -c xdis2 -n "__fish_xdis2_using_subcommand setup" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand compare" -l crf -d 'The qualities to try; lower is better and larger [default: the profile\'s, and 6 each way]' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand compare" -l film-grain -d 'The amounts of film grain to try [default: the profile\'s]' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand compare" -s p -l profile -d 'The profile that everything else comes from' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand compare" -s q -l queue -d 'The queue, whose profile applies when none is given' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand compare" -s o -l output -d 'The folder for the samples to look at [default: the file\'s name with -compare, here]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand compare" -l seconds -d 'The length of each sample in seconds' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand compare" -l save -d 'Ask which one is best, and write it into this profile of the settings file' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand compare" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand compare" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand compare" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand compare" -l json -d 'One JSON object per setting'
complete -c xdis2 -n "__fish_xdis2_using_subcommand compare" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand names" -l show -d 'The show\'s name. It is sent to TVmaze (tvmaze.com) to get the season\'s episodes. A number is a show\'s number there, for one that the name does not find' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand names" -l season -d 'The season on the discs' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand names" -l from -d 'The first episode on the discs' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand names" -s o -l output -d 'The folder that the recipe publishes into' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand names" -s p -l profile -d 'The profile that the recipe names' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand names" -l recipe -d 'The recipe to write [default: the show and the season, here]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand names" -l database -d 'Another server with TVmaze\'s API' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand names" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand names" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand names" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand names" -l yes -d 'Write the recipe without asking'
complete -c xdis2 -n "__fish_xdis2_using_subcommand names" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand add" -s o -l output -d 'The folder to publish into (with files and folders)' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand add" -s p -l profile -d 'A profile from the settings file' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand add" -l name -d 'The title\'s name [default: the recipe\'s, or the first input\'s name]' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand add" -s q -l queue -d 'The queue, whose profile applies when none is given' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand add" -l vmaf -d 'Find the CRF of each title from samples, so that they reach this score. One CRF goes for all of its files' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand add" -l max-size -d 'Take a higher CRF than --vmaf needs when a file would be larger, such as 2G' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand add" -l keep-old -d 'The folder for the old files, instead of the trash' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand add" -l priority -d 'xq job priority within the group' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand add" -l after -d 'Wait for these xq job references to succeed' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand add" -l at -d 'Wait until this time or delay (xq --at syntax)' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand add" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand add" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand add" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand add" -l json -d 'One JSON object per file'
complete -c xdis2 -n "__fish_xdis2_using_subcommand add" -l replace -d 'Encode files that xdis2 published once more, with other settings. The new file takes the old one\'s name when it is done and checked, and the old one goes to the trash'
complete -c xdis2 -n "__fish_xdis2_using_subcommand add" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand watch" -l every -d 'How often to look' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand watch" -l settle -d 'How long a file must stay the same before it is queued' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand watch" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand watch" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand watch" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand watch" -l once -d 'Look once and end, such as from a timer'
complete -c xdis2 -n "__fish_xdis2_using_subcommand watch" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand migrate" -s o -l output -d 'Write the recipe here instead of to stdout. An existing file is not replaced' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand migrate" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand migrate" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand migrate" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand migrate" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and not __fish_seen_subcommand_from show new set rm pause resume help" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and not __fish_seen_subcommand_from show new set rm pause resume help" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and not __fish_seen_subcommand_from show new set rm pause resume help" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and not __fish_seen_subcommand_from show new set rm pause resume help" -l json -d 'Output JSON'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and not __fish_seen_subcommand_from show new set rm pause resume help" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and not __fish_seen_subcommand_from show new set rm pause resume help" -f -a "show" -d 'List jobs in a queue, grouped by title'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and not __fish_seen_subcommand_from show new set rm pause resume help" -f -a "new" -d 'Set up a queue with its initial policy'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and not __fish_seen_subcommand_from show new set rm pause resume help" -f -a "set" -d 'Update a queue\'s policy with one or more KEY=VALUE settings.'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and not __fish_seen_subcommand_from show new set rm pause resume help" -f -a "rm" -d 'Remove an unused queue and its xq group'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and not __fish_seen_subcommand_from show new set rm pause resume help" -f -a "pause" -d 'Pause the group\'s starts and fleet dispatch'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and not __fish_seen_subcommand_from show new set rm pause resume help" -f -a "resume" -d 'Resume the group\'s starts and fleet dispatch'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and not __fish_seen_subcommand_from show new set rm pause resume help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from show" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from show" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from show" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from show" -l json -d 'Output JSON'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from show" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from new" -l priority -d 'Priority relative to other queues' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from new" -l weight -d 'Fleet share among queues of the same priority' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from new" -l open -d 'Simultaneously open jobs' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from new" -l prepare-ahead -d 'Queued jobs to stage and index ahead of starting' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from new" -l hosts -d 'Comma-separated host names or \'all\'' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from new" -l profile -d 'Default profile for new jobs' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from new" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from new" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from new" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from new" -l json -d 'Output JSON'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from new" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from set" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from set" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from set" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from set" -l json -d 'Output JSON'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from set" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from rm" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from rm" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from rm" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from rm" -l json -d 'Output JSON'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from rm" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from pause" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from pause" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from pause" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from pause" -l json -d 'Output JSON'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from pause" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from resume" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from resume" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from resume" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from resume" -l json -d 'Output JSON'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from resume" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from help" -f -a "show" -d 'List jobs in a queue, grouped by title'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from help" -f -a "new" -d 'Set up a queue with its initial policy'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from help" -f -a "set" -d 'Update a queue\'s policy with one or more KEY=VALUE settings.'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from help" -f -a "rm" -d 'Remove an unused queue and its xq group'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from help" -f -a "pause" -d 'Pause the group\'s starts and fleet dispatch'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from help" -f -a "resume" -d 'Resume the group\'s starts and fleet dispatch'
complete -c xdis2 -n "__fish_xdis2_using_subcommand queue; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis2 -n "__fish_xdis2_using_subcommand events" -l since -d 'Replay retained events after this sequence' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand events" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand events" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand events" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand events" -l json -d 'Write one JSON object per event, starting with a snapshot'
complete -c xdis2 -n "__fish_xdis2_using_subcommand events" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand monitor" -l on -d 'Read the event stream on a host from hosts.toml' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand monitor" -l replay -d 'Present the latest recorded monitor state from an NDJSON file' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand monitor" -l theme -d 'Colors for progress bars and the fleet panes' -r -f -a "legacy\t''
gradient\t''"
complete -c xdis2 -n "__fish_xdis2_using_subcommand monitor" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand monitor" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand monitor" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand monitor" -l kiosk -d 'Hide the control bar and keep the display up during reconnects'
complete -c xdis2 -n "__fish_xdis2_using_subcommand monitor" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -f -a "add" -d 'Add a title\'s files as jobs, in order. Files already added are found, not added again'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -f -a "list" -d 'List jobs'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -f -a "show" -d 'Everything about one job: its spec, its tasks and where its output goes'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -f -a "doubts" -d 'Subtitle lines that the readers are not sure of'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -f -a "correct" -d 'Put a subtitle line right. It is used whenever the file\'s subtitles are read again'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -f -a "run" -d 'Attach to an encode on the fleet, starting the coordinator if needed'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -f -a "stop" -d 'Stop an encode on the fleet and keep its checked chunks'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -f -a "rename" -d 'Change an unpublished job\'s output filename and keep its checked chunks'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -f -a "pause" -d 'Pause an active job through xq'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -f -a "resume" -d 'Resume a paused job through xq'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -f -a "retry" -d 'Retry a finished xq job with its checked chunks'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -f -a "piece"
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -f -a "move" -d 'Change a queued job\'s start order in xq'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -f -a "log" -d 'Print the saved output from this job\'s xq client'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and not __fish_seen_subcommand_from add list show doubts correct run stop rename pause resume retry piece move log help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from add" -s o -l output -d 'The folder to publish into (with files and folders)' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from add" -s p -l profile -d 'A profile from the settings file' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from add" -l name -d 'The title\'s name [default: the recipe\'s, or the first input\'s name]' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from add" -s q -l queue -d 'The queue, whose profile applies when none is given' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from add" -l vmaf -d 'Find the CRF of each title from samples, so that they reach this score. One CRF goes for all of its files' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from add" -l max-size -d 'Take a higher CRF than --vmaf needs when a file would be larger, such as 2G' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from add" -l keep-old -d 'The folder for the old files, instead of the trash' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from add" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from add" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from add" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from add" -l json -d 'One JSON object per file'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from add" -l replace -d 'Encode files that xdis2 published once more, with other settings. The new file takes the old one\'s name when it is done and checked, and the old one goes to the trash'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from add" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from list" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from list" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from list" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from list" -l json -d 'Output JSON'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from list" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from show" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from show" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from show" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from show" -l json -d 'Output JSON'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from show" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from doubts" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from doubts" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from doubts" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from doubts" -l html -d 'A web page with the picture of each line, on standard output'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from doubts" -l json -d 'One JSON object per line, with its picture'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from doubts" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from correct" -l track -d 'The subtitle track, when more than one was read' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from correct" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from correct" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from correct" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from correct" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from run" -l slots -d 'Chunks encoded at once here' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from run" -l min-free-mib -d 'Start no chunk while free memory would fall below this' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from run" -l scratch -d 'Scratch folder [default: [fleet] coordinator_scratch, else ~/.cache/xcalibur/xdis2]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from run" -l every -d 'Seconds between status lines while encoding' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from run" -l progress -d 'Write structured progress to stderr' -r -f -a "text\t''
json\t''"
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from run" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from run" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from run" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from run" -l local -d 'Run the original single-host pipeline without a fleet daemon'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from run" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from stop" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from stop" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from stop" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from stop" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from rename" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from rename" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from rename" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from rename" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from pause" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from pause" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from pause" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from pause" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from resume" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from resume" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from resume" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from resume" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from retry" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from retry" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from retry" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from retry" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from piece" -l scratch -d 'Scratch folder, where the piece and the chunk go' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from piece" -l piece -d 'Encode from this piece, found with this fingerprint (JSON), instead of cutting one' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from piece" -l fingerprint -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from piece" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from piece" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from piece" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from piece" -l cut-only -d 'Cut the piece and print its fingerprint, and encode nothing'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from piece" -l whole -d 'Encode from the whole source, as a host without pieces does'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from piece" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from move" -l before -d 'Start it before this job' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from move" -l after -d 'Start it after this job' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from move" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from move" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from move" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from move" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from log" -s n -l lines -d 'How many lines, counted from the end' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from log" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from log" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from log" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from log" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from help" -f -a "add" -d 'Add a title\'s files as jobs, in order. Files already added are found, not added again'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from help" -f -a "list" -d 'List jobs'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from help" -f -a "show" -d 'Everything about one job: its spec, its tasks and where its output goes'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from help" -f -a "doubts" -d 'Subtitle lines that the readers are not sure of'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from help" -f -a "correct" -d 'Put a subtitle line right. It is used whenever the file\'s subtitles are read again'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from help" -f -a "run" -d 'Attach to an encode on the fleet, starting the coordinator if needed'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from help" -f -a "stop" -d 'Stop an encode on the fleet and keep its checked chunks'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from help" -f -a "rename" -d 'Change an unpublished job\'s output filename and keep its checked chunks'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from help" -f -a "pause" -d 'Pause an active job through xq'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from help" -f -a "resume" -d 'Resume a paused job through xq'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from help" -f -a "retry" -d 'Retry a finished xq job with its checked chunks'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from help" -f -a "piece"
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from help" -f -a "move" -d 'Change a queued job\'s start order in xq'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from help" -f -a "log" -d 'Print the saved output from this job\'s xq client'
complete -c xdis2 -n "__fish_xdis2_using_subcommand job; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and not __fish_seen_subcommand_from build pin push manifest help" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and not __fish_seen_subcommand_from build pin push manifest help" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and not __fish_seen_subcommand_from build pin push manifest help" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and not __fish_seen_subcommand_from build pin push manifest help" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and not __fish_seen_subcommand_from build pin push manifest help" -f -a "build" -d 'Build and install the runtime from pinned inputs'
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and not __fish_seen_subcommand_from build pin push manifest help" -f -a "pin" -d 'Write the checksums for a new set of runtime inputs to stdout'
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and not __fish_seen_subcommand_from build pin push manifest help" -f -a "push" -d 'Transfer, verify and activate a built runtime on a fleet host'
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and not __fish_seen_subcommand_from build pin push manifest help" -f -a "manifest" -d 'Hash every file of the bundle: the bundle\'s fingerprint, compared across hosts'
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and not __fish_seen_subcommand_from build pin push manifest help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from build" -l from -d 'Reference runtime [default: ~/.local/share/xdis-war]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from build" -l python -d 'CPython 3.12 install [default: the reference OCR venv\'s interpreter]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from build" -l pins -d 'The input checksums [default: the reference runtime\'s checked-in pins]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from build" -l to -d 'The bundle [default: [tools] runtime, else ~/.local/share/xdis-runtime]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from build" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from build" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from build" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from build" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from pin" -l from -d 'Reference runtime [default: ~/.local/share/xdis-war]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from pin" -l python -d 'CPython 3.12 install [default: the reference OCR venv\'s interpreter]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from pin" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from pin" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from pin" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from pin" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from push" -l from -d 'The installed runtime to send [default: [tools] runtime, else ~/.local/share/xdis-runtime]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from push" -l to -d 'Destination on the host [default: its runtime in hosts.toml, else ~/.local/share/xdis-runtime]' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from push" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from push" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from push" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from push" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from manifest" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from manifest" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from manifest" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from manifest" -l json -d 'Output JSON'
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from manifest" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from help" -f -a "build" -d 'Build and install the runtime from pinned inputs'
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from help" -f -a "pin" -d 'Write the checksums for a new set of runtime inputs to stdout'
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from help" -f -a "push" -d 'Transfer, verify and activate a built runtime on a fleet host'
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from help" -f -a "manifest" -d 'Hash every file of the bundle: the bundle\'s fingerprint, compared across hosts'
complete -c xdis2 -n "__fish_xdis2_using_subcommand runtime; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis2 -n "__fish_xdis2_using_subcommand agent" -l scratch -d 'Scratch directory [default: [fleet] coordinator_scratch, else ~/.cache/xcalibur/xdis2]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand agent" -l host -d 'Host name used by the fleet [default: this machine\'s hostname]' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand agent" -l runtime-dir -d 'Installed bundle to use for this agent session' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand agent" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand agent" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand agent" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand agent" -l stdio -d 'Speak the versioned agent protocol on stdin and stdout'
complete -c xdis2 -n "__fish_xdis2_using_subcommand agent" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand daemon" -l slots -d 'The local agent\'s initial chunk slots' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand daemon" -l min-free-mib -d 'The local agent\'s minimum free memory in MiB' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand daemon" -l scratch -d 'Coordinator scratch directory' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand daemon" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand daemon" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand daemon" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand daemon" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and not __fish_seen_subcommand_from slots set pause drain resume reload add upgrade remove tune reset help" -l source -d 'Where the change comes from, for the log' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and not __fish_seen_subcommand_from slots set pause drain resume reload add upgrade remove tune reset help" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and not __fish_seen_subcommand_from slots set pause drain resume reload add upgrade remove tune reset help" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and not __fish_seen_subcommand_from slots set pause drain resume reload add upgrade remove tune reset help" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and not __fish_seen_subcommand_from slots set pause drain resume reload add upgrade remove tune reset help" -l json -d 'Print JSON: the fleet, or the settings before and after a change'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and not __fish_seen_subcommand_from slots set pause drain resume reload add upgrade remove tune reset help" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and not __fish_seen_subcommand_from slots set pause drain resume reload add upgrade remove tune reset help" -f -a "slots" -d 'Change each named host\'s chunk slot target, as HOST=N'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and not __fish_seen_subcommand_from slots set pause drain resume reload add upgrade remove tune reset help" -f -a "set" -d 'Change settings of one or more hosts, or of `all`: HOST... SETTING=VALUE.... Every value is checked for every host before anything changes.'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and not __fish_seen_subcommand_from slots set pause drain resume reload add upgrade remove tune reset help" -f -a "pause" -d 'Freeze every task on the hosts at once. They keep their memory and their place, and `resume` continues them at the same frame'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and not __fish_seen_subcommand_from slots set pause drain resume reload add upgrade remove tune reset help" -f -a "drain" -d 'Stop assigning work to the hosts as their current tasks finish'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and not __fish_seen_subcommand_from slots set pause drain resume reload add upgrade remove tune reset help" -f -a "resume" -d 'End a pause or drain: the hosts continue and take new tasks again'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and not __fish_seen_subcommand_from slots set pause drain resume reload add upgrade remove tune reset help" -f -a "reload" -d 'Read hosts.toml and xdis2.toml again. The coordinator also does so by itself a moment after they change'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and not __fish_seen_subcommand_from slots set pause drain resume reload add upgrade remove tune reset help" -f -a "add" -d 'Bring a new machine from "ssh works" to its first chunk: check it, copy the program and the runtime, encode two seconds there, and then add it to hosts.toml'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and not __fish_seen_subcommand_from slots set pause drain resume reload add upgrade remove tune reset help" -f -a "upgrade" -d 'Copy this xdis2, and the runtime if it changed, to the machines, one after another. Chunks that run carry on under the old program'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and not __fish_seen_subcommand_from slots set pause drain resume reload add upgrade remove tune reset help" -f -a "remove" -d 'Take a machine out of the fleet and out of hosts.toml. Its running chunks finish first, and then what xdis2 made there is deleted'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and not __fish_seen_subcommand_from slots set pause drain resume reload add upgrade remove tune reset help" -f -a "tune" -d 'Try several numbers of slots during a real encode, and say which is fastest. Nothing is changed for good without --apply'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and not __fish_seen_subcommand_from slots set pause drain resume reload add upgrade remove tune reset help" -f -a "reset" -d 'Drop the live changes made with `set` and `slots`: the values in hosts.toml count again'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and not __fish_seen_subcommand_from slots set pause drain resume reload add upgrade remove tune reset help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from slots" -l for -d 'Go back to the earlier value after this time (such as 2h)' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from slots" -l until -d 'Go back to the earlier value at this time (such as 18:00 or "tomorrow 09:00")' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from slots" -l source -d 'Where the change comes from, for the log' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from slots" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from slots" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from slots" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from slots" -l now -d 'Give back the chunks that have done the least, instead of waiting for them'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from slots" -l json -d 'Print JSON: the fleet, or the settings before and after a change'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from slots" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from set" -l for -d 'Go back to the earlier value after this time (such as 2h)' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from set" -l until -d 'Go back to the earlier value at this time (such as 18:00 or "tomorrow 09:00")' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from set" -l source -d 'Where the change comes from, for the log' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from set" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from set" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from set" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from set" -l now -d 'Give chunks back until the new slots and min-free fit, instead of waiting'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from set" -l json -d 'Print JSON: the fleet, or the settings before and after a change'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from set" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from pause" -l give-back -d 'After this time, give the paused chunks to other hosts (such as 30m)' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from pause" -l for -d 'Go back to the earlier value after this time (such as 2h)' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from pause" -l until -d 'Go back to the earlier value at this time (such as 18:00 or "tomorrow 09:00")' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from pause" -l source -d 'Where the change comes from, for the log' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from pause" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from pause" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from pause" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from pause" -l json -d 'Print JSON: the fleet, or the settings before and after a change'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from pause" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from drain" -l for -d 'Go back to the earlier value after this time (such as 2h)' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from drain" -l until -d 'Go back to the earlier value at this time (such as 18:00 or "tomorrow 09:00")' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from drain" -l source -d 'Where the change comes from, for the log' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from drain" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from drain" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from drain" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from drain" -l json -d 'Print JSON: the fleet, or the settings before and after a change'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from drain" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from resume" -l source -d 'Where the change comes from, for the log' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from resume" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from resume" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from resume" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from resume" -l json -d 'Print JSON: the fleet, or the settings before and after a change'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from resume" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from reload" -l source -d 'Where the change comes from, for the log' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from reload" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from reload" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from reload" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from reload" -l json -d 'Print JSON: the fleet, or the settings before and after a change'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from reload" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from add" -l ssh -d 'The ssh destination [default: the one in hosts.toml, else the name]' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from add" -l slots -d 'Chunks at a time [default: from its processor and memory]' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from add" -l min-free -d 'Memory to keep free, such as 6G [default: an eighth of it, 2 to 8 GiB]' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from add" -l scratch -d 'The folder for sources and chunks [default: ~/.cache, or its largest disk if that is small]' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from add" -l agent -d 'The xdis2 that is installed there, for a machine of another platform [default: this one is copied to ~/.local/bin/xdis2]' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from add" -l source -d 'Where the change comes from, for the log' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from add" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from add" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from add" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from add" -l json -d 'Print JSON: the fleet, or the settings before and after a change'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from add" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from upgrade" -l from -d 'The program to install, for machines of another platform [default: this xdis2]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from upgrade" -l source -d 'Where the change comes from, for the log' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from upgrade" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from upgrade" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from upgrade" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from upgrade" -l rollback -d 'Go back to the program of before the last upgrade'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from upgrade" -l json -d 'Print JSON: the fleet, or the settings before and after a change'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from upgrade" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from remove" -l source -d 'Where the change comes from, for the log' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from remove" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from remove" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from remove" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from remove" -l now -d 'Stop its chunks and give them to other machines, instead of waiting for them'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from remove" -l keep-files -d 'Leave sources, chunks and scripts where they are'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from remove" -l json -d 'Print JSON: the fleet, or the settings before and after a change'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from remove" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from tune" -l slots -d 'The numbers to try, such as 2,3,4 [default: the present number, one fewer and one more]' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from tune" -l for -d 'How long to measure each number' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from tune" -l settle -d 'How long the encodes must have run together before the measurement starts' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from tune" -l patience -d 'Stop when a number cannot be measured in this time' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from tune" -l source -d 'Where the change comes from, for the log' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from tune" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from tune" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from tune" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from tune" -l apply -d 'Set the recommended number, as `fleet slots` does'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from tune" -l json -d 'Print JSON: the fleet, or the settings before and after a change'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from tune" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from reset" -l source -d 'Where the change comes from, for the log' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from reset" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from reset" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from reset" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from reset" -l json -d 'Print JSON: the fleet, or the settings before and after a change'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from reset" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from help" -f -a "slots" -d 'Change each named host\'s chunk slot target, as HOST=N'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from help" -f -a "set" -d 'Change settings of one or more hosts, or of `all`: HOST... SETTING=VALUE.... Every value is checked for every host before anything changes.'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from help" -f -a "pause" -d 'Freeze every task on the hosts at once. They keep their memory and their place, and `resume` continues them at the same frame'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from help" -f -a "drain" -d 'Stop assigning work to the hosts as their current tasks finish'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from help" -f -a "resume" -d 'End a pause or drain: the hosts continue and take new tasks again'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from help" -f -a "reload" -d 'Read hosts.toml and xdis2.toml again. The coordinator also does so by itself a moment after they change'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from help" -f -a "add" -d 'Bring a new machine from "ssh works" to its first chunk: check it, copy the program and the runtime, encode two seconds there, and then add it to hosts.toml'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from help" -f -a "upgrade" -d 'Copy this xdis2, and the runtime if it changed, to the machines, one after another. Chunks that run carry on under the old program'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from help" -f -a "remove" -d 'Take a machine out of the fleet and out of hosts.toml. Its running chunks finish first, and then what xdis2 made there is deleted'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from help" -f -a "tune" -d 'Try several numbers of slots during a real encode, and say which is fastest. Nothing is changed for good without --apply'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from help" -f -a "reset" -d 'Drop the live changes made with `set` and `slots`: the values in hosts.toml count again'
complete -c xdis2 -n "__fish_xdis2_using_subcommand fleet; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis2 -n "__fish_xdis2_using_subcommand doctor" -l scratch -d 'Coordinator scratch directory' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand doctor" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand doctor" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand doctor" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand doctor" -l json -d 'Report checks as JSON'
complete -c xdis2 -n "__fish_xdis2_using_subcommand doctor" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand verify" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand verify" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand verify" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand verify" -l decode -d 'Also play each file through, on this machine and every worker'
complete -c xdis2 -n "__fish_xdis2_using_subcommand verify" -l json -d 'One JSON object per file, also for the files that are fine'
complete -c xdis2 -n "__fish_xdis2_using_subcommand verify" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand redo; and not __fish_seen_subcommand_from subtitles help" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand redo; and not __fish_seen_subcommand_from subtitles help" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand redo; and not __fish_seen_subcommand_from subtitles help" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand redo; and not __fish_seen_subcommand_from subtitles help" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand redo; and not __fish_seen_subcommand_from subtitles help" -f -a "subtitles" -d 'Read the picture subtitles of published files again and replace only those tracks. The picture and the sound are copied from the published file'
complete -c xdis2 -n "__fish_xdis2_using_subcommand redo; and not __fish_seen_subcommand_from subtitles help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis2 -n "__fish_xdis2_using_subcommand redo; and __fish_seen_subcommand_from subtitles" -l keep-old -d 'The folder for the old files, instead of the trash' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand redo; and __fish_seen_subcommand_from subtitles" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand redo; and __fish_seen_subcommand_from subtitles" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand redo; and __fish_seen_subcommand_from subtitles" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand redo; and __fish_seen_subcommand_from subtitles" -l no-xq -d 'Only record the jobs, without xq; `xdis2 job run` starts them'
complete -c xdis2 -n "__fish_xdis2_using_subcommand redo; and __fish_seen_subcommand_from subtitles" -l json -d 'One JSON object per file'
complete -c xdis2 -n "__fish_xdis2_using_subcommand redo; and __fish_seen_subcommand_from subtitles" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand redo; and __fish_seen_subcommand_from help" -f -a "subtitles" -d 'Read the picture subtitles of published files again and replace only those tracks. The picture and the sound are copied from the published file'
complete -c xdis2 -n "__fish_xdis2_using_subcommand redo; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis2 -n "__fish_xdis2_using_subcommand report" -l weeks -d 'How many weeks to look back with --speed' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand report" -l price -d 'What a kilowatt hour costs, for the price of the energy' -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand report" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand report" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand report" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand report" -l speed -d 'How fast each machine was week by week, and what changed on it'
complete -c xdis2 -n "__fish_xdis2_using_subcommand report" -l json -d 'Write one JSON object'
complete -c xdis2 -n "__fish_xdis2_using_subcommand report" -l html -d 'Write a page to open in a browser'
complete -c xdis2 -n "__fish_xdis2_using_subcommand report" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and not __fish_seen_subcommand_from backup list restore help" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and not __fish_seen_subcommand_from backup list restore help" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and not __fish_seen_subcommand_from backup list restore help" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and not __fish_seen_subcommand_from backup list restore help" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and not __fish_seen_subcommand_from backup list restore help" -f -a "backup" -d 'Copy the ledger now. The coordinator does this once a day'
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and not __fish_seen_subcommand_from backup list restore help" -f -a "list" -d 'List the copies, the newest first'
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and not __fish_seen_subcommand_from backup list restore help" -f -a "restore" -d 'Put a copy in the ledger\'s place, and find the files that were published after it'
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and not __fish_seen_subcommand_from backup list restore help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and __fish_seen_subcommand_from backup" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and __fish_seen_subcommand_from backup" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and __fish_seen_subcommand_from backup" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and __fish_seen_subcommand_from backup" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and __fish_seen_subcommand_from list" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and __fish_seen_subcommand_from list" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and __fish_seen_subcommand_from list" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and __fish_seen_subcommand_from list" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and __fish_seen_subcommand_from restore" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and __fish_seen_subcommand_from restore" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and __fish_seen_subcommand_from restore" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and __fish_seen_subcommand_from restore" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and __fish_seen_subcommand_from help" -f -a "backup" -d 'Copy the ledger now. The coordinator does this once a day'
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and __fish_seen_subcommand_from help" -f -a "list" -d 'List the copies, the newest first'
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and __fish_seen_subcommand_from help" -f -a "restore" -d 'Put a copy in the ledger\'s place, and find the files that were published after it'
complete -c xdis2 -n "__fish_xdis2_using_subcommand ledger; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and not __fish_seen_subcommand_from move keep take help" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and not __fish_seen_subcommand_from move keep take help" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and not __fish_seen_subcommand_from move keep take help" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and not __fish_seen_subcommand_from move keep take help" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and not __fish_seen_subcommand_from move keep take help" -f -a "move" -d 'Hand the ledger, the queue and the checked chunks to another machine of the fleet'
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and not __fish_seen_subcommand_from move keep take help" -f -a "keep" -d 'Stay the coordinator after a move that did not finish'
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and not __fish_seen_subcommand_from move keep take help" -f -a "take" -d 'The other side of `move`'
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and not __fish_seen_subcommand_from move keep take help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from move" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from move" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from move" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from move" -l check -d 'Only say whether it could move, and what would be different'
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from move" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from keep" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from keep" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from keep" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from keep" -l force -d 'Also when the other machine does not answer. If it has the ledger, two coordinators would use the same machines'
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from keep" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from take" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from take" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from take" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from take" -l check
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from take" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from help" -f -a "move" -d 'Hand the ledger, the queue and the checked chunks to another machine of the fleet'
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from help" -f -a "keep" -d 'Stay the coordinator after a move that did not finish'
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from help" -f -a "take" -d 'The other side of `move`'
complete -c xdis2 -n "__fish_xdis2_using_subcommand coordinator; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis2 -n "__fish_xdis2_using_subcommand service; and not __fish_seen_subcommand_from install help" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand service; and not __fish_seen_subcommand_from install help" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand service; and not __fish_seen_subcommand_from install help" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand service; and not __fish_seen_subcommand_from install help" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand service; and not __fish_seen_subcommand_from install help" -f -a "install" -d 'Install and enable socket activation for this user\'s fleet coordinator, and `xdis2 watch` when the settings file has folders to watch'
complete -c xdis2 -n "__fish_xdis2_using_subcommand service; and not __fish_seen_subcommand_from install help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis2 -n "__fish_xdis2_using_subcommand service; and __fish_seen_subcommand_from install" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand service; and __fish_seen_subcommand_from install" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand service; and __fish_seen_subcommand_from install" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand service; and __fish_seen_subcommand_from install" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand service; and __fish_seen_subcommand_from help" -f -a "install" -d 'Install and enable socket activation for this user\'s fleet coordinator, and `xdis2 watch` when the settings file has folders to watch'
complete -c xdis2 -n "__fish_xdis2_using_subcommand service; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis2 -n "__fish_xdis2_using_subcommand agent-worker" -l scratch -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand agent-worker" -l host -r
complete -c xdis2 -n "__fish_xdis2_using_subcommand agent-worker" -l runtime-dir -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand agent-worker" -l config -d 'The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand agent-worker" -l db -d 'The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand agent-worker" -l socket -d 'Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]' -r -F
complete -c xdis2 -n "__fish_xdis2_using_subcommand agent-worker" -s h -l help -d 'Print help'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "plan" -d 'List what a title would make, one line per file, without adding or running anything'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "setup" -d 'Set xdis2 up on this machine and others, with a few questions'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "compare" -d 'Encode samples of a file with several settings, to choose one'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "names" -d 'Find out which episodes the files of a disc are, and write a recipe that names them'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "add" -d 'Plan and submit every file of a title to xq'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "watch" -d 'Queue new files in the folders of the settings file as they arrive'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "migrate" -d 'Turn a legacy runner\'s job.json into a recipe of the episodes it has not published'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "queue" -d 'Show queues or change their policies'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "events" -d 'Follow coordinator snapshots and ordered events'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "monitor" -d 'Watch the queues, encodes and worker hosts in one terminal'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "job" -d 'Jobs: one source file to one published file'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "runtime" -d 'The runtime bundle: the tools an encode needs, the same on every host'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "agent" -d 'Start a fleet agent session over standard input and output'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "daemon" -d 'Run the per-user fleet coordinator in the foreground'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "fleet" -d 'Inspect or adjust the live fleet'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "doctor" -d 'Check hosts, transfers and a two-second test encode'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "verify" -d 'Check that published files are still there and unchanged'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "redo" -d 'Make a part of published files again, without encoding them'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "report" -d 'What a title took: sizes, hours, each machine\'s share, retries and energy'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "ledger" -d 'Copies of the ledger, which knows every job and published file'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "coordinator" -d 'Move the coordinator to another machine'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "service" -d 'Install systemd user units for socket activation'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "agent-worker"
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and not __fish_seen_subcommand_from plan setup compare names add watch migrate queue events monitor job runtime agent daemon fleet doctor verify redo report ledger coordinator service agent-worker help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from queue" -f -a "show" -d 'List jobs in a queue, grouped by title'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from queue" -f -a "new" -d 'Set up a queue with its initial policy'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from queue" -f -a "set" -d 'Update a queue\'s policy with one or more KEY=VALUE settings.'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from queue" -f -a "rm" -d 'Remove an unused queue and its xq group'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from queue" -f -a "pause" -d 'Pause the group\'s starts and fleet dispatch'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from queue" -f -a "resume" -d 'Resume the group\'s starts and fleet dispatch'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from job" -f -a "add" -d 'Add a title\'s files as jobs, in order. Files already added are found, not added again'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from job" -f -a "list" -d 'List jobs'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from job" -f -a "show" -d 'Everything about one job: its spec, its tasks and where its output goes'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from job" -f -a "doubts" -d 'Subtitle lines that the readers are not sure of'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from job" -f -a "correct" -d 'Put a subtitle line right. It is used whenever the file\'s subtitles are read again'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from job" -f -a "run" -d 'Attach to an encode on the fleet, starting the coordinator if needed'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from job" -f -a "stop" -d 'Stop an encode on the fleet and keep its checked chunks'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from job" -f -a "rename" -d 'Change an unpublished job\'s output filename and keep its checked chunks'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from job" -f -a "pause" -d 'Pause an active job through xq'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from job" -f -a "resume" -d 'Resume a paused job through xq'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from job" -f -a "retry" -d 'Retry a finished xq job with its checked chunks'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from job" -f -a "piece"
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from job" -f -a "move" -d 'Change a queued job\'s start order in xq'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from job" -f -a "log" -d 'Print the saved output from this job\'s xq client'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from runtime" -f -a "build" -d 'Build and install the runtime from pinned inputs'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from runtime" -f -a "pin" -d 'Write the checksums for a new set of runtime inputs to stdout'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from runtime" -f -a "push" -d 'Transfer, verify and activate a built runtime on a fleet host'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from runtime" -f -a "manifest" -d 'Hash every file of the bundle: the bundle\'s fingerprint, compared across hosts'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from fleet" -f -a "slots" -d 'Change each named host\'s chunk slot target, as HOST=N'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from fleet" -f -a "set" -d 'Change settings of one or more hosts, or of `all`: HOST... SETTING=VALUE.... Every value is checked for every host before anything changes.'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from fleet" -f -a "pause" -d 'Freeze every task on the hosts at once. They keep their memory and their place, and `resume` continues them at the same frame'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from fleet" -f -a "drain" -d 'Stop assigning work to the hosts as their current tasks finish'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from fleet" -f -a "resume" -d 'End a pause or drain: the hosts continue and take new tasks again'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from fleet" -f -a "reload" -d 'Read hosts.toml and xdis2.toml again. The coordinator also does so by itself a moment after they change'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from fleet" -f -a "add" -d 'Bring a new machine from "ssh works" to its first chunk: check it, copy the program and the runtime, encode two seconds there, and then add it to hosts.toml'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from fleet" -f -a "upgrade" -d 'Copy this xdis2, and the runtime if it changed, to the machines, one after another. Chunks that run carry on under the old program'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from fleet" -f -a "remove" -d 'Take a machine out of the fleet and out of hosts.toml. Its running chunks finish first, and then what xdis2 made there is deleted'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from fleet" -f -a "tune" -d 'Try several numbers of slots during a real encode, and say which is fastest. Nothing is changed for good without --apply'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from fleet" -f -a "reset" -d 'Drop the live changes made with `set` and `slots`: the values in hosts.toml count again'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from redo" -f -a "subtitles" -d 'Read the picture subtitles of published files again and replace only those tracks. The picture and the sound are copied from the published file'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from ledger" -f -a "backup" -d 'Copy the ledger now. The coordinator does this once a day'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from ledger" -f -a "list" -d 'List the copies, the newest first'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from ledger" -f -a "restore" -d 'Put a copy in the ledger\'s place, and find the files that were published after it'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from coordinator" -f -a "move" -d 'Hand the ledger, the queue and the checked chunks to another machine of the fleet'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from coordinator" -f -a "keep" -d 'Stay the coordinator after a move that did not finish'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from coordinator" -f -a "take" -d 'The other side of `move`'
complete -c xdis2 -n "__fish_xdis2_using_subcommand help; and __fish_seen_subcommand_from service" -f -a "install" -d 'Install and enable socket activation for this user\'s fleet coordinator, and `xdis2 watch` when the settings file has folders to watch'
