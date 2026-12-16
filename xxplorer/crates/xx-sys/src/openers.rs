//! The apps that open a file, as Launch Services knows them (MAC-S2). macOS only: on Linux they
//! are `xx_desktop::apps`.

use std::path::{Path, PathBuf};

use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{NSArray, NSBundle, NSError, NSString, NSURL, ns_string};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opener {
    pub path: PathBuf,
    /// Without `.app`, and with the version where two copies would look the same.
    pub name: String,
}

/// What an answer is about: one file, or every file of its type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    File,
    Type,
}

/// Whether it worked, or why not, once the system has said so. It may ask the user first.
pub type Answer = async_channel::Receiver<Result<(), String>>;

fn path(url: &NSURL) -> Option<PathBuf> {
    url.to_file_path()
}

/// The app a double click opens `file` with.
pub fn default(file: &Path) -> Option<PathBuf> {
    let _local = xx_core::cloud::no_downloads();
    autoreleasepool(|_| {
        let url = NSURL::from_file_path(file)?;
        path(&*NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&url)?)
    })
}

/// Every app that says it opens `file`: the default first, then by name.
pub fn for_file(file: &Path) -> Vec<Opener> {
    let _local = xx_core::cloud::no_downloads();
    let first = default(file);
    let mut paths: Vec<PathBuf> = autoreleasepool(|_| {
        let Some(url) = NSURL::from_file_path(file) else {
            return Vec::new();
        };
        let apps = NSWorkspace::sharedWorkspace().URLsForApplicationsToOpenURL(&url);
        apps.iter().filter_map(|app| path(&app)).collect()
    });
    // Copies on disk images and in the Trash are offered by nobody.
    paths.retain(|app| Some(app) == first.as_ref() || !passing(app));
    if let Some(first) = &first
        && !paths.contains(first)
    {
        paths.push(first.clone());
    }
    let mut apps = named(paths);
    apps.sort_by_key(|app| (Some(&app.path) != first.as_ref(), app.name.to_lowercase()));
    apps
}

fn passing(app: &Path) -> bool {
    app.components()
        .any(|part| part.as_os_str() == ".Trash" || part.as_os_str() == ".Trashes")
}

/// Every app in the usual folders, by name.
pub fn all() -> Vec<Opener> {
    let mut paths = Vec::new();
    let home = xx_core::paths::home().join("Applications");
    for folder in [
        Path::new("/Applications"),
        Path::new("/System/Applications"),
        &home,
        Path::new("/System/Library/CoreServices/Applications"),
    ] {
        collect(folder, 2, &mut paths);
    }
    let mut apps = named(paths);
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps
}

/// Apps in `folder`, and in folders inside it as deep as `levels`.
fn collect(folder: &Path, levels: usize, into: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("app"))
        {
            into.push(path);
        } else if levels > 0 && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            collect(&path, levels - 1, into);
        }
    }
}

fn named(mut paths: Vec<PathBuf>) -> Vec<Opener> {
    paths.sort();
    paths.dedup();
    let apps = (paths.into_iter())
        .map(|path| Opener {
            name: name(&path),
            path,
        })
        .collect();
    told_apart(apps, version)
}

/// Names that look the same get the app's version, and copies of one version (one installed,
/// one on a disk image, say) get where they are as well.
fn told_apart(apps: Vec<Opener>, version: impl Fn(&Path) -> Option<String>) -> Vec<Opener> {
    let clashing = |apps: &[Opener], i: usize| {
        let name = apps[i].name.to_lowercase();
        apps.iter()
            .filter(|app| app.name.to_lowercase() == name)
            .count()
            > 1
    };
    let mut extra: Vec<Vec<String>> = vec![Vec::new(); apps.len()];
    for i in 0..apps.len() {
        if clashing(&apps, i)
            && let Some(version) = version(&apps[i].path)
        {
            extra[i].push(version);
        }
    }
    let shown = |apps: &[Opener], extra: &[Vec<String>]| -> Vec<Opener> {
        (apps.iter().zip(extra))
            .map(|(app, extra)| Opener {
                path: app.path.clone(),
                name: match extra.is_empty() {
                    true => app.name.clone(),
                    false => format!("{} ({})", app.name, extra.join(", ")),
                },
            })
            .collect()
    };
    let versioned = shown(&apps, &extra);
    for i in 0..apps.len() {
        if clashing(&versioned, i) {
            extra[i].push(place(&apps[i].path));
        }
    }
    shown(&apps, &extra)
}

