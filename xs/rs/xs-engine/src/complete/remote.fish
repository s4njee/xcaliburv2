# HOST:PATH: what is there, asked over ssh (xs --complete-path).
function __xs_remote_paths
    set -l word (commandline -ct | string unescape)
    string match -qr '^[A-Za-z0-9_][^/:]*:(?!//)' -- "$word"
    and command xs --complete-path "$word" 2>/dev/null
end
complete -c xs -a '(__xs_remote_paths)'
