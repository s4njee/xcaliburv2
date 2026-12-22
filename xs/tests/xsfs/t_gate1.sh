# Gate 1 (xs/xs-kernel.md), run as the test VM's init by tests/xsfs/run.sh.
#
# xsfs.ko mounts an export of xsfs-server over TLS 1.3. xsfs-tlshd runs the handshake
# through the kernel's upcall and checks the server's certificate for the mount's
# server name; the server requires a client certificate from its CA. The checks:
#   - bad sources are refused, and with no handshake agent the mount says so;
#   - the mounted tree matches the backing tree (names, sizes, inode numbers, blocks, data);
#   - the kernel's socket really runs kTLS in both directions;
#   - a wrong server name, an untrusted client and an unknown export are refused;
#   - a stalled request can be killed, times out with timeo=, and a lazy unmount with a
#     stalled request in flight still lets the module unload;
#   - after the server dies, calls fail with EIO at once and the mount unmounts.
set -u
failures=0
fail() { echo "FAIL: $*"; failures=$((failures + 1)); }
pass() { echo "ok: $*"; }
check() { local what=$1; shift; if "$@"; then pass "$what"; else fail "$what"; fi; }
# Milliseconds since a start taken with $(now).
now() { echo "${EPOCHREALTIME/./}"; }
ms_since() { echo $(( ($(now) - $1) / 1000 )); }

ip link set lo up
modprobe tls || { echo "FAIL: cannot load the tls module"; exit 1; }
insmod /xsfs.ko || { echo "FAIL: cannot load xsfs.ko"; exit 1; }
check "xsfs is registered" grep -qw xsfs /proc/filesystems
mkdir -p /mnt/xs /mnt/st /mnt/to

# --- The export: a few kinds of file, a byte name, a 3 MiB file, a hard-link pair.
ex=/tmp/export
mkdir -p $ex/sub/deeper
printf 'hello, xsfs\n' > $ex/hello.txt
head -c 3145739 /dev/urandom > $ex/big.bin
printf 'spaces\n' > "$ex/a name with spaces"
printf 'bytes\n' > "$ex/caf"$'\xc3\xa9-\xff'
for i in {1..40}; do printf '%s\n' "$i" > "$ex/sub/f$i"; done
printf 'deep\n' > $ex/sub/deeper/leaf
ln $ex/hello.txt $ex/sub/hardlink
ln -s hello.txt $ex/link
truncate -s 1G $ex/sparse
printf 'end' >> $ex/sparse

# --- Bad sources, refused before any connection.
for bad in nohost ":/media" "nas:media" "nas:/" "nas:/a/b"; do
    if mount -t xsfs "$bad" /mnt/xs 2>/tmp/err; then
        fail "the source \"$bad\" was accepted"
        umount /mnt/xs
    else
        pass "refused \"$bad\": $(head -1 /tmp/err)"
    fi
done
if mount -t xsfs nas.example.net:/media /mnt/xs 2>/tmp/err; then
    fail "a host name with no addr= was accepted"
else
    pass "a host name needs addr=: $(head -1 /tmp/err)"
fi

# --- The server, then a mount with no handshake agent running.
xsfs-server --cert /server.pem --key /server.key --client-ca /ca.pem \
    --export media=$ex --listen 127.0.0.1:7470 2>/tmp/server.log &
server=$!
xsfs-server --cert /server.pem --key /server.key --client-ca /ca.pem \
    --export media=$ex --listen 127.0.0.1:7471 --stall read 2>/tmp/stalling.log &
stalling=$!
sleep 0.3
if mount -t xsfs -o servername=xsfs.test 127.0.0.1:/media /mnt/xs 2>/tmp/err; then
    fail "mounted with no handshake agent"
    umount /mnt/xs
else
    grep -q "no TLS handshake agent" /tmp/err && pass "no agent: $(head -1 /tmp/err)" ||
        fail "no agent, but: $(cat /tmp/err)"
fi

