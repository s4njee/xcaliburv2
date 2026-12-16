//! Time Machine (MAC-D10): the backups on a connected backup disk, the same item in each of
//! them ("older versions"), and putting one back with `tmutil restore`.
//!
//! An APFS backup (macOS 11 on) is a snapshot that macOS mounts when the disk connects, listed
//! by `tmutil listbackups` as `…/2026-12-15-101500.backup/2026-12-15-101500.backup`; inside it,
//! one folder per backed-up volume, by the volume's name. A file at `/Users/me/a.txt` is on the
//! data volume ("Macintosh HD - Data"), so its copy is `<backup>/Macintosh HD - Data/Users/me/a.txt`;
//! one at `/Volumes/Work/b.txt` is at `<backup>/Work/b.txt`.
//!
//! Local snapshots (`com.apple.TimeMachine.….local`) are listed but not browsed: mounting one
//! takes root, and macOS mounts them itself only for its own Time Machine window (spike notes in
//! `spikes/mac-time-machine/RESULTS.md`).

use std::path::{Path, PathBuf};

/// One backup on a connected Time Machine disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backup {
    /// `2026-12-15-101500`.
    pub date: String,
    /// Where macOS has it mounted.
    pub path: PathBuf,
}

impl Backup {
    /// "15 Dec 2026, 10:15".
    pub fn label(&self) -> String {
        label(&self.date)
    }
}

/// "15 Dec 2026, 10:15" from `2026-12-15-101500`; the text as is when it isn't one.
pub fn label(date: &str) -> String {
    let parts: Vec<&str> = date.split('-').collect();
    let months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    match parts.as_slice() {
        [y, m, d, t] if t.len() == 6 => {
            match m.parse::<usize>().ok().and_then(|m| months.get(m - 1)) {
                Some(month) => format!(
                    "{} {month} {y}, {}:{}",
                    d.trim_start_matches('0'),
                    &t[..2],
                    &t[2..4]
                ),
                None => date.to_owned(),
            }
        }
        _ => date.to_owned(),
    }
}

/// `tmutil listbackups`: one mounted backup per line, oldest first. Its other messages ("No
/// machine directory found for host.") aren't paths and are left out.
pub fn parse_backups(text: &str) -> Vec<Backup> {
    text.lines()
        .map(str::trim)
        .filter(|line| line.starts_with('/'))
        .filter_map(|line| {
            let path = PathBuf::from(line);
            let name = path.file_name()?.to_string_lossy().into_owned();
            let date = name.strip_suffix(".backup").unwrap_or(&name).to_owned();
            Some(Backup { date, path })
        })
        .collect()
}

/// `tmutil listlocalsnapshots`: the dates of Time Machine's local snapshots (others, such as
/// macOS update snapshots, left out).
pub fn parse_local_snapshots(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            line.trim()
                .strip_prefix("com.apple.TimeMachine.")?
                .strip_suffix(".local")
                .map(str::to_owned)
        })
        .collect()
}

/// The backed-up volume and the path inside it for `path`: an external volume by its folder
/// in `/Volumes`, anything else on the startup disk's data volume, named `data_volume`.
pub fn source_of(path: &Path, data_volume: &str) -> (String, PathBuf) {
    if let Ok(rest) = path.strip_prefix("/Volumes")
        && let Some(std::path::Component::Normal(name)) = rest.components().next()
    {
        let inside = rest.strip_prefix(name).unwrap_or(rest).to_path_buf();
        return (name.to_string_lossy().into_owned(), inside);
    }
    let inside = path
        .strip_prefix("/System/Volumes/Data")
        .or_else(|_| path.strip_prefix("/"))
        .unwrap_or(path)
        .to_path_buf();
    (data_volume.to_owned(), inside)
}

/// Where `path` is in `backup`.
pub fn in_backup(backup: &Backup, path: &Path, data_volume: &str) -> PathBuf {
    let (volume, inside) = source_of(path, data_volume);
    backup.path.join(volume).join(inside)
}

/// The backups holding `path`, newest first, with the copy in each.
pub fn versions<'a>(
    backups: &'a [Backup],
    path: &Path,
    data_volume: &str,
    exists: impl Fn(&Path) -> bool,
) -> Vec<(&'a Backup, PathBuf)> {
    let mut found: Vec<(&Backup, PathBuf)> = backups
        .iter()
        .map(|b| (b, in_backup(b, path, data_volume)))
        .filter(|(_, copy)| exists(copy))
        .collect();
    found.sort_by(|a, b| b.0.date.cmp(&a.0.date));
    found
}

/// For an item inside a backup: which backup, and where it came from.
pub fn original_of<'a>(
    backups: &'a [Backup],
    copy: &Path,
    data_volume: &str,
) -> Option<(&'a Backup, PathBuf)> {
    backups.iter().find_map(|b| {
        let rest = copy.strip_prefix(&b.path).ok()?;
        let mut parts = rest.components();
        let volume = parts.next()?.as_os_str().to_string_lossy().into_owned();
        let inside = parts.as_path();
        let original = if volume == data_volume {
            Path::new("/").join(inside)
        } else {
            Path::new("/Volumes").join(volume).join(inside)
        };
        Some((b, original))
    })
}

