#!/bin/sh
# Start the ssh server of the image. Its host key and the keys of clients stay in /etc/xxbackup-server.
set -eu
keys=/etc/xxbackup-server
[ -f "$keys/host_ed25519" ] || ssh-keygen -q -t ed25519 -N '' -f "$keys/host_ed25519"
[ -f "$keys/authorized_keys" ] || : > "$keys/authorized_keys"
chmod 600 "$keys/host_ed25519"
chmod 644 "$keys/authorized_keys"
chown backup: /backups
echo "Host key: $(cat "$keys/host_ed25519.pub")"
[ -s "$keys/authorized_keys" ] || echo "Nobody can connect until $keys/authorized_keys has a key"

cat > /run/sshd_config <<CONFIG
Port 22
HostKey $keys/host_ed25519
AuthorizedKeysFile $keys/authorized_keys
AllowUsers backup
PasswordAuthentication no
KbdInteractiveAuthentication no
DisableForwarding yes
PermitTTY no
PermitUserRC no
CONFIG
exec /usr/sbin/sshd -D -e -f /run/sshd_config
