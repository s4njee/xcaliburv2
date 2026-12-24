//! Windows Recycle Bin namespace. Work on Shell items, never on metadata files.

use super::*;
use windows::{
    Win32::{
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
        UI::Shell::{
            BHID_EnumItems, FOF_NO_CONNECTED_ELEMENTS, FOF_NOCONFIRMATION, FOF_NOERRORUI,
            FOF_SILENT, FOFX_EARLYFAILURE, FOFX_NOCOPYHOOKS, FileOperation, IEnumShellItems,
            IFileOperation, IShellItem2, PropertiesSystem::PSGetPropertyKeyFromName, SIGDN,
            SIGDN_NORMALDISPLAY,
        },
    },
    core::{Interface, w},
};

#[cfg(test)]
#[path = "interop_probe.rs"]
mod interop_probe;

fn key(name: PCWSTR) -> io::Result<PROPERTYKEY> {
    let mut key = PROPERTYKEY::default();
    // SAFETY: the canonical name is a NUL terminated constant and the output is writable.
    unsafe { PSGetPropertyKeyFromName(name, &mut key) }.map_err(com)?;
    Ok(key)
}

fn item_string(value: PWSTR) -> io::Result<OsString> {
    if value.is_null() {
        return Err(invalid("The Recycle Bin returned a null property"));
    }
    // SAFETY: GetDisplayName and IShellItem2::GetString return COM allocations.
    // Copy the terminated raw UTF-16 before releasing it.
    unsafe {
        let string = OsString::from_wide(value.as_wide());
        CoTaskMemFree(Some(value.0.cast()));
        Ok(string)
    }
}

fn display(item: &IShellItem, mode: SIGDN) -> io::Result<OsString> {
    // SAFETY: a live item on its STA. The returned allocation is consumed by item_string.
    let result = unsafe { item.GetDisplayName(mode) }.map_err(com)?;
    item_string(result)
}

fn property(item: &IShellItem2, key: &PROPERTYKEY) -> io::Result<OsString> {
    // SAFETY: both the item and the property key remain live on the STA.
    let result = unsafe { item.GetString(key) }.map_err(com)?;
    item_string(result)
}

fn visit(
    bin: &IShellItem,
    mut process: impl FnMut(IShellItem) -> io::Result<bool>,
) -> io::Result<()> {
    // SAFETY: enumerate the trusted system Recycle Bin namespace on the current STA.
    let source: IEnumShellItems =
        unsafe { bin.BindToHandler(None, &BHID_EnumItems) }.map_err(com)?;
    let mut batch = [const { None }; 32];
    loop {
        let mut count = 0;
        // SAFETY: writable batch of empty item slots and an initialized fetched count.
        unsafe { source.Next(&mut batch, Some(&mut count)) }.map_err(com)?;
        if count == 0 {
            return Ok(());
        }
        if count as usize > batch.len() {
            return Err(invalid("Invalid Windows Recycle Bin enumeration count"));
        }
        for item in &mut batch[..count as usize] {
            let item = item
                .take()
                .ok_or_else(|| invalid("Missing Windows Recycle Bin item"))?;
            if !process(item)? {
                return Ok(());
            }
        }
    }
}

pub(crate) struct ShellRow {
    pub receipt: Option<Receipt>,
    pub name: OsString,
    pub exact_name: bool,
    pub original_folder: Option<PathBuf>,
    pub deleted: Option<u64>,
    pub date_label: Option<OsString>,
}

pub(crate) fn read() -> io::Result<Vec<ShellRow>> {
    on_sta(|| {
        let bin = recycle_bin()?;
        let name_key = key(w!("System.FileName"))?;
        let folder_key = key(w!("System.Recycle.DeletedFrom"))?;
        let date_key = key(w!("System.Recycle.DateDeleted"))?;
        let mut rows = Vec::new();
        visit(&bin, |item| {
            let props = item.cast::<IShellItem2>().ok();
            // The display label is allowed to hide the extension. Only System.FileName
            // from the Bin namespace can supply the actual basename for restoration.
            let exact = props.as_ref().and_then(|p| property(p, &name_key).ok());
            let exact_name = exact.is_some();
            let name = exact
                .or_else(|| display(&item, SIGDN_NORMALDISPLAY).ok())
                .unwrap_or_else(|| "Unidentified Windows item".into());
            let original_folder = props
                .as_ref()
                .and_then(|p| property(p, &folder_key).ok())
                .map(PathBuf::from);
            let date = props.as_ref().and_then(|p| date(p, &date_key));
            let (deleted, date_label) = date.unzip();
            rows.push(ShellRow {
                receipt: filesystem_path(&item).ok().map(Receipt),
                name,
                exact_name,
                original_folder,
                deleted,
                date_label: date_label.flatten(),
            });
            Ok(true)
        })?;
        Ok(rows)
    })
}

