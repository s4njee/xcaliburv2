# Print an optspec for argparse to handle cmd's options that are independent of any subcommand.
function __fish_xxv_global_optspecs
    string join \n invited codec= settings settings-page= sharing invite-guest measure-dir= measure-frames= h/help V/version
end

function __fish_xxv_needs_command
    # Figure out if the current invocation already has a command.
    set -l cmd (commandline -opc)
    set -e cmd[1]
    argparse -s (__fish_xxv_global_optspecs) -- $cmd 2>/dev/null
    or return
    if set -q argv[1]
        # Also print the command, so this can be used to figure out what it is.
        echo $argv[1]
        return 1
    end
    return 0
end

function __fish_xxv_using_subcommand
    set -l cmd (__fish_xxv_needs_command)
    test -z "$cmd"
    and return 1
    contains -- $cmd[1] $argv
end

complete -c xxv -n "__fish_xxv_needs_command" -l codec -d 'Request a specific video codec for the session' -r
complete -c xxv -n "__fish_xxv_needs_command" -l settings-page -d 'Select a page when opening Settings' -r -f -a "appearance\t''
sessions\t''
keyboard\t''
controller\t''
sharing\t''
advanced\t''"
complete -c xxv -n "__fish_xxv_needs_command" -l measure-dir -d 'Write timing events to stdout and viewer statistics to a new directory' -r -F
complete -c xxv -n "__fish_xxv_needs_command" -l measure-frames -d 'End the measured viewer session after this many presented frames' -r
complete -c xxv -n "__fish_xxv_needs_command" -l invited -d 'Use an invitation from the other computer'
complete -c xxv -n "__fish_xxv_needs_command" -l settings -d 'Open Settings'
complete -c xxv -n "__fish_xxv_needs_command" -l sharing -d 'Open the Sharing page'
complete -c xxv -n "__fish_xxv_needs_command" -l invite-guest -d 'Open the guest invitation dialog'
complete -c xxv -n "__fish_xxv_needs_command" -s h -l help -d 'Print help'
complete -c xxv -n "__fish_xxv_needs_command" -s V -l version -d 'Print version'
complete -c xxv -n "__fish_xxv_needs_command" -a "tray" -d 'Run the sharing status item for the current desktop'
complete -c xxv -n "__fish_xxv_needs_command" -a "diagnostics" -d 'Print shareable local diagnostics'
complete -c xxv -n "__fish_xxv_needs_command" -a "shell" -d 'Open an interactive shell using an entry in the suite’s hosts.toml'
complete -c xxv -n "__fish_xxv_needs_command" -a "appearance" -d 'Print or change xxv\'s appearance settings'
complete -c xxv -n "__fish_xxv_needs_command" -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xxv -n "__fish_xxv_using_subcommand tray" -s h -l help -d 'Print help'
complete -c xxv -n "__fish_xxv_using_subcommand diagnostics" -s h -l help -d 'Print help'
complete -c xxv -n "__fish_xxv_using_subcommand shell" -s h -l help -d 'Print help'
complete -c xxv -n "__fish_xxv_using_subcommand appearance" -l theme -d 'Set the theme (system, dark, light, blackbird, blackbird-light, macos-dark, macos-light or high-contrast)' -r
complete -c xxv -n "__fish_xxv_using_subcommand appearance" -l background -d 'Set the dark background (theme, neutral, blue, violet, green, teal, red or brown)' -r
complete -c xxv -n "__fish_xxv_using_subcommand appearance" -s h -l help -d 'Print help'
complete -c xxv -n "__fish_xxv_using_subcommand help; and not __fish_seen_subcommand_from tray diagnostics shell appearance help" -f -a "tray" -d 'Run the sharing status item for the current desktop'
complete -c xxv -n "__fish_xxv_using_subcommand help; and not __fish_seen_subcommand_from tray diagnostics shell appearance help" -f -a "diagnostics" -d 'Print shareable local diagnostics'
complete -c xxv -n "__fish_xxv_using_subcommand help; and not __fish_seen_subcommand_from tray diagnostics shell appearance help" -f -a "shell" -d 'Open an interactive shell using an entry in the suite’s hosts.toml'
complete -c xxv -n "__fish_xxv_using_subcommand help; and not __fish_seen_subcommand_from tray diagnostics shell appearance help" -f -a "appearance" -d 'Print or change xxv\'s appearance settings'
complete -c xxv -n "__fish_xxv_using_subcommand help; and not __fish_seen_subcommand_from tray diagnostics shell appearance help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
