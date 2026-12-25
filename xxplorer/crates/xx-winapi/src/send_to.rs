//! What is in Windows' own Send to folder (`shell:sendto`), and giving files to one of its items.

use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::POINTL;
use windows::Win32::System::Com::IBindCtx;
use windows::Win32::System::Ole::{
    DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_NONE, IDropTarget, OleInitialize,
    OleUninitialize,
};
use windows::Win32::System::SystemServices::MK_LBUTTON;
use windows::Win32::UI::Shell::{
    BHID_SFUIObject, IShellItem, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY,
};
use windows::core::PCWSTR;

use crate::known_folders::KnownFolder;
use crate::openers::{failed, taken, wide};

/// How long the thread that gave the files keeps answering messages: an email app or the
/// Bluetooth wizard takes a moment to start.
const LINGER: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub goes: Goes,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Goes {
    /// Copies go in this folder.
    Folder(PathBuf),
    /// The Shell does it, with this item of the Send to folder ([`send`]).
    Shell(PathBuf),
}

struct Ole;

impl Drop for Ole {
    fn drop(&mut self) {
        // SAFETY: made only after this thread's OLE was set up.
        unsafe { OleUninitialize() }
    }
}

fn ole() -> io::Result<Ole> {
    // SAFETY: only called on threads made here.
    unsafe { OleInitialize(None) }.map_err(failed)?;
    Ok(Ole)
}

fn shell_item(path: &Path) -> io::Result<IShellItem> {
    let path = wide(crate::shell_item::ordinary(path)?.as_os_str());
    // SAFETY: the name is NUL-terminated and outlives the call.
    unsafe { SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None::<&IBindCtx>) }.map_err(failed)
}

/// Windows' Send to items, by name. Its "Desktop (create shortcut)" is left out.
pub fn items() -> io::Result<Vec<Item>> {
    items_in(KnownFolder::SendTo.path()?)
}

fn items_in(folder: PathBuf) -> io::Result<Vec<Item>> {
    const HIDDEN_OR_SYSTEM: u32 = 0x02 | 0x04;
    let mut files = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        if entry
            .metadata()
            .is_ok_and(|meta| meta.is_file() && meta.file_attributes() & HIDDEN_OR_SYSTEM == 0)
        {
            files.push(entry.path());
        }
    }
    let kind = |file: &Path, extension: &str| {
        (file.extension()).is_some_and(|found| found.eq_ignore_ascii_case(extension))
    };
    files.retain(|file| !kind(file, "DeskLink"));
    let links: Vec<PathBuf> = (files.iter())
        .filter(|file| kind(file, "lnk"))
        .cloned()
        .collect();
    let leads = crate::shortcut::targets(&links)?;
    let named = files.clone();
    let names = std::thread::spawn(move || -> io::Result<Vec<Option<String>>> {
        let _ole = ole()?;
        Ok((named.iter())
            .map(|file| {
                let item = shell_item(file).ok()?;
                // SAFETY: a live item, and `taken` frees what it returns.
                let name = taken(unsafe { item.GetDisplayName(SIGDN_NORMALDISPLAY) })?;
                Some(name.to_string_lossy().into_owned())
            })
            .collect())
    })
    .join()
    .map_err(|_| io::Error::other("Windows Shell worker panicked"))??;
    let mut items: Vec<Item> = (files.into_iter().zip(names))
        .filter_map(|(file, name)| {
            let mut name = name?;
            let lead = (links.iter().position(|link| *link == file))
                .and_then(|index| leads[index].as_ref());
            if kind(&file, "lnk") && name.to_lowercase().ends_with(".lnk") {
                name.truncate(name.len() - 4);
            }
            let goes = match lead {
                Some(target) if target.directory => Goes::Folder(target.path.clone()),
                _ if kind(&file, "mydocs") => Goes::Folder(KnownFolder::Documents.path().ok()?),
                _ => Goes::Shell(file),
            };
            Some(Item { name, goes })
        })
        .collect();
    items.sort_by_cached_key(|item| item.name.to_lowercase());
    Ok(items)
}

