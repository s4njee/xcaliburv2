# Print an optspec for argparse to handle cmd's options that are independent of any subcommand.
function __fish_xxbackup_global_optspecs
    string join \n repo= password-file= password-command= json q/quiet v/verbose h/help V/version
end

function __fish_xxbackup_needs_command
    # Figure out if the current invocation already has a command.
    set -l cmd (commandline -opc)
    set -e cmd[1]
    argparse -s (__fish_xxbackup_global_optspecs) -- $cmd 2>/dev/null
    or return
    if set -q argv[1]
        # Also print the command, so this can be used to figure out what it is.
        echo $argv[1]
        return 1
    end
    return 0
end

function __fish_xxbackup_using_subcommand
    set -l cmd (__fish_xxbackup_needs_command)
    test -z "$cmd"
    and return 1
    contains -- $cmd[1] $argv
end

complete -c xxbackup -n "__fish_xxbackup_needs_command" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_needs_command" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_needs_command" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_needs_command" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -s V -l version -d 'Print version'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "init" -d 'Create a repository (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "key" -d 'List, add, remove, export or rotate keys and change passwords (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "backup" -d 'Back up files, standard input or command output (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "snapshots" -d 'List and filter snapshots (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "ls" -d 'List paths in a snapshot (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "find" -d 'Search snapshots by name or hash (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "diff" -d 'Compare two snapshots (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "restore" -d 'Restore a snapshot or selected paths (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "dump" -d 'Stream a file or directory from a snapshot (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "mount" -d 'Mount snapshots read-only with FUSE (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "stats" -d 'Show repository size and deduplication statistics (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "forget" -d 'Select snapshots for removal under a retention policy (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "prune" -d 'Remove unreferenced data and repack parts (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "check" -d 'Verify repository structure and stored data (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "repair" -d 'Rebuild an index or repair damaged snapshots (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "copy" -d 'Copy snapshots between repositories (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "replicate" -d 'Continuously replicate a repository (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "rewrite" -d 'Create a revised snapshot with selected paths removed (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "unlock" -d 'Remove stale repository locks (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "serve" -d 'Serve a repository to remote clients (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "import-tar" -d 'Import a tar stream as a snapshot (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "export" -d 'Export a standalone snapshot to disk or tape (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "drill" -d 'Run a verification restore (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "daemon" -d 'Control the backup daemon (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "plan" -d 'Validate, import, export or compare backup plans (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "role" -d 'Print a repository access policy (not yet implemented)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "fake-job" -d 'Simulate a backup to test progress and exit codes without accessing files'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -l outcome -d 'Simulated job outcome' -r -f -a "success\t''
partial\t''
failed\t''
cancelled\t''"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -l repo -d 'Local repository path or configured name' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -l password-file -d 'Read the password from FILE (reserved, currently unused)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -l password-command -d 'Read the password from COMMAND\'s stdout (reserved, currently unused)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -l json -d 'Stream one JSON object per job event to stdout'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -s h -l help -d 'Print help'
