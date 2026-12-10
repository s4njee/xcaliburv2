# Print an optspec for argparse to handle cmd's options that are independent of any subcommand.
function __fish_xq_global_optspecs
    string join \n j/parallel= json q/quiet v/verbose color= h/help V/version
end

function __fish_xq_needs_command
    # Figure out if the current invocation already has a command.
    set -l cmd (commandline -opc)
    set -e cmd[1]
    argparse -s (__fish_xq_global_optspecs) -- $cmd 2>/dev/null
    or return
    if set -q argv[1]
        # Also print the command, so this can be used to figure out what it is.
        echo $argv[1]
        return 1
    end
    return 0
end

function __fish_xq_using_subcommand
    set -l cmd (__fish_xq_needs_command)
    test -z "$cmd"
    and return 1
    contains -- $cmd[1] $argv
end

complete -c xq -n "__fish_xq_needs_command" -s j -l parallel -d 'Jobs at once: N for the default group, GROUP=N for another' -r
complete -c xq -n "__fish_xq_needs_command" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_needs_command" -l json -d 'Print the queue as JSON'
complete -c xq -n "__fish_xq_needs_command" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_needs_command" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_needs_command" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xq -n "__fish_xq_needs_command" -s V -l version -d 'Print version'
complete -c xq -n "__fish_xq_needs_command" -f -a "add" -d 'Queue a command'
complete -c xq -n "__fish_xq_needs_command" -f -a "list" -d 'Show the queue (what `xq` alone does)'
complete -c xq -n "__fish_xq_needs_command" -f -a "ls" -d 'Show the queue (what `xq` alone does)'
complete -c xq -n "__fish_xq_needs_command" -f -a "log" -d 'Print a job\'s output'
complete -c xq -n "__fish_xq_needs_command" -f -a "pause" -d 'Stop starting jobs (all, or a group\'s); with IDs, stop those running jobs (SIGSTOP)'
complete -c xq -n "__fish_xq_needs_command" -f -a "resume" -d 'Start jobs again; with IDs, continue those paused jobs (SIGCONT)'
complete -c xq -n "__fish_xq_needs_command" -f -a "kill" -d 'Stop running jobs (SIGTERM, then SIGKILL after 10s); a queued job is taken out'
complete -c xq -n "__fish_xq_needs_command" -f -a "restart" -d 'Queue finished jobs again, as they were added'
complete -c xq -n "__fish_xq_needs_command" -f -a "remove" -d 'Remove finished or queued jobs, and their output'
complete -c xq -n "__fish_xq_needs_command" -f -a "rm" -d 'Remove finished or queued jobs, and their output'
complete -c xq -n "__fish_xq_needs_command" -f -a "clean" -d 'Remove succeeded jobs (with --all, every finished one)'
complete -c xq -n "__fish_xq_needs_command" -f -a "wait" -d 'Wait for jobs to finish (all queued and running ones, without IDs); exit as they did'
complete -c xq -n "__fish_xq_needs_command" -f -a "daemon" -d 'Run the daemon in the foreground (clients start it when it is not running)'
complete -c xq -n "__fish_xq_needs_command" -f -a "shutdown" -d 'Stop the daemon'
complete -c xq -n "__fish_xq_needs_command" -f -a "service" -d 'Install or remove the systemd user units (socket activation)'
complete -c xq -n "__fish_xq_using_subcommand add" -s g -l group -d 'The job\'s group; each group has its own number of slots' -r
complete -c xq -n "__fish_xq_using_subcommand add" -s l -l label -d 'A name to show in the queue' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l after -d 'Start after these jobs have succeeded; blocked if one does not' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l after-any -d 'Start after these jobs have finished, however they ended' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l at -d 'Not before TIME: 02:00, tomorrow 9:00, in 2h, 2026-12-24 18:00' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l on -d 'Run on a host from hosts.toml, or `any` for the least loaded one' -r
complete -c xq -n "__fish_xq_using_subcommand add" -s e -l env -d 'Set a variable for the job (also passed to a remote host)' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l retry-interrupted -d 'Queue it again if it was running when the daemon stopped'
complete -c xq -n "__fish_xq_using_subcommand add" -s s -l shell -d 'Run the command as one line of /bin/sh (pipes, redirections)'
complete -c xq -n "__fish_xq_using_subcommand add" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand add" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand add" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand list" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand list" -l json -d 'Print it as JSON'
complete -c xq -n "__fish_xq_using_subcommand list" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand list" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand list" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand ls" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand ls" -l json -d 'Print it as JSON'
complete -c xq -n "__fish_xq_using_subcommand ls" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand ls" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand ls" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand log" -s n -l lines -d 'Only the last N lines' -r
complete -c xq -n "__fish_xq_using_subcommand log" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand log" -s f -l follow -d 'Keep printing what it writes until it ends'
complete -c xq -n "__fish_xq_using_subcommand log" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand log" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand log" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand pause" -s g -l group -d 'Only this group' -r
complete -c xq -n "__fish_xq_using_subcommand pause" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand pause" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand pause" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand pause" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand resume" -s g -l group -d 'Only this group' -r
complete -c xq -n "__fish_xq_using_subcommand resume" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand resume" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand resume" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand resume" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand kill" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand kill" -l all -d 'Every running job'
complete -c xq -n "__fish_xq_using_subcommand kill" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand kill" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand kill" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand restart" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand restart" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand restart" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand restart" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand remove" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand remove" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand remove" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand remove" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand rm" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand rm" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand rm" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand rm" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand clean" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand clean" -l all -d 'Failed, killed, blocked and interrupted ones too'
complete -c xq -n "__fish_xq_using_subcommand clean" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand clean" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand clean" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand wait" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand wait" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand wait" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand wait" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand daemon" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand daemon" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand daemon" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand daemon" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand shutdown" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand shutdown" -l force -d 'Even with jobs running: they end, and are interrupted'
complete -c xq -n "__fish_xq_using_subcommand shutdown" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand shutdown" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand shutdown" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand service; and not __fish_seen_subcommand_from install uninstall" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand service; and not __fish_seen_subcommand_from install uninstall" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand service; and not __fish_seen_subcommand_from install uninstall" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand service; and not __fish_seen_subcommand_from install uninstall" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand service; and not __fish_seen_subcommand_from install uninstall" -f -a "install" -d 'Write xq.socket and xq.service to ~/.config/systemd/user and enable the socket'
complete -c xq -n "__fish_xq_using_subcommand service; and not __fish_seen_subcommand_from install uninstall" -f -a "uninstall" -d 'Disable the socket and remove the units'
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from install" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from install" -s n -l dry-run -d 'Only print the units'
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from install" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from install" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from install" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from uninstall" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from uninstall" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from uninstall" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from uninstall" -s h -l help -d 'Print help'
