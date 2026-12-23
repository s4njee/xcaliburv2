#!/bin/sh
# ProxyCommand for an ssh worker inside WSL2 on a Windows machine (docs/hosts.md, `windows`):
#
#   ProxyCommand /path/to/wsl-proxy.sh <windows login> <distro> <sshd port>
#
# 1. Logs in to the Windows OpenSSH server and runs the distro's keeper through wsl.exe
#    (`xdis-wsl-keeper`, installed by scripts/setup-wsl-arch.sh). WSL starts on demand, with or without
#    a desktop login. The keeper starts sshd and prints the distro's address on WSL's NAT switch, which
#    changes whenever WSL restarts. Then it stays while connections to sshd last: WSL stops a distro
#    about 15 s after its last wsl.exe process ends, and open ssh connections don't count.
# 2. Forwards to that address with `ssh -W`, through the same Windows server.
#
# Not 127.0.0.1 (WSL's localhost forwarding), and not `wsl.exe … sshd -i` over a pipe: both go through
# WSL's Windows-to-Linux relay, which stalls for good when data flows both ways at once (60 MB each
# way: stuck after 49 MB), and a pipe never passes a closed connection on to the distro.
set -u
login=$1 distro=$2 port=$3
cache=${XDG_CACHE_HOME:-"$HOME/.cache"}/xdis-wsl-proxy/$login-$distro-$port
cached_addr=
if [ -r "$cache" ]; then
    IFS= read -r cached_addr <"$cache"
    case "$cached_addr" in *[!0-9.]*) cached_addr= ;; esac
fi
out=$(mktemp) || exit 1
keeper=
forward=

cleanup() {
    [ -z "$forward" ] || kill "$forward" 2>/dev/null
    [ -z "$keeper" ] || kill "$keeper" 2>/dev/null
    rm -f "$out"
}

# OpenSSH sends SIGHUP to ProxyCommand when the outer connection closes.
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

ssh -o BatchMode=yes "$login" "wsl.exe -d $distro -u root -- /usr/local/bin/xdis-wsl-keeper $port" \
    </dev/null >"$out" 2>/dev/null &
keeper=$!

# Preserve the ProxyCommand input when running the forwarder in the background.
# Waiting on it explicitly lets the shell handle a signal during the forward.
exec 3<&0
forward_to() {
    ssh -o BatchMode=yes -W "$1:$port" "$login" <&3 3<&- &
    forward=$!
    wait "$forward"
    status=$?
    forward=
    return "$status"
}

addr=
tries=0
while [ -z "$addr" ]; do
    addr=$(tr -d '\r\000' <"$out" | awk '/inet /{ split($4, a, "/"); print a[1]; exit }')
    if [ -z "$addr" ]; then
        tries=$((tries + 1))
        # An existing sshd can be reachable even when another keeper is slow or fails.
        if [ -n "$cached_addr" ] &&
            { [ "$tries" -eq 12 ] || ! kill -0 "$keeper" 2>/dev/null; }; then
            if forward_to "$cached_addr"; then
                exit 0
            fi
            cached_addr=
        fi
        if [ "$tries" -gt 300 ] || ! kill -0 "$keeper" 2>/dev/null; then
            echo "wsl-proxy: no address for $distro on $login" >&2
            exit 1
        fi
        sleep 0.1
    fi
done
rm -f "$out"
if (umask 077; mkdir -p "${cache%/*}"); then
    cache_tmp=$(mktemp "$cache.XXXXXXXX")
    if [ -n "$cache_tmp" ]; then
        if printf '%s\n' "$addr" >"$cache_tmp"; then
            mv -f "$cache_tmp" "$cache"
        fi
        rm -f "$cache_tmp"
    fi
fi
forward_to "$addr"
