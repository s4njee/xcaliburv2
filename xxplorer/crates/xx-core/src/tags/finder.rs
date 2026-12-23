//! Finder's tags (MAC-S1): a binary property list of "name\ncolour" in the attribute Spotlight
//! reads, and the colour of the last coloured tag in the Finder information, where older apps
//! look for it.
//!
//! The attributes are written here rather than through `NSURL`: it forgets a tag's own colour
//! whenever it is given the tag by name.

use std::ffi::{CStr, CString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_foundation::{
    NSArray, NSData, NSPropertyListFormat, NSPropertyListMutabilityOptions,
    NSPropertyListSerialization, NSString,
};

use super::Tag;

const TAGS: &CStr = c"com.apple.metadata:_kMDItemUserTags";
const INFO: &CStr = c"com.apple.FinderInfo";
/// The label's three bits, in byte 9 of the Finder information.
const LABEL: u8 = 0x0e;

/// The tags every Mac has, in Finder's order, with the numbers it stores for their colours.
pub const STANDARD: [(&str, u8); 7] = [
    ("Red", 6),
    ("Orange", 7),
    ("Yellow", 5),
    ("Green", 2),
    ("Blue", 4),
    ("Purple", 3),
    ("Gray", 1),
];

fn attribute(path: &CStr, name: &CStr) -> io::Result<Option<Vec<u8>>> {
    let mut value = vec![0_u8; 512];
    loop {
        // SAFETY: both strings are terminated, and the buffer is as long as it says.
        let read = unsafe {
            libc::getxattr(
                path.as_ptr(),
                name.as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
                0,
                libc::XATTR_NOFOLLOW,
            )
        };
        if let Ok(len) = usize::try_from(read) {
            value.truncate(len);
            return Ok(Some(value));
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::ERANGE) if value.len() < 1 << 20 => value.resize(value.len() * 4, 0),
            Some(libc::ENOATTR) => return Ok(None),
            _ => return Err(error),
        }
    }
}

fn set_attribute(path: &CStr, name: &CStr, value: Option<&[u8]>) -> io::Result<()> {
    let nofollow = libc::XATTR_NOFOLLOW;
    let (path, name) = (path.as_ptr(), name.as_ptr());
    // SAFETY: both strings are terminated, and the value is as long as it says.
    let done = unsafe {
        match value {
            Some(v) => libc::setxattr(path, name, v.as_ptr().cast(), v.len(), 0, nofollow),
            None => libc::removexattr(path, name, nofollow),
        }
    };
    if done == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ENOATTR) if value.is_none() => Ok(()),
        _ => Err(error),
    }
}

/// Whether `path` has Finder information, and whether it has tags. Most files have neither,
/// and one question settles both.
pub fn kept(path: &Path) -> (bool, bool) {
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return (false, false);
    };
    let mut names = vec![0_u8; 1024];
    loop {
        // SAFETY: the path is terminated, and the buffer is as long as it says.
        let read = unsafe {
            libc::listxattr(
                path.as_ptr(),
                names.as_mut_ptr().cast(),
                names.len(),
                libc::XATTR_NOFOLLOW,
            )
        };
        if let Ok(len) = usize::try_from(read) {
            let has = |name: &CStr| {
                names[..len]
                    .split(|b| *b == 0)
                    .any(|n| n == name.to_bytes())
            };
            return (has(INFO), has(TAGS));
        }
        if io::Error::last_os_error().raw_os_error() != Some(libc::ERANGE) || names.len() > 1 << 20
        {
            return (false, false);
        }
        names.resize(names.len() * 4, 0);
    }
}

/// "Red\n6". A tag without a second line has the colour of the standard tag by that name.
fn parse(text: &str) -> Option<Tag> {
    let mut lines = text.split('\n');
    let name = lines.next()?.trim();
    let colour = lines
        .next()
        .and_then(|number| number.trim().parse().ok())
        .filter(|number| *number <= 7)
        .unwrap_or_else(|| standard(name));
    (!name.is_empty()).then(|| Tag {
        name: name.to_owned(),
        colour,
    })
}

/// The colour of the standard tag called `name`; 0, no colour, for any other.
pub fn standard(name: &str) -> u8 {
    (STANDARD.iter())
        .find(|(standard, _)| standard.eq_ignore_ascii_case(name))
        .map_or(0, |(_, colour)| *colour)
}

