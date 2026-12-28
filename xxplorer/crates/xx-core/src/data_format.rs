//! Which version of the format the app's own files have (WIN-C03). An upgrade that changes one
//! keeps a copy of them all first, and an xxplorer that is too old for them says so and changes
//! nothing. Used on Windows; the folders are passed in, so it is tested everywhere.
//!
//! [`FILE`] in the local folder holds the version. No such file means version 1, which is what
//! every xxplorer before it wrote.
//!
//! Add a step to [`STEPS`] whenever the xxplorer before couldn't read what this one writes. The
//! folder views, tags and servers count for a new field too: their readers refuse what they
//! don't know. A step may run again after a power cut, or find roaming files another computer
//! has already changed, so it has to leave a file that has the new format as it is.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item, value};

/// The version's file, in the local folder.
pub const FILE: &str = "data-format.toml";
/// The copies made before an upgrade, in the local folder.
pub const BACKUPS: &str = "backups";

/// The app's two folders.
#[derive(Clone, Debug)]
pub struct Folders {
    /// Settings, tags, pinned folders and saved searches.
    pub roaming: PathBuf,
    /// The session, views, Undo and unfinished jobs.
    pub local: PathBuf,
}

/// Bring every file from one version to the next.
type Step = fn(&Folders) -> io::Result<()>;

/// The first makes version 2 of version 1, and so on. Before there is one, `xxdu` has to learn to
/// wait for xxplorer to run it: it only [`check`]s.
const STEPS: &[Step] = &[];

/// Why the app can't start with these files.
#[derive(Debug)]
pub enum Refusal {
    /// A newer xxplorer has changed them.
    Newer { written_by: String },
    /// An upgrade didn't finish. The next start tries again.
    Failed {
        error: io::Error,
        backup: Option<PathBuf>,
    },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Newer { written_by } => write!(
                f,
                "Your settings, session and unfinished jobs were saved by a newer version, \
                 xxplorer {written_by}. This version can't read them, and has not changed \
                 anything.\n\nInstall xxplorer {written_by} or later to go on."
            ),
            Self::Failed { error, backup } => {
                write!(
                    f,
                    "Your settings, session and unfinished jobs could not be made ready for this \
                     version of xxplorer: {error}\n\nStart xxplorer again to try once more."
                )?;
                match backup {
                    Some(backup) => {
                        write!(f, " A copy of them as they were is in {}", backup.display())
                    }
                    None => write!(f, " Nothing has been changed."),
                }
            }
        }
    }
}

impl std::error::Error for Refusal {}

/// What [`FILE`] says.
#[derive(Clone, Debug, PartialEq)]
struct Format {
    version: u32,
    written_by: String,
    upgrading: Option<Upgrading>,
}

impl Format {
    /// Of the files, some may have this version already.
    fn newest(&self) -> u32 {
        let reached = self.upgrading.as_ref().map_or(0, |upgrade| upgrade.to);
        self.version.max(reached)
    }
}

/// An upgrade that has begun: the files may be of either version.
#[derive(Clone, Debug, PartialEq)]
struct Upgrading {
    to: u32,
    /// The copy's name in [`BACKUPS`].
    backup: String,
}

/// Check the files, and upgrade them if need be, before anything else reads them. Only one
/// process may do so at a time. `app` is this xxplorer's version. An error in `Ok` is one to
/// log: the version could not be read or noted, and each file is still checked by its reader.
pub fn prepare(folders: &Folders, app: &str) -> Result<Option<io::Error>, Refusal> {
    prepare_with(folders, app, STEPS)
}

/// For the apps that ship with xxplorer and may run beside it: whether a newer one has changed the
/// files. Nothing is written.
pub fn check(folders: &Folders) -> Result<(), Refusal> {
    let current = STEPS.len() as u32 + 1;
    match read(&folders.local) {
        Ok(Some(format)) if format.newest() > current => Err(Refusal::Newer {
            written_by: format.written_by,
        }),
        // What can't be read is for xxplorer to report.
        _ => Ok(()),
    }
}

