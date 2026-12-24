//! WIN-T05. Native interoperability probes. Every item starts in a new test directory.

use super::*;
use std::{ffi::OsStr, fs, os::windows::fs::OpenOptionsExt};
use windows::Win32::{
    System::Com::StructuredStorage::PropVariantClear,
    UI::Shell::PropertiesSystem::{
        GPS_DEFAULT, GPS_READWRITE, IPropertyStore, IPropertyStoreCapabilities,
    },
};
use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

fn fixture_origin(receipt: &Receipt) -> io::Result<PathBuf> {
    read()?
        .into_iter()
        .find_map(|item| {
            (item.receipt.as_ref() == Some(receipt))
                .then_some(item.original_folder)
                .flatten()
        })
        .ok_or_else(|| invalid("Fixture missing an exact namespace origin"))
}

fn try_origin_update(receipt: &Receipt, target: &Path) -> io::Result<()> {
    on_sta(|| {
        let bin = recycle_bin()?;
        let mut found = false;
        visit(&bin, |item| {
            if !filesystem_path(&item).is_ok_and(|path| path == receipt.0) {
                return Ok(true);
            }
            found = true;
            let item = item.cast::<IShellItem2>().map_err(com)?;
            let origin = key(w!("System.Recycle.DeletedFrom"))?;
            let destination = shell_item(target)?.cast::<IShellItem2>().map_err(com)?;
            let path_key = key(w!("System.ItemPathDisplay"))?;
            assert_eq!(PathBuf::from(property(&destination, &path_key)?), target);
            // SAFETY: the item is the exact disposable namespace receipt. The
            // variant is an owned Shell result and stays live for SetValue.
            unsafe {
                let read_store: IPropertyStore = item.GetPropertyStore(GPS_DEFAULT).map_err(com)?;
                match read_store.cast::<IPropertyStoreCapabilities>() {
                    Ok(caps) => eprintln!(
                        "Default store writable verdict: {:?}",
                        caps.IsPropertyWritable(&origin)
                    ),
                    Err(error) => {
                        eprintln!("Default store capabilities unavailable: {:?}", error.code())
                    }
                }
                let mut variant = destination.GetProperty(&path_key).map_err(com)?;
                let update = |store: &IPropertyStore| {
                    store
                        .SetValue(&origin, &variant)
                        .and_then(|()| store.Commit())
                };
                eprintln!(
                    "Default store SetValue / Commit: {:?}",
                    update(&read_store).map_err(|error| error.code())
                );
                match item.GetPropertyStore::<IPropertyStore>(GPS_READWRITE) {
                    Ok(store) => eprintln!(
                        "Read/write store SetValue / Commit: {:?}",
                        update(&store).map_err(|error| error.code())
                    ),
                    Err(error) => eprintln!(
                        "Read/write namespace property store unavailable: {:?}",
                        error.code()
                    ),
                }
                PropVariantClear(&mut variant).map_err(com)?;
            }
            Ok(false)
        })?;
        if !found {
            return Err(invalid("The exact test receipt is absent"));
        }
        Ok(())
    })
}

#[test]
#[ignore = "checks the Windows 11 Shell in a disposable VM fixture"]
fn t05_native_recycle_origin_probe() -> io::Result<()> {
    let fixture = tempfile::Builder::new().prefix("xxplorer-t05").tempdir()?;
    let root = drive_path(fixture.path())?;
    let stage = root.join("private-handoff");
    fs::create_dir(&stage)?;
    let name = OsStr::new("t05-disposable.txt");
    let direct = root.join(name);
    let payload = b"only this WIN-T05 disposable file";
    fs::write(&direct, payload)?;

    let guard = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&direct)?;
    let held = recycle(&root, name, || Ok(()));
    drop(guard);
    match held {
        Ok(receipt) => {
            recover(&receipt, &root, name, || Ok(()))?;
            eprintln!("Recycle with a non-delete-sharing guard succeeded");
        }
        Err(error) => eprintln!("Recycle with a non-delete-sharing guard failed: {error:?}"),
    }
    assert_eq!(fs::read(&direct)?, payload);

    let receipt = recycle(&root, name, || Ok(()))?;
    let origin = fixture_origin(&receipt);
    recover(&receipt, &root, name, || Ok(()))?;
    assert_eq!(origin?, root);
    assert_eq!(fs::read(&direct)?, payload);
    eprintln!("Unprotected control used the real original folder");

    fs::rename(&direct, stage.join(name))?;
    let receipt = recycle(&stage, name, || Ok(()))?;
    let evidence = (|| -> io::Result<()> {
        assert_eq!(fixture_origin(&receipt)?, stage);
        eprintln!("Staged control recorded the handoff folder");
        try_origin_update(&receipt, &root)?;
        let updated = fixture_origin(&receipt)?;
        eprintln!(
            "Fresh namespace enumeration recorded the true original folder: {}",
            updated == root
        );
        Ok(())
    })();
    recover(&receipt, &root, name, || Ok(()))?;
    evidence?;
    assert_eq!(fs::read(&direct)?, payload);
    Ok(())
}

#[test]
#[ignore = "checks Shell behavior with two new disposable files on local NTFS"]
fn t05_native_recycle_origin_probe_name_change_after_binding() -> io::Result<()> {
    let fixture = tempfile::Builder::new().prefix("xxplorer-t05").tempdir()?;
    let root = drive_path(fixture.path())?;
    let recovery = root.join("probe-recovery");
    fs::create_dir(&recovery)?;
    let selected = OsStr::new("selected.txt");
    let path = root.join(selected);
    let parked = root.join("parked.txt");
    let neighbor = root.join("neighbor.txt");
    fs::write(&path, b"original selection")?;
    fs::write(&neighbor, b"other fixture")?;

    let attempt = recycle(&root, selected, || {
        // Model an unrelated update at the last boundary after Shell item
        // construction. Both names and payloads are owned by this fixture.
        fs::rename(&path, &parked)?;
        fs::rename(&neighbor, &path)
    });
    match attempt {
        Ok(receipt) => {
            recover(&receipt, &recovery, selected, || Ok(()))?;
            let data = fs::read(recovery.join(selected))?;
            eprintln!(
                "Direct path followed the replacement file: {}",
                data == b"other fixture"
            );
        }
        Err(error) => eprintln!("Direct path rejected the name change: {error:?}"),
    }
    let mut bytes = Vec::new();
    for object in [&path, &parked, &recovery.join(selected)] {
        match fs::read(object) {
            Ok(data) => bytes.push(data),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
    }
    bytes.sort();
    assert_eq!(
        bytes,
        [b"original selection".to_vec(), b"other fixture".to_vec()]
    );
    Ok(())
}
