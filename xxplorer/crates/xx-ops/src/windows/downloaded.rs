//! The mark Windows puts on what came from the Internet, passed on from an archive to what is
//! extracted from it (WIN-A02). Without it a program would start with no warning.

use std::fs::{self, File};
use std::io::{self, Read};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::archive::Progress;

const STREAM: &str = ":Zone.Identifier";
/// Real ones have a zone and two addresses.
const LONGEST: u64 = 64 * 1024;

fn mark_of(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(STREAM);
    name.into()
}

/// The mark on an archive, if it has one.
pub(crate) fn quarantine_of(file: &File) -> Option<Vec<u8>> {
    let path = xx_winapi::file_identity::path_of(file).ok()?;
    let mut mark = Vec::new();
    let stream = File::open(mark_of(&path)).ok()?;
    stream.take(LONGEST).read_to_end(&mut mark).ok()?;
    (!mark.is_empty()).then_some(mark)
}

/// Finish what is staged at `path`: put `mark` on every file, and let the search index have what
/// was made in a folder it leaves out.
pub(crate) fn finish_stage(
    path: &Path,
    mark: Option<&[u8]>,
    report: &mut dyn FnMut(Progress) -> io::Result<()>,
) -> anyhow::Result<()> {
    const NOT_INDEXED: u32 = 0x2000;
    const READ_ONLY: u32 = 0x1;
    const NORMAL: u32 = 0x80;
    let mut mark = mark;
    let mut left = vec![path.to_owned()];
    while let Some(path) = left.pop() {
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_symlink() {
            continue;
        }
        let attributes = meta.file_attributes();
        let set = |attributes: u32| {
            xx_winapi::names::set_attributes(
                &path,
                if attributes == 0 { NORMAL } else { attributes },
            )
        };
        if let (Some(zone), true) = (mark, meta.is_file()) {
            if attributes & READ_ONLY != 0 {
                set(attributes & !READ_ONLY)?;
            }
            match fs::write(mark_of(&path), zone) {
                Ok(()) => {}
                Err(error) if has_no_streams(&error) => {
                    mark = None;
                    report(Progress::Note(
                        "warning: this archive came from the Internet, and this disk can't keep \
                         that note on its files"
                            .into(),
                    ))?;
                }
                Err(error) => return Err(error.into()),
            }
        }
        // Writing the mark sets the archive attribute, so this comes last.
        let now = fs::symlink_metadata(&path)?.file_attributes();
        let wanted = (now | attributes & READ_ONLY) & !NOT_INDEXED;
        if now != wanted {
            set(wanted)?;
        }
        if meta.is_dir() {
            for entry in fs::read_dir(&path)? {
                left.push(entry?.path());
            }
        }
    }
    Ok(())
}

/// FAT, exFAT and some shares.
fn has_no_streams(error: &io::Error) -> bool {
    const INVALID_FUNCTION: i32 = 1;
    const NOT_SUPPORTED: i32 = 50;
    const INVALID_PARAMETER: i32 = 87;
    const INVALID_NAME: i32 = 123;
    matches!(
        error.raw_os_error(),
        Some(INVALID_FUNCTION | NOT_SUPPORTED | INVALID_PARAMETER | INVALID_NAME)
    )
}
