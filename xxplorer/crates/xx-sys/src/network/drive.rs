//! SFTP folders on Windows (WIN-N06): the remote folder as a network drive, through WinFsp.
//! `folder.rs` decides what each call does; this passes them on and translates the answers.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{anyhow, bail};
use windows_sys::Win32::Foundation as win;
use windows_sys::Win32::Foundation::NTSTATUS;
use xx_winapi::winfsp::{self, Change, Drive, Names, Served, Unavailable};

use super::far::{Fault, Remote};
use super::folder::{Folder, Item, Open, Trouble};

/// Seconds from FILETIME's 1601 to 1970, and its units in a second.
const EPOCH: u64 = 11_644_473_600;
const TICKS: u64 = 10_000_000;

struct Behind<R> {
    folder: Folder<R>,
    runtime: tokio::runtime::Handle,
}

/// This process's drives and their names for people: Windows' own list asks no network drive for
/// its name.
static MOUNTED: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());

/// The name of this process's drive at `root`, if it is one.
pub(crate) fn bridged(root: &Path) -> Option<String> {
    let mounted = MOUNTED.lock().unwrap();
    let found = mounted.iter().find(|(mounted, _)| mounted == root);
    found.map(|(_, label)| label.clone())
}

pub struct Mount {
    // In this order: no call may come from the drive once the session is gone.
    drive: Drive,
    runtime: Option<tokio::runtime::Runtime>,
}

impl Mount {
    pub fn path(&self) -> &Path {
        self.drive.root()
    }

