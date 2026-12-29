//! Shell dialogs run on GPUI's foreground COM apartment.

use std::{
    ffi::{OsStr, OsString},
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::ERROR_CANCELLED,
        System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree},
        UI::{
            Input::KeyboardAndMouse::GetActiveWindow,
            Shell::{
                Common::COMDLG_FILTERSPEC, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST,
                FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog,
                FileSaveDialog, IFileDialog, IFileOpenDialog, IFileSaveDialog, IShellItem,
                SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
            },
        },
    },
    core::{HRESULT, HSTRING, PCWSTR, Result, w},
};

pub(crate) fn open_at(folder: Option<&Path>) -> Result<Vec<PathBuf>> {
    pick(folder, Pick::Archives)
}

pub(crate) fn destination_at(folder: &Path) -> Result<Option<PathBuf>> {
    pick(Some(folder), Pick::Destination).map(|paths| paths.into_iter().next())
}

pub(crate) fn checksum_at(folder: Option<&Path>) -> Result<Option<PathBuf>> {
    pick(folder, Pick::Checksum).map(|paths| paths.into_iter().next())
}

pub(crate) fn sources(directories: bool) -> Result<Vec<PathBuf>> {
    pick(
        None,
        if directories {
            Pick::Folders
        } else {
            Pick::Files
        },
    )
}

pub(crate) fn save_at(folder: &Path, name: Option<&OsStr>) -> Result<Option<PathBuf>> {
    // SAFETY: GPUI initializes the foreground thread for COM and the dialog remains on it.
    unsafe {
        let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_ALL)?;
        // The app resolves the requested format and asks for overwrite consent.
        dialog.SetOptions(FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)?;
        dialog.SetTitle(w!("Save archive"))?;
        set_folder(&dialog, folder);
        if let Some(name) = name {
            dialog.SetFileName(&HSTRING::from(name))?;
        }
        if show(&dialog)? {
            return filesystem_path(&dialog.GetResult()?).map(Some);
        }
        Ok(None)
    }
}

#[derive(Clone, Copy)]
enum Pick {
    Archives,
    Destination,
    Folders,
    Files,
    Checksum,
}

fn pick(folder: Option<&Path>, kind: Pick) -> Result<Vec<PathBuf>> {
    // SAFETY: the Windows platform initializes the foreground thread for COM. The
    // dialog and its results stay on this thread, and all strings survive each call.
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)?;
        let (options, title, accept) = match kind {
            Pick::Archives => (
                FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST,
                w!("Open archive"),
                w!("Open"),
            ),
            Pick::Destination => (
                FOS_PICKFOLDERS,
                w!("Choose extraction folder"),
                w!("Select folder"),
            ),
            Pick::Folders => (
                FOS_ALLOWMULTISELECT | FOS_PICKFOLDERS,
                w!("Add folders"),
                w!("Add folders"),
            ),
            Pick::Files => (
                FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST,
                w!("Add files"),
                w!("Add files"),
            ),
            Pick::Checksum => (
                FOS_FILEMUSTEXIST,
                w!("Choose SHA-256 reference"),
                w!("Verify"),
            ),
        };
        dialog.SetOptions(options | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)?;
        dialog.SetTitle(title)?;
        dialog.SetOkButtonLabel(accept)?;
        if matches!(kind, Pick::Archives) {
            set_archive_filter(&dialog)?;
        }
        if let Some(folder) = folder {
            set_folder(&dialog, folder);
        }
        if !show(&dialog)? {
            return Ok(Vec::new());
        }
        let results = dialog.GetResults()?;
        (0..results.GetCount()?)
            .map(|index| filesystem_path(&results.GetItemAt(index)?))
            .collect()
    }
}

fn show(dialog: &IFileDialog) -> Result<bool> {
    // SAFETY: the dialog is live on GPUI's COM thread and the owner is this thread's active window.
    match unsafe { dialog.Show(Some(GetActiveWindow())) } {
        Ok(()) => Ok(true),
        Err(error) if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) => Ok(false),
        Err(error) => Err(error),
    }
}

fn set_folder(dialog: &IFileDialog, folder: &Path) {
    let name = HSTRING::from(dunce::simplified(folder).as_os_str());
    // SAFETY: the string and the resulting Shell item stay live throughout each call.
    unsafe {
        let item: Result<IShellItem> = SHCreateItemFromParsingName(&name, None);
        if let Ok(item) = item {
            let _ = dialog.SetFolder(&item);
        }
    }
}

fn set_archive_filter(dialog: &IFileDialog) -> Result<()> {
    let patterns = HSTRING::from(super::archive_patterns().collect::<Vec<_>>().join(";"));
    // SAFETY: both filter labels and patterns stay live for the call.
    unsafe {
        dialog.SetFileTypes(&[
            COMDLG_FILTERSPEC {
                pszName: w!("Archives and compressed files"),
                pszSpec: PCWSTR(patterns.as_ptr()),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("All files"),
                pszSpec: w!("*.*"),
            },
        ])
    }
}

fn filesystem_path(item: &IShellItem) -> Result<PathBuf> {
    // SAFETY: GetDisplayName supplies a NUL-terminated path that we copy before freeing.
    unsafe {
        let path = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let native = OsString::from_wide(path.as_wide());
        CoTaskMemFree(Some(path.0.cast()));
        Ok(PathBuf::from(native))
    }
}