# Each agent logs to a file of its own, so waiting for one to start sees only its own line.
agents=0
start_agent() {
    agents=$((agents + 1))
    agent_log=/tmp/agent.$agents.log
    xsfs-tlshd --ca /ca.pem --cert "$1.pem" --key "$1.key" 2>"$agent_log" &
    agent=$!
    for _ in {1..50}; do
        grep -q "waiting for handshake requests" "$agent_log" && return
        sleep 0.1
    done
    fail "the handshake agent did not start: $(cat "$agent_log")"
}
start_agent /client

# --- The mount itself.
if ! mount -t xsfs -o ro,nosuid,nodev,servername=xsfs.test 127.0.0.1:/media /mnt/xs 2>/tmp/err; then
    fail "mount over TLS: $(cat /tmp/err)"
    echo "--- server"; cat /tmp/server.log; echo "--- agent"; cat /tmp/agent.*.log; dmesg | tail -20
    exit 1
fi
pass "mounted over TLS"
check "findmnt says xsfs" test "$(findmnt -n -o FSTYPE --mountpoint /mnt/xs)" = xsfs
findmnt -n -o SOURCE,FSTYPE,OPTIONS --mountpoint /mnt/xs
check "statfs magic is xsfs" test "$(stat -f -c %t /mnt/xs)" = 78736673
check "the agent handed over a TLS 1.3 session" grep -q "TLS 1.3 session with xsfs.test" "$agent_log"
check "the server verified the client's certificate" grep -q "client certificate verified" /tmp/server.log
grep -E "TlsCurr(Tx|Rx)Sw" /proc/net/tls_stat | tr -s ' ' | tr '\n' ' '; echo
check "the kernel socket runs kTLS for sending" grep -Eq "TlsCurrTxSw[[:space:]]+1" /proc/net/tls_stat
check "the kernel socket runs kTLS for receiving" grep -Eq "TlsCurrRxSw[[:space:]]+1" /proc/net/tls_stat

ls -la /mnt/xs
check "cat reads a file" test "$(cat /mnt/xs/hello.txt)" = "hello, xsfs"
check "a 3 MiB file matches" cmp $ex/big.bin /mnt/xs/big.bin
check "a name with spaces" test "$(cat "/mnt/xs/a name with spaces")" = spaces
check "a name that is not UTF-8" test "$(cat "/mnt/xs/caf"$'\xc3\xa9-\xff')" = bytes
check "a deep path" test "$(cat /mnt/xs/sub/deeper/leaf)" = deep
check "the end of a 1 GiB sparse file" test "$(tail -c 3 /mnt/xs/sparse)" = end
(cd $ex && find . | sort) > /tmp/want.find
(cd /mnt/xs && find . | sort) > /tmp/got.find
check "find lists the same tree" cmp /tmp/want.find /tmp/got.find
statline() { (cd "$1" && find . -exec stat -c '%n %f %s %b %h %i %u %g %Y' {} + | sort); }
statline $ex > /tmp/want.stat
statline /mnt/xs > /tmp/got.stat
check "stat agrees on every entry (type, mode, size, blocks, links, inode, owner, mtime)" \
    cmp /tmp/want.stat /tmp/got.stat || diff /tmp/want.stat /tmp/got.stat 2>/dev/null | head
check "the hard-link pair shares an inode" \
    test "$(stat -c %i /mnt/xs/hello.txt)" = "$(stat -c %i /mnt/xs/sub/hardlink)"
check "du agrees" test "$(du -s -B1 $ex | cut -f1)" = "$(du -s -B1 /mnt/xs | cut -f1)"
check "du --apparent-size agrees" \
    test "$(du -s -B1 --apparent-size $ex | cut -f1)" = "$(du -s -B1 --apparent-size /mnt/xs | cut -f1)"
check "df reports the backing filesystem" \
    test "$(df -B1 --output=size $ex | tail -1)" = "$(df -B1 --output=size /mnt/xs | tail -1)"
df -h /mnt/xs | tail -1
if cat /mnt/xs/nothing 2>/dev/null; then fail "a missing file was read"; else pass "a missing file is ENOENT"; fi
pids=()
for i in {1..8}; do cmp $ex/big.bin /mnt/xs/big.bin & pids+=($!); done
ok=0
for pid in "${pids[@]}"; do wait "$pid" && ok=$((ok + 1)); done
check "8 concurrent readers all match" test "$ok" = 8