fn prepare_with(
    folders: &Folders,
    app: &str,
    steps: &[Step],
) -> Result<Option<io::Error>, Refusal> {
    let current = steps.len() as u32 + 1;
    let found = match read(&folders.local) {
        Ok(found) => found,
        Err(error) => return Ok(Some(error)),
    };
    let done = Format {
        version: current,
        written_by: app.into(),
        upgrading: None,
    };
    let Some(format) = found.or_else(|| {
        has_files(folders).then(|| Format {
            version: 1,
            written_by: String::new(),
            upgrading: None,
        })
    }) else {
        return Ok(write(&folders.local, &done).err());
    };
    if format.newest() > current {
        return Err(Refusal::Newer {
            written_by: format.written_by,
        });
    }
    if format.version == current {
        return Ok((format != done)
            .then(|| write(&folders.local, &done).err())
            .flatten());
    }

    let backups = folders.local.join(BACKUPS);
    // After an interrupted upgrade the files are no longer what they were, but the copy is.
    let kept = (format.upgrading.as_ref())
        .map(|upgrade| backups.join(&upgrade.backup))
        .filter(|backup| backup.is_dir());
    let backup = match kept {
        Some(backup) => backup,
        None => back_up(folders, &backups, format.version).map_err(|error| Refusal::Failed {
            error,
            backup: None,
        })?,
    };
    let upgrade = || {
        let name = backup.file_name().unwrap_or_default().to_string_lossy();
        // Before the first change, so that an older xxplorer started after a power cut knows.
        let begun = Format {
            version: format.version,
            written_by: app.into(),
            upgrading: Some(Upgrading {
                to: current,
                backup: name.into_owned(),
            }),
        };
        write(&folders.local, &begun)?;
        for step in &steps[format.version as usize - 1..] {
            step(folders)?;
        }
        write(&folders.local, &done)
    };
    upgrade().map_err(|error| Refusal::Failed {
        error,
        backup: Some(backup.clone()),
    })?;
    Ok(None)
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{FILE} can't be read"))
}

fn read(local: &Path) -> io::Result<Option<Format>> {
    let text = match fs::read_to_string(local.join(FILE)) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let doc: DocumentMut = text.parse().map_err(|_| invalid())?;
    let number = |item: Option<&Item>| {
        item.and_then(Item::as_integer)
            .and_then(|number| u32::try_from(number).ok())
            .filter(|&number| number > 0)
            .ok_or_else(invalid)
    };
    let text = |item: Option<&Item>| item.and_then(Item::as_str).map(str::to_owned);
    let upgrading = match doc.get("upgrading") {
        Some(item) => Some(Upgrading {
            to: number(item.get("to"))?,
            // A name alone: never a way out of the folder.
            backup: text(item.get("backup"))
                .filter(|name| !name.is_empty())
                .filter(|name| !name.contains(['/', '\\', ':']) && !name.starts_with('.'))
                .ok_or_else(invalid)?,
        }),
        None => None,
    };
    Ok(Some(Format {
        version: number(doc.get("format"))?,
        written_by: text(doc.get("written_by")).ok_or_else(invalid)?,
        upgrading,
    }))
}

fn write(local: &Path, format: &Format) -> io::Result<()> {
    let mut doc = DocumentMut::new();
    doc.insert("format", value(i64::from(format.version)));
    doc.insert("written_by", value(&format.written_by));
    if let Some(upgrade) = &format.upgrading {
        let mut table = toml_edit::Table::new();
        table.insert("to", value(i64::from(upgrade.to)));
        table.insert("backup", value(&upgrade.backup));
        doc.insert("upgrading", Item::Table(table));
    }
    fs::create_dir_all(local)?;
    let mut file = tempfile::NamedTempFile::new_in(local)?;
    file.write_all(doc.to_string().as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(local.join(FILE))
        .map_err(|error| error.error)?;
    Ok(())
}

/// What a copy leaves out: files that are made again or only read by people, and SSH's own,
/// which have no version of ours and can hold keys.
const LEFT_OUT: &[&str] = &["cache", "logs", BACKUPS, "ssh"];

/// The entries of the app's folder that belong to its data. No folder has none.
fn entries(folder: &Path) -> io::Result<Vec<fs::DirEntry>> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let entries = entries.collect::<io::Result<Vec<_>>>()?;
    Ok((entries.into_iter())
        .filter(|entry| !LEFT_OUT.iter().any(|&name| entry.file_name() == name))
        .collect())
}

fn has_files(folders: &Folders) -> bool {
    // A folder that can't be listed is not known to be empty.
    [&folders.roaming, &folders.local]
        .iter()
        .any(|folder| entries(folder).map_or(true, |entries| !entries.is_empty()))
}

