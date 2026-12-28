# Print an optspec for argparse to handle cmd's options that are independent of any subcommand.
function __fish_xq_global_optspecs
    string join \n queue-host= j/parallel= max-total= json a/all state= since= format= W/watch= q/quiet v/verbose color= help-llm h/help V/version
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
complete -c xq -n "__fish_xq_needs_command" -l max-total -d 'Jobs at once in all groups together (0: no limit); groups share them by weight' -r
complete -c xq -n "__fish_xq_needs_command" -l state -d 'Only jobs in these states (queued, running, paused, succeeded, failed, timed_out, killed, blocked, interrupted)' -r
complete -c xq -n "__fish_xq_needs_command" -l since -d 'Finished jobs since: 2d, 6h, yesterday 18:00 (default: a day)' -r
complete -c xq -n "__fish_xq_needs_command" -l format -d 'Columns: id, name, state, pri, group, host, start, time, cmd' -r
complete -c xq -n "__fish_xq_needs_command" -s W -l watch -d 'Redraw the table every SECONDS (2), like watch' -r
complete -c xq -n "__fish_xq_needs_command" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_needs_command" -l json -d 'Print the queue as JSON'
complete -c xq -n "__fish_xq_needs_command" -s a -l all -d 'Every job, however long ago it ended'
complete -c xq -n "__fish_xq_needs_command" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_needs_command" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_needs_command" -l help-llm -d 'Print this tool\'s page for language models'
complete -c xq -n "__fish_xq_needs_command" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xq -n "__fish_xq_needs_command" -s V -l version -d 'Print version'
complete -c xq -n "__fish_xq_needs_command" -f -a "add" -d 'Queue a command'
complete -c xq -n "__fish_xq_needs_command" -f -a "list" -d 'Show the queue (what `xq` alone does)'
complete -c xq -n "__fish_xq_needs_command" -f -a "run" -d 'Queue the jobs that a workflow file declares, as one batch'
complete -c xq -n "__fish_xq_needs_command" -f -a "top" -d 'One live screen: the queue, the services, the machines, and the selected job\'s output'
complete -c xq -n "__fish_xq_needs_command" -f -a "status" -d 'Say in a line how the queue is, for a prompt or a status bar'
complete -c xq -n "__fish_xq_needs_command" -f -a "edit" -d 'Change a job that has not started, in $EDITOR'
complete -c xq -n "__fish_xq_needs_command" -f -a "history" -d 'Search the jobs that left the queue (xq clean, or [history] keep in xq.toml)'
complete -c xq -n "__fish_xq_needs_command" -f -a "grep" -d 'Search the output of jobs; without JOBS all that is kept'
complete -c xq -n "__fish_xq_needs_command" -f -a "graph" -d 'Draw what waits for what'
complete -c xq -n "__fish_xq_needs_command" -f -a "timers" -d 'List the recurring jobs (--every, --cron) and when each is next due'
complete -c xq -n "__fish_xq_needs_command" -f -a "hosts" -d 'The machines from hosts.toml: how busy they are and what xq runs there'
complete -c xq -n "__fish_xq_needs_command" -f -a "show" -d 'Everything about one job'
complete -c xq -n "__fish_xq_needs_command" -f -a "log" -d 'Print a job\'s output'
complete -c xq -n "__fish_xq_needs_command" -f -a "start" -d 'Keep a command running as a service: xq start web -- npm run serve'
complete -c xq -n "__fish_xq_needs_command" -f -a "stop" -d 'Stop services; they stay defined, and xq start NAME starts them again'
complete -c xq -n "__fish_xq_needs_command" -f -a "ps" -d 'List the services: status, uptime, restarts, CPU and memory'
complete -c xq -n "__fish_xq_needs_command" -f -a "logs" -d 'Print the output of services together, each line with its service\'s name'
complete -c xq -n "__fish_xq_needs_command" -f -a "up" -d 'Start and update the services and jobs that a project\'s xq.toml declares'
complete -c xq -n "__fish_xq_needs_command" -f -a "down" -d 'Stop a project file\'s services'
complete -c xq -n "__fish_xq_needs_command" -f -a "signal" -d 'Send a signal to a running job or service: xq signal web USR1'
complete -c xq -n "__fish_xq_needs_command" -f -a "env" -d 'Print the environment a job starts with, or change its saved variables'
complete -c xq -n "__fish_xq_needs_command" -f -a "metrics" -d 'Print the services\' and the queue\'s numbers as OpenMetrics, for Prometheus'
complete -c xq -n "__fish_xq_needs_command" -f -a "pause" -d 'Stop starting jobs (all, or a group\'s); with JOBS, stop those running jobs (SIGSTOP)'
complete -c xq -n "__fish_xq_needs_command" -f -a "resume" -d 'Start jobs again; with JOBS, continue those paused jobs (SIGCONT)'
complete -c xq -n "__fish_xq_needs_command" -f -a "kill" -d 'Stop running jobs (SIGTERM, then SIGKILL after 10s); a queued job is taken out'
complete -c xq -n "__fish_xq_needs_command" -f -a "restart" -d 'Queue finished jobs again, as they were added; restart services'
complete -c xq -n "__fish_xq_needs_command" -f -a "stats" -d 'What jobs cost: runs, wall and CPU time, peak memory, bytes read and written'
complete -c xq -n "__fish_xq_needs_command" -f -a "config" -d 'Check xq.toml, or say where it is'
complete -c xq -n "__fish_xq_needs_command" -f -a "reload" -d 'Restart services one instance at a time; without NAMES, read xq.toml and hosts.toml again'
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
complete -c xq -n "__fish_xq_using_subcommand add" -s g -l group -d 'The job\'s group; each has its own number of slots [default: default, or xdis for its runs]' -r
complete -c xq -n "__fish_xq_using_subcommand add" -s n -l name -d 'A name to refer to it by, unique among jobs that have not finished' -r
complete -c xq -n "__fish_xq_using_subcommand add" -s l -l label -d 'A note to show in the queue' -r
complete -c xq -n "__fish_xq_using_subcommand add" -s p -l priority -d 'Higher starts first (default 0); equal ones start in queue order' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l after -d 'Start after these jobs have succeeded (3:exit=2: ended with 2); blocked if one does not' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l after-any -d 'Start after these jobs have finished, however they ended' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l at -d 'Not before TIME: 02:00, tomorrow 9:00, in 2h, 2026-12-24 18:00' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l every -d 'Queue it again every so often, starting now or at --at: 1h, 30m' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l cron -d 'Queue it at these times: \'0 2 * * *\' (minute, hour, day, month, weekday), @daily' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l overlap -d 'If a run is due before the last one finished: skip it, queue it after, or parallel' -r -f -a "skip\t''
queue\t''
parallel\t''"
complete -c xq -n "__fish_xq_using_subcommand add" -l window -d 'Only start between these times: 01:00-07:00' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l when -d 'Start when these hold: power, idle:10m, load<4, free:/data>50G, exists:PATH, host:NAME, cool' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l each -d 'A job for each file: --each \'*.mkv\' ffmpeg -i {} {.}.mp4 ({/} name, {//} folder, {/.} stem)' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l stdin -d 'Its input: a file, or - to save what comes on stdin (a pipe of its own is saved anyway)' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l progress-regex -d 'Read how far it is from its output: the number in brackets, as \'(\\d+)%\'' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l on -d 'Run on a host from hosts.toml, or `any` for the least loaded one' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l in -d 'With --on: send this file or folder there, to a folder of the job\'s own' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l out -d 'With --on: bring this file or folder back when it succeeds' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l timeout -d 'Stop it after this long: SIGTERM, then SIGKILL 10s later (timed_out)' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l retry -d 'Try again up to N times when it fails or times out' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l retry-delay -d 'Wait this long before each retry' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l retry-on -d 'Retry only these ends: exit codes, `signal`, `timeout`' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l on-success -d 'Run this shell line when it succeeds' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l on-failure -d 'Run this shell line when it fails, times out, or is blocked or interrupted' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l on-finish -d 'Run this shell line when it ends, however it ends' -r
complete -c xq -n "__fish_xq_using_subcommand add" -s e -l env -d 'Set a variable for the job (also passed to a remote host, and kept even if excluded)' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l env-file -d 'Read variables from this file (NAME=VALUE lines) each time it starts' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l env-pass -d 'Take this variable from the daemon\'s environment at each start, and never store it' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l stop-signal -d 'The signal that asks it to stop (default TERM)' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l stop-timeout -d 'How long it has to stop before SIGKILL (default 10s)' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l watch -d 'Run it again when these files or folders change (.gitignore is respected)' -r
complete -c xq -n "__fish_xq_using_subcommand add" -l ignore -d 'Changes to leave out: names and globs, as in .gitignore' -r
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
complete -c xq -n "__fish_xq_using_subcommand add" -l catch-up -d 'Run once, late, when the machine was off at the time'
complete -c xq -n "__fish_xq_using_subcommand add" -l window-stop -d 'Pause it outside the window too'
complete -c xq -n "__fish_xq_using_subcommand add" -l each-line -d 'A job for each line of stdin'
complete -c xq -n "__fish_xq_using_subcommand add" -l xdis -d 'With --each: one xdis run on all its machines (as with more than 10,000 files)'
complete -c xq -n "__fish_xq_using_subcommand add" -l now -d 'Start at once, past its group\'s slots and pause'
complete -c xq -n "__fish_xq_using_subcommand add" -l changes -d 'With --on: bring back every file it makes or changes in its folder'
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
complete -c xq -n "__fish_xq_using_subcommand run" -s n -l name -d 'The batch\'s name (default: the file\'s)' -r
complete -c xq -n "__fish_xq_using_subcommand run" -l profile -d 'Put [profile.NAME]\'s changes on top' -r
complete -c xq -n "__fish_xq_using_subcommand run" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand run" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand run" -l dry-run -d 'Only check the file, and print the jobs in the order they depend on one another'
complete -c xq -n "__fish_xq_using_subcommand run" -s w -l wait -d 'Wait for all of it, and exit 1 if a job did not succeed'
complete -c xq -n "__fish_xq_using_subcommand run" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand run" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand run" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand top" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand top" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand top" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand top" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand top" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand status" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand status" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand status" -l short -d 'As short as it gets (2▶ 5… 1✗), and nothing when there is nothing to say'
complete -c xq -n "__fish_xq_using_subcommand status" -l waybar -d 'JSON for waybar\'s custom module ("return-type": "json")'
complete -c xq -n "__fish_xq_using_subcommand status" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand status" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand status" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand edit" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand edit" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand edit" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand edit" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand edit" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand history" -l folder -d 'Only jobs that ran in this folder or below it' -r
complete -c xq -n "__fish_xq_using_subcommand history" -l state -d 'Only these states, separated by commas' -r
complete -c xq -n "__fish_xq_using_subcommand history" -l since -d 'Only jobs that ended since then: 7d, yesterday' -r
complete -c xq -n "__fish_xq_using_subcommand history" -s n -l number -d 'The most jobs to list' -r
complete -c xq -n "__fish_xq_using_subcommand history" -l log -d 'Print the end of this job\'s output, as it was kept' -r
complete -c xq -n "__fish_xq_using_subcommand history" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand history" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand history" -l json
complete -c xq -n "__fish_xq_using_subcommand history" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand history" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand history" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand grep" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand grep" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand grep" -s i -l ignore-case
complete -c xq -n "__fish_xq_using_subcommand grep" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand grep" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand grep" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand graph" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand graph" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand graph" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand graph" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand graph" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand timers; and not __fish_seen_subcommand_from remove pause resume run" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand timers; and not __fish_seen_subcommand_from remove pause resume run" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand timers; and not __fish_seen_subcommand_from remove pause resume run" -l json -d 'Print them as JSON'
complete -c xq -n "__fish_xq_using_subcommand timers; and not __fish_seen_subcommand_from remove pause resume run" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand timers; and not __fish_seen_subcommand_from remove pause resume run" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand timers; and not __fish_seen_subcommand_from remove pause resume run" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand timers; and not __fish_seen_subcommand_from remove pause resume run" -f -a "remove" -d 'Queue no more jobs for these timers; the jobs there are stay'
complete -c xq -n "__fish_xq_using_subcommand timers; and not __fish_seen_subcommand_from remove pause resume run" -f -a "pause" -d 'Queue none until resumed'
complete -c xq -n "__fish_xq_using_subcommand timers; and not __fish_seen_subcommand_from remove pause resume run" -f -a "resume"
complete -c xq -n "__fish_xq_using_subcommand timers; and not __fish_seen_subcommand_from remove pause resume run" -f -a "run" -d 'Queue a run now, too'
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from remove" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from remove" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from remove" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from remove" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from remove" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from pause" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from pause" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from pause" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from pause" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from pause" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from resume" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from resume" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from resume" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from resume" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from resume" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from run" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from run" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from run" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from run" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from run" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand hosts; and not __fish_seen_subcommand_from drain resume" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand hosts; and not __fish_seen_subcommand_from drain resume" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand hosts; and not __fish_seen_subcommand_from drain resume" -l json -d 'Print them as JSON'
complete -c xq -n "__fish_xq_using_subcommand hosts; and not __fish_seen_subcommand_from drain resume" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand hosts; and not __fish_seen_subcommand_from drain resume" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand hosts; and not __fish_seen_subcommand_from drain resume" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand hosts; and not __fish_seen_subcommand_from drain resume" -f -a "drain" -d 'Start no new jobs there; those it runs go on'
complete -c xq -n "__fish_xq_using_subcommand hosts; and not __fish_seen_subcommand_from drain resume" -f -a "resume" -d 'Start jobs there again'
complete -c xq -n "__fish_xq_using_subcommand hosts; and __fish_seen_subcommand_from drain" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand hosts; and __fish_seen_subcommand_from drain" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand hosts; and __fish_seen_subcommand_from drain" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand hosts; and __fish_seen_subcommand_from drain" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand hosts; and __fish_seen_subcommand_from drain" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand hosts; and __fish_seen_subcommand_from resume" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand hosts; and __fish_seen_subcommand_from resume" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand hosts; and __fish_seen_subcommand_from resume" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand hosts; and __fish_seen_subcommand_from resume" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand hosts; and __fish_seen_subcommand_from resume" -s h -l help -d 'Print help'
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
complete -c xq -n "__fish_xq_using_subcommand log" -l since -d 'Only what was written since: 10m, 6h, yesterday 18:00' -r
complete -c xq -n "__fish_xq_using_subcommand log" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand log" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand log" -s f -l follow -d 'Keep printing what it writes until it ends; exit as it did'
complete -c xq -n "__fish_xq_using_subcommand log" -s t -l timestamps -d 'Put the time before each line'
complete -c xq -n "__fish_xq_using_subcommand log" -l stderr -d 'Only what a service wrote to stderr'
complete -c xq -n "__fish_xq_using_subcommand log" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand log" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand log" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand start" -s i -l instances -d 'Its instances: N, or `cores` for one a core. Each has XQ_INSTANCE (0, 1, …)' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l port-base -d 'Set PORT to N plus the instance\'s number' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l restart -d 'When it ends, start it again: always, on-failure or never' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l restart-delay -d 'Wait this long before a restart; doubled after each quick failure, up to a minute' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l max-restarts -d 'Give up (errored) after more restarts than this within --within' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l within -d 'The time --max-restarts counts in' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l min-uptime -d 'A run this long was a good start: the delay starts over' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l reload-signal -d 'What `xq reload` sends it instead of a restart: HUP' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l health-cmd -d 'It works when this shell line exits 0' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l health-http -d 'It works when this http:// address answers with 200 to 399' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l health-tcp -d 'It works when this port takes a connection' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l health-interval -d 'Time between checks' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l health-failures -d 'Failed checks in a row before it is restarted' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l health-start -d 'It may fail this long after a start, until a check first passes' -r
complete -c xq -n "__fish_xq_using_subcommand start" -s g -l group -d 'Take a slot in this group (without one, a service takes none)' -r
complete -c xq -n "__fish_xq_using_subcommand start" -s l -l label -d 'A note to show in `xq ps`' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l after -d 'Start after these have succeeded, or are ready if they are services' -r
complete -c xq -n "__fish_xq_using_subcommand start" -s e -l env -d 'Set a variable for it' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l on-failure -d 'Run this shell line when it is errored, or has ended for good with a failure' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l env-file -d 'Read variables from this file (NAME=VALUE lines) each time it starts' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l env-pass -d 'Take this variable from the daemon\'s environment at each start, and never store it' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l stop-signal -d 'The signal that asks it to stop (default TERM)' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l stop-timeout -d 'How long it has to stop before SIGKILL (default 10s)' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l watch -d 'Run it again when these files or folders change (.gitignore is respected)' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l ignore -d 'Changes to leave out: names and globs, as in .gitignore' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l cpus -d 'Keep it to these logical CPUs: 0-7,16' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l cores -d 'Give it N whole physical cores that no other job with --cores has' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l nice -d 'Give way to other programs: 1 to 19 (below 0 needs the right to it)' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l ionice -d 'Disk priority: idle, best-effort or best-effort:0 to :7' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l sched -d 'CPU scheduling: batch or idle' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l mem -d 'End it when it uses more memory than this: 8G' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l cpu -d 'Most CPU time, in percent of one CPU: 400% is four CPUs\' worth' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l io-weight -d 'Its share of the disks against others\': 1 to 10000 (default 100)' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l pids-max -d 'Most processes at once' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l needs -d 'Start only when this much is free, and keep it while it runs: cores=4,mem=8G,gpu=1' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l gpus -d 'Give it N GPUs of its own (CUDA_VISIBLE_DEVICES, ROCR_VISIBLE_DEVICES)' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand start" -l journal -d 'Send its output to journald, not to xq\'s log'
complete -c xq -n "__fish_xq_using_subcommand start" -s s -l shell -d 'Run the command as one line of /bin/sh (pipes, redirections)'
complete -c xq -n "__fish_xq_using_subcommand start" -l notify -d 'Send a notification when it stops for good'
complete -c xq -n "__fish_xq_using_subcommand start" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand start" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand start" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand stop" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand stop" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand stop" -l all -d 'Every service'
complete -c xq -n "__fish_xq_using_subcommand stop" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand stop" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand stop" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand ps" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand ps" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand ps" -l json -d 'Print them as JSON'
complete -c xq -n "__fish_xq_using_subcommand ps" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand ps" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand ps" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand logs" -s n -l lines -d 'The last N lines of each' -r
complete -c xq -n "__fish_xq_using_subcommand logs" -l since -d 'Only what was written since: 10m, 6h, yesterday 18:00' -r
complete -c xq -n "__fish_xq_using_subcommand logs" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand logs" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand logs" -s f -l follow -d 'Keep printing what they write'
complete -c xq -n "__fish_xq_using_subcommand logs" -s t -l timestamps -d 'Put the time before each line'
complete -c xq -n "__fish_xq_using_subcommand logs" -l stderr -d 'Only what a service wrote to stderr'
complete -c xq -n "__fish_xq_using_subcommand logs" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand logs" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand logs" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand up" -s f -l file -d 'The project file, from another folder' -r -F
complete -c xq -n "__fish_xq_using_subcommand up" -l profile -d 'Put [profile.NAME]\'s changes on top' -r
complete -c xq -n "__fish_xq_using_subcommand up" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand up" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand up" -s n -l dry-run -d 'Only check the file, and print what it declares'
complete -c xq -n "__fish_xq_using_subcommand up" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand up" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand up" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand down" -s f -l file -d 'The project file, from another folder' -r -F
complete -c xq -n "__fish_xq_using_subcommand down" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand down" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand down" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand down" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand down" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand signal" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand signal" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand signal" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand signal" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand signal" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand env" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand env" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand env" -l reveal -d 'Do not mask values of secret-looking names'
complete -c xq -n "__fish_xq_using_subcommand env" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand env" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand env" -s h -l help -d 'Print help'
complete -c xq -n "__fish_xq_using_subcommand metrics" -l listen -d 'Serve them over HTTP instead: 127.0.0.1:9101' -r
complete -c xq -n "__fish_xq_using_subcommand metrics" -l queue-host -d 'Address the queue on a paired xsh peer' -r
complete -c xq -n "__fish_xq_using_subcommand metrics" -l color -d 'Colour: auto, always or never' -r
complete -c xq -n "__fish_xq_using_subcommand metrics" -s q -l quiet -d 'Print less: errors only'
complete -c xq -n "__fish_xq_using_subcommand metrics" -s v -l verbose -d 'Print more'
complete -c xq -n "__fish_xq_using_subcommand metrics" -s h -l help -d 'Print help'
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
complete -c xq -n "__fish_xq_using_subcommand restart" -l failed -d 'Only those that did not succeed: xq restart %3 --failed'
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
# Names and ids of jobs, services and timers, from the daemon (xq __complete).
complete -c xq -n "__fish_xq_using_subcommand list edit grep graph show log signal env pause resume kill restart remove wait first move bump priority" -f -k -a "(command xq __complete jobs 2>/dev/null)"
complete -c xq -n "__fish_xq_using_subcommand start stop logs reload" -f -k -a "(command xq __complete services 2>/dev/null)"
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from remove pause resume run" -f -a "(command xq __complete timers 2>/dev/null)"
