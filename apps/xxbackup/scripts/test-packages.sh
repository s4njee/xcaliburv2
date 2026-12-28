#!/bin/sh
# Install the packages on fresh systems and make a backup with what they bring (QA-5):
#
#   scripts/test-packages.sh PACKAGES [debian|fedora|desktop|server]...
#
# PACKAGES is the folder that package-linux.sh has filled. `debian` and `fedora` start systemd with the
# service of the computer, `desktop` opens the app on a screen that nobody sees, and `server` backs up
# over ssh to the image. The containers with systemd are privileged.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)

if [ "${1:-}" = inside ]; then
    [ -f /.dockerenv ] || { echo "this part belongs in the container" >&2; exit 1; }
    fail() { echo "FAILED: $*" >&2; journalctl -u xxbackupd --no-pager | tail -30 >&2; exit 1; }
    for _ in $(seq 100); do systemctl is-active -q dbus 2>/dev/null && break; sleep 0.2; done
    case $2 in
    debian) apt-get install -y /packages/xxbackup_*.deb >/dev/null || fail "apt" ;;
    fedora) dnf install -y -q /packages/xxbackup-[0-9]*.rpm >/dev/null || fail "dnf" ;;
    esac
    xxbackup --version
    systemctl is-enabled -q xxbackupd && fail "the package has turned the service on"
    systemd-analyze verify --man=no /usr/lib/systemd/system/xxbackupd.service || fail "the unit has mistakes"
    [ -s /usr/share/polkit-1/actions/dev.xxbackup.daemon.policy ] || fail "no polkit policy"

    mkdir -p /mnt/backup /etc/systemd/system/xxbackupd.service.d
    printf '[Service]\nReadWritePaths=/mnt/backup\n' > /etc/systemd/system/xxbackupd.service.d/local.conf
    systemctl daemon-reload
    systemctl enable -q --now xxbackupd || fail "the service does not start"
    (umask 077 && echo "correct horse" > /etc/xxbackup/disk.password)
    export XXB_REPO=/mnt/backup/repo XXB_PASSWORD_FILE=/etc/xxbackup/disk.password
    xxbackup init -q
    xxbackup daemon --system add disk
    printf 'sources = ["/usr/share"]\n[[destination]]\nrepository = "disk"\nrole = "primary"\n' > /root/share.toml
    xxbackup plan validate /root/share.toml
    xxbackup plan --system import /root/share.toml
    xxbackup daemon --system run share --follow || fail "no backup"
    xxbackup restore latest --target /restored -q
    diff -r --no-dereference /usr/share /restored/usr/share || fail "other files came back"
    echo "A backup by the service came back whole"

    case $2 in
    debian) apt-get remove -y xxbackup >/dev/null ;;
    fedora) dnf remove -y -q xxbackup >/dev/null ;;
    esac
    systemctl is-active -q xxbackupd && fail "the service still runs"
    [ -d /mnt/backup/repo/snapshots ] && [ -s /etc/xxbackup/plans/share.toml ] || fail "the removal took something of the user"
    echo "The package is gone, and backups and settings are still there"
    exit
fi

[ $# -ge 1 ] || { echo "usage: $0 PACKAGES [debian|fedora|desktop|server]..." >&2; exit 2; }
packages=$(CDPATH='' cd -- "$1" && pwd)
shift
[ $# -gt 0 ] || set -- debian fedora desktop server
name=xxbackup-packages-$$
work=$(mktemp -d)
trap 'docker rm -f "$name" >/dev/null 2>&1 || true; rm -rf "$work"' 0
trap 'exit 1' HUP INT TERM

on_systemd() { # SYSTEM
    docker run -d --privileged --cgroupns=private --tmpfs /run --name "$name" \
        -v "$packages:/packages:ro" -v "$root/scripts/test-packages.sh:/test.sh:ro" \
        "xxbackup-packages-$1" sh -c "mount --make-rshared / && exec /sbin/init" >/dev/null
    docker exec "$name" sh /test.sh inside "$1"
    docker rm -f "$name" >/dev/null
}

for system in "$@"; do
    echo "== $system"
    case $system in
    debian)
        docker build -q -t xxbackup-packages-debian - >/dev/null <<'DOCKER'
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends systemd systemd-sysv dbus polkitd
DOCKER
        on_systemd debian
        ;;
    fedora)
        docker build -q -t xxbackup-packages-fedora - >/dev/null <<'DOCKER'
