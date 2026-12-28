complete -c xs -l plan -d 'save what the copy would do in FILE, and change nothing else' -r
complete -c xs -l apply -d 'do what the plan in FILE says, unless either side changed since' -r
complete -c xs -l explain -d 'say whether the copy would send this file, and why, and change nothing' -r
complete -c xs -l skip -d 'leave out a named set: junk, caches, build or your own; `list` shows them' -r
complete -c xs -l only -d 'copy only these paths inside the source, in their places' -r
complete -c xs -s B -l block-size -d 'compare changed files in blocks of SIZE, 1K to 256K' -r
complete -c xs -l checksum-choice -d 'blake3, which stands up to files made to collide, or xxh128 (the default), xxh3 or auto' -r
complete -c xs -l port -d 'the port of the remote ssh server' -r
complete -c xs -l contimeout -d 'give up connecting over ssh after this long' -r
complete -c xs -l stop-after -d 'stop the copy after so long, as Ctrl-C does (exit 30); the same command goes on from there' -r
complete -c xs -l stop-at -d 'stop the copy at a time of day such as 23:30, or a date such as 2026-12-31T23:59' -r
complete -c xs -l iconv -d 'convert file names between two charsets, such as utf-8,latin1' -r
complete -c xs -l info -d 'choose what is said; `help` lists the names' -r
complete -c xs -l stderr -d 'errors, or all to write everything to standard error' -r
complete -c xs -l newer-than -d 'copy only files changed since WHEN: an age such as 7d, or a date' -r
complete -c xs -l older-than -d 'copy only files last changed before WHEN' -r
complete -c xs -l snapshot-dest -d 'after a copy without errors, take a snapshot of the ZFS dataset that received it, called NAME and the time' -r
complete -c xs -l then -d 'after a copy without errors, run COMMAND on the computer that received it' -r
complete -c xs -l then-if-changed -d 'as --then, if the copy changed files' -r
complete -c xs -l metrics -d 'answer http://ADDRESS:PORT/metrics with how far the copy is, for Prometheus' -r
complete -c xs -l usermap -d 'give files of some owners to others' -r
complete -c xs -l groupmap -d 'give files of some groups to others' -r
complete -c xs -s M -l remote-option -d 'give --fake-super or --super to the other end only' -r
complete -c xs -l reconnect -d 'when the connection of a remote copy is lost, connect again and go on, giving up after N failures in a row (default 12)' -r
complete -c xs -l memory -d 'keep each end\'s buffers within SIZE, at least 32M (default: up to 128M, less when memory is short)' -r
complete -c xs -s j -l jobs -d 'worker threads or connections per download (default 4)' -r
complete -c xs -s e -l rsh -d 'remote shell (or $XSYNC_RSH, $RSYNC_RSH)' -r
complete -c xs -l rsync-path -d 'remote program (default: xs-rs, then $XSYNC_REMOTE_PATH, then xs, each on the PATH or in ~/.local/bin)' -r
complete -c xs -l progress -d 'the live display; =json writes the suite\'s NDJSON events to stderr (docs/events.md); =never turns it off' -r
complete -c xs -l install -d 'install or upgrade HOST:~/.local/bin/xs' -r
complete -c xs -l receiver-sandbox -d 'confine a Linux filesystem --server receiver to ROOT' -r
complete -c xs -l require-version -d 'refuse a remote not built from git COMMIT (7+ hex digits)' -r
complete -c xs -l lanes -d 'fix the xsh data lane count from 0 to 16 (default adaptive)' -r
complete -c xs -s s -l split -d 'connections per HTTP(S) download (default 4)' -r
complete -c xs -s x -l max-connection-per-server -d 'cap the simultaneous connections to a server per download' -r
complete -c xs -l max-concurrent-downloads -d 'simultaneous HTTP(S) files (default 4)' -r
complete -c xs -s k -l min-split-size -d 'minimum HTTP range size in bytes (optional K, M or G)' -r
complete -c xs -s d -l dir -d 'download directory' -r
complete -c xs -s o -l out -d 'filename for a single download' -r
complete -c xs -s i -l input-file -d 'read one URL per line from LIST, or stdin with -' -r
complete -c xs -l checksum -d 'verify SHA-256, SHA-512 or BLAKE3 before publishing a download' -r
complete -c xs -l max-tries -d 'attempts per HTTP request (default 3)' -r
complete -c xs -l retry-wait -d 'delay between HTTP attempts (default 1 second)' -r
complete -c xs -l timeout -d 'HTTP read and write timeout (default 30 seconds)' -r
complete -c xs -l connect-timeout -d 'HTTP connection timeout (default 15 seconds)' -r
complete -c xs -l header -d 'add an HTTP request header (repeatable)' -r
complete -c xs -l user-agent -d 'HTTP User-Agent' -r
complete -c xs -l referer -d 'HTTP Referer' -r
complete -c xs -s a -l archive -d 'archive mode'
complete -c xs -s n -l dry-run -d 'show what would change and write nothing'
complete -c xs -l safe-links -d 'skip symlinks whose targets leave the transfer root'
complete -c xs -l inplace -d 'update existing regular files in place, preserving hardlinks'
complete -c xs -l no-clone -d 'write a local copy\'s bytes anew, instead of sharing large files\' storage where the filesystem can clone them'
complete -c xs -l explain-cmd -d 'say in words what the command would do, and do nothing'
complete -c xs -l no-mkpath -d 'stop if the destination\'s parent folder is missing, rather than create it and say so'
complete -c xs -l gitignore -d 'leave out what the source\'s .gitignore files name, in each folder as git does'
complete -c xs -l no-git-dir -d 'leave out .git too'
complete -c xs -s y -l fuzzy -d 'compare a new file with one of a similar name in its folder'
complete -c xs -l dedup -d 'send large files (over 512K) with the same contents once, and make the others from it there'
complete -c xs -l immutable -d 'skip names that are there, and check a new file named after its BLAKE3 against it'
complete -c xs -l detect-renames -d 'do not send large files (over 1M) again that were only moved in the source'
complete -c xs -s 4 -l ipv4 -d 'connect over IPv4 only (ssh)'
complete -c xs -s 6 -l ipv6 -d 'connect over IPv6 only (ssh)'
complete -c xs -l ignore-missing-args -d 'go on without a source that is not there, rather than fail'
complete -c xs -l delete-missing-args -d 'as --ignore-missing-args, and delete it at the destination'
complete -c xs -l no-implied-dirs -d 'with -R, leave the folders on the way to a source as they are at the destination'
complete -c xs -l notify -d 'say on the desktop when the run has ended, or run COMMAND'
complete -c xs -l tui -d 'show the copy on the whole terminal, with keys to hold it and to change its rate and the number of its workers'
complete -c xs -l allow-sleep -d 'let this computer sleep during a long copy'
complete -c xs -l nice -d 'give way to other programs, at the processors and the disks of both ends'
complete -c xs -l remote-sudo -d 'run the other end as root, where sudo needs no password for it'
complete -c xs -l fake-super -d 'keep owners, set-id bits and devices in an attribute of each file'
complete -c xs -l eject -d 'unmount the destination\'s removable disk after a copy without errors'
complete -c xs -l no-defaults -d 'ignore ~/.config/xsync/config and $XSYNC_OPTS, whose options go before the command line\'s'
complete -c xs -l confirm -d 'say how much would be copied and how much room there is, and ask before starting'
complete -c xs -l no-atomic -d 'write a large new file under its own name, not under a temporary one until it is whole'
complete -c xs -l trash -d 'move files that are replaced or deleted into DST/.xs-trash, from where xs undo or xs trash puts them back'
complete -c xs -s z -l compress -d 'zstd frames'
complete -c xs -l no-auto-compress -d 'pushing without -z, never compress (by default a pushing client compresses while the link is slower than compression)'
complete -c xs -l direct -d 'over ssh, send file data on sealed TCP connections of its own; hosts.toml can ask for it (direct = true under [host.xs]), and --no-direct turns it off'
complete -c xs -l upgrade -d 'install the latest signed release over this executable'
complete -c xs -l force -d 'with --install or --upgrade, permit a downgrade'
complete -c xs -l insecure-mirror -d 'with --install or --upgrade, allow a signed HTTP or file mirror'
complete -c xs -l no-fallback -d 'fail, rather than run rsync, when the remote has no xs'
complete -c xs -l require-same-version -d 'refuse a remote that is not this build, before writing (exit 15)'
complete -c xs -l require-pq -d 'refuse a connection without a post-quantum key exchange (or $XSYNC_REQUIRE_PQ=1)'
complete -c xs -l write-devices -d 'stream a raw or compressed image to a block device (Linux)'
complete -c xs -l force-device -d 'allow a mounted, busy or non-removable target (Linux)'
complete -c xs -l no-verify -d 'skip reading the written device back (Linux)'
complete -c xs -l server -d 'speak the server side on stdin/stdout'
complete -c xs -l browse -d 'serve a read-only browse session on stdin/stdout (file managers)'
complete -c xs -l help-llm -d 'print how to use xs, written for a language model'
complete -c xs -l download -d 'select HTTP(S) mode explicitly for an input list'
complete -c xs -s c -l continue -d 'resume HTTP(S) downloads from verified partial data (default on)'
complete -c xs -l allow-overwrite -d 'allow HTTP(S) downloads to replace an existing regular file'
# HOST:PATH: what is there, asked over ssh (xs --complete-path).
function __xs_remote_paths
    set -l word (commandline -ct | string unescape)
    string match -qr '^[A-Za-z0-9_][^/:]*:(?!//)' -- "$word"
    and command xs --complete-path "$word" 2>/dev/null
end
complete -c xs -a '(__xs_remote_paths)'