# --- Refusals.
if mount -t xsfs -o servername=wrong.test 127.0.0.1:/media /mnt/to 2>/tmp/err; then
    fail "a certificate for xsfs.test was accepted as wrong.test"
    umount /mnt/to
else
    pass "wrong server name: $(head -1 /tmp/err)"
fi
if mount -t xsfs -o servername=xsfs.test 127.0.0.1:/nope /mnt/to 2>/tmp/err; then
    fail "an unknown export was mounted"
    umount /mnt/to
else
    pass "unknown export: $(head -1 /tmp/err)"
fi
kill $agent; wait $agent 2>/dev/null
start_agent /rogue-client
if mount -t xsfs -o servername=xsfs.test,timeo=5 127.0.0.1:/media /mnt/to 2>/tmp/err; then
    fail "a client certificate from another CA was accepted"
    umount /mnt/to
else
    pass "untrusted client: $(head -1 /tmp/err)"
fi
check "the server logged the refused client" grep -qi "handshake failed" /tmp/server.log
kill $agent; wait $agent 2>/dev/null
start_agent /client

# --- Stalled requests: the stalling server never answers READ.
if mount -t xsfs -o servername=xsfs.test,port=7471,timeo=60 127.0.0.1:/media /mnt/st 2>/tmp/err; then
    t=$(now)
    cat /mnt/st/hello.txt > /dev/null 2>&1 &
    reader=$!
    sleep 1
    check "a reader is stalled on READ" kill -0 $reader
    kill -9 $reader
    wait $reader 2>/dev/null
    took=$(ms_since "$t")
    check "the stalled reader dies at once when killed (${took} ms after the start, 1000 of them asleep)" \
        test "$took" -lt 2000
    umount /mnt/st
else
    fail "mount the stalling server: $(cat /tmp/err)"
fi
if mount -t xsfs -o servername=xsfs.test,port=7471,timeo=2 127.0.0.1:/media /mnt/st 2>/tmp/err; then
    t=$(now)
    if cat /mnt/st/hello.txt > /dev/null 2>/tmp/err; then
        fail "a stalled read succeeded"
    else
        took=$(ms_since "$t")
        check "a stalled read fails after timeo=2 (${took} ms: $(head -1 /tmp/err))" \
            test "$took" -ge 1900 -a "$took" -lt 4000
    fi
    # A lazy unmount with a stalled request in flight; the module must still unload later.
    cat /mnt/st/big.bin > /dev/null 2>&1 &
    reader=$!
    sleep 0.5
    check "a second reader is stalled" kill -0 $reader
    check "lazy unmount with a request in flight" umount -l /mnt/st
    kill -9 $reader
    wait $reader 2>/dev/null
else
    fail "mount the stalling server with timeo=2: $(cat /tmp/err)"
fi

# --- Server loss.
kill -9 $server
wait $server 2>/dev/null
t=$(now)
if ls /mnt/xs > /dev/null 2>/tmp/err; then
    fail "ls worked after the server died"
else
    took=$(ms_since "$t")
    check "after server loss, ls fails at once (${took} ms: $(head -1 /tmp/err))" test "$took" -lt 1000
fi
if stat /mnt/xs/hello.txt > /dev/null 2>&1; then fail "stat worked after the server died"; else pass "stat fails too"; fi
check "the mount unmounts after server loss" umount /mnt/xs
dmesg | grep xsfs | tail -5

kill $stalling $agent 2>/dev/null
wait 2>/dev/null
check "no receiver threads are left" test -z "$(grep -l '^xsfs-rcv' /proc/[0-9]*/comm 2>/dev/null)"
check "the module unloads" rmmod xsfs
if dmesg | grep -Eq "BUG|WARNING|Oops|refcount|leak"; then
    fail "the kernel logged a problem"
    dmesg | grep -E -A5 "BUG|WARNING|Oops|refcount|leak" | head -40
fi

if [ "$failures" -ne 0 ]; then
    echo "--- server"; cat /tmp/server.log; echo "--- agents"; cat /tmp/agent.*.log
    echo "FAILED: $failures"
    exit 1
fi
echo PASS
