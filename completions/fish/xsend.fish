complete -c xsend -l xv-config-dir -d 'xv configuration directory for existing identities and pairings' -r -f -a "(__fish_complete_directories)"
complete -c xsend -l code -d 'Send to the one-time code printed by xrecv' -r
complete -c xsend -l pair -d 'Pair with a receiver running xrecv --pair (reads its PIN from stdin)' -r
complete -c xsend -l name -d 'Name shown to the receiver when pairing' -r
complete -c xsend -l lan-only -d 'Use only direct addresses on the local network'
complete -c xsend -s r -l recursive -d 'Send a directory and its contents'
complete -c xsend -l clip -d 'Send the local Wayland clipboard (text or image)'
complete -c xsend -l help-llm -d 'Print how to use xsend and xrecv, written for a language model'
complete -c xsend -s h -l help -d 'Print help'
complete -c xsend -s V -l version -d 'Print version'