pub fn read(path: &Path) -> Vec<Tag> {
    CString::new(path.as_os_str().as_bytes())
        .ok()
        .and_then(|path| attribute(&path, TAGS).ok().flatten())
        .map_or_else(Vec::new, |value| decode(&value))
}

fn decode(value: &[u8]) -> Vec<Tag> {
    autoreleasepool(|_| {
        let list = plist(value).and_then(|list| list.downcast::<NSArray>().ok());
        let mut tags: Vec<Tag> = Vec::new();
        for item in list.iter().flat_map(|list| list.iter()) {
            let text = item.downcast::<NSString>();
            if let Some(tag) = text.ok().and_then(|text| parse(&text.to_string()))
                && !tags.iter().any(|have| have.is(&tag.name))
            {
                tags.push(tag);
            }
        }
        tags
    })
}

fn encode(tags: &[Tag]) -> io::Result<Vec<u8>> {
    autoreleasepool(|_| {
        let items: Vec<_> = (tags.iter())
            .map(|tag| NSString::from_str(&format!("{}\n{}", tag.name, tag.colour)))
            .collect();
        to_plist(&NSArray::from_retained_slice(&items))
    })
}

/// Give `path` these tags and no others. Either both attributes change or neither does.
pub fn write(path: &Path, tags: &[Tag]) -> io::Result<()> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let before = attribute(&path, TAGS)?;
    let value = match tags {
        [] => None,
        tags => Some(encode(tags)?),
    };
    if before.is_some() || value.is_some() {
        set_attribute(&path, TAGS, value.as_deref())?;
    }
    set_label(&path, tags).inspect_err(|_| {
        let _ = set_attribute(&path, TAGS, before.as_deref());
    })
}

fn set_label(path: &CStr, tags: &[Tag]) -> io::Result<()> {
    let colour = (tags.iter().rev())
        .map(|tag| tag.colour)
        .find(|colour| *colour > 0)
        .unwrap_or(0);
    change(path, |info| {
        info[9] = info[9] & !LABEL | (colour << 1) & LABEL
    })
}

/// Change some of Finder's information about `path` and keep the rest.
pub fn change_info(path: &Path, edit: impl FnOnce(&mut [u8; 32])) -> io::Result<()> {
    change(&CString::new(path.as_os_str().as_bytes())?, edit)
}

fn change(path: &CStr, edit: impl FnOnce(&mut [u8; 32])) -> io::Result<()> {
    let had: [u8; 32] = attribute(path, INFO)?
        .and_then(|info| info.try_into().ok())
        .unwrap_or_default();
    let mut info = had;
    edit(&mut info);
    if info == had {
        return Ok(());
    }
    // Without anything to say the attribute goes.
    set_attribute(path, INFO, (info != [0; 32]).then_some(&info))
}

/// The string kept in the attribute `name` as a property list.
pub fn text(path: &Path, name: &CStr) -> io::Result<Option<String>> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    Ok(attribute(&path, name)?.and_then(|value| {
        autoreleasepool(|_| Some(plist(&value)?.downcast::<NSString>().ok()?.to_string()))
    }))
}

/// Keep a string in the attribute `name` as a property list, or nothing.
pub fn set_text(path: &Path, name: &CStr, text: Option<&str>) -> io::Result<()> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let value = text
        .map(|text| autoreleasepool(|_| to_plist(&NSString::from_str(text))))
        .transpose()?;
    set_attribute(&path, name, value.as_deref())
}

fn plist(value: &[u8]) -> Option<Retained<AnyObject>> {
    // SAFETY: no place is given for the format, which is allowed.
    unsafe {
        NSPropertyListSerialization::propertyListWithData_options_format_error(
            &NSData::with_bytes(value),
            NSPropertyListMutabilityOptions::Immutable,
            std::ptr::null_mut(),
        )
    }
    .ok()
}

