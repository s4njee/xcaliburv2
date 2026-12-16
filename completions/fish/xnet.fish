# Print an optspec for argparse to handle cmd's options that are independent of any subcommand.
function __fish_xnet_global_optspecs
    string join \n json names h/help V/version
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

complete -c xnet -n "__fish_xnet_needs_command" -l json -d 'Write interface rates as JSON'
complete -c xnet -n "__fish_xnet_needs_command" -l names -d 'Resolve peer names in the process view (planned)'
complete -c xnet -n "__fish_xnet_needs_command" -s h -l help -d 'Print help'
complete -c xnet -n "__fish_xnet_needs_command" -s V -l version -d 'Print version'
complete -c xnet -n "__fish_xnet_needs_command" -f -a "test" -d 'Measure throughput in both directions (planned)'
complete -c xnet -n "__fish_xnet_needs_command" -f -a "path" -d 'Measure latency and packet loss along a path (planned)'
complete -c xnet -n "__fish_xnet_needs_command" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xnet -n "__fish_xnet_using_subcommand test" -l hosts -d 'Test every pair in this host selection' -r
complete -c xnet -n "__fish_xnet_using_subcommand test" -l duration -d 'Test duration in seconds' -r
complete -c xnet -n "__fish_xnet_using_subcommand test" -l limit -d 'Cap test traffic at RATE' -r
complete -c xnet -n "__fish_xnet_using_subcommand test" -l json -d 'Write interface rates as JSON'
complete -c xnet -n "__fish_xnet_using_subcommand test" -s h -l help -d 'Print help'
complete -c xnet -n "__fish_xnet_using_subcommand path" -l json -d 'Write interface rates as JSON'
complete -c xnet -n "__fish_xnet_using_subcommand path" -s h -l help -d 'Print help'
complete -c xnet -n "__fish_xnet_using_subcommand help; and not __fish_seen_subcommand_from test path help" -f -a "test" -d 'Measure throughput in both directions (planned)'
complete -c xnet -n "__fish_xnet_using_subcommand help; and not __fish_seen_subcommand_from test path help" -f -a "path" -d 'Measure latency and packet loss along a path (planned)'
complete -c xnet -n "__fish_xnet_using_subcommand help; and not __fish_seen_subcommand_from test path help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
