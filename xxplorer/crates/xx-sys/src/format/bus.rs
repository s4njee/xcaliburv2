use std::collections::HashMap;

use zbus::zvariant::{OwnedObjectPath, Value};

use crate::udisks::{
    BUS, Interfaces, ROOT, UDisks, bool_prop, bytes_to_path, path_prop, prop, str_prop,
};

use super::*;

const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const PARTITION: &str = "org.freedesktop.UDisks2.Partition";
const PARTITION_TABLE: &str = "org.freedesktop.UDisks2.PartitionTable";
const SWAPSPACE: &str = "org.freedesktop.UDisks2.Swapspace";
const LOOP: &str = "org.freedesktop.UDisks2.Loop";
const MANAGER: &str = "org.freedesktop.UDisks2.Manager";

fn u64_prop(i: &Interfaces, iface: &str, name: &str) -> u64 {
    prop(i, iface, name)
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or(0)
}

fn bytes_prop(i: &Interfaces, iface: &str, name: &str) -> Option<PathBuf> {
    let v = prop(i, iface, name)?.try_clone().ok()?;
    let b = Vec::<u8>::try_from(v).ok()?;
    let path = bytes_to_path(b);
    (!path.as_os_str().is_empty()).then_some(path)
}

/// Turn `GetManagedObjects` output into a [`Snapshot`].
pub fn snapshot_from(objects: HashMap<OwnedObjectPath, Interfaces>) -> Snapshot {
    let mut s = Snapshot::default();
    for (path, i) in objects {
        let object = path.as_str().to_owned();
        if i.contains_key(DRIVE) {
            s.drives.push(Drive {
                object: object.clone(),
                vendor: str_prop(&i, DRIVE, "Vendor"),
                model: str_prop(&i, DRIVE, "Model"),
                serial: str_prop(&i, DRIVE, "Serial"),
                wwn: str_prop(&i, DRIVE, "WWN"),
                size: u64_prop(&i, DRIVE, "Size"),
                removable: bool_prop(&i, DRIVE, "Removable"),
                media_removable: bool_prop(&i, DRIVE, "MediaRemovable"),
                bus: str_prop(&i, DRIVE, "ConnectionBus"),
            });
        }
        if !i.contains_key(BLOCK) {
            continue;
        }
        let symlinks: Vec<PathBuf> = prop(&i, BLOCK, "Symlinks")
            .and_then(|v| v.try_clone().ok())
            .and_then(|v| Vec::<Vec<u8>>::try_from(v).ok())
            .unwrap_or_default()
            .into_iter()
            .map(bytes_to_path)
            .collect();
        let by_id = symlinks
            .iter()
            .filter(|l| l.starts_with("/dev/disk/by-id/"))
            .min_by_key(|l| {
                // A bus-and-serial name over a WWN one.
                let name = l.file_name().map(|n| n.to_string_lossy().into_owned());
                name.is_none_or(|n| n.starts_with("wwn-") || n.starts_with("nvme-eui"))
            })
            .cloned();
        let mount_points = i
            .get(FILESYSTEM)
            .and_then(|fs| fs.get("MountPoints"))
            .and_then(|v| v.try_clone().ok())
            .and_then(|v| Vec::<Vec<u8>>::try_from(v).ok())
            .unwrap_or_default()
            .into_iter()
            .map(bytes_to_path)
            .collect();
        s.blocks.push(Block {
            object,
            device: bytes_prop(&i, BLOCK, "Device").unwrap_or_default(),
            by_id,
            size: u64_prop(&i, BLOCK, "Size"),
            label: str_prop(&i, BLOCK, "IdLabel"),
            fs_type: str_prop(&i, BLOCK, "IdType"),
            mount_points,
            swap_active: bool_prop(&i, SWAPSPACE, "Active"),
            hint_system: bool_prop(&i, BLOCK, "HintSystem"),
            read_only: bool_prop(&i, BLOCK, "ReadOnly"),
            drive: path_prop(&i, BLOCK, "Drive"),
            partition_of: path_prop(&i, PARTITION, "Table"),
            table: i
                .contains_key(PARTITION_TABLE)
                .then(|| str_prop(&i, PARTITION_TABLE, "Type")),
            crypto_backing: path_prop(&i, BLOCK, "CryptoBackingDevice"),
            loop_file: bytes_prop(&i, LOOP, "BackingFile"),
            pool: None,
            time_machine: false,
        });
    }
    s.blocks.sort_by(|a, b| a.object.cmp(&b.object));
    s.drives.sort_by(|a, b| a.object.cmp(&b.object));
    s
}

