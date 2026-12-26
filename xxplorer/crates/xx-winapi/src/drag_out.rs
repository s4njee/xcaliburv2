//! Drag files to other programs.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx, IDataObject};
use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, IDropSource};
use windows::Win32::UI::Shell::{
    BHID_DataObject, Common::ITEMIDLIST, SHCreateShellItemArrayFromIDLists, SHDoDragDrop,
    SHParseDisplayName,
};
use windows::core::PCWSTR;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};

struct Item(*mut ITEMIDLIST);

impl Drop for Item {
    fn drop(&mut self) {
        // SAFETY: SHParseDisplayName allocated it, and nothing else frees it.
        unsafe { CoTaskMemFree(Some(self.0.cast())) }
    }
}

/// `paths`, spelled as people do (`C:\…`, `\\server\…`), as Explorer would offer them.
pub(crate) fn data(paths: &[impl AsRef<Path>]) -> windows::core::Result<IDataObject> {
    let mut items = Vec::new();
    for path in paths {
        let path: Vec<u16> = path.as_ref().as_os_str().encode_wide().chain([0]).collect();
        let mut item = Item(std::ptr::null_mut());
        // SAFETY: the path is NUL-terminated and outlives the call, which fills in `item`.
        unsafe {
            SHParseDisplayName(
                PCWSTR(path.as_ptr()),
                None::<&IBindCtx>,
                &mut item.0,
                0,
                None,
            )?;
        }
        items.push(item);
    }
    let lists: Vec<*const ITEMIDLIST> = items.iter().map(|item| item.0.cast_const()).collect();
    // SAFETY: every list is valid until `items` is dropped, and the array copies them.
    Ok(unsafe {
        SHCreateShellItemArrayFromIDLists(&lists)?
            .BindToHandler(None::<&IBindCtx>, &BHID_DataObject)?
    })
}

/// How a drag to other programs ended.
#[derive(Debug, PartialEq, Eq)]
pub enum End {
    /// A program took the files.
    Taken,
    /// The user let go where nothing takes files, or pressed Escape.
    Nowhere,
    /// They let go over this program, by its file's name. It has more rights than we do, and
    /// Windows keeps drops from such a one without telling it or us (WIN-D05).
    MoreRights(String),
}

/// Let the user drop `paths` anywhere, until the button they hold is let go. Whoever takes them
/// copies, moves or links them itself: nothing is deleted here, whatever it says it did. The thread must have OLE, and its messages are handled meanwhile.
pub fn drag(paths: &[impl AsRef<Path>]) -> windows::core::Result<End> {
    let data = data(paths)?;
    let effects = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
    // SAFETY: `data` lives until this returns; without a source the Shell brings its own.
    let done = unsafe { SHDoDragDrop(None, &data, None::<&IDropSource>, effects)? };
    if done.0 != 0 {
        return Ok(End::Taken);
    }
    // Before anything else: the pointer goes on moving.
    let under = crate::rights::program_under_pointer();
    // SAFETY: it takes a key's number. The high bit says that it is down now.
    let escape = unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE)) } < 0;
    Ok(match under {
        Some(program) if !escape && crate::rights::has_more_than_us(program) => {
            let names = crate::processes::names().unwrap_or_default();
            let name = names.get(&program).map_or("That program", String::as_str);
            let end = name.len()
                - if name.to_lowercase().ends_with(".exe") {
                    4
                } else {
                    0
                };
            End::MoreRights(name[..end].to_owned())
        }
        _ => End::Nowhere,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
    use windows::Win32::System::Ole::{CF_HDROP, OleInitialize, OleUninitialize, ReleaseStgMedium};
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

    #[test]
    fn files_of_several_folders_are_offered() {
        let dir = tempfile::tempdir().unwrap();
        // The Shell gives full names, not RUNNER~1.
        let root = dir.path().canonicalize().unwrap();
        let root = crate::shell_recycle::drive_path(&root).unwrap();
        let paths = [
            root.join("d\u{e9}j\u{e0} vu.txt"),
            root.join("folder"),
            root.join("folder").join("%TEMP% 100% #2"),
        ];
        std::fs::create_dir(&paths[1]).unwrap();
        std::fs::write(&paths[0], b"").unwrap();
        std::fs::write(&paths[2], b"").unwrap();
        // SAFETY: this thread uses COM only between these two, and frees what it got.
        unsafe {
            OleInitialize(None).unwrap();
            {
                let data = data(&paths).unwrap();
                let format = FORMATETC {
                    cfFormat: CF_HDROP.0,
                    dwAspect: DVASPECT_CONTENT.0,
                    lindex: -1,
                    tymed: TYMED_HGLOBAL.0 as u32,
                    ..Default::default()
                };
                let mut medium = data.GetData(&format).unwrap();
                let list = HDROP(medium.u.hGlobal.0);
                let count = DragQueryFileW(list, u32::MAX, None);
                let offered: Vec<PathBuf> = (0..count)
                    .map(|i| {
                        let mut name = vec![0; DragQueryFileW(list, i, None) as usize + 1];
                        let length = DragQueryFileW(list, i, Some(&mut name));
                        OsString::from_wide(&name[..length as usize]).into()
                    })
                    .collect();
                ReleaseStgMedium(&mut medium);
                assert_eq!(offered, paths);
            }
            assert!(data(&[root.join("gone")]).is_err());
            OleUninitialize();
        }
    }
}
