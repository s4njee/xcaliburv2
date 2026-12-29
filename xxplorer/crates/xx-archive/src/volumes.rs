//! Split archives (plan-extract §7.2): from any one volume, the whole set in reading order.
//!
//! | Style | Volumes, in order |
//! |---|---|
//! | 7-Zip and plain splits | `x.7z.001`, `x.7z.002`… (also `x.zip.001`, `x.tar.001`…) |
//! | RAR, new style | `x.part1.rar`, `x.part2.rar`… (the number's width is kept: `part01`) |
//! | RAR, old style | `x.rar`, `x.r00`, `x.r01`… |
//! | Zip | `x.z01`, `x.z02`…, then `x.zip` last |

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// A split set: its volumes in reading order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Volumes {
    pub paths: Vec<PathBuf>,
}

/// Why a set can't be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Missing(pub PathBuf);

impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "A volume of this split archive is missing: {}",
            self.0.display()
        )
    }
}

impl std::error::Error for Missing {}

/// `name` is a file name's encoded bytes, cut only beside an ASCII character and put together with
/// ASCII, as every volume's name here is.
fn with_name(path: &Path, name: Vec<u8>) -> PathBuf {
    // SAFETY: a cut next to ASCII never splits a character, so these are valid encoded bytes.
    path.with_file_name(unsafe { OsStr::from_encoded_bytes_unchecked(&name) })
}

/// Collect volumes from `first` while `next(n)` names files that exist (n = 0, 1, 2…), at most
/// 10,000.
fn run(mut name: impl FnMut(usize) -> Vec<u8>, path: &Path) -> Vec<PathBuf> {
    (0..10_000)
        .map(|n| with_name(path, name(n)))
        .take_while(|p| p.is_file())
        .collect()
}

