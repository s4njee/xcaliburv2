#!/bin/sh
# Run the storage tests against OpenSSH in a container, with a key and a known host made for this run.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
name=xxbackup-sftp-$$
work=$(mktemp -d)
trap 'docker rm -f "$name" >/dev/null 2>&1 || true; rm -rf "$work"' 0
trap 'exit 1' HUP INT TERM
docker build -q -t xxbackup-sftp - >/dev/null <<'DOCKER'
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends openssh-server \
    && mkdir -p /run/sshd && rm -f /etc/ssh/ssh_host_* && useradd -m -s /usr/sbin/nologin backup-test
DOCKER
ssh-keygen -q -t ed25519 -N '' -f "$work/key"
docker run -d --name "$name" -p 127.0.0.1::22 -e KEY="$(cat "$work/key.pub")" xxbackup-sftp sh -c '
    ssh-keygen -A >/dev/null
    install -d -o backup-test -m 700 /home/backup-test/.ssh
    echo "$KEY" > /home/backup-test/.ssh/authorized_keys
    chown backup-test /home/backup-test/.ssh/authorized_keys
    exec /usr/sbin/sshd -D -e -o "Subsystem sftp internal-sftp" -o "ForceCommand internal-sftp" \
        -o PasswordAuthentication=no' >/dev/null
port=$(docker port "$name" 22/tcp | sed -n '1s/.*://p')
for _ in $(seq 50); do
    ssh-keyscan -T 1 -p "$port" 127.0.0.1 >/dev/null 2>&1 && break
    sleep 0.2
done
host_key=$(docker exec "$name" cut -d' ' -f1,2 /etc/ssh/ssh_host_ed25519_key.pub)
echo "[127.0.0.1]:$port $host_key" > "$work/known_hosts"
# The host is an alias, so this also tests that the user's configuration is read.
cat > "$work/config" <<CONFIG
Host backup-server
    HostName 127.0.0.1
    Port $port
    User backup-test
    IdentityFile "$work/key"
    IdentitiesOnly yes
    UserKnownHostsFile "$work/known_hosts"
    StrictHostKeyChecking yes
    BatchMode yes
CONFIG
printf '#!/bin/sh\nexec ssh -F "%s" "$@"\n' "$work/config" > "$work/ssh"
chmod +x "$work/ssh"
cd "$root"
export XXB_SSH="$work/ssh"
XXB_TEST_SFTP="sftp://backup-server/~/conformance" \
    cargo test --locked -p xb-store --test backend sftp_backend_conforms_over_ssh -- --ignored --exact
XXB_TEST_REPO="sftp://backup-server/home/backup-test/some/repository" \
    cargo test --locked -p xxbackup --test local a_backup_goes_to_a_server_and_comes_back -- --ignored --exact
# A server whose key is not known is refused.
: > "$work/known_hosts"
if XXB_REPO="sftp://backup-server/~/other" cargo run --locked -q -p xxbackup -- snapshots 2>"$work/err"; then
    echo "an unknown host key was accepted" >&2
    exit 1
fi
grep -i "host key verification failed" "$work/err"
