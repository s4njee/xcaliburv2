# Names and ids of jobs, services and timers, from the daemon (xq __complete).
complete -c xq -n "__fish_xq_using_subcommand @JOBS@" -f -k -a "(command xq __complete jobs 2>/dev/null)"
complete -c xq -n "__fish_xq_using_subcommand @SERVICES@" -f -k -a "(command xq __complete services 2>/dev/null)"
complete -c xq -n "__fish_xq_using_subcommand timers; and __fish_seen_subcommand_from remove pause resume run" -f -a "(command xq __complete timers 2>/dev/null)"
