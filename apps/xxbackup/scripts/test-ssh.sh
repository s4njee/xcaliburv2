#!/bin/sh
# Test SFTP and `xxbackup serve` over OpenSSH in a container, with keys and a known host made for
# this run. The lines of `role print` give each key its role. XXBACKUP_LINUX is the program for the server. Linux can do without it and builds one.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
server=${XXBACKUP_LINUX:-}
if [ -z "$server" ]; then
    [ "$(uname -s)" = Linux ] || { echo "set XXBACKUP_LINUX to a Linux build of xxbackup" >&2; exit 1; }
    (cd "$root" && cargo build --locked -p xxbackup)
    server=${CARGO_TARGET_DIR:-$root/../../target}/debug/xxbackup
fi
name=xxbackup-ssh-$$
work=$(mktemp -d)
trap 'docker rm -f "$name" >/dev/null 2>&1 || true; rm -rf "$work"' 0
trap 'exit 1' HUP INT TERM
docker build -q -t xxbackup-ssh - >/dev/null <<'DOCKER'
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends openssh-server \
    && mkdir -p /run/sshd && rm -f /etc/ssh/ssh_host_* && useradd -m -s /bin/sh backup-test
DOCKER
xxbackup() {
    (cd "$root" && cargo run --locked -q -p xxbackup -- --cache-dir "$work/cache" "$@")
}
for key in sftp backup maintenance auditor; do
    ssh-keygen -q -t ed25519 -N '' -f "$work/$key"
done
{
    echo "restrict,command=\"internal-sftp\" $(cat "$work/sftp.pub")"
    for role in backup maintenance auditor; do
        xxbackup --repo "ssh://server/~/served" role print "$role" --ssh-key "$work/$role.pub"
    done
} > "$work/authorized_keys"
docker run -d --name "$name" -p 127.0.0.1::22 -e KEYS="$(cat "$work/authorized_keys")" xxbackup-ssh sh -c '
    ssh-keygen -A >/dev/null
    install -d -o backup-test -m 700 /home/backup-test/.ssh
    echo "$KEYS" > /home/backup-test/.ssh/authorized_keys
    chown backup-test /home/backup-test/.ssh/authorized_keys
    exec /usr/sbin/sshd -D -e -o "Subsystem sftp internal-sftp" -o PasswordAuthentication=no' >/dev/null
docker cp -q "$server" "$name:/usr/local/bin/xxbackup"
docker exec "$name" chmod 755 /usr/local/bin/xxbackup
port=$(docker port "$name" 22/tcp | sed -n '1s/.*://p')
for _ in $(seq 50); do
    ssh-keyscan -T 1 -p "$port" 127.0.0.1 >/dev/null 2>&1 && break
    sleep 0.2
done
host_key=$(docker exec "$name" cut -d' ' -f1,2 /etc/ssh/ssh_host_ed25519_key.pub)
echo "[127.0.0.1]:$port $host_key" > "$work/known_hosts"
# The host is an alias, so this also tests that the user's configuration is read.
{
    for key in sftp backup maintenance auditor; do
        printf 'Host backup-%s\n    IdentityFile "%s"\n' "$key" "$work/$key"
    done
    cat <<CONFIG
Host backup-*
    HostName 127.0.0.1
    Port $port
    User backup-test
    IdentitiesOnly yes
    UserKnownHostsFile "$work/known_hosts"
    StrictHostKeyChecking yes
    BatchMode yes
CONFIG
} > "$work/config"
printf '#!/bin/sh\nexec ssh -F "%s" "$@"\n' "$work/config" > "$work/ssh"
chmod +x "$work/ssh"
cd "$root"
export XXB_SSH="$work/ssh"
XXB_TEST_SFTP="sftp://backup-sftp/~/conformance" \
    cargo test --locked -p xb-store --test backend sftp_backend_conforms_over_ssh -- --ignored --exact
XXB_TEST_REPO="sftp://backup-sftp/home/backup-test/some/repository" \
    cargo test --locked -p xxbackup --test local a_backup_goes_to_a_server_and_comes_back -- --ignored --exact
XXB_TEST_REPO="ssh://backup-maintenance/~/served/repository" \
    cargo test --locked -p xxbackup --test local a_backup_goes_to_a_server_and_comes_back -- --ignored --exact

refused() {
    message=$1
    shift
    if xxbackup "$@" 2>"$work/err"; then
        echo "not refused: $*" >&2
        exit 1
    fi
    grep "$message" "$work/err"
}
export XXB_REPO="ssh://backup-backup/~/served/other"
xxbackup init --encryption off
xxbackup backup scripts
xxbackup backup scripts
refused "append-only" forget --keep-last 1
xxbackup check --read-data
refused "does not allow this path" --repo "ssh://backup-backup/~/elsewhere" snapshots
export XXB_REPO="ssh://backup-auditor/~/served/other"
xxbackup check --read-data --no-lock
xxbackup restore latest --no-lock --target "$work/restored"
diff -r scripts "$work/restored$root/scripts"
refused "read-only" backup scripts
XXB_REPO="ssh://backup-maintenance/~/served/other" xxbackup forget --keep-last 1 --prune --grace 0s

# A server whose key is not known is refused.
: > "$work/known_hosts"
for repo in "sftp://backup-sftp/~/other" "ssh://backup-maintenance/~/served/other"; do
    refused "Host key verification failed" --repo "$repo" snapshots
done
