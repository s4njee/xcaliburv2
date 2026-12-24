# Print an optspec for argparse to handle cmd's options that are independent of any subcommand.
function __fish_xq_global_optspecs
    string join \n queue-host= j/parallel= json a/all state= since= format= W/watch= q/quiet v/verbose color= h/help V/version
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

complete -c xq -n "__fish_xq_needs_command" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_needs_command" -s j -l parallel -d 'Jobs at once: N for the default group, GROUP=N for another' -r
complete -c xq -n "__fish_xq_needs_command" -l state -d 'Only jobs in these states (queued, running, paused, succeeded, failed, timed_out, killed, blocked, interrupted)' -r
complete -c xq -n "__fish_xq_needs_command" -l since -d 'Finished jobs since: 2d, 6h, yesterday 18:00 (default: a day)' -r
complete -c xq -n "__fish_xq_needs_command" -l format -d 'Columns: id, name, state, pri, group, host, start, time, cmd' -r
complete -c xq -n "__fish_xq_needs_command" -s W -l watch -d 'Redraw the table every SECONDS (2), like watch' -r
complete -c xq -n "__fish_xq_needs_command" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_needs_command" -l json -d 'Print the queue as JSON'
complete -c xq -n "__fish_xq_needs_command" -s a -l all -d 'Every job, however long ago it ended'
complete -c xq -n "__fish_xq_needs_command" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_needs_command" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_needs_command" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xq -n "__fish_xq_needs_command" -s V -l version -d 'Print version'
complete -c xq -n "__fish_xq_needs_command" -f -a "add" -d 'Queue a command'
complete -c xq -n "__fish_xq_needs_command" -f -a "list" -d 'Show the queue (what `xq` alone does)'
complete -c xq -n "__fish_xq_needs_command" -f -a "show" -d 'Everything about one job'
complete -c xq -n "__fish_xq_needs_command" -f -a "log" -d 'Print a job\'s output'
complete -c xq -n "__fish_xq_needs_command" -f -a "pause" -d 'Stop starting jobs (all, or a group\'s); with JOBS, stop those running jobs (SIGSTOP)'
complete -c xq -n "__fish_xq_needs_command" -f -a "resume" -d 'Start jobs again; with JOBS, continue those paused jobs (SIGCONT)'
complete -c xq -n "__fish_xq_needs_command" -f -a "kill" -d 'Stop running jobs (SIGTERM, then SIGKILL after 10s); a queued job is taken out'
complete -c xq -n "__fish_xq_needs_command" -f -a "restart" -d 'Queue finished jobs again, as they were added'
complete -c xq -n "__fish_xq_needs_command" -f -a "stats" -d 'What jobs cost: runs, wall and CPU time, peak memory, bytes read and written'
complete -c xq -n "__fish_xq_needs_command" -f -a "config" -d 'Check xq.toml, or say where it is'
complete -c xq -n "__fish_xq_needs_command" -f -a "reload" -d 'Have the daemon read xq.toml and hosts.toml again (it notices edits to xq.toml by itself)'
complete -c xq -n "__fish_xq_needs_command" -f -a "remove" -d 'Remove finished or queued jobs, and their output'
complete -c xq -n "__fish_xq_needs_command" -f -a "clean" -d 'Remove succeeded jobs (with --all, every finished one)'
complete -c xq -n "__fish_xq_needs_command" -f -a "wait" -d 'Wait for jobs to finish (all queued and running ones, without JOBS); exit as they did'
complete -c xq -n "__fish_xq_needs_command" -f -a "first" -d 'Start a queued job next: ahead of the rest of the queue'
complete -c xq -n "__fish_xq_needs_command" -f -a "move" -d 'Move a queued job next to another job or into another group'
complete -c xq -n "__fish_xq_needs_command" -f -a "bump" -d 'Move a queued job one place up'
complete -c xq -n "__fish_xq_needs_command" -f -a "priority" -d 'Set a job\'s priority: N, or +N / -N to change it'
complete -c xq -n "__fish_xq_needs_command" -f -a "events" -d 'Print every change in the queue as it happens'
complete -c xq -n "__fish_xq_needs_command" -f -a "daemon" -d 'Run the daemon in the foreground (clients start it when it is not running)'
complete -c xq -n "__fish_xq_needs_command" -f -a "shutdown" -d 'Stop the daemon'
complete -c xq -n "__fish_xq_needs_command" -f -a "service" -d 'Have systemd or launchd start the daemon when it is needed (socket activation)'
complete -c xq -n "__fish_xq_using_subcommand add" -s g -l group -d 'The job\'s group; each group has its own number of slots' -r
complete -c xq -n "__fish_xq_using_subcommand add" -s n -l name -d 'A name to refer to it by, unique among jobs that have not finished' -r
complete -c xq -n "__fish_xq_using_subcommand add" -s l -l label -d 'A note to show in the queue' -r
complete -c xq -n "__fish_xq_using_subcommand add" -s p -l priority -d 'Higher starts first (default 0); equal ones start in queue order' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l after -d 'Start after these jobs have succeeded; blocked if one does not' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l after-any -d 'Start after these jobs have finished, however they ended' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l at -d 'Not before TIME: 02:00, tomorrow 9:00, in 2h, 2026-12-24 18:00' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l on -d 'Run on a host from hosts.toml, or `any` for the least loaded one' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l timeout -d 'Stop it after this long: SIGTERM, then SIGKILL 10s later (timed_out)' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l retry -d 'Try again up to N times when it fails or times out' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l retry-delay -d 'Wait this long before each retry' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l retry-on -d 'Retry only these ends: exit codes, `signal`, `timeout`' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l on-success -d 'Run this shell line when it succeeds' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l on-failure -d 'Run this shell line when it fails, times out, or is blocked or interrupted' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l on-finish -d 'Run this shell line when it ends, however it ends' -r
complete -c xq -n "__fish_xq_using_subcommand add" -s e -l env -d 'Set a variable for the job (also passed to a remote host, and kept even if excluded)' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l cpus -d 'Keep it to these logical CPUs: 0-7,16' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l cores -d 'Give it N whole physical cores that no other job with --cores has' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l nice -d 'Give way to other programs: 1 to 19 (below 0 needs the right to it)' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l ionice -d 'Disk priority: idle, best-effort or best-effort:0 to :7' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l sched -d 'CPU scheduling: batch or idle' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l mem -d 'End it when it uses more memory than this: 8G' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l cpu -d 'Most CPU time, in percent of one CPU: 400% is four CPUs\' worth' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l io-weight -d 'Its share of the disks against others\': 1 to 10000 (default 100)' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l pids-max -d 'Most processes at once' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l needs -d 'Start only when this much is free, and keep it while it runs: cores=4,mem=8G,gpu=1' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l gpus -d 'Give it N GPUs of its own (CUDA_VISIBLE_DEVICES, ROCR_VISIBLE_DEVICES)' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l now -d 'Start at once, past its group\'s slots and pause'
complete -c xq -n "__fish_xq_using_subcommand add" -l backoff -d 'Double the delay after each failure (from 1s, up to an hour)'
complete -c xq -n "__fish_xq_using_subcommand add" -l retry-interrupted -d 'Queue it again if it was running when the daemon stopped'
complete -c xq -n "__fish_xq_using_subcommand add" -l notify -d 'Send a notification when it ends ([notify] in xq.toml says where)'
complete -c xq -n "__fish_xq_using_subcommand add" -s w -l wait -d 'Wait for it to end, and exit as it did'
complete -c xq -n "__fish_xq_using_subcommand add" -s f -l follow -d 'Print its output as it runs, and exit as it did'
complete -c xq -n "__fish_xq_using_subcommand add" -s s -l shell -d 'Run the command as one line of /bin/sh (pipes, redirections)'
complete -c xq -n "__fish_xq_using_subcommand add" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand add" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand add" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand list" -l state -d 'Only jobs in these states (queued, running, paused, succeeded, failed, timed_out, killed, blocked, interrupted)' -r
complete -c xq -n "__fish_xq_using_subcommand list" -l since -d 'Finished jobs since: 2d, 6h, yesterday 18:00 (default: a day)' -r
complete -c xq -n "__fish_xq_using_subcommand list" -l format -d 'Columns: id, name, state, pri, group, host, start, time, cmd' -r
complete -c xq -n "__fish_xq_using_subcommand list" -s W -l watch -d 'Redraw the table every SECONDS (2), like watch' -r
complete -c xq -n "__fish_xq_using_subcommand list" -s g -l group -d 'Only these groups' -r
complete -c xq -n "__fish_xq_using_subcommand list" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand list" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand list" -l json -d 'Print the queue as JSON'
complete -c xq -n "__fish_xq_using_subcommand list" -s a -l all -d 'Every job, however long ago it ended'
complete -c xq -n "__fish_xq_using_subcommand list" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand list" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand list" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand show" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand show" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand show" -l env -d 'Its saved environment (values of secret-looking names masked)'
complete -c xq -n "__fish_xq_using_subcommand show" -l env-diff -d 'Only what differs from this shell\'s environment'
complete -c xq -n "__fish_xq_using_subcommand show" -l reveal -d 'Do not mask values'
complete -c xq -n "__fish_xq_using_subcommand show" -l json -d 'Print it as JSON'
complete -c xq -n "__fish_xq_using_subcommand show" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand show" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand show" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand log" -s n -l lines -d 'Only the last N lines' -r
complete -c xq -n "__fish_xq_using_subcommand log" -l progress -d '`json`: the suite\'s events on stderr (docs/events.md)' -r
complete -c xq -n "__fish_xq_using_subcommand log" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand log" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand log" -s f -l follow -d 'Keep printing what it writes until it ends; exit as it did'
complete -c xq -n "__fish_xq_using_subcommand log" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand log" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand log" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand pause" -s g -l group -d 'Only this group' -r
complete -c xq -n "__fish_xq_using_subcommand pause" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand pause" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand pause" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand pause" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand pause" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand resume" -s g -l group -d 'Only this group' -r
complete -c xq -n "__fish_xq_using_subcommand resume" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand resume" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand resume" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand resume" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand resume" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand kill" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand kill" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand kill" -l all -d 'Every running job'
complete -c xq -n "__fish_xq_using_subcommand kill" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand kill" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand kill" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand restart" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand restart" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand restart" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand restart" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand restart" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand stats" -l by -d 'Sum by this' -r -f -a "group\t''
command\t''
day\t''"
complete -c xq -n "__fish_xq_using_subcommand stats" -l since -d 'Only what ended since: 2d, 6h, yesterday 18:00' -r
complete -c xq -n "__fish_xq_using_subcommand stats" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand stats" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand stats" -l json -d 'Print it as JSON'
complete -c xq -n "__fish_xq_using_subcommand stats" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand stats" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand stats" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand config; and not __fish_seen_subcommand_from check path" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand config; and not __fish_seen_subcommand_from check path" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand config; and not __fish_seen_subcommand_from check path" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand config; and not __fish_seen_subcommand_from check path" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand config; and not __fish_seen_subcommand_from check path" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand config; and not __fish_seen_subcommand_from check path" -f -a "check" -d 'Say what is wrong with xq.toml, if anything'
complete -c xq -n "__fish_xq_using_subcommand config; and not __fish_seen_subcommand_from check path" -f -a "path" -d 'Print where xq.toml is'
complete -c xq -n "__fish_xq_using_subcommand config; and __fish_seen_subcommand_from check" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand config; and __fish_seen_subcommand_from check" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand config; and __fish_seen_subcommand_from check" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand config; and __fish_seen_subcommand_from check" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand config; and __fish_seen_subcommand_from check" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand config; and __fish_seen_subcommand_from path" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand config; and __fish_seen_subcommand_from path" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand config; and __fish_seen_subcommand_from path" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand config; and __fish_seen_subcommand_from path" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand config; and __fish_seen_subcommand_from path" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand reload" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand reload" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand reload" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand reload" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand reload" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand remove" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand remove" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand remove" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand remove" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand remove" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand clean" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand clean" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand clean" -l all -d 'Failed, killed, blocked and interrupted ones too'
complete -c xq -n "__fish_xq_using_subcommand clean" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand clean" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand clean" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand wait" -l progress -d '`json`: the suite\'s events on stderr (docs/events.md)' -r
complete -c xq -n "__fish_xq_using_subcommand wait" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand wait" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand wait" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand wait" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand wait" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand first" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand first" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand first" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand first" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand first" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand move" -l before -d 'Just before this job' -r
complete -c xq -n "__fish_xq_using_subcommand move" -l after -d 'Just after this job' -r
complete -c xq -n "__fish_xq_using_subcommand move" -s g -l group -d 'Put the job at the end of this group\'s jobs of the same priority' -r
complete -c xq -n "__fish_xq_using_subcommand move" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand move" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand move" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand move" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand move" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand bump" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand bump" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand bump" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand bump" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand bump" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand priority" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand priority" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand priority" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand priority" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand priority" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand events" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand events" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand events" -l json -d 'A JSON object a line'
complete -c xq -n "__fish_xq_using_subcommand events" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand events" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand events" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand daemon" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand daemon" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand daemon" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand daemon" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand daemon" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand shutdown" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand shutdown" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand shutdown" -l force -d 'Even with jobs running: they end, and are interrupted'
complete -c xq -n "__fish_xq_using_subcommand shutdown" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand shutdown" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand shutdown" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand service; and not __fish_seen_subcommand_from install uninstall" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand service; and not __fish_seen_subcommand_from install uninstall" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand service; and not __fish_seen_subcommand_from install uninstall" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand service; and not __fish_seen_subcommand_from install uninstall" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand service; and not __fish_seen_subcommand_from install uninstall" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand service; and not __fish_seen_subcommand_from install uninstall" -f -a "install" -d 'Write and enable systemd user units (on macOS, a launchd agent)'
complete -c xq -n "__fish_xq_using_subcommand service; and not __fish_seen_subcommand_from install uninstall" -f -a "uninstall" -d 'Disable them and remove their files'
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from install" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from install" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from install" -s n -l dry-run -d 'Only print what it would write'
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from install" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from install" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from install" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from uninstall" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from uninstall" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from uninstall" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from uninstall" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand service; and __fish_seen_subcommand_from uninstall" -s h -l help -d 'Print help'
