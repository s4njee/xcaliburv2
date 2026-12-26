# Temporary: what two imitated drives say about their position.
set -x
sudo modprobe st
probe() {
    n=$1
    for what in rewind eom; do sudo mt -f "$n" $what; echo "$what: $?"; sudo mt -f "$n" status | sed -n 2p; done
    for i in 1 2 3; do
        head -c 1000000 /dev/zero | sudo dd of="$n" bs=256k iflag=fullblock 2>&1 | tail -1
        sudo mt -f "$n" status | sed -n 2p
    done
    sudo mt -f "$n" rewind; sudo mt -f "$n" eom; sudo mt -f "$n" status
    sudo mt -f "$n" rewind; sudo mt -f "$n" fsf 2; echo "fsf 2: $?"; sudo mt -f "$n" status | sed -n 2p
    sudo mt -f "$n" fsf 9; echo "fsf 9: $?"; sudo mt -f "$n" status | sed -n 2p
}
sudo systemctl start tgt iscsid
sudo tgtimg --op new --device-type tape --barcode XXB1 --size 150 --type data --file /tmp/tape.img
sudo tgtadm --lld iscsi --mode target --op new --tid 7 --targetname iqn.x:t
sudo tgtadm --lld iscsi --mode logicalunit --op new --tid 7 --lun 1 --device-type tape --bstype ssc --backing-store /tmp/tape.img
sudo tgtadm --lld iscsi --mode target --op bind --tid 7 --initiator-address 127.0.0.1
sudo iscsiadm -m discovery -t sendtargets -p 127.0.0.1
sudo iscsiadm -m node -T iqn.x:t -p 127.0.0.1 --login; sleep 3
ls /dev/nst*; probe /dev/nst0
modinfo -F parm scsi_debug | grep -iE "tape|ptype"
sudo modprobe scsi_debug ptype=1 && sleep 3; ls /dev/nst*; probe /dev/nst1
sudo dmesg | tail -20