fn date(item: &IShellItem2, key: &PROPERTYKEY) -> Option<(u64, Option<OsString>)> {
    use windows::Win32::{
        System::Com::StructuredStorage::PropVariantClear,
        UI::Shell::PropertiesSystem::{PDFF_DEFAULT, PSFormatForDisplayAlloc},
    };
    // SAFETY: use the FILETIME to sort, and let the system property formatter use the
    // Windows account's locale for display. The returned PROPVARIANT is cleared here.
    unsafe {
        let time = item.GetFileTime(key).ok()?;
        let ticks = u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
        if ticks == 0 {
            return None;
        }
        let label = item.GetProperty(key).ok().and_then(|mut value| {
            let result = PSFormatForDisplayAlloc(key, &value, PDFF_DEFAULT).map_err(com);
            let _ = PropVariantClear(&mut value);
            result.and_then(item_string).ok()
        });
        Some((ticks, label))
    }
}

pub(crate) struct Purged {
    pub removed: Vec<Receipt>,
    pub missing: usize,
    pub failed: usize,
    pub first_error: Option<io::Error>,
}

/// Authorize by exact namespace receipt, not by display name, age, or original folder.
/// Re-enumerate the system Bin once. It can have received new items since confirmation.
pub(crate) fn purge<G>(
    expected: &[Receipt],
    verify: impl Fn(&Receipt) -> io::Result<G> + Send,
) -> io::Result<Purged> {
    use std::collections::HashSet;
    on_sta(move || {
        let bin = recycle_bin()?;
        let mut pending: HashSet<_> = expected.iter().collect();
        let mut matched = Vec::new();
        if !pending.is_empty() {
            visit(&bin, |item| {
                if let Some(receipt) = filesystem_path(&item).ok().map(Receipt)
                    && pending.remove(&receipt)
                {
                    matched.push((receipt, item));
                }
                Ok(!pending.is_empty())
            })?;
        }
        let mut report = Purged {
            removed: Vec::new(),
            missing: pending.len(),
            failed: 0,
            first_error: None,
        };
        if matched.is_empty() {
            return Ok(report);
        }
        // Mutate only after enumeration finishes. The active cursor may otherwise
        // skip entries or return retired data after a namespace change.
        for (receipt, item) in matched {
            let attempt = (|| {
                let _guard = verify(&receipt)?;
                // This is the concrete system Bin item just enumerated
                // and rechecked against the explicit confirmed native identity.
                remove_namespace_item(&item)?;
                match std::fs::symlink_metadata(&receipt.0) {
                    Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
                    Err(err) => Err(err),
                    Ok(_) => Err(io::Error::other(
                        "The confirmed Windows Recycle Bin item remains",
                    )),
                }
            })();
            match attempt {
                Ok(()) => report.removed.push(receipt),
                Err(err) => {
                    report.failed += 1;
                    if report.first_error.is_none() {
                        report.first_error = Some(err);
                    }
                }
            }
        }
        Ok(report)
    })
}

fn remove_namespace_item(item: &IShellItem) -> io::Result<()> {
    // SAFETY: the Shell's built-in file operator and the enumerated Bin item both
    // live on this STA. Call this only for one checked, confirmed Bin namespace
    // item. General filesystem item deletion is not exposed here.
    unsafe {
        let op: IFileOperation =
            CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER).map_err(com)?;
        // The caller already confirmed the exact item. Do not show more UI, recurse
        // into namespace junctions, process connected items, or run copy hooks.
        op.SetOperationFlags(
            FOF_SILENT
                | FOF_NOCONFIRMATION
                | FOF_NOERRORUI
                | FOF_NO_CONNECTED_ELEMENTS
                | FOFX_EARLYFAILURE
                | FOFX_NOCOPYHOOKS,
        )
        .map_err(com)?;
        op.DeleteItem(item, None).map_err(com)?;
        op.PerformOperations().map_err(com)?;
        if op.GetAnyOperationsAborted().map_err(com)?.as_bool() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Windows stopped the confirmed Recycle Bin removal",
            ));
        }
        Ok(())
    }
}