/// Give `files` to `item`, one of [`Goes::Shell`], as dropping them on it would.
pub fn send(item: &Path, files: &[PathBuf]) -> io::Result<()> {
    let item = item.to_owned();
    let files = (files.iter())
        .map(|file| crate::shell_item::ordinary(file))
        .collect::<io::Result<Vec<_>>>()?;
    let (answer, answered) = mpsc::channel();
    std::thread::spawn(move || {
        let sent = (|| {
            let ole = ole()?;
            let data = crate::drag_out::data(&files).map_err(failed)?;
            let nowhere = POINTL::default();
            let allowed = DROPEFFECT_COPY | DROPEFFECT_LINK;
            let mut effect: DROPEFFECT = allowed;
            // SAFETY: all of these live on this thread until the drop has returned.
            unsafe {
                let target: IDropTarget = shell_item(&item)?
                    .BindToHandler(None::<&IBindCtx>, &BHID_SFUIObject)
                    .map_err(failed)?;
                target
                    .DragEnter(&data, MK_LBUTTON, nowhere, &mut effect)
                    .map_err(failed)?;
                if effect == DROPEFFECT_NONE {
                    let _ = target.DragLeave();
                    return Err(io::Error::other("it doesn't take these items"));
                }
                effect = allowed;
                target
                    .Drop(&data, MK_LBUTTON, nowhere, &mut effect)
                    .map_err(failed)?;
            }
            Ok((ole, data))
        })();
        let (result, held) = match sent {
            Ok(held) => (Ok(()), Some(held)),
            Err(error) => (Err(error), None),
        };
        let _ = answer.send(result);
        if let Some((_ole, _data)) = held {
            let until = Instant::now() + LINGER;
            while Instant::now() < until && crate::shell_recycle::pump().is_ok() {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    });
    answered
        .recv()
        .map_err(|_| io::Error::other("Windows Shell worker panicked"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_own_items_are_found() {
        let items = items().unwrap();
        println!("Send to: {items:#?}");
        assert!(items.iter().all(|item| !item.name.is_empty()));
    }

    #[test]
    fn a_program_gets_the_files_and_folders_are_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let root = crate::shell_recycle::drive_path(&root).unwrap();
        let (menu, projects) = (root.join("menu"), root.join("My projects"));
        std::fs::create_dir(&menu).unwrap();
        std::fs::create_dir(&projects).unwrap();
        let log = root.join("log.txt");
        let script = format!(
            "@echo off\r\n:next\r\nif \"%~1\"==\"\" exit\r\necho %~nx1>> \"{}\"\r\nshift\r\ngoto next\r\n",
            log.display()
        );
        std::fs::write(menu.join("Note them.cmd"), script).unwrap();
        std::fs::write(
            menu.join("Projects.lnk"),
            crate::shortcut::encode(&projects).unwrap(),
        )
        .unwrap();
        std::fs::write(menu.join("Desktop (create shortcut).DeskLink"), "").unwrap();
        let items = items_in(menu).unwrap();
        println!("Send to in a test: {items:#?}");
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].name, "Projects");
        assert_eq!(items[1].goes, Goes::Folder(projects));
        let Goes::Shell(program) = &items[0].goes else {
            panic!("{:?}", items[0]);
        };
        let files = ["one two.txt", "b.txt"].map(|name| root.join(name));
        for file in &files {
            std::fs::write(file, "").unwrap();
        }
        send(program, &files).unwrap();
        let start = Instant::now();
        let lines = || {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            let mut lines: Vec<_> = text.lines().map(str::to_owned).collect();
            lines.sort();
            lines
        };
        while lines() != ["b.txt", "one two.txt"] {
            assert!(start.elapsed().as_secs() < 30, "only {:?} came", lines());
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(send(&root.join("none.cmd"), &files).is_err());
        // Let it end, so its folder can be deleted.
        std::thread::sleep(Duration::from_millis(500));
    }
}