    /// Take the drive away. What was written is on the server: nothing waits here.
    pub fn disconnect(self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Mount {
    fn drop(&mut self) {
        let root = self.drive.root();
        MOUNTED
            .lock()
            .unwrap()
            .retain(|(mounted, _)| mounted != root);
        // Not waiting for answers that a dead connection never sends.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// Whether folders can be shown, before anything is asked of a server.
pub(super) fn ready() -> anyhow::Result<()> {
    winfsp::available().map_err(explain)
}

fn explain(error: Unavailable) -> anyhow::Error {
    match error {
        Unavailable::NotInstalled => anyhow!(
            "SFTP folders need WinFsp, a free driver that shows them as a drive. \
             Install it from winfsp.dev, then connect again."
        ),
        Unavailable::TooOld(version) => anyhow!(
            "SFTP folders need WinFsp 2.2 or later: version {version} has a security problem. \
             Install the new one from winfsp.dev, then connect again."
        ),
        Unavailable::Failed(error) => {
            anyhow::Error::new(error).context("WinFsp couldn't show the folder as a drive")
        }
    }
}

/// Show the folder at `root` on the far side as a drive. `account` and `label` name it in
/// Explorer, `me` is the account's number there.
pub(super) fn mount(
    runtime: tokio::runtime::Runtime,
    remote: impl Remote,
    root: Vec<u8>,
    me: Option<u32>,
    account: &str,
    label: &str,
) -> anyhow::Result<Mount> {
    let behind = Behind {
        folder: Folder::new(remote, root, me),
        runtime: runtime.handle().clone(),
    };
    let names = Names {
        server: "xxplorer",
        share: &plain(account),
        label,
        kind: "SFTP",
    };
    match winfsp::mount(behind, &names) {
        Ok(drive) => {
            let named = (drive.root().to_owned(), label.to_owned());
            MOUNTED.lock().unwrap().push(named);
            Ok(Mount {
                drive,
                runtime: Some(runtime),
            })
        }
        Err(error) => {
            runtime.shutdown_background();
            bail!(explain(error))
        }
    }
}

/// `text` as one part of a `\\` name.
fn plain(text: &str) -> String {
    let allowed = |c: char| c.is_alphanumeric() || " .-_@".contains(c);
    let text: String = (text.chars().take(64))
        .map(|c| if allowed(c) { c } else { '-' })
        .collect();
    match text.trim_matches(['.', ' ']) {
        "" => "sftp".to_owned(),
        text => text.to_owned(),
    }
}

fn filetime(seconds: u32) -> u64 {
    (u64::from(seconds) + EPOCH) * TICKS
}

/// SFTP counts from 1970 to 2106.
fn seconds(filetime: u64) -> u32 {
    let since = (filetime / TICKS).saturating_sub(EPOCH);
    u32::try_from(since).unwrap_or(u32::MAX)
}

fn told(item: Item) -> winfsp::Item {
    winfsp::Item {
        id: item.id,
        folder: item.folder,
        link: item.link,
        hidden: item.hidden,
        read_only: item.read_only,
        size: item.size,
        accessed: filetime(item.accessed),
        modified: filetime(item.modified),
    }
}

fn status(trouble: Trouble) -> NTSTATUS {
    match trouble {
        Trouble::Far(fault) => match fault {
            Fault::NoEntry | Fault::Stale => win::STATUS_OBJECT_NAME_NOT_FOUND,
            Fault::Access | Fault::NotPermitted => win::STATUS_ACCESS_DENIED,
            Fault::Exists => win::STATUS_OBJECT_NAME_COLLISION,
            Fault::NotEmpty => win::STATUS_DIRECTORY_NOT_EMPTY,
            Fault::Unsupported => win::STATUS_NOT_SUPPORTED,
            Fault::ReadOnly => win::STATUS_MEDIA_WRITE_PROTECTED,
            Fault::Lost => win::STATUS_NETWORK_NAME_DELETED,
            Fault::Io => win::STATUS_IO_DEVICE_ERROR,
        },
        Trouble::NoFolder => win::STATUS_OBJECT_PATH_NOT_FOUND,
        Trouble::BadName => win::STATUS_OBJECT_NAME_INVALID,
        Trouble::CannotDelete => win::STATUS_CANNOT_DELETE,
        Trouble::EndOfFile => win::STATUS_END_OF_FILE,
        Trouble::NotALink => win::STATUS_NOT_A_REPARSE_POINT,
        Trouble::IsFolder => win::STATUS_FILE_IS_A_DIRECTORY,
        Trouble::NotAFolder => win::STATUS_NOT_A_DIRECTORY,
    }
}

impl<R: Remote> Behind<R> {
    fn ask<T>(&self, work: impl Future<Output = Result<T, Trouble>>) -> Result<T, NTSTATUS> {
        self.runtime.block_on(work).map_err(status)
    }
}

impl<R: Remote> Served for Behind<R> {
    type Open = Open;

    fn space(&self) -> Result<(u64, u64), NTSTATUS> {
        // A server that doesn't say must not look full: programs would refuse to copy to it.
        const UNKNOWN: u64 = 1 << 50;
        Ok(self.ask(self.folder.space())?.unwrap_or((UNKNOWN, UNKNOWN)))
    }

    fn look(&self, name: &[u16]) -> Result<winfsp::Item, NTSTATUS> {
        self.ask(self.folder.look(name)).map(told)
    }

    fn open(&self, name: &[u16], itself: bool) -> Result<(Open, winfsp::Item), NTSTATUS> {
        let (open, item) = self.ask(self.folder.open(name, itself))?;
        Ok((open, told(item)))
    }

    fn create(
        &self,
        name: &[u16],
        folder: bool,
        read_only: bool,
    ) -> Result<(Open, winfsp::Item), NTSTATUS> {
        let (open, item) = self.ask(self.folder.create(name, folder, read_only))?;
        Ok((open, told(item)))
    }

    fn read(&self, open: &Open, offset: u64, buffer: &mut [u8]) -> Result<usize, NTSTATUS> {
        self.ask(self.folder.read(open, offset, buffer))
    }

    fn write(
        &self,
        open: &Open,
        offset: Option<u64>,
        within_size: bool,
        data: &[u8],
    ) -> Result<(usize, winfsp::Item), NTSTATUS> {
        let (written, item) = self.ask(self.folder.write(open, offset, within_size, data))?;
        Ok((written, told(item)))
    }

    fn flush(&self, open: &Open) -> Result<winfsp::Item, NTSTATUS> {
        self.ask(self.folder.flush(open)).map(told)
    }

    fn info(&self, open: &Open) -> Result<winfsp::Item, NTSTATUS> {
        self.ask(self.folder.info(open)).map(told)
    }

    fn set_basic(&self, open: &Open, change: Change) -> Result<winfsp::Item, NTSTATUS> {
        let (accessed, modified) = (change.accessed.map(seconds), change.modified.map(seconds));
        let set = (self.folder).set_basic(open, change.read_only, accessed, modified);
        self.ask(set).map(told)
    }

    fn set_size(&self, open: &Open, size: u64, reserve: bool) -> Result<winfsp::Item, NTSTATUS> {
        self.ask(self.folder.set_size(open, size, reserve))
            .map(told)
    }

    fn can_delete(&self, open: &Open) -> Result<(), NTSTATUS> {
        self.ask(self.folder.can_delete(open))
    }

    fn delete(&self, open: &Open) {
        if let Err(status) = self.ask(self.folder.delete(open)) {
            tracing::warn!("The server refused to delete an item ({status:#x})");
        }
    }

    fn rename(&self, open: &Open, to: &[u16], replace: bool) -> Result<(), NTSTATUS> {
        self.ask(self.folder.rename(open, to, replace))
    }

    fn list(
        &self,
        open: &Open,
        after: Option<&[u16]>,
        next: &mut dyn FnMut(&[u16], &winfsp::Item) -> bool,
    ) -> Result<(), NTSTATUS> {
        let listing = self.ask(self.folder.list(open, after.is_none()))?;
        let from = after.map_or(0, |after| {
            (listing.iter())
                .position(|(name, _)| name == after)
                .map_or(listing.len(), |at| at + 1)
        });
        for (name, item) in &listing[from..] {
            if !next(name, &told(*item)) {
                break;
            }
        }
        Ok(())
    }

    fn link_target(&self, open: &Open) -> Result<Vec<u16>, NTSTATUS> {
        self.ask(self.folder.link_target(open))
    }

    fn close(&self, open: Open) {
        if let Err(status) = self.ask(self.folder.close(&open)) {
            tracing::warn!("The server refused to make a file read-only ({status:#x})");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_names_for_windows() {
        assert_eq!(seconds(filetime(1_700_000_000)), 1_700_000_000);
        assert_eq!(filetime(0), 116_444_736_000_000_000);
        assert_eq!(seconds(5), 0);
        assert_eq!(seconds(u64::MAX), u32::MAX);
        assert_eq!(plain("me@nas"), "me@nas");
        assert_eq!(plain(r"dom\me@[::1]"), "dom-me@---1-");
        assert_eq!(plain(".."), "sftp");
    }
}
