complete -c xrecv -l xv-config-dir -d 'xv configuration directory for existing identities and pairings' -r -f -a "(__fish_complete_directories)"
complete -c xrecv -l name -d 'Receiver name advertised on the LAN (defaults to the hostname)' -r
complete -c xrecv -s o -l output -d 'Save files here (defaults to ~/Downloads/xsend)' -r -f -a "(__fish_complete_directories)"
complete -c xrecv -l bind -d 'Bind an IPv4 address and UDP port (defaults to an available port)' -r
complete -c xrecv -l lan-only -d 'Use only direct addresses on the local network'
complete -c xrecv -l listen -d 'Listen for files and clipboard transfers from paired senders'
complete -c xrecv -l pair -d 'Show a four-digit PIN and allow one pairing attempt'
complete -c xrecv -l no-mdns -d 'Skip the local network announcement'
complete -c xrecv -l no-clipboard -d 'Accept files only in paired listener mode'
complete -c xrecv -l json -d 'Emit receiver events as JSON, including the full receiver public key'
complete -c xrecv -l help-llm -d 'Print how to use xsend and xrecv, written for a language model'
complete -c xrecv -s h -l help -d 'Print help'
complete -c xrecv -s V -l version -d 'Print version'
