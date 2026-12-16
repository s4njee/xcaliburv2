//! What Finder's Get Info shows beyond the file itself (MAC-S3): when an item was added and last
//! opened, its comment, and the marks for a hidden extension and stationery. macOS only.

use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use objc2::rc::autoreleasepool;
use objc2_core_foundation::{CFDate, CFRetained, CFString, kCFAllocatorDefault};
use objc2_core_services::MDItem;
use objc2_foundation::{NSArray, NSDate, NSURL, NSURLAddedToDirectoryDateKey};
use xx_core::tags::finder;

const COMMENT: &std::ffi::CStr = c"com.apple.metadata:kMDItemFinderComment";
/// In the Finder information's flags, at bytes 8 and 9.
const STATIONERY: u8 = 0x08;
const HIDDEN_EXTENSION: u8 = 0x10;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Details {
    pub added: Option<SystemTime>,
    pub opened: Option<SystemTime>,
    pub comment: String,
    pub locked: bool,
    pub stationery: bool,
    pub hidden_extension: bool,
}

/// Not for the main thread: it asks Spotlight.
pub fn read(path: &Path) -> Details {
    let _local = xx_core::cloud::no_downloads();
    let info = xx_core::alias::finder_info(path).unwrap_or_default();
    let (opened, indexed) = spotlight(path);
    Details {
        added: added(path),
        opened,
        comment: (finder::text(path, COMMENT).ok().flatten())
            .or(indexed)
            .unwrap_or_default(),
        locked: std::fs::symlink_metadata(path).is_ok_and(|meta| {
            std::os::macos::fs::MetadataExt::st_flags(&meta) & libc::UF_IMMUTABLE != 0
        }),
        stationery: info[8] & STATIONERY != 0,
        hidden_extension: info[9] & HIDDEN_EXTENSION != 0,
    }
}

fn added(path: &Path) -> Option<SystemTime> {
    autoreleasepool(|_| {
        // SAFETY: a constant string of the Foundation framework.
        let key = unsafe { NSURLAddedToDirectoryDateKey };
        let values = NSURL::from_file_path(path)?
            .resourceValuesForKeys_error(&NSArray::from_slice(&[key]))
            .ok()?;
        let date = values.objectForKey(key)?.downcast::<NSDate>().ok()?;
        let seconds = Duration::try_from_secs_f64(date.timeIntervalSince1970()).ok()?;
        SystemTime::UNIX_EPOCH.checked_add(seconds)
    })
}

/// When it was last opened, and the comment, as far as Spotlight knows the item.
fn spotlight(path: &Path) -> (Option<SystemTime>, Option<String>) {
    let path = CFString::from_str(&path.to_string_lossy());
    // SAFETY: an item of our own, asked for two attributes by name.
    unsafe {
        let Some(item) = MDItem::new(kCFAllocatorDefault, Some(&path)) else {
            return (None, None);
        };
        let opened = item
            .attribute(Some(&CFString::from_static_str("kMDItemLastUsedDate")))
            .and_then(|date| CFRetained::downcast::<CFDate>(date).ok())
            .and_then(|date| crate::spotlight::time(&date));
        let comment = item
            .attribute(Some(&CFString::from_static_str("kMDItemFinderComment")))
            .and_then(|text| CFRetained::downcast::<CFString>(text).ok())
            .map(|text| text.to_string());
        (opened, comment)
    }
}

pub fn set_stationery(path: &Path, on: bool) -> io::Result<()> {
    finder::change_info(path, |info| set(&mut info[8], STATIONERY, on))
}

pub fn set_hidden_extension(path: &Path, on: bool) -> io::Result<()> {
    finder::change_info(path, |info| set(&mut info[9], HIDDEN_EXTENSION, on))
}

fn set(byte: &mut u8, bit: u8, on: bool) {
    *byte = *byte & !bit | if on { bit } else { 0 };
}

/// Who has a comment once it is saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Saved {
    /// Finder took it, and shows it.
    Finder,
    /// It is on the file, where Spotlight finds it, but Finder didn't answer or wasn't allowed
    /// to be asked. Finder goes on showing the comment it has.
    FileOnly,
}

/// Finder keeps comments in a file of its own and reads them from there, so it has to be the one
/// to write them. macOS asks the user once whether xxplorer may control Finder.
pub fn set_comment(path: &Path, comment: &str) -> io::Result<Saved> {
    let text = Some(comment).filter(|comment| !comment.is_empty());
    finder::set_text(path, COMMENT, text)?;
    Ok(match ask_finder(path, comment) {
        Ok(()) => Saved::Finder,
        Err(error) => {
            tracing::info!("Finder didn't take a comment: {error}");
            Saved::FileOnly
        }
    })
}

/// Both words are arguments, never part of the script.
const SCRIPT: &str = r#"on run {thePath, theText}
    with timeout of 60 seconds
        tell application "Finder" to set comment of (POSIX file thePath as alias) to theText
    end timeout
end run"#;

fn ask_finder(path: &Path, comment: &str) -> io::Result<()> {
    if cfg!(test) {
        // It would ask the person at this Mac for permission.
        return Err(io::Error::other("not in tests"));
    }
    let mut child = Command::new("/usr/bin/osascript")
        .arg("-")
        .arg(path)
        .arg(comment)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(SCRIPT.as_bytes())?;
    }
    let started = Instant::now();
    while child.try_wait()?.is_none() {
        if started.elapsed() > Duration::from_secs(70) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("it didn't answer"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let output = child.wait_with_output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_and_comments_are_kept_and_taken_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("letter.txt");
        std::fs::write(&file, b"x").unwrap();
        let before = read(&file);
        assert!(before.added.is_some());
        assert_eq!(before.comment, "");

        assert_eq!(
            set_comment(&file, "Für “später”\n✓").unwrap(),
            Saved::FileOnly
        );
        set_stationery(&file, true).unwrap();
        set_hidden_extension(&file, true).unwrap();
        xx_core::tags::write(&file, &["Red".into()]).unwrap();
        let after = read(&file);
        assert_eq!(after.comment, "Für “später”\n✓");
        assert!(after.stationery && after.hidden_extension);
        // As macOS sees it.
        autoreleasepool(|_| {
            use objc2_foundation::{NSNumber, NSURLHasHiddenExtensionKey};
            let url = NSURL::from_file_path(&file).unwrap();
            let mut value = None;
            unsafe { url.getResourceValue_forKey_error(&mut value, NSURLHasHiddenExtensionKey) }
                .unwrap();
            assert!(value.unwrap().downcast::<NSNumber>().unwrap().as_bool());
        });

        set_comment(&file, "").unwrap();
        set_stationery(&file, false).unwrap();
        set_hidden_extension(&file, false).unwrap();
        assert_eq!(read(&file), before);
        assert_eq!(xx_core::tags::read(&file), ["Red"], "the tag stays");
    }
}
