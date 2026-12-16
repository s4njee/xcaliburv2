# xsh: hosts from hosts.toml and the paired peers, or the commands that manage the local daemon.
function __xsh_needs_host
    for word in (commandline -opc)[2..]
        string match -q -- '-*' $word; or return 1
    end
end
complete -c xsh -f
complete -c xsh -n __xsh_needs_host -a '(xsh __hosts 2>/dev/null)' -d 'Paired host'
complete -c xsh -n '__fish_seen_subcommand_from ping trace stats' -a '(xsh __hosts 2>/dev/null)' -d 'Paired host'
complete -c xsh -n '__fish_seen_subcommand_from cp' -F -a '(xsh __hosts 2>/dev/null | string replace -r \$ :)'
for entry in 'install:Install the systemd user service' 'uninstall:Remove the service' 'reload:Reload the configuration' 'status:Show connections and services' 'peers:List paired peers' 'fleet:Probe every host' 'stats:Stream host telemetry' 'pair:Pair hosts over ssh' 'cp:Copy files with xs-rs' 'log:Show who used the daemon' 'relay:Run a relay' 'ping:Measure the round trip' 'trace:Test every path'
    set -l parts (string split -m1 : $entry)
    complete -c xsh -n '__fish_is_nth_token 1' -a $parts[1] -d $parts[2]
end
complete -c xsh -n __xsh_needs_host -s t -d 'Ask for a terminal'
complete -c xsh -n __xsh_needs_host -s N -d 'No command, forwards only'
complete -c xsh -n __xsh_needs_host -s f -d 'Go to the background'
complete -c xsh -n __xsh_needs_host -s v -d 'Say more'
complete -c xsh -n __xsh_needs_host -s S -x -a none -d 'Connect without the local daemon'
complete -c xsh -n __xsh_needs_host -s l -x -d 'Log in as this user'
complete -c xsh -n __xsh_needs_host -s L -x -d 'Forward a local port'
complete -c xsh -n __xsh_needs_host -s R -x -d 'Forward a remote port'
complete -c xsh -n __xsh_needs_host -s D -x -d 'SOCKS5 proxy on this port'
complete -c xsh -l session -x -d 'Create or attach to a named session'
complete -c xsh -l attach -d 'Attach to a running session'
complete -c xsh -l view -d 'Attach read-only'
complete -c xsh -l sessions -d 'List sessions'
complete -c xsh -l argv -d 'Run a program without a shell'
complete -c xsh -l lan-only -d 'Direct addresses only'