/// "on Claude Duet" for an app on another volume, else "in Applications": the folder it is in.
fn place(app: &Path) -> String {
    if let Ok(rest) = app.strip_prefix("/Volumes")
        && let Some(volume) = rest.components().next()
    {
        return format!("on {}", volume.as_os_str().to_string_lossy());
    }
    let folder = app.parent().and_then(Path::file_name).unwrap_or_default();
    format!("in {}", folder.to_string_lossy())
}

/// The app's name as Finder shows it.
pub fn name(app: &Path) -> String {
    let name = crate::cloud::shown_name(app)
        .or_else(|| Some(app.file_name()?.to_string_lossy().into_owned()))
        .unwrap_or_default();
    name.strip_suffix(".app").unwrap_or(&name).to_owned()
}

/// "26.2", from the app itself.
pub fn version(app: &Path) -> Option<String> {
    autoreleasepool(|_| {
        let bundle = NSBundle::bundleWithURL(&*NSURL::from_directory_path(app)?)?;
        let version = bundle
            .objectForInfoDictionaryKey(ns_string!("CFBundleShortVersionString"))?
            .downcast::<NSString>()
            .ok()?;
        Some(version.to_string()).filter(|version| !version.is_empty())
    })
}

fn said(error: *mut NSError) -> Result<(), String> {
    // SAFETY: null, or an error that lives as long as the handler it was given to.
    match unsafe { error.as_ref() } {
        None => Ok(()),
        Some(error) => Err(error.localizedDescription().to_string()),
    }
}

/// Whether an app with this identifier (`com.apple.Terminal`) is installed.
pub fn installed(id: &str) -> bool {
    autoreleasepool(|_| {
        let id = NSString::from_str(id);
        let workspace = NSWorkspace::sharedWorkspace();
        workspace
            .URLForApplicationWithBundleIdentifier(&id)
            .is_some()
    })
}

/// Whether the app at `app` is open.
pub fn is_open(app: &Path) -> bool {
    autoreleasepool(|_| {
        (NSWorkspace::sharedWorkspace().runningApplications().iter())
            .filter_map(|open| open.bundleURL())
            .any(|url| path(&url).as_deref() == Some(app))
    })
}

/// Open `files` with `app`, together.
pub fn open(app: &Path, files: &[PathBuf]) -> Answer {
    let (tx, rx) = async_channel::bounded(1);
    autoreleasepool(|_| {
        let files: Vec<Retained<NSURL>> = files.iter().filter_map(NSURL::from_file_path).collect();
        let Some(app) = NSURL::from_directory_path(app).filter(|_| !files.is_empty()) else {
            let _ = tx.try_send(Err("There is nothing to open".into()));
            return;
        };
        let handler = RcBlock::new(move |_: *mut NSRunningApplication, error: *mut NSError| {
            let _ = tx.try_send(said(error));
        });
        NSWorkspace::sharedWorkspace()
            .openURLs_withApplicationAtURL_configuration_completionHandler(
                &NSArray::from_retained_slice(&files),
                &app,
                &NSWorkspaceOpenConfiguration::configuration(),
                Some(&handler),
            );
    });
    rx
}

