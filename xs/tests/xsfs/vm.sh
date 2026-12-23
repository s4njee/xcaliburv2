#!/usr/bin/env bash
# Boot an installed kernel in a throwaway QEMU VM with xsfs.ko and run a test script as init.
# Nothing is loaded into the host's kernel.
#
#   tests/xsfs/vm.sh MODULE TEST_SCRIPT [KVER]
#
# tests/xsfs/run.sh builds everything gate 1 needs and calls this.
#
# The initramfs holds the host's own tools (bash, mount, ls, stat, find, du, df ...) with
# their libraries. The script's output comes back on the serial console; this exits with the
# script's status, or 2 when the VM did not report one (a panic, a hang, a timeout).
set -euo pipefail

module=$(realpath "$1")
script=$(realpath "$2")
kver=${3:-6.18.66-2-cachyos-lts}
kernel=/usr/lib/modules/$kver/vmlinuz
timeout_s=${XSFS_VM_TIMEOUT:-120}

work=$(mktemp -d "${TMPDIR:-/tmp}/xsfs-vm.XXXXXX")
trap 'rm -rf "$work"' EXIT
root=$work/root
mkdir -p "$root"/{usr/bin,usr/lib,proc,sys,dev,tmp,mnt,run}
ln -s usr/bin "$root/bin"
ln -s usr/bin "$root/sbin"
ln -s usr/lib "$root/lib"
ln -s usr/lib "$root/lib64"

# XSFS_VM_TOOLS adds programs, by name or path; XSFS_VM_FILES adds files to /.
tools=(bash sh ls stat find du df cat cmp grep mkdir rmdir sleep mount umount findmnt
       insmod rmmod lsmod dmesg timeout head tail wc sort uniq tr cut printf env true false
       ip date mkfifo ln truncate sha256sum ps sed modprobe
       ${XSFS_VM_TOOLS:-})
for tool in "${tools[@]}"; do
    path=$(type -P "$tool")
    cp -L "$path" "$root/usr/bin/$(basename "$tool")"
    # The libraries each one loads, at the paths it looks for them.
    ldd "$path" | grep -o '/[^ ]*' | while read -r lib; do
        dest=$root/usr/lib/$(basename "$lib")
        [ -e "$dest" ] || cp -L "$lib" "$dest"
    done
done

# The kernel's crypto and TLS modules, so it can load them itself as a real system does
# (kTLS needs gcm, ghash and an AES driver, which these kernels build as modules).
mods=/usr/lib/modules/$kver
mkdir -p "$root$mods/kernel"
cp "$mods"/modules.* "$root$mods/"
for sub in ${XSFS_VM_MODULES:-crypto arch/x86/crypto lib/crypto net/tls}; do
    [ -d "$mods/kernel/$sub" ] || continue
    mkdir -p "$root$mods/kernel/$sub"
    cp -r "$mods/kernel/$sub/." "$root$mods/kernel/$sub/"
done

cp "$module" "$root/xsfs.ko"
cp "$script" "$root/test.sh"
for extra in ${XSFS_VM_FILES:-}; do
    cp "$extra" "$root/"
done
cat > "$root/init" <<'EOF'
#!/bin/bash
export PATH=/usr/bin
mount -t proc proc /proc
mount -t sysfs sys /sys
mount -t devtmpfs dev /dev
mount -t tmpfs tmp /tmp
# Kernel messages on the console would cut into the test's lines; dmesg still has them.
dmesg -n 1
cd /
bash /test.sh
echo "XSFS-TEST-EXIT=$?"
sleep 0.5 # let the serial line drain before the power-off message
echo o > /proc/sysrq-trigger
sleep 5
EOF
chmod +x "$root/init"
(cd "$root" && find . | cpio -o -H newc -R 0:0 --quiet) > "$work/initramfs.cpio"

log=$work/console.log
set +e
timeout "$timeout_s" qemu-system-x86_64 -enable-kvm -cpu host -m 1G -smp 4 \
    -nographic -no-reboot -monitor none -serial stdio \
    -kernel "$kernel" -initrd "$work/initramfs.cpio" \
    -append "console=ttyS0 rdinit=/init panic=-1 oops=panic loglevel=4" | tee "$log"
set -e
status=$(grep -ao 'XSFS-TEST-EXIT=[0-9]*' "$log" | tail -1 | cut -d= -f2)
if [ -z "$status" ]; then
    echo "vm.sh: the VM reported no result (panic, hang or timeout)" >&2
    exit 2
fi
exit "$status"
