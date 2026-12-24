//! Portable ZIP metadata and Windows-safe names, kept separate from the
//! default libarchive writer so Unix archives retain their normal semantics.
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::path::{Component, Path, PathBuf};
use xc_core::Result;
use xc_core::entry::{Entry, Kind, Source};
use xc_core::progress::Progress;
use xc_core::reproducible::{Rename, write_zip};

#[derive(Clone, Copy, clap::ValueEnum)]
pub(crate) enum Profile {
    Windows,
    Mac,
    Portable,
}

fn component(value: &str) -> String {
    let sanitized: String = value
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let clean = sanitized.trim_end_matches([' ', '.']);
    if clean.is_empty() {
        return "_".into();
    }
    let stem = clean
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let fixed = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    let mut value = if fixed {
        String::from("_")
    } else {
        String::new()
    };
    let mut len = value.len();
    for c in clean.chars() {
        if len + c.len_utf16() > 240 {
            break;
        }
        len += c.len_utf16();
        value.push(c);
    }
    value.trim_end_matches([' ', '.']).to_owned()
}

#[derive(Default)]
struct Names {
    assigned: HashMap<PathBuf, String>,
    used: HashSet<String>,
}
impl Names {
    fn map(&mut self, path: &Path) -> String {
        let mut input = PathBuf::new();
        let mut parent = String::new();
        for part in path.components() {
            let Component::Normal(part) = part else {
                continue;
            };
            input.push(part);
            if let Some(name) = self.assigned.get(&input) {
                parent.clone_from(name);
                continue;
            }
            let name = component(&part.to_string_lossy());
            let concat = |name| {
                if parent.is_empty() {
                    name
                } else {
                    format!("{parent}/{name}")
                }
            };
            let mut assigned = concat(name.clone());
            for serial in 2.. {
                if self.used.insert(assigned.to_lowercase()) {
                    break;
                }
                assigned = concat(format!("{name} ({serial})"));
            }
            self.assigned.insert(input.clone(), assigned.clone());
            parent = assigned;
        }
        parent
    }
}

pub(crate) fn write(
    output: &mut File,
    level: Option<u32>,
    sources: &[Source],
    progress: &Progress,
    profile: Option<Profile>,
) -> Result<()> {
    let mut names = Names::default();
    let mut rename = |path: &Path, entry: &Entry| {
        let name = names.map(path);
        if path.as_os_str() != std::ffi::OsStr::new(&name) {
            crate::warnings::note(
                crate::warnings::Kind::ZipNames,
                format!("{} stored as {name} for portability", path.display()),
            );
        }
        if name.encode_utf16().count() > 260 {
            crate::warnings::note(
                crate::warnings::Kind::ZipLongPath,
                format!("{name}: ZIP path may exceed 260 UTF-16 units when extracted"),
            );
        }
        if matches!(entry.kind, Kind::Symlink(_)) {
            crate::warnings::note(
                crate::warnings::Kind::ZipLink,
                format!("{name}: stored the symbolic link target as text"),
            );
        }
        name
    };
    let portable: Option<&mut Rename<'_>> = match profile {
        Some(_) => Some(&mut rename),
        None => None,
    };
    write_zip(output, level, sources, progress, portable)
}