/// Mark the blocks that belong to an imported ZFS pool (by their resolved device path).
fn mark_pools(snapshot: &mut Snapshot) {
    let resolved = crate::zfs::imported_vdevs();
    for b in &mut snapshot.blocks {
        let dev = std::fs::canonicalize(&b.device).unwrap_or_else(|_| b.device.clone());
        b.pool = resolved
            .iter()
            .find(|(_, p)| *p == dev)
            .map(|(pool, _)| pool.clone());
    }
}

type Options<'a> = HashMap<&'a str, Value<'a>>;

/// How many times a busy unmount is retried, half a second apart.
const UNMOUNT_TRIES: u32 = 10;

fn format_options(o: &FormatOptions) -> Options<'_> {
    let mut opts = Options::new();
    if !o.label.is_empty() {
        opts.insert("label", Value::from(o.label.as_str()));
    }
    if o.take_ownership {
        opts.insert("take-ownership", Value::from(true));
    }
    if o.erase_zero {
        opts.insert("erase", Value::from("zero"));
    }
    if let Some(pass) = &o.passphrase {
        opts.insert("encrypt.passphrase", Value::from(pass.as_str()));
        opts.insert("encrypt.type", Value::from("luks2"));
    }
    if !o.mkfs_args.is_empty() {
        opts.insert("mkfs-args", Value::from(o.mkfs_args.clone()));
    }
    opts.insert("update-partition-type", Value::from(true));
    opts.insert(NO_PROMPT, Value::from(true));
    opts
}

/// udisks2 never asks for a password here: removable drives need none for the active session,
/// and a prompt would mean something unexpected (an error says so instead). `tear-down`
/// (dropping fstab/crypttab entries) isn't used: it asks for the admin password even when
/// there is nothing to drop, and the steps unmount and lock first anyway.
const NO_PROMPT: &str = "auth.no_user_interaction";

fn no_prompt() -> Options<'static> {
    Options::from([(NO_PROMPT, Value::from(true))])
}

fn failed(what: &str, e: zbus::Error) -> Failed {
    if let zbus::Error::MethodError(name, _, _) = &e
        && name.as_str().ends_with(".NotAuthorized")
    {
        return Failed(format!(
            "{what}: this drive needs administrator rights, which Format doesn't ask for"
        ));
    }
    let msg = match &e {
        zbus::Error::MethodError(_, Some(detail), _) => detail.clone(),
        other => other.to_string(),
    };
    Failed(format!("{what}: {msg}"))
}

impl UDisks {
    /// The drives and blocks, for [`target`].
    pub fn format_snapshot(&self) -> Result<Snapshot, Failed> {
        let reply = self
            .conn
            .call_method(
                Some(BUS),
                ROOT,
                Some("org.freedesktop.DBus.ObjectManager"),
                "GetManagedObjects",
                &(),
            )
            .map_err(|e| failed("Couldn't read the drives", e))?;
        let objects = reply
            .body()
            .deserialize()
            .map_err(|e| failed("Couldn't read the drives", e))?;
        let mut snapshot = snapshot_from(objects);
        mark_pools(&mut snapshot);
        Ok(snapshot)
    }

    /// Whether `fs` can be made on this machine; else what is missing.
    pub fn can_format(&self, fs: Filesystem) -> Result<(), String> {
        let needs = || Err(format!("needs {}", fs.tool()));
        match fs.udisks_type() {
            Some(t) => {
                let reply = self.conn.call_method(
                    Some(BUS),
                    "/org/freedesktop/UDisks2/Manager",
                    Some(MANAGER),
                    "CanFormat",
                    &(t,),
                );
                match reply.and_then(|r| r.body().deserialize::<((bool, String),)>()) {
                    Ok(((true, _),)) => Ok(()),
                    Ok(((false, _),)) => needs(),
                    Err(_) => needs(),
                }
            }
            None if fs == Filesystem::Zfs => {
                if installed("zpool") && installed("pkexec") {
                    Ok(())
                } else {
                    needs()
                }
            }
            None => Err("not on Linux".into()),
        }
    }

