//! The folders pinned to Explorer's Quick access.

use std::io;
use std::path::PathBuf;

use windows::Win32::Storage::EnhancedStorage::PKEY_Home_IsPinned;
use windows::Win32::System::Com::IBindCtx;
use windows::Win32::System::SystemServices::{SFGAO_FOLDER, SFGAO_STREAM};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, IEnumShellItems, IShellItem, IShellItem2, SHCreateItemFromParsingName,
    SIGDN_FILESYSPATH,
};
use windows::core::{Interface, w};

use crate::openers::{apartment, failed, taken};

/// In Explorer's order. Files there, folders that are only used often and libraries are left out.
/// Asks no server whether a folder is there.
pub fn pinned() -> io::Result<Vec<PathBuf>> {
    std::thread::spawn(|| {
        let _apartment = apartment()?;
        let mut found = Vec::new();
        // SAFETY: the name is a literal, everything stays on this thread, and `taken` frees what
        // the items return.
        unsafe {
            let home: IShellItem = SHCreateItemFromParsingName(
                w!("shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}"),
                None::<&IBindCtx>,
            )
            .map_err(failed)?;
            let items: IEnumShellItems = home
                .BindToHandler(None::<&IBindCtx>, &BHID_EnumItems)
                .map_err(failed)?;
            loop {
                let mut next = [None];
                items.Next(&mut next, None).map_err(failed)?;
                let [Some(item)] = next else {
                    return Ok(found);
                };
                let pinned = (item.cast::<IShellItem2>())
                    .and_then(|item| item.GetBool(&PKEY_Home_IsPinned))
                    .is_ok_and(|pinned| pinned.as_bool());
                let kind = item.GetAttributes(SFGAO_FOLDER | SFGAO_STREAM);
                // A .zip is a folder to the Shell, and a file too.
                let folder =
                    kind.is_ok_and(|kind| kind & (SFGAO_FOLDER | SFGAO_STREAM) == SFGAO_FOLDER);
                if pinned
                    && folder
                    && let Some(path) = taken(item.GetDisplayName(SIGDN_FILESYSPATH))
                {
                    found.push(PathBuf::from(path));
                }
            }
        }
    })
    .join()
    .map_err(|_| io::Error::other("Windows Shell worker panicked"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new account has Desktop, Downloads and others pinned; a test machine may have none.
    #[test]
    fn pinned_folders_have_paths() {
        let folders = pinned().unwrap();
        println!("pinned to Quick access: {folders:?}");
        assert!(folders.iter().all(|path| path.is_absolute()));
    }
}
