//! The folders in Finder's own sidebar (MAC-S5), to start ours from. The call is an old one
//! that still works; nothing newer is open to apps. macOS only.

#![allow(deprecated)]

use std::path::PathBuf;

use objc2_core_foundation::{CFRetained, CFURL};
use objc2_core_services::{
    LSSharedFileList, LSSharedFileListItem, kLSSharedFileListDoNotMountVolumes,
    kLSSharedFileListFavoriteItems, kLSSharedFileListNoUserInteraction,
};

/// Finder's favourites that are folders, in its order. Empty if the list can't be read.
pub fn favourites() -> Vec<PathBuf> {
    // SAFETY: the list is made for us and only read; its items are kept by the array.
    unsafe {
        let Some(list) = LSSharedFileList::new(None, kLSSharedFileListFavoriteItems, None) else {
            return Vec::new();
        };
        let mut seed = 0;
        let Some(items) = list.snapshot(&mut seed) else {
            return Vec::new();
        };
        let flags = kLSSharedFileListNoUserInteraction | kLSSharedFileListDoNotMountVolumes;
        (0..items.count())
            .filter_map(|i| {
                let item = items
                    .value_at_index(i)
                    .cast::<LSSharedFileListItem>()
                    .as_ref()?;
                let url: CFRetained<CFURL> = item.resolved_url(flags, std::ptr::null_mut())?;
                let path = url.to_file_path()?;
                path.is_dir().then_some(path)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_folders_that_are_there() {
        for path in super::favourites() {
            assert!(path.is_absolute() && path.is_dir());
        }
    }
}
