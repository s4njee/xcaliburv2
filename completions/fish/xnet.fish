# Print an optspec for argparse to handle cmd's options that are independent of any subcommand.
function __fish_xnet_global_optspecs
    string join \n json names color= interfaces interval= once samples= help-llm h/help V/version
end

function __fish_xnet_needs_command
    # Figure out if the current invocation already has a command.
    set -l cmd (commandline -opc)
    set -e cmd[1]
    argparse -s (__fish_xnet_global_optspecs) -- $cmd 2>/dev/null
    or return
    if set -q argv[1]
        # Also print the command, so this can be used to figure out what it is.
        echo $argv[1]
        return 1
    end
    return 0
end

function __fish_xnet_using_subcommand
    set -l cmd (__fish_xnet_needs_command)
    test -z "$cmd"
    and return 1
    contains -- $cmd[1] $argv
end

complete -c xnet -n "__fish_xnet_needs_command" -l color -d 'When to use colour: auto, always or never' -r
complete -c xnet -n "__fish_xnet_needs_command" -l interval -d 'Sampling interval in seconds for the traffic view' -r
complete -c xnet -n "__fish_xnet_needs_command" -l samples -d 'Print this many samples and exit' -r
complete -c xnet -n "__fish_xnet_needs_command" -l json -d 'Write machine-readable JSON'
complete -c xnet -n "__fish_xnet_needs_command" -l names -d 'Resolve peer names with reverse DNS (sends PTR queries; process view)'
complete -c xnet -n "__fish_xnet_needs_command" -l interfaces -d 'Show per-interface byte rates instead of the process view'
complete -c xnet -n "__fish_xnet_needs_command" -l once -d 'Print one sample and exit'
complete -c xnet -n "__fish_xnet_needs_command" -l help-llm -d 'Print this tool\'s page for language models'
complete -c xnet -n "__fish_xnet_needs_command" -s h -l help -d 'Print help'
complete -c xnet -n "__fish_xnet_needs_command" -s V -l version -d 'Print version'
complete -c xnet -n "__fish_xnet_needs_command" -f -a "test" -d 'Measure throughput in both directions'
complete -c xnet -n "__fish_xnet_needs_command" -f -a "path" -d 'Measure latency and packet loss along a path'
complete -c xnet -n "__fish_xnet_needs_command" -f -a "__peer" -d 'Internal run-scoped peer server for xnet test'
complete -c xnet -n "__fish_xnet_needs_command" -f -a "__client" -d 'Internal remote client for pairs of hosts'
complete -c xnet -n "__fish_xnet_needs_command" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xnet -n "__fish_xnet_using_subcommand test" -l hosts -d 'Test every pair in this hosts.toml selection sequentially' -r
complete -c xnet -n "__fish_xnet_using_subcommand test" -l duration -d 'Total test duration in seconds, shared by its phases' -r
complete -c xnet -n "__fish_xnet_using_subcommand test" -l limit -d 'Cap test traffic at RATE (100M = bits/s; 10MB/s, 1MiB/s = bytes/s)' -r
complete -c xnet -n "__fish_xnet_using_subcommand test" -l streams -d 'Number of streams in the multi-stream phases (1 runs only single-stream phases)' -r
complete -c xnet -n "__fish_xnet_using_subcommand test" -l color -d 'When to use colour: auto, always or never' -r
complete -c xnet -n "__fish_xnet_using_subcommand test" -s y -l yes -d 'Skip the confirmation prompt for --hosts'
complete -c xnet -n "__fish_xnet_using_subcommand test" -l json -d 'Write machine-readable JSON'
complete -c xnet -n "__fish_xnet_using_subcommand test" -l names -d 'Resolve peer names with reverse DNS (sends PTR queries; process view)'
complete -c xnet -n "__fish_xnet_using_subcommand test" -s h -l help -d 'Print help'
complete -c xnet -n "__fish_xnet_using_subcommand path" -l max-hops -d 'Maximum number of hops' -r
complete -c xnet -n "__fish_xnet_using_subcommand path" -l probes -d 'Probes sent per hop' -r
complete -c xnet -n "__fish_xnet_using_subcommand path" -l timeout -d 'Wait this many seconds for each hop\'s replies' -r
complete -c xnet -n "__fish_xnet_using_subcommand path" -l color -d 'When to use colour: auto, always or never' -r
complete -c xnet -n "__fish_xnet_using_subcommand path" -l json -d 'Write machine-readable JSON'
complete -c xnet -n "__fish_xnet_using_subcommand path" -l names -d 'Resolve peer names with reverse DNS (sends PTR queries; process view)'
complete -c xnet -n "__fish_xnet_using_subcommand path" -s h -l help -d 'Print help'
complete -c xnet -n "__fish_xnet_using_subcommand __peer" -l color -d 'When to use colour: auto, always or never' -r
complete -c xnet -n "__fish_xnet_using_subcommand __peer" -l json -d 'Write machine-readable JSON'
complete -c xnet -n "__fish_xnet_using_subcommand __peer" -l names -d 'Resolve peer names with reverse DNS (sends PTR queries; process view)'
complete -c xnet -n "__fish_xnet_using_subcommand __peer" -s h -l help -d 'Print help'
complete -c xnet -n "__fish_xnet_using_subcommand __client" -l color -d 'When to use colour: auto, always or never' -r
complete -c xnet -n "__fish_xnet_using_subcommand __client" -l json -d 'Write machine-readable JSON'
complete -c xnet -n "__fish_xnet_using_subcommand __client" -l names -d 'Resolve peer names with reverse DNS (sends PTR queries; process view)'
complete -c xnet -n "__fish_xnet_using_subcommand __client" -s h -l help -d 'Print help'
complete -c xnet -n "__fish_xnet_using_subcommand help; and not __fish_seen_subcommand_from test path __peer __client help" -f -a "test" -d 'Measure throughput in both directions'
complete -c xnet -n "__fish_xnet_using_subcommand help; and not __fish_seen_subcommand_from test path __peer __client help" -f -a "path" -d 'Measure latency and packet loss along a path'
complete -c xnet -n "__fish_xnet_using_subcommand help; and not __fish_seen_subcommand_from test path __peer __client help" -f -a "__peer" -d 'Internal run-scoped peer server for xnet test'
complete -c xnet -n "__fish_xnet_using_subcommand help; and not __fish_seen_subcommand_from test path __peer __client help" -f -a "__client" -d 'Internal remote client for pairs of hosts'
complete -c xnet -n "__fish_xnet_using_subcommand help; and not __fish_seen_subcommand_from test path __peer __client help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
