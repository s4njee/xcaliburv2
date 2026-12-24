//! Photos that are two files (MAC-Q6): a Live Photo's picture and its film, a camera's RAW and
//! its JPEG. They share a folder and all of their name but the extension.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Photo,
    Film,
    Raw,
}

const RAW: [&str; 14] = [
    "3fr", "arw", "cr2", "cr3", "crw", "dng", "erf", "iiq", "nef", "orf", "pef", "raf", "rw2",
    "srw",
];

fn part(name: &OsStr) -> Option<(&[u8], Part)> {
    let name = name.as_encoded_bytes();
    let dot = name.iter().rposition(|b| *b == b'.')?;
    let (stem, extension) = (&name[..dot], &name[dot + 1..]);
    if stem.is_empty() || stem[0] == b'.' {
        return None;
    }
    let is =
        |list: &[&str]| (list.iter()).any(|known| extension.eq_ignore_ascii_case(known.as_bytes()));
    let part = match () {
        () if is(&["heic", "heif", "jpg", "jpeg"]) => Part::Photo,
        () if is(&["mov"]) => Part::Film,
        () if is(&RAW) => Part::Raw,
        () => return None,
    };
    Some((stem, part))
}

/// The files that belong to `chosen` and aren't among them. Reads their folders.
pub fn other_halves(chosen: &[PathBuf]) -> Vec<PathBuf> {
    let mut folders: HashMap<&Path, HashSet<&[u8]>> = HashMap::new();
    for path in chosen {
        if let (Some(folder), Some((stem, _))) = (path.parent(), path.file_name().and_then(part)) {
            folders.entry(folder).or_default().insert(stem);
        }
    }
    let chosen: HashSet<&Path> = chosen.iter().map(PathBuf::as_path).collect();
    let mut others = Vec::new();
    for (folder, stems) in folders {
        let mut groups: HashMap<Vec<u8>, Vec<(PathBuf, Part)>> = HashMap::new();
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = entry.file_name();
            if let Some((stem, part)) = part(&name)
                && stems.contains(stem)
                && entry.file_type().is_ok_and(|kind| kind.is_file())
            {
                let group = groups.entry(stem.to_owned()).or_default();
                group.push((entry.path(), part));
            }
        }
        for group in groups.into_values() {
            let photo = group.iter().any(|(_, part)| *part == Part::Photo);
            let second = group.iter().any(|(_, part)| *part != Part::Photo);
            if photo && second {
                let paths = group.into_iter().map(|(path, _)| path);
                others.extend(paths.filter(|path| !chosen.contains(path.as_path())));
            }
        }
    }
    others.sort();
    others
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_find_each_other() {
        let temp = tempfile::tempdir().unwrap();
        let at = |name: &[u8]| temp.path().join(std::str::from_utf8(name).unwrap());
        for name in [
            &b"IMG_1.HEIC"[..],
            b"IMG_1.MOV",
            b"DSC2.NEF",
            b"DSC2.jpg",
            b"clip.mov",
            b"clip.nef",
            b"same.jpg",
            b"same.heic",
            b"IMG_1.txt",
            b"._IMG_1.MOV",
        ] {
            std::fs::write(at(name), "").unwrap();
        }
        std::fs::write(at(b"DSC3.jpg"), "").unwrap();
        std::fs::create_dir(at(b"DSC3.mov")).unwrap();
        let others = |names: &[&[u8]]| {
            let chosen: Vec<_> = names.iter().map(|name| at(name)).collect();
            other_halves(&chosen)
        };
        assert_eq!(others(&[b"IMG_1.HEIC"]), [at(b"IMG_1.MOV")]);
        assert_eq!(others(&[b"IMG_1.MOV"]), [at(b"IMG_1.HEIC")]);
        assert_eq!(
            others(&[b"DSC2.jpg", b"IMG_1.MOV"]),
            [at(b"DSC2.NEF"), at(b"IMG_1.HEIC")]
        );
        assert!(others(&[b"IMG_1.HEIC", b"IMG_1.MOV"]).is_empty());
        for alone in [&b"clip.mov"[..], b"same.jpg", b"IMG_1.txt", b"DSC3.jpg"] {
            assert!(others(&[alone]).is_empty(), "{alone:?}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let odd = temp.path().join(OsStr::from_bytes(b"a-\xff.jpg"));
            assert!(other_halves(&[odd]).is_empty());
        }
    }
}