/// Where a restored item goes: its own place if that is free, else beside it as
/// "name (restored 15 Dec 2026)" so nothing is overwritten.
pub fn restore_target(original: &Path, date: &str, exists: impl Fn(&Path) -> bool) -> PathBuf {
    if !exists(original) {
        return original.to_path_buf();
    }
    let stem = original
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = original
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let day = label(date).split(',').next().unwrap_or(date).to_owned();
    (1..)
        .map(|n| {
            let suffix = if n == 1 {
                format!(" (restored {day})")
            } else {
                format!(" (restored {day} {n})")
            };
            original.with_file_name(format!("{stem}{suffix}{ext}"))
        })
        .find(|candidate| !exists(candidate))
        .expect("a free name")
}

/// The backups on connected Time Machine disks, now.
#[cfg(target_os = "macos")]
pub fn backups() -> Vec<Backup> {
    std::process::Command::new("/usr/bin/tmutil")
        .arg("listbackups")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .map(|out| parse_backups(&String::from_utf8_lossy(&out.stdout)))
        .unwrap_or_default()
}

/// The data volume's name ("Macintosh HD - Data"), the folder its files are under in a backup.
#[cfg(target_os = "macos")]
pub fn data_volume() -> String {
    crate::drives::disks()
        .into_iter()
        .find(|d| d.mount_point.as_deref() == Some(Path::new("/System/Volumes/Data")))
        .and_then(|d| d.name)
        .unwrap_or_else(|| "Macintosh HD - Data".into())
}

/// `tmutil restore SRC DST`: copies the backup's item back with its metadata.
#[cfg(target_os = "macos")]
pub fn restore(copy: &Path, to: &Path) -> Result<(), String> {
    let out = std::process::Command::new("/usr/bin/tmutil")
        .arg("restore")
        .arg(copy)
        .arg(to)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(err
            .lines()
            .rfind(|l| !l.trim().is_empty())
            .unwrap_or("tmutil couldn't restore it")
            .trim()
            .to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATA: &str = "Macintosh HD - Data";

    fn backups() -> Vec<Backup> {
        parse_backups(
            "No machine directory found for host.\n\
             /Volumes/.timemachine/ABC/2026-12-01-090000.backup/2026-12-01-090000.backup\n\
             /Volumes/.timemachine/ABC/2026-12-15-101500.backup/2026-12-15-101500.backup\n",
        )
    }

    #[test]
    fn backups_and_snapshots_are_read() {
        let b = backups();
        assert_eq!(b.len(), 2);
        assert_eq!(b[1].date, "2026-12-15-101500");
        assert_eq!(b[1].label(), "15 Dec 2026, 10:15");
        assert_eq!(
            parse_local_snapshots(
                "Snapshots for disk /:\ncom.apple.TimeMachine.2026-12-15-101500.local\n\
                 com.apple.os.update-60587424\n"
            ),
            ["2026-12-15-101500"]
        );
    }

    #[test]
    fn older_versions_and_where_they_go_back() {
        let b = backups();
        let file = Path::new("/Users/me/Documents/a.txt");
        let copy = in_backup(&b[1], file, DATA);
        assert_eq!(
            copy,
            Path::new(
                "/Volumes/.timemachine/ABC/2026-12-15-101500.backup/2026-12-15-101500.backup/\
                 Macintosh HD - Data/Users/me/Documents/a.txt"
            )
        );
        // The data volume's own path is the same file.
        assert_eq!(
            in_backup(
                &b[1],
                Path::new("/System/Volumes/Data/Users/me/Documents/a.txt"),
                DATA
            ),
            copy
        );
        // An external volume by its name.
        assert!(
            in_backup(&b[0], Path::new("/Volumes/Work/b.txt"), DATA)
                .ends_with("2026-12-01-090000.backup/Work/b.txt")
        );
        // Newest first, only where it exists.
        let only_new = |p: &Path| p.to_string_lossy().contains("12-15");
        let v = versions(&b, file, DATA, only_new);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].0.date, "2026-12-15-101500");
        let all = versions(&b, file, DATA, |_| true);
        assert_eq!(all[0].0.date, "2026-12-15-101500");

        // And back again.
        let (from, original) = original_of(&b, &copy, DATA).unwrap();
        assert_eq!(from.date, "2026-12-15-101500");
        assert_eq!(original, file);
        let work = in_backup(&b[0], Path::new("/Volumes/Work/b.txt"), DATA);
        assert_eq!(
            original_of(&b, &work, DATA).unwrap().1,
            Path::new("/Volumes/Work/b.txt")
        );
        assert!(original_of(&b, Path::new("/Users/me/a.txt"), DATA).is_none());

        // Restoring never overwrites.
        assert_eq!(restore_target(file, &from.date, |_| false), file);
        assert_eq!(
            restore_target(file, &from.date, |p| p == file),
            Path::new("/Users/me/Documents/a (restored 15 Dec 2026).txt")
        );
        let taken = Path::new("/Users/me/Documents/a (restored 15 Dec 2026).txt");
        assert_eq!(
            restore_target(file, &from.date, |p| p == file || p == taken),
            Path::new("/Users/me/Documents/a (restored 15 Dec 2026 2).txt")
        );
    }
}
