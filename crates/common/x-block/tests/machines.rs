//! Made-up machines, in the shape the kernel and udev give them.
use std::{fs, os::unix::fs::symlink, path::Path};
use x_block::{Bus, Kind, Map};

struct Machine(tempfile::TempDir);

impl Machine {
    fn new() -> Self {
        let machine = Self(tempfile::tempdir().unwrap());
        fs::create_dir_all(machine.root().join("sys/block")).unwrap();
        machine
    }

    fn root(&self) -> &Path {
        self.0.path()
    }

    fn file(&self, path: &str, text: &str) {
        let path = self.root().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn link(&self, path: &str, target: &str) {
        let path = self.root().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(target, path).unwrap();
    }

    /// A device in its place in the kernel's tree, with its link in `/sys/block`.
    fn device(&self, name: &str, number: &str, sectors: u64, place: &str) {
        let folder = format!("sys/devices/{place}/block/{name}");
        self.file(&format!("{folder}/dev"), &format!("{number}\n"));
        self.file(&format!("{folder}/size"), &format!("{sectors}\n"));
        self.link(
            &format!("sys/block/{name}"),
            &format!("../devices/{place}/block/{name}"),
        );
    }

    fn set(&self, name: &str, file: &str, text: &str) {
        self.file(&format!("sys/block/{name}/{file}"), &format!("{text}\n"));
    }

    fn partition(&self, drive: &str, name: &str, order: u32, number: &str, sectors: u64) {
        self.set(drive, &format!("{name}/partition"), &order.to_string());
        self.set(drive, &format!("{name}/dev"), number);
        self.set(drive, &format!("{name}/size"), &sectors.to_string());
    }

    fn slave(&self, of: &str, name: &str) {
        self.link(
            &format!("sys/block/{of}/slaves/{name}"),
            &format!("../../../{name}"),
        );
    }

    fn udev(&self, number: &str, values: &[&str]) {
        let lines: String = values.iter().map(|value| format!("E:{value}\n")).collect();
        self.file(
            &format!("run/udev/data/b{number}"),
            &format!("S:x\n{lines}"),
        );
    }

    fn mounts(&self, lines: &[&str]) {
        self.file("proc/self/mountinfo", &(lines.join("\n") + "\n"));
    }

    fn sata(&self, name: &str, minor: u32, serial: &str) {
        let number = format!("8:{minor}");
        self.device(
            name,
            &number,
            1000,
            &format!("pci0000:00/ata1/host0/{name}"),
        );
        self.set(name, "device/model", "WDC WD180EDGZ-11");
        self.set(name, "queue/rotational", "1");
        self.udev(
            &number,
            &[
                "ID_BUS=ata",
                "ID_MODEL=WDC_WD180EDGZ-11B2DA0",
                &format!("ID_SERIAL_SHORT={serial}"),
            ],
        );
        self.link(
            &format!("dev/disk/by-id/wwn-0x5000{minor}"),
            &format!("../../{name}"),
        );
        self.link(
            &format!("dev/disk/by-id/ata-WDC_WD180EDGZ-11B2DA0_{serial}"),
            &format!("../../{name}"),
        );
    }

    fn map(&self) -> Map {
        Map::read(self.root()).unwrap()
    }
}

fn names(map: &Map, nodes: &[usize]) -> Vec<String> {
    nodes
        .iter()
        .map(|&at| map.nodes()[at].name.clone())
        .collect()
}

fn drives_of(map: &Map, path: &str) -> Vec<String> {
    let mount = map.locate(Path::new(path)).unwrap();
    names(map, &map.drives_under(mount))
}

fn find(map: &Map, name: &str) -> usize {
    map.nodes()
        .iter()
        .position(|node| node.name == name)
        .unwrap_or_else(|| panic!("no {name}"))
}

/// One NVMe drive with ext4 on LVM on LUKS, a hanging share, a loop device and zram.
fn desktop() -> Machine {
    let machine = Machine::new();
    machine.device("nvme0n1", "259:0", 2000, "pci0000:00/nvme/nvme0");
    machine.set("nvme0n1", "device/model", "Samsung SSD 990 PRO 2TB  ");
    machine.set("nvme0n1", "device/serial", "S000 ");
    machine.set("nvme0n1", "queue/rotational", "0");
    machine.partition("nvme0n1", "nvme0n1p1", 1, "259:1", 100);
    machine.partition("nvme0n1", "nvme0n1p2", 2, "259:2", 1900);
    for id in [
        "nvme-Samsung_SSD_990_PRO_2TB_S000",
        "nvme-Samsung_SSD_990_PRO_2TB_S000_1",
        "nvme-eui.0025",
    ] {
        machine.link(&format!("dev/disk/by-id/{id}"), "../../nvme0n1");
    }
    for (name, minor, own, uuid) in [
        ("dm-0", 0, "luks-1234", "CRYPT-LUKS2-1234-x"),
        ("dm-1", 1, "vg-root", "LVM-abc"),
    ] {
        machine.device(name, &format!("253:{minor}"), 1800, "virtual");
        machine.set(name, "dm/name", own);
        machine.set(name, "dm/uuid", uuid);
    }
    machine.slave("dm-0", "nvme0n1p2");
    machine.slave("dm-1", "dm-0");
    machine.device("loop0", "7:0", 50, "virtual");
    machine.set("loop0", "loop/backing_file", "/home/dana/disk image.img");
    machine.device("loop1", "7:1", 0, "virtual");
    machine.device("zram0", "252:0", 800, "virtual");
    machine.mounts(&[
        "22 1 253:1 / / rw,relatime shared:1 - ext4 /dev/mapper/vg-root rw",
        "23 22 0:21 / /proc rw - proc proc rw",
        "24 22 259:1 / /boot rw - vfat /dev/nvme0n1p1 rw",
        "25 22 0:50 / /mnt/nas rw - nfs4 nas:/share rw",
        "26 22 7:0 / /mnt/disk\\040image rw - ext4 /dev/loop0 rw",
        "27 22 0:51 / /tmp rw - tmpfs tmpfs rw",
        "28 22 259:1 / /mnt/windows rw - fuseblk /dev/nvme0n1p1 rw",
    ]);
    machine.file(
        "proc/swaps",
        "Filename Type Size Used Priority\n/dev/zram0 partition 400 0 100\n/swapfile file 1 0 -2\n",
    );
    machine
}

/// Eighteen hard drives, in two ZFS pools, an array and a mirror of btrfs, and one more on USB.
fn workstation() -> Machine {
    let machine = Machine::new();
    fs::create_dir_all(machine.root().join("proc/spl/kstat/zfs/tank")).unwrap();
    machine.file("proc/spl/kstat/zfs/arcstats", "x");
    let mut mounts = vec!["22 1 0:30 / / rw - zfs fast/root/arch rw".to_owned()];
    for n in 0..18u32 {
        let name = format!("sd{}", (b'a' + n as u8) as char);
        let minor = n * 16;
        machine.sata(&name, minor, &format!("SER{n:02}"));
        let part = format!("{name}1");
        machine.partition(&name, &part, 1, &format!("8:{}", minor + 1), 990);
        let pool = match n {
            0..10 => "tank",
            10..14 => "fast",
            _ => continue,
        };
        let label = format!("ID_FS_LABEL={pool}");
        machine.udev(
            &format!("8:{}", minor + 1),
            &["ID_FS_TYPE=zfs_member", &label],
        );
        if n == 0 {
            machine.udev("8:0", &["ID_FS_TYPE=zfs_member", &label]);
        }
    }
    mounts.push("23 22 0:31 / /tank/media rw - zfs tank/media rw".into());
    machine.device("md0", "9:0", 990, "virtual");
    machine.set("md0", "md/level", "raid1");
    machine.slave("md0", "sdo1");
    machine.slave("md0", "sdp1");
    mounts.push("24 22 9:0 / /srv rw - xfs /dev/md0 rw".into());
    for device in ["sdq1", "sdr1"] {
        machine.link(&format!("sys/fs/btrfs/1b2c/devices/{device}"), "x");
    }
    machine.file("sys/fs/btrfs/1b2c/label", "photos\n");
    machine.file("sys/fs/btrfs/features/x", "1");
    mounts.push("25 22 0:32 /@ /photos rw - btrfs /dev/sdq1 rw,subvol=/@".into());
    machine.device("sds", "65:32", 4000, "pci0000:00/usb4/4-2/host9/sds");
    machine.set("sds", "device/model", "Elements 25A3");
    machine.set("sds", "removable", "1");
    machine.udev("65:32", &["ID_BUS=ata"]);
    machine.mounts(&mounts.iter().map(String::as_str).collect::<Vec<_>>());
    machine
}

#[test]
fn a_path_leads_to_its_drive_through_every_layer() {
    let machine = desktop();
    let map = machine.map();
    assert_eq!(drives_of(&map, "/home/dana/notes"), ["nvme0n1"]);
    assert_eq!(drives_of(&map, "/boot/vmlinuz"), ["nvme0n1"]);
    assert_eq!(
        drives_of(&map, "/mnt/disk image/x"),
        ["nvme0n1"],
        "through a file"
    );
    let root = map.locate(Path::new("/etc")).unwrap();
    let volume = map.nodes()[root].on[0];
    let locked = map.nodes()[volume].on[0];
    assert_eq!(
        (&map.nodes()[volume].kind, &map.nodes()[locked].kind),
        (&Kind::Volume, &Kind::Encrypted)
    );
    assert_eq!(map.nodes()[volume].name, "vg-root");
    assert_eq!(map.nodes()[volume].device.as_deref(), Some("dm-1"));
}

#[test]
fn a_drive_leads_to_everything_on_it() {
    let machine = desktop();
    let map = machine.map();
    let (drive, about) = map.drives().next().unwrap();
    assert_eq!(
        map.drives().count(),
        1,
        "loop, zram and dm devices are no drives"
    );
    assert_eq!(about.id, "nvme-Samsung_SSD_990_PRO_2TB_S000");
    assert_eq!(
        (about.model.as_str(), about.serial.as_str()),
        ("Samsung SSD 990 PRO 2TB", "S000")
    );
    assert_eq!((about.bus, about.rotates), (Bus::Nvme, Some(false)));
    assert_eq!(map.nodes()[drive].size, Some(1_024_000));
    let on = names(&map, &map.all_on(drive));
    for name in [
        "nvme0n1p1",
        "luks-1234",
        "vg-root",
        "/",
        "/boot",
        "loop0",
        "/mnt/disk image",
        "/swapfile",
    ] {
        assert!(on.iter().any(|n| n == name), "{name} is not in {on:?}");
    }
    for name in ["/mnt/nas", "/tmp", "/proc", "/dev/zram0"] {
        assert!(!on.iter().any(|n| n == name), "{name} is in {on:?}");
    }
    assert!(
        !map.nodes().iter().any(|node| node.name == "loop1"),
        "it has no file"
    );
}

#[test]
fn a_share_says_so_and_is_never_touched() {
    let machine = desktop();
    // If the map looked inside, it would follow this link and find another file system.
    fs::create_dir_all(machine.root().join("mnt/nas")).unwrap();
    machine.link("mnt/nas/trap", "/boot");
    machine.link("share", "/mnt/nas/trap");
    machine.link("etc", "boot/etc");
    machine.link("loop", "/loop");
    let map = machine.map();
    let at = |path: &str| {
        map.locate(Path::new(path))
            .map(|at| map.nodes()[at].name.clone())
    };
    assert_eq!(at("/share/x").as_deref(), Some("/mnt/nas"));
    assert_eq!(at("/etc/x").as_deref(), Some("/boot"));
    assert_eq!(
        at("/etc/../../x").as_deref(),
        Some("/"),
        "back out of the link"
    );
    assert_eq!(at("/loop"), None);
    assert_eq!(
        map.nodes()[find(&map, "/mnt/nas")].kind,
        Kind::Remote("nfs4".into())
    );
    assert_eq!(
        names(&map, &map.drives_under(find(&map, "/mnt/windows"))),
        ["nvme0n1"],
        "a program's file system on a drive"
    );
    assert_eq!(
        map.nodes()[find(&map, "/tmp")].kind,
        Kind::Virtual("tmpfs".into())
    );
}

#[test]
fn pools_and_arrays_have_their_members() {
    let machine = workstation();
    let map = machine.map();
    assert_eq!(map.drives().count(), 19);
    let tank = find(&map, "tank");
    assert_eq!(map.nodes()[tank].kind, Kind::Pool("zfs"));
    assert_eq!(
        names(&map, &map.nodes()[tank].on)[..2],
        ["sda1", "sdb1"],
        "not sda itself"
    );
    assert_eq!(map.drives_under(tank).len(), 10);
    assert_eq!(
        drives_of(&map, "/tank/media/film"),
        drives_of(&map, "/tank/media")
    );
    assert_eq!(drives_of(&map, "/etc"), ["sdk", "sdl", "sdm", "sdn"]);
    assert_eq!(drives_of(&map, "/srv/x"), ["sdo", "sdp"]);
    assert_eq!(
        map.nodes()[find(&map, "md0")].kind,
        Kind::Array("raid1".into())
    );
    assert_eq!(
        drives_of(&map, "/photos"),
        ["sdq", "sdr"],
        "both of its drives"
    );
    assert_eq!(map.nodes()[find(&map, "photos")].kind, Kind::Pool("btrfs"));
    let on = names(&map, &map.all_on(find(&map, "sdb")));
    assert_eq!(on, ["sdb1", "tank", "/tank/media"]);
}

#[test]
fn a_drive_is_known_by_its_stable_name_where_it_hangs() {
    let machine = workstation();
    let map = machine.map();
    let about = |name: &str| {
        let at = find(&map, name);
        map.drives()
            .find(|(index, _)| *index == at)
            .unwrap()
            .1
            .clone()
    };
    let b = about("sdb");
    assert_eq!(b.id, "ata-WDC_WD180EDGZ-11B2DA0_SER01", "before the wwn");
    assert_eq!(
        (b.model.as_str(), b.bus, b.rotates),
        ("WDC WD180EDGZ-11B2DA0", Bus::Sata, Some(true))
    );
    let usb = about("sds");
    assert_eq!(
        (usb.bus, usb.removable, usb.model.as_str()),
        (Bus::Usb, true, "Elements 25A3")
    );
    assert_eq!(
        (usb.id.as_str(), usb.rotates),
        ("sds", None),
        "nothing better is known"
    );
}

#[test]
fn what_is_on_a_drive_in_a_few_words() {
    let machine = desktop();
    machine.file("sys/block/nvme0n1/device/hwmon2/temp1_input", "41850\n");
    let map = machine.map();
    let (drive, _) = map.drives().next().unwrap();
    assert_eq!(
        map.holds(drive),
        ["/", "/boot", "/mnt/windows", "/mnt/disk image", "swap"]
    );
    assert_eq!(map.group(drive), None);
    assert_eq!(x_block::temperature(machine.root(), "nvme0n1"), Some(41.85));
    assert_eq!(x_block::temperature(machine.root(), "zram0"), None);

    let map = workstation().map();
    let group = |name: &str| {
        map.group(find(&map, name))
            .map(|at| map.nodes()[at].name.clone())
    };
    assert_eq!(group("sdb").as_deref(), Some("tank"));
    assert_eq!(group("sdo").as_deref(), Some("md0"));
    assert_eq!(group("sds"), None);
    assert_eq!(map.holds(find(&map, "sdb")), ["tank"]);
    assert_eq!(map.holds(find(&map, "sdq")), ["/photos"]);
    assert!(map.holds(find(&map, "sds")).is_empty());
}

#[test]
fn a_container_names_its_own_mounts() {
    let map = desktop().map();
    let mounted = map.mounted(
        "900 1 0:70 / / rw - overlay overlay rw\n901 900 253:1 /data /data rw - ext4 /dev/dm-1 rw\n",
    );
    assert!(mounted[&900].is_empty());
    assert_eq!(names(&map, &mounted[&901]), ["vg-root"]);
}

#[test]
fn this_machine_can_be_read() {
    if !Path::new("/sys/block").exists() {
        assert!(Map::read(Path::new("/")).is_err());
        return;
    }
    let map = Map::read(Path::new("/")).unwrap();
    assert!(map.locate(Path::new("/")).is_some());
    let counters = x_block::counters(Path::new("/")).unwrap();
    for (drive, _) in map.drives() {
        let number = map.nodes()[drive].number.unwrap();
        assert!(counters.iter().any(|device| device.number == number));
    }
}