    /// Carry out `steps`; returns where the new filesystem was mounted, if it was.
    pub fn run_format(&self, steps: &[Step]) -> Result<Option<PathBuf>, Failed> {
        let mut made: Option<String> = None;
        let mut mounted = None;
        for step in steps {
            // Options print without the passphrase (FormatOptions' Debug leaves it out).
            tracing::info!(?step, "format: step");
            match step {
                Step::Unmount(block) => {
                    // The desktop often reads a filesystem for a moment right after it is
                    // mounted (indexers, the device notifier): "busy" is retried briefly.
                    let mut tries = 0;
                    loop {
                        let r = self.conn.call_method(
                            Some(BUS),
                            block.as_str(),
                            Some(FILESYSTEM),
                            "Unmount",
                            &(no_prompt(),),
                        );
                        match r {
                            Ok(_) => break,
                            Err(e) if crate::udisks::is_busy(&e) && tries < UNMOUNT_TRIES => {
                                tries += 1;
                                std::thread::sleep(std::time::Duration::from_millis(500));
                            }
                            Err(e) => return Err(failed("Couldn't unmount it", e)),
                        }
                    }
                }
                Step::Lock(block) => {
                    self.conn
                        .call_method(
                            Some(BUS),
                            block.as_str(),
                            Some(ENCRYPTED),
                            "Lock",
                            &(no_prompt(),),
                        )
                        .map_err(|e| failed("Couldn't lock the encrypted volume", e))?;
                }
                Step::NewTable {
                    block,
                    table,
                    erase,
                } => {
                    let mut opts = no_prompt();
                    if *erase {
                        opts.insert("erase", Value::from("zero"));
                    }
                    self.conn
                        .call_method(
                            Some(BUS),
                            block.as_str(),
                            Some(BLOCK),
                            "Format",
                            &(table.udisks_type(), opts),
                        )
                        .map_err(|e| failed("Couldn't write a new partition table", e))?;
                }
                Step::CreatePartition {
                    table_block,
                    part_type,
                    name,
                    fs,
                    options,
                } => {
                    let reply = self
                        .conn
                        .call_method(
                            Some(BUS),
                            table_block.as_str(),
                            Some(PARTITION_TABLE),
                            "CreatePartitionAndFormat",
                            &(
                                0u64,
                                0u64,
                                *part_type,
                                name.as_str(),
                                no_prompt(),
                                *fs,
                                format_options(options),
                            ),
                        )
                        .map_err(|e| failed("Couldn't make the partition", e))?;
                    let created: OwnedObjectPath = reply
                        .body()
                        .deserialize()
                        .map_err(|e| failed("Couldn't make the partition", e))?;
                    made = Some(created.as_str().to_owned());
                }
                Step::Format { block, fs, options } => {
                    self.conn
                        .call_method(
                            Some(BUS),
                            block.as_str(),
                            Some(BLOCK),
                            "Format",
                            &(*fs, format_options(options)),
                        )
                        .map_err(|e| failed("Couldn't format it", e))?;
                    made = Some(block.clone());
                }
                Step::Pkexec(args) => {
                    let out = std::process::Command::new("pkexec")
                        .args(args)
                        .output()
                        .map_err(|e| Failed(format!("Couldn't run pkexec: {e}")))?;
                    match out.status.code() {
                        Some(0) => {}
                        Some(126) | Some(127) => {
                            return Err(Failed("Not authorised; nothing was changed".into()));
                        }
                        _ => {
                            let err = String::from_utf8_lossy(&out.stderr);
                            return Err(Failed(format!("zpool create failed: {}", err.trim())));
                        }
                    }
                }
                Step::Diskutil(args) => run_diskutil(args)?,
                Step::Mount => mounted = self.mount_made(made.as_deref()),
            }
        }
        Ok(mounted)
    }

    /// Mount the filesystem just made (or the one inside the LUKS container just made).
    fn mount_made(&self, made: Option<&str>) -> Option<PathBuf> {
        let made = made?;
        let snapshot = self.format_snapshot().ok()?;
        let block = snapshot
            .blocks
            .iter()
            .find(|b| b.crypto_backing.as_deref() == Some(made))
            .map(|b| b.object.clone())
            .unwrap_or_else(|| made.to_owned());
        self.mount(&block).ok()
    }
}

/// Run a `diskutil` step from a macOS format plan.
fn run_diskutil(args: &[String]) -> Result<(), Failed> {
    let out = std::process::Command::new("diskutil")
        .args(args)
        .output()
        .map_err(|e| Failed(format!("Couldn't run diskutil: {e}")))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(Failed(format!(
            "diskutil failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}