/// A copy with every file, or none.
fn back_up(folders: &Folders, backups: &Path, version: u32) -> io::Result<PathBuf> {
    fs::create_dir_all(backups)?;
    let staged = tempfile::Builder::new()
        .prefix(".partial-")
        .tempdir_in(backups)?;
    for (folder, name) in [(&folders.roaming, "roaming"), (&folders.local, "local")] {
        let to = staged.path().join(name);
        fs::create_dir(&to)?;
        for entry in entries(folder)? {
            copy(&entry, &to)?;
        }
    }
    let target = (1..)
        .map(|n| match n {
            1 => format!("format-{version}"),
            n => format!("format-{version}-{n}"),
        })
        .map(|name| backups.join(name))
        .find(|path| fs::symlink_metadata(path).is_err())
        .expect("a free name");
    fs::rename(staged.path(), &target)?;
    // It has moved: there is nothing left to remove.
    let _ = staged.keep();
    Ok(target)
}

fn copy(entry: &fs::DirEntry, to: &Path) -> io::Result<()> {
    let (from, to) = (entry.path(), to.join(entry.file_name()));
    if entry.file_type()?.is_dir() {
        fs::create_dir(&to)?;
        for entry in fs::read_dir(&from)? {
            copy(&entry?, &to)?;
        }
        return Ok(());
    }
    // A linked file, such as settings kept elsewhere, is copied as what it holds.
    match fs::metadata(&from) {
        Ok(data) if data.is_file() => {
            io::copy(&mut File::open(&from)?, &mut File::create_new(&to)?)?;
            File::options().write(true).open(&to)?.sync_all()
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{SessionStore, WindowState};

    const SETTINGS: &str = "# mine\n[view]\ndefault_mode = \"list\"\n";
    const JOB: &[u8] = b"{\"record\":\"plan\"}\nhalf a li";

    /// What the first xxplorer leaves behind: settings, a session and a job that didn't end.
    fn first(root: &Path) -> (Folders, Vec<WindowState>) {
        let folders = Folders {
            roaming: root.join("Roaming"),
            local: root.join("Local"),
        };
        fs::create_dir_all(folders.local.join("jobs")).unwrap();
        fs::create_dir_all(folders.local.join("cache")).unwrap();
        fs::create_dir_all(&folders.roaming).unwrap();
        fs::write(folders.local.join("cache/thumb"), "big").unwrap();
        fs::write(folders.roaming.join("config.toml"), SETTINGS).unwrap();
        fs::write(folders.local.join("jobs/1.jsonl"), JOB).unwrap();
        let shown = vec![WindowState::single(root.to_owned())];
        SessionStore::open(&folders.local.join(SessionStore::FILE))
            .unwrap()
            .save(&shown)
            .unwrap();
        (folders, shown)
    }

    fn session(folder: &Path) -> Vec<WindowState> {
        SessionStore::open(&folder.join(SessionStore::FILE))
            .unwrap()
            .load()
            .unwrap()
    }

    /// Every file and what it holds.
    fn all(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut found = Vec::new();
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.extend(all(&path));
            } else {
                found.push((path.clone(), fs::read(&path).unwrap()));
            }
        }
        found.sort();
        found
    }

    fn rename_a_key(folders: &Folders) -> io::Result<()> {
        let file = folders.roaming.join("config.toml");
        let text = fs::read_to_string(&file)?;
        fs::write(&file, text.replace("default_mode", "mode"))
    }

    fn sort_jobs(folders: &Folders) -> io::Result<()> {
        let (from, to) = (
            folders.local.join("jobs/1.jsonl"),
            folders.local.join("jobs/copies/1.jsonl"),
        );
        if to.exists() {
            return Ok(());
        }
        fs::create_dir_all(to.parent().unwrap())?;
        fs::rename(from, to)
    }

    fn fail(_: &Folders) -> io::Result<()> {
        Err(io::Error::other("the disk is full"))
    }

    #[test]
    fn the_first_start_notes_the_version_and_changes_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let (folders, shown) = first(dir.path());
        let before = all(dir.path());
        assert!(prepare(&folders, "0.1.0").unwrap().is_none());
        let file = folders.local.join(FILE);
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "format = 1\nwritten_by = \"0.1.0\"\n"
        );
        assert!(prepare(&folders, "0.2.0").unwrap().is_none());
        assert_eq!(read(&folders.local).unwrap().unwrap().written_by, "0.2.0");
        fs::remove_file(file).unwrap();
        assert_eq!(all(dir.path()), before);
        assert_eq!(session(&folders.local), shown);

        // Nothing there yet: the newest format, with nothing to upgrade or copy.
        let empty = Folders {
            roaming: dir.path().join("a"),
            local: dir.path().join("b"),
        };
        prepare_with(&empty, "2.0.0", &[fail]).unwrap();
        assert_eq!(read(&empty.local).unwrap().unwrap().version, 2);
        assert!(!empty.local.join(BACKUPS).exists());
    }

    #[test]
    fn a_check_refuses_newer_files_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (folders, _) = first(dir.path());
        let before = all(dir.path());
        check(&folders).unwrap();
        assert_eq!(all(dir.path()), before);
        prepare(&folders, "0.1.0").unwrap();
        check(&folders).unwrap();
        for newer in [
            "format = 2\nwritten_by = \"9.9.9\"\n",
            "format = 1\nwritten_by = \"9.9.9\"\nupgrading = { to = 2, backup = \"format-1\" }\n",
        ] {
            fs::write(folders.local.join(FILE), newer).unwrap();
            let refused = check(&folders).unwrap_err();
            assert!(matches!(refused, Refusal::Newer { written_by } if written_by == "9.9.9"));
            assert_eq!(fs::read_to_string(folders.local.join(FILE)).unwrap(), newer);
        }
    }

    /// T-MIG-01.
    #[test]
    fn an_upgrade_keeps_settings_session_and_jobs_and_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let (folders, shown) = first(dir.path());
        let steps: &[Step] = &[rename_a_key, sort_jobs];
        prepare_with(&folders, "2.0.0", steps).unwrap();
        let settings = fs::read_to_string(folders.roaming.join("config.toml")).unwrap();
        assert_eq!(settings, SETTINGS.replace("default_mode", "mode"));
        assert_eq!(session(&folders.local), shown);
        let job = folders.local.join("jobs/copies/1.jsonl");
        assert_eq!(fs::read(job).unwrap(), JOB);

        let backup = folders.local.join(BACKUPS).join("format-1");
        let kept = fs::read_to_string(backup.join("roaming/config.toml")).unwrap();
        assert_eq!(kept, SETTINGS);
        assert_eq!(session(&backup.join("local")), shown);
        assert_eq!(fs::read(backup.join("local/jobs/1.jsonl")).unwrap(), JOB);
        assert!(!backup.join("local/cache").exists());

        // Once is enough.
        let after = all(dir.path());
        prepare_with(&folders, "2.0.0", steps).unwrap();
        assert_eq!(all(dir.path()), after);

        // The one before refuses, says which version is needed, and touches nothing.
        let refusal = prepare(&folders, "1.0.0").unwrap_err();
        assert!(matches!(refusal, Refusal::Newer { .. }), "{refusal:?}");
        assert!(refusal.to_string().contains("Install xxplorer 2.0.0"));
        assert_eq!(all(dir.path()), after);
    }

    #[test]
    fn an_upgrade_that_stopped_goes_on_with_its_first_copy() {
        let dir = tempfile::tempdir().unwrap();
        let (folders, shown) = first(dir.path());
        let refusal = prepare_with(&folders, "2.0.0", &[rename_a_key, fail]).unwrap_err();
        let said = refusal.to_string();
        assert!(said.contains("the disk is full"), "{said}");
        assert!(said.contains("format-1"), "{said}");
        // Half changed, so the old one must not go on with it either.
        assert!(matches!(
            prepare(&folders, "1.0.0"),
            Err(Refusal::Newer { .. })
        ));

        prepare_with(&folders, "2.0.0", &[rename_a_key, sort_jobs]).unwrap();
        assert_eq!(session(&folders.local), shown);
        let backups = folders.local.join(BACKUPS);
        assert_eq!(fs::read_dir(&backups).unwrap().count(), 1);
        let kept = fs::read_to_string(backups.join("format-1/roaming/config.toml")).unwrap();
        assert_eq!(kept, SETTINGS);
    }

    #[test]
    fn nothing_changes_without_a_whole_copy() {
        let dir = tempfile::tempdir().unwrap();
        let (folders, _) = first(dir.path());
        // A file is where the copies would go.
        fs::write(folders.local.join(BACKUPS), "").unwrap();
        let before = all(dir.path());
        let refusal = prepare_with(&folders, "2.0.0", &[rename_a_key]).unwrap_err();
        assert!(refusal.to_string().contains("Nothing has been changed"));
        assert_eq!(all(dir.path()), before);
    }

    #[test]
    fn an_unreadable_version_is_reported_and_left() {
        for text in [
            "",
            "format = 0\nwritten_by = \"1\"",
            "format = \"2\"",
            "\0\0",
            "format = 1\nwritten_by = \"1\"\n[upgrading]\nto = 2\nbackup = \"..\\\\x\"",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (folders, _) = first(dir.path());
            fs::write(folders.local.join(FILE), text).unwrap();
            let before = all(dir.path());
            let steps: &[Step] = &[rename_a_key];
            assert!(prepare_with(&folders, "2", steps).unwrap().is_some());
            assert_eq!(all(dir.path()), before);
        }
    }
}
