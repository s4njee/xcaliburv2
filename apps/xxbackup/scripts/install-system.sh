#!/bin/sh
# Put built programs into the folder of a package, for every user of the computer (QA-5):
#
#   scripts/install-system.sh core|desktop PROGRAMS DESTDIR
#
# PROGRAMS is a folder with the programs, such as target/release. `core` has the command line and the
# service, `desktop` the app and the tray icon. This is for packagers. Nothing is started or enabled.
set -eu
[ $# -eq 3 ] && [ -n "$3" ] || { echo "usage: $0 core|desktop PROGRAMS DESTDIR" >&2; exit 2; }
part=$1 programs=$2 usr=$3/usr
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
suite=$(CDPATH='' cd -- "$root/../.." && pwd)

put() { # MODE SOURCE FOLDER [NAME]. The install of BSD has no -D.
    mkdir -p "$3"
    install -m "$1" "$2" "$3/${4:-$(basename "$2")}"
}

case $part in
core)
    for program in xxbackup xxbackupd; do
        put 755 "$programs/$program" "$usr/bin"
        put 644 "$suite/completions/bash/$program" "$usr/share/bash-completion/completions"
        put 644 "$suite/completions/zsh/_$program" "$usr/share/zsh/site-functions"
        put 644 "$suite/completions/fish/$program.fish" "$usr/share/fish/vendor_completions.d"
    done
    for page in "$suite"/man/xxbackup.1 "$suite"/man/xxbackup-*.1 "$suite"/man/xxbackupd.1; do
        put 644 "$page" "$usr/share/man/man1"
    done
    put 644 "$root/assets/systemd/xxbackupd.service" "$usr/lib/systemd/system"
    put 644 "$root/assets/systemd/xxbackupd-user.service" "$usr/lib/systemd/user" xxbackupd.service
    put 644 "$root/assets/polkit/dev.xxbackup.daemon.policy" "$usr/share/polkit-1/actions"
    for page in guide runbooks RECOVERY daemon storage apps threat-model format plan.schema.json grafana-dashboard.json; do
        case $page in *.json) ;; *) page=$page.md ;; esac
        put 644 "$root/docs/$page" "$usr/share/doc/xxbackup"
    done
    ;;
desktop)
    for program in xxbackup-desktop xxbackup-tray; do
        put 755 "$programs/$program" "$usr/bin"
    done
    put 644 "$root/assets/dev.xxbackup.Xxbackup.desktop" "$usr/share/applications"
    put 644 "$root/assets/dev.xxbackup.Xxbackup.metainfo.xml" "$usr/share/metainfo"
    put 644 "$root/assets/icons/dev.xxbackup.Xxbackup.svg" "$usr/share/icons/hicolor/scalable/apps"
    ;;
*)
    echo "there is no part $part" >&2
    exit 2
    ;;
esac
