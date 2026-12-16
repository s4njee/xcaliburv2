complete -c xs-rs -s j -l jobs -d 'worker threads or connections per download (default 4)' -r
complete -c xs-rs -s e -l rsh -d 'remote shell (or $XSYNC_RSH, $RSYNC_RSH)' -r
complete -c xs-rs -l rsync-path -d 'remote program (default: xs-rs, ~/.local/bin/xs-rs, $XSYNC_REMOTE_PATH, then the C++ xs)' -r
complete -c xs-rs -l progress -d 'the live display; =json writes the suite\'s NDJSON events to stderr (docs/events.md); =never turns it off' -r
complete -c xs-rs -l install -d 'install or upgrade HOST:~/.local/bin/xs-rs' -r
complete -c xs-rs -l receiver-sandbox -d 'confine a Linux filesystem --server receiver to ROOT' -r
complete -c xs-rs -l lanes -d 'fix the xsh data lane count from 0 to 16 (default adaptive)' -r
complete -c xs-rs -s s -l split -d 'connections per HTTP(S) download (default 4)' -r
complete -c xs-rs -s x -l max-connection-per-server -d 'cap the simultaneous connections to a server per download' -r
complete -c xs-rs -l max-concurrent-downloads -d 'simultaneous HTTP(S) files (default 4)' -r
complete -c xs-rs -s k -l min-split-size -d 'minimum HTTP range size in bytes (optional K, M or G)' -r
complete -c xs-rs -s d -l dir -d 'download directory' -r
complete -c xs-rs -s o -l out -d 'filename for a single download' -r
complete -c xs-rs -s i -l input-file -d 'read one URL per line from LIST, or stdin with -' -r
complete -c xs-rs -l checksum -d 'verify SHA-256, SHA-512 or BLAKE3 before publishing a download' -r
complete -c xs-rs -l max-tries -d 'attempts per HTTP request (default 3)' -r
complete -c xs-rs -l retry-wait -d 'delay between HTTP attempts (default 1 second)' -r
complete -c xs-rs -l timeout -d 'HTTP read and write timeout (default 30 seconds)' -r
complete -c xs-rs -l connect-timeout -d 'HTTP connection timeout (default 15 seconds)' -r
complete -c xs-rs -l header -d 'add an HTTP request header (repeatable)' -r
complete -c xs-rs -l user-agent -d 'HTTP User-Agent' -r
complete -c xs-rs -l referer -d 'HTTP Referer' -r
complete -c xs-rs -s a -l archive -d 'archive mode'
complete -c xs-rs -s n -l dry-run -d 'show what would change and write nothing'
complete -c xs-rs -l safe-links -d 'skip symlinks whose targets leave the transfer root'
complete -c xs-rs -l inplace -d 'update existing regular files in place, preserving hardlinks'
complete -c xs-rs -s z -l compress -d 'zstd frames'
complete -c xs-rs -l no-auto-compress -d 'pushing without -z, never compress (by default a pushing client compresses while the link is slower than compression)'
complete -c xs-rs -l direct -d 'over ssh, send file data on sealed TCP connections of its own; hosts.toml can ask for it (direct = true under [host.xs]), and --no-direct turns it off'
complete -c xs-rs -l upgrade -d 'install the latest signed release over this executable'
complete -c xs-rs -l force -d 'with --install or --upgrade, permit a downgrade'
complete -c xs-rs -l insecure-mirror -d 'with --install or --upgrade, allow a signed HTTP or file mirror'
complete -c xs-rs -l no-fallback -d 'fail, rather than run rsync, when the remote has no xs-rs'
complete -c xs-rs -l require-pq -d 'refuse a connection without a post-quantum key exchange (or $XSYNC_REQUIRE_PQ=1)'
complete -c xs-rs -l write-devices -d 'stream a raw or compressed image to a block device (Linux)'
complete -c xs-rs -l force-device -d 'allow a mounted, busy or non-removable target (Linux)'
complete -c xs-rs -l no-verify -d 'skip reading the written device back (Linux)'
complete -c xs-rs -l server -d 'speak the server side on stdin/stdout'
complete -c xs-rs -l browse -d 'serve a read-only browse session on stdin/stdout (file managers)'
complete -c xs-rs -l download -d 'select HTTP(S) mode explicitly for an input list'
complete -c xs-rs -s c -l continue -d 'resume HTTP(S) downloads from verified partial data (default on)'
complete -c xs-rs -l allow-overwrite -d 'allow HTTP(S) downloads to replace an existing regular file'
