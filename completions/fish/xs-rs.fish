complete -c xs-rs -s j -l jobs -d 'worker threads (default 4; -jN splits one large file)' -r
complete -c xs-rs -s e -l rsh -d 'remote shell (or $XSYNC_RSH, $RSYNC_RSH)' -r
complete -c xs-rs -l rsync-path -d 'remote program (default: xs-rs, ~/.local/bin/xs-rs, $XSYNC_REMOTE_PATH, then the C++ xs)' -r
complete -c xs-rs -l progress -d 'the live display; =json writes the suite\'s NDJSON events to stderr (docs/events.md); =never turns it off' -r
complete -c xs-rs -l install -d 'install this version at HOST:~/.local/bin/xs-rs' -r
complete -c xs-rs -s a -l archive -d 'archive mode'
complete -c xs-rs -s n -l dry-run -d 'show what would change and write nothing'
complete -c xs-rs -s z -l compress -d 'zstd frames'
complete -c xs-rs -l no-auto-compress -d 'pushing without -z, never compress (by default a pushing client compresses while the link is slower than compression)'
complete -c xs-rs -l force -d 'with --install, replace a newer or unknown version'
complete -c xs-rs -l no-fallback -d 'fail, rather than run rsync, when the remote has no xs-rs'
complete -c xs-rs -l require-pq -d 'refuse a connection without a post-quantum key exchange (or $XSYNC_REQUIRE_PQ=1)'
complete -c xs-rs -l server -d 'speak the server side on stdin/stdout'