/// Open `file`, or every file of its type, with `app` from now on, in Finder too.
pub fn set_default(app: &Path, file: &Path, scope: Scope) -> Answer {
    let (tx, rx) = async_channel::bounded(1);
    autoreleasepool(|_| {
        let (Some(app), Some(file)) =
            (NSURL::from_directory_path(app), NSURL::from_file_path(file))
        else {
            let _ = tx.try_send(Err("The file can't be found".into()));
            return;
        };
        let handler = RcBlock::new(move |error: *mut NSError| {
            let _ = tx.try_send(said(error));
        });
        let workspace = NSWorkspace::sharedWorkspace();
        match scope {
            Scope::File => workspace.setDefaultApplicationAtURL_toOpenFileAtURL_completionHandler(
                &app,
                &file,
                Some(&handler),
            ),
            Scope::Type => workspace
                .setDefaultApplicationAtURL_toOpenContentTypeOfFileAtURL_completionHandler(
                    &app,
                    &file,
                    Some(&handler),
                ),
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_are_told_apart_by_version_then_by_place() {
        let app = |path: &str, name: &str| Opener {
            path: PathBuf::from(path),
            name: name.to_owned(),
        };
        let apps = vec![
            app("/Applications/Duet.app", "Duet"),
            app("/Volumes/Duet/Duet.app", "Duet"),
            app("/Users/me/Downloads/Duet.app", "Duet"),
            app("/Applications/Notes.app", "Notes"),
        ];
        let version = |path: &Path| {
            Some(match path.starts_with("/Users") {
                true => "1.0".to_owned(),
                false => "2.0".to_owned(),
            })
        };
        let names: Vec<String> = told_apart(apps, version)
            .into_iter()
            .map(|app| app.name)
            .collect();
        assert_eq!(
            names,
            [
                "Duet (2.0, in Applications)",
                "Duet (2.0, on Duet)",
                "Duet (1.0)",
                "Notes",
            ]
        );
    }

    #[test]
    fn a_text_file_has_text_edit() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("note.txt");
        std::fs::write(&file, b"hello").unwrap();
        let apps = for_file(&file);
        assert!(apps.iter().any(|app| app.name == "TextEdit"), "{apps:?}");
        assert_eq!(apps.first().map(|app| &app.path), default(&file).as_ref());
        let mut names: Vec<&String> = apps.iter().map(|app| &app.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), apps.len(), "each can be told apart: {apps:?}");
    }

    #[test]
    fn apps_are_found_and_described() {
        let all = all();
        for app in ["Calculator", "Terminal"] {
            assert!(all.iter().any(|have| have.name == app), "{app}: {all:?}");
        }
        assert!(version(Path::new("/System/Applications/Calculator.app")).is_some());
        assert_eq!(version(Path::new("/System/Applications")), None);
    }

    /// Changes what opens one file of our own, and nothing else.
    #[test]
    fn one_file_can_have_an_app_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let [one, other] = ["one.txt", "other.txt"].map(|name| dir.path().join(name));
        std::fs::write(&one, b"1").unwrap();
        std::fs::write(&other, b"2").unwrap();
        let usual = default(&other);
        let Some(app) = for_file(&one)
            .into_iter()
            .map(|app| app.path)
            .find(|app| Some(app) != usual.as_ref())
        else {
            return;
        };
        let answer = set_default(&app, &one, Scope::File).recv_blocking();
        assert_eq!(answer, Ok(Ok(())));
        assert_eq!(default(&one), Some(app));
        assert_eq!(default(&other), usual);
    }

    /// How long a menu waits, and what it says. Run by hand: `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn ten_common_types() {
        let dir = tempfile::tempdir().unwrap();
        for kind in [
            "txt", "md", "jpg", "png", "pdf", "mp4", "mp3", "zip", "html", "docx",
        ] {
            let file = dir.path().join(format!("file.{kind}"));
            std::fs::write(&file, b"x").unwrap();
            let start = std::time::Instant::now();
            let apps = for_file(&file);
            let took = start.elapsed();
            let names: Vec<&str> = apps.iter().map(|app| app.name.as_str()).collect();
            println!("{kind} {took:?}: {}", names.join(", "));
        }
    }
}