/// `value` is a string, or a list of them.
fn to_plist(value: &AnyObject) -> io::Result<Vec<u8>> {
    // SAFETY: strings and lists of strings are property lists.
    unsafe {
        NSPropertyListSerialization::dataWithPropertyList_format_options_error(
            value,
            NSPropertyListFormat::BinaryFormat_v1_0,
            0,
        )
    }
    .map(|data| data.to_vec())
    .map_err(|error| io::Error::other(error.localizedDescription().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What macOS's own interface says of the file: its tags and its label.
    fn seen_by_the_system(path: &Path) -> (Vec<String>, isize) {
        use objc2_foundation::{NSNumber, NSURL, NSURLLabelNumberKey, NSURLTagNamesKey};
        autoreleasepool(|_| {
            let url = NSURL::from_file_path(path).unwrap();
            let (mut names, mut label) = (None, None);
            unsafe {
                url.getResourceValue_forKey_error(&mut names, NSURLTagNamesKey)
                    .unwrap();
                url.getResourceValue_forKey_error(&mut label, NSURLLabelNumberKey)
                    .unwrap();
            }
            let names = names.map_or_else(Vec::new, |names| {
                let names = names.downcast::<NSArray>().unwrap();
                (names.iter())
                    .map(|name| name.downcast::<NSString>().unwrap().to_string())
                    .collect()
            });
            let label = label.map_or(0, |l| l.downcast::<NSNumber>().unwrap().as_isize());
            (names, label)
        })
    }

    fn tag(name: &str, colour: u8) -> Tag {
        Tag {
            name: name.into(),
            colour,
        }
    }

    #[test]
    fn the_system_sees_the_same_tags_and_colour() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("résumé, 2026.txt");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(kept(&file), (false, false));
        assert!(read(&file).is_empty());

        // A tag of the user's own keeps its colour, and a comma is part of a name.
        let tags = [tag("Zebra", 3), tag("Tax, 2026", 0), tag("🏠 Höme", 0)];
        write(&file, &tags).unwrap();
        assert_eq!(read(&file), tags);
        let names: Vec<String> = tags.iter().map(|tag| tag.name.clone()).collect();
        assert_eq!(seen_by_the_system(&file), (names, 3));
        assert_eq!(kept(&file), (true, true));

        write(&file, &[tag("Red", 6), tag("Blue", 4), tag("Later", 0)]).unwrap();
        assert_eq!(seen_by_the_system(&file).1, 4, "the last coloured one");

        write(&file, &[]).unwrap();
        assert_eq!(seen_by_the_system(&file), (Vec::new(), 0));
        assert_eq!(kept(&file), (false, false), "nothing is left behind");
    }

    #[test]
    fn tags_set_by_the_system_are_read_with_their_colours() {
        use objc2_foundation::{NSURL, NSURLTagNamesKey};
        let dir = tempfile::tempdir().unwrap();
        autoreleasepool(|_| {
            let url = NSURL::from_file_path(dir.path()).unwrap();
            let names = ["Purple", "Mine"].map(NSString::from_str);
            let names = NSArray::from_retained_slice(&names);
            unsafe { url.setResourceValue_forKey_error(Some(&names), NSURLTagNamesKey) }.unwrap();
        });
        // Purple is 3, or no colour for an account that never opened Finder.
        let label = seen_by_the_system(dir.path()).1;
        assert!(matches!(label, 0 | 3), "{label}");
        let purple = u8::try_from(label).unwrap();
        assert_eq!(read(dir.path()), [tag("Purple", purple), tag("Mine", 0)]);
    }

    #[test]
    fn a_label_leaves_finders_other_flags_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = CString::new(dir.path().as_os_str().as_bytes()).unwrap();
        // Has a custom icon.
        let mut info = [0_u8; 32];
        info[8] = 0x04;
        set_attribute(&path, INFO, Some(&info)).unwrap();
        write(dir.path(), &[tag("Green", 2)]).unwrap();
        assert_eq!(attribute(&path, INFO).unwrap().unwrap()[8..10], [4, 4]);
        write(dir.path(), &[]).unwrap();
        assert_eq!(attribute(&path, INFO).unwrap().unwrap(), info);
    }

    #[test]
    fn a_link_is_tagged_itself_and_a_read_only_file_is_left_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        write(&link, &[tag("Red", 6)]).unwrap();
        assert_eq!(read(&link), [tag("Red", 6)]);
        assert!(read(&file).is_empty());

        std::fs::set_permissions(&file, PermissionsExt::from_mode(0o444)).unwrap();
        assert!(write(&file, &[tag("Red", 6)]).is_err());
        assert_eq!(kept(&file), (false, false));
    }

    #[test]
    fn odd_values_are_read_as_far_as_possible() {
        assert!(decode(b"not a list").is_empty());
        assert_eq!(parse("Zebra\n3\n0"), Some(tag("Zebra", 3)));
        assert_eq!(parse("red"), Some(tag("red", 6)));
        assert_eq!(parse("Far\n12"), Some(tag("Far", 0)));
        assert_eq!(parse("\n4"), None);
    }
}