FROM fedora:43
RUN dnf install -y -q systemd dbus polkit diffutils && dnf clean all
DOCKER
        on_systemd fedora
        ;;
    desktop)
        docker build -q -t xxbackup-packages-desktop - >/dev/null <<'DOCKER'
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends xvfb xauth x11-utils imagemagick desktop-file-utils appstream
DOCKER
        docker run --name "$name" -v "$packages:/packages:ro" xxbackup-packages-desktop sh -euc '
            apt-get install -y /packages/*.deb >/dev/null
            for program in xxbackup-desktop xxbackup-tray; do
                if ldd /usr/bin/$program | grep "not found"; then exit 1; fi
            done
            desktop-file-validate /usr/share/applications/dev.xxbackup.Xxbackup.desktop
            appstreamcli validate --no-net /usr/share/metainfo/dev.xxbackup.Xxbackup.metainfo.xml
            useradd -m ann
            cat > /run.sh <<"RUN"
set -eu
export XDG_RUNTIME_DIR=/tmp/ann
mkdir -m 700 /tmp/ann
xxbackupd > /tmp/ann/daemon.log 2>&1 &
xxbackup-desktop > /tmp/ann/app.log 2>&1 &
app=$!
for _ in $(seq 100); do
    window=$(xwininfo -root -tree | sed -n "s/^ *\(0x[0-9a-f]*\) .*xxbackup.*/\1/p" | head -n 1)
    [ -z "$window" ] || break
    sleep 0.2
done
[ -n "$window" ] || { cat /tmp/ann/app.log; echo "no window" >&2; exit 1; }
sleep 5
kill -0 $app || { cat /tmp/ann/app.log; exit 1; }
import -window root /tmp/ann/shot.png
colors=$(identify -format %k /tmp/ann/shot.png)
echo "The app has a window with $colors colours"
[ "$colors" -gt 50 ]
RUN
            su ann -c "xvfb-run -a -s \"-screen 0 1440x900x24\" sh /run.sh"'
        docker cp -q "$name:/tmp/ann/shot.png" "${SHOT:-$work/shot.png}"
        docker rm -f "$name" >/dev/null
        ;;
    server)
        # The static program from the tar is all that the image needs.
        tar -C "$work" -xzf "$packages"/xxbackup-*-linux-*.tar.gz
        mkdir "$work/image"
        cp "$work"/xxbackup-*/usr/bin/xxbackup "$root/packaging/server/start.sh" "$work/image/"
        docker build -q -t xxbackup-server -f "$root/packaging/server/Dockerfile" "$work/image" >/dev/null
        docker run -d --name "$name" xxbackup-server >/dev/null
        docker exec "$name" sh -euc '
            apk add -q --no-cache openssh-client
            mkdir -m 700 /root/.ssh
            ssh-keygen -q -t ed25519 -N "" -f /root/.ssh/id_ed25519
            export XXB_REPO=ssh://backup@localhost//backups/laptop
            xxbackup role print backup --ssh-key /root/.ssh/id_ed25519.pub >> /etc/xxbackup-server/authorized_keys
            echo "localhost $(cut -d" " -f1,2 /etc/xxbackup-server/host_ed25519.pub)" > /root/.ssh/known_hosts
            echo "correct horse" > /root/password
            export XXB_PASSWORD_FILE=/root/password
            xxbackup init -q
            xxbackup backup -q /etc
            xxbackup restore latest -q --target /restored
            cmp /etc/passwd /restored/etc/passwd
            if xxbackup forget latest -q 2>/dev/null; then echo "a client could forget" >&2; exit 1; fi
            xxbackup check -q
            if ssh backup@localhost cat /etc/passwd 2>/dev/null | grep root; then exit 1; fi'
        echo "A client can add and read backups, and nothing else"
        docker rm -f "$name" >/dev/null
        ;;
    *) echo "there is no test for $system" >&2; exit 2 ;;
    esac
done