/// The set `path` belongs to, or `None` if it isn't part of a split archive. For plain numbered
/// splits, report the first gap if a later volume exists. The final volume's number isn't known.
pub fn discover(path: &Path) -> Result<Option<Volumes>, Missing> {
    let Some(name) = path.file_name().map(|n| n.as_encoded_bytes().to_vec()) else {
        return Ok(None);
    };
    let lower = name.to_ascii_lowercase();

    // x.7z.001 style: a three-or-more digit counter after the archive's own name.
    if let Some(dot) = lower.iter().rposition(|&b| b == b'.') {
        let digits = &lower[dot + 1..];
        if digits.len() >= 3 && digits.iter().all(u8::is_ascii_digit) {
            let width = digits.len();
            let stem = &name[..=dot];
            let volume = |n: usize| {
                let mut v = stem.to_vec();
                v.extend_from_slice(format!("{:0width$}", n + 1).as_bytes());
                v
            };
            let first = with_name(path, volume(0));
            if !first.is_file() {
                return Err(Missing(first));
            }
            let paths = run(volume, path);
            let missing = paths.len() + 1;
            let later = |number: &[u8]| {
                number.len() == width
                    && number.iter().all(u8::is_ascii_digit)
                    && std::str::from_utf8(number)
                        .ok()
                        .and_then(|number| number.parse::<usize>().ok())
                        .is_some_and(|number| number > missing)
            };
            let folder = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            if later(digits)
                || std::fs::read_dir(folder)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .any(|entry| {
                        let name = entry.file_name();
                        let Some((prefix, digits)) =
                            name.as_encoded_bytes().split_at_checked(stem.len())
                        else {
                            return false;
                        };
                        let same_stem = if cfg!(windows) {
                            prefix.eq_ignore_ascii_case(stem)
                        } else {
                            prefix == stem
                        };
                        same_stem && later(digits) && entry.path().is_file()
                    })
            {
                return Err(Missing(with_name(path, volume(paths.len()))));
            }
            return Ok((paths.len() > 1 || digits != b"001").then_some(Volumes { paths }));
        }
    }

    // x.part1.rar style.
    if lower.ends_with(b".rar")
        && let Some(p) = lower[..lower.len() - 4]
            .windows(5)
            .rposition(|w| w == b".part")
    {
        let num = &lower[p + 5..lower.len() - 4];
        if !num.is_empty() && num.iter().all(u8::is_ascii_digit) {
            let width = num.len();
            let stem = name[..p + 5].to_vec();
            let volume = |n: usize| {
                let mut v = stem.clone();
                v.extend_from_slice(format!("{:0width$}", n + 1).as_bytes());
                v.extend_from_slice(b".rar");
                v
            };
            let first = with_name(path, volume(0));
            if !first.is_file() {
                return Err(Missing(first));
            }
            return Ok(Some(Volumes {
                paths: run(volume, path),
            }));
        }
    }

    // x.rar + x.r00, x.r01… (old RAR); x.z01, x.z02… + x.zip last (zip).
    for (main, letter) in [(&b".rar"[..], b'r'), (&b".zip"[..], b'z')] {
        // The main file (x.rar, x.zip) or a numbered volume (x.r00, x.z01): a 4-byte suffix.
        let ours = lower.ends_with(main)
            || (lower.len() > 4
                && lower[lower.len() - 4] == b'.'
                && lower[lower.len() - 3] == letter
                && lower[lower.len() - 2..].iter().all(u8::is_ascii_digit));
        if !ours {
            continue;
        }
        let stem_len = lower.len() - 4;
        let stem = name[..stem_len].to_vec();
        let main_path = with_name(path, [stem.as_slice(), main].concat());
        let numbered = |n: usize| {
            let mut v = stem.clone();
            v.push(b'.');
            v.push(letter);
            // Old RAR counts from 00; zip from 01.
            let k = if letter == b'r' { n } else { n + 1 };
            v.extend_from_slice(format!("{k:02}").as_bytes());
            v
        };
        let parts = run(numbered, path);
        if parts.is_empty() {
            continue;
        }
        if !main_path.is_file() {
            return Err(Missing(main_path));
        }
        let paths = if letter == b'r' {
            std::iter::once(main_path).chain(parts).collect()
        } else {
            parts
                .into_iter()
                .chain(std::iter::once(main_path))
                .collect()
        };
        return Ok(Some(Volumes { paths }));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(dir: &Path, names: &[&str]) {
        for n in names {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
    }

    fn names(v: &Volumes) -> Vec<String> {
        v.paths
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn finds_every_style_from_any_volume() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        touch(p, &["a.7z.001", "a.7z.002", "a.7z.003"]);
        touch(p, &["b.part01.rar", "b.part02.rar"]);
        touch(p, &["c.rar", "c.r00", "c.r01"]);
        touch(p, &["d.z01", "d.z02", "d.zip"]);
        touch(p, &["Gr\u{fc}\u{df}e.zip.001", "Gr\u{fc}\u{df}e.zip.002"]);
        touch(p, &["single.zip", "single.rar", "one.7z"]);
        for (from, expect) in [
            ("a.7z.002", vec!["a.7z.001", "a.7z.002", "a.7z.003"]),
            ("b.part02.rar", vec!["b.part01.rar", "b.part02.rar"]),
            ("c.r01", vec!["c.rar", "c.r00", "c.r01"]),
            ("c.rar", vec!["c.rar", "c.r00", "c.r01"]),
            (
                "Gr\u{fc}\u{df}e.zip.002",
                vec!["Gr\u{fc}\u{df}e.zip.001", "Gr\u{fc}\u{df}e.zip.002"],
            ),
            ("d.zip", vec!["d.z01", "d.z02", "d.zip"]),
        ] {
            let v = discover(&p.join(from))
                .unwrap()
                .unwrap_or_else(|| panic!("{from}"));
            assert_eq!(names(&v), expect, "{from}");
        }
        for single in ["single.zip", "single.rar", "one.7z"] {
            assert_eq!(discover(&p.join(single)), Ok(None), "{single}");
        }
    }

    #[test]
    fn a_missing_first_volume_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), &["x.7z.002", "y.part2.rar", "z.z01"]);
        assert!(discover(&d.path().join("x.7z.002")).is_err());
        assert!(discover(&d.path().join("y.part2.rar")).is_err());
        assert_eq!(
            discover(&d.path().join("z.z01")),
            Err(Missing(d.path().join("z.zip")))
        );
    }

    #[test]
    fn a_gap_in_a_plain_split_is_reported_from_either_side() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        touch(folder, &["x.zip.001", "x.zip.003", "other.zip.004"]);
        for source in ["x.zip.001", "x.zip.003"] {
            assert_eq!(
                discover(&folder.join(source)),
                Err(Missing(folder.join("x.zip.002")))
            );
        }
        touch(folder, &["x.zip.002"]);
        assert_eq!(
            names(&discover(&folder.join("x.zip.003")).unwrap().unwrap()),
            ["x.zip.001", "x.zip.002", "x.zip.003"]
        );
    }
}
