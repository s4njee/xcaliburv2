complete -c xxbackupd -l config -d 'Where the settings are [/etc/xxbackup or ~/.config/xxbackup]' -r -F
complete -c xxbackupd -l socket -d 'Where to listen [/run/xxbackup or $XDG_RUNTIME_DIR/xxbackup, daemon.sock]' -r -F
complete -c xxbackupd -l state -d 'Where to remember what ran [/var/lib/xxbackup or ~/.local/state/xxbackup]' -r -F
complete -c xxbackupd -l system -d 'Serve the whole computer and not only the user who starts it'
complete -c xxbackupd -s h -l help -d 'Print help'
complete -c xxbackupd -s V -l version -d 'Print version'
