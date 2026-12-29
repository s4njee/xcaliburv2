//! A file's comment and rating (plan §6.9), as the extended attributes that Dolphin and Baloo
//! read: `user.xdg.comment`, and `user.baloo.rating` from 1 to 10, two for each star. On Windows
//! they are named streams without the `user.`, as tags are.

use std::io;
use std::path::Path;

#[cfg(unix)]
use rustix::fs::XattrFlags;
#[cfg(unix)]
use rustix::io::Errno;

const COMMENT: &str = "user.xdg.comment";
const RATING: &str = "user.baloo.rating";
/// The most a rating can be.
pub const BEST: u8 = 10;

/// Empty if there is none.
pub fn comment(path: &Path) -> String {
    let value = get(path, COMMENT).unwrap_or_default();
    String::from_utf8_lossy(&value).into_owned()
}

/// An empty comment removes it.
pub fn set_comment(path: &Path, text: &str) -> io::Result<()> {
    set(path, COMMENT, text.trim())
}

/// 0 if there is none.
pub fn rating(path: &Path) -> u8 {
    let value = get(path, RATING).unwrap_or_default();
    let number = std::str::from_utf8(&value).ok();
    let number = number.and_then(|text| text.trim().parse::<u8>().ok());
    number.unwrap_or(0).min(BEST)
}

/// 0 removes it.
pub fn set_rating(path: &Path, rating: u8) -> io::Result<()> {
    let text = match rating.min(BEST) {
        0 => String::new(),
        rating => rating.to_string(),
    };
    set(path, RATING, &text)
}

/// A rating in words: "3½ of 5".
pub fn stars(rating: u8) -> String {
    let half = if rating % 2 == 1 { "½" } else { "" };
    match rating / 2 {
        0 if rating > 0 => format!("{half} of 5"),
        whole => format!("{whole}{half} of 5"),
    }
}

#[cfg(windows)]
fn stream(name: &str) -> &str {
    name.strip_prefix("user.").unwrap_or(name)
}

#[cfg(windows)]
fn get(path: &Path, name: &str) -> Option<Vec<u8>> {
    xx_winapi::side_streams::read(path, stream(name)).ok()?
}

#[cfg(windows)]
fn set(path: &Path, name: &str, value: &str) -> io::Result<()> {
    crate::shares::refuse_writes(path)?;
    let done = xx_winapi::side_streams::write(path, stream(name), value.as_bytes());
    done.map_err(|error| match error.kind() {
        io::ErrorKind::Unsupported => io::Error::other("this disk can't keep comments or ratings"),
        _ => error,
    })
}

#[cfg(unix)]
fn get(path: &Path, name: &str) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 1024];
    loop {
        match rustix::fs::getxattr(path, name, &mut buf[..]) {
            Ok(len) => {
                buf.truncate(len);
                return Some(buf);
            }
            // The kernel's limit is 64 KiB.
            Err(Errno::RANGE) if buf.len() < 64 * 1024 => buf.resize(buf.len() * 4, 0),
            Err(_) => return None,
        }
    }
}

#[cfg(unix)]
fn set(path: &Path, name: &str, value: &str) -> io::Result<()> {
    crate::shares::refuse_writes(path)?;
    let done = if value.is_empty() {
        match rustix::fs::removexattr(path, name) {
            #[cfg(target_os = "linux")]
            Err(Errno::NODATA) => Ok(()),
            #[cfg(target_os = "macos")]
            Err(Errno::NOATTR) => Ok(()),
            done => done,
        }
    } else {
        rustix::fs::setxattr(path, name, value.as_bytes(), XattrFlags::empty())
    };
    done.map_err(|error| match error {
        Errno::OPNOTSUPP => io::Error::other("this disk can't keep comments or ratings"),
        Errno::NOSPC | Errno::DQUOT | Errno::TOOBIG | Errno::RANGE => {
            io::Error::other("it is too long for this disk")
        }
        error => error.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_and_ratings_come_back_and_go() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("a");
        std::fs::write(&file, "x").unwrap();
        assert_eq!((comment(&file).as_str(), rating(&file)), ("", 0));
        set_comment(&file, "").unwrap();
        set_rating(&file, 0).unwrap();

        let long = "für später ✓ ".repeat(150);
        set_comment(&file, &long).unwrap();
        assert_eq!(comment(&file), long.trim());
        set_rating(&file, 7).unwrap();
        assert_eq!(rating(&file), 7);
        assert_eq!(get(&file, RATING).unwrap(), b"7", "as Baloo writes it");
        set_rating(&file, 200).unwrap();
        assert_eq!(rating(&file), BEST);
        set(&file, RATING, "many").unwrap();
        assert_eq!(rating(&file), 0);

        set_comment(&file, " ").unwrap();
        set_rating(&file, 0).unwrap();
        assert!(get(&file, COMMENT).is_none() && get(&file, RATING).is_none());
        assert!(set_rating(&temp.path().join("none"), 2).is_err());
    }

    #[test]
    fn ratings_in_words() {
        assert_eq!(
            [1, 2, 7, 10].map(stars),
            ["½ of 5", "1 of 5", "3½ of 5", "5 of 5"]
        );
    }
}
