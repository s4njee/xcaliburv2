//! What an app is, and what it leaves behind (MAC-S15). macOS only.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use objc2_foundation::{NSBundle, NSString, ns_string};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct App {
    pub name: String,
    /// `com.example.app`.
    pub id: Option<String>,
    pub version: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Signature {
    /// "Apple Silicon", "Intel", or both.
    pub runs_on: String,
    pub signed_by: Option<String>,
    pub notarised: bool,
}

/// `None`: not an app.
pub fn read(app: &Path) -> Option<App> {
    if !is_app(app) {
        return None;
    }
    let bundle = NSBundle::bundleWithPath(&NSString::from_str(app.to_str()?))?;
    let text = |key| {
        let value = bundle.objectForInfoDictionaryKey(key)?;
        Some(value.downcast_ref::<NSString>()?.to_string())
    };
    let short = text(ns_string!("CFBundleShortVersionString"));
    let build = text(ns_string!("CFBundleVersion"));
    Some(App {
        name: app.file_stem()?.to_string_lossy().into_owned(),
        id: bundle.bundleIdentifier().map(|id| id.to_string()),
        version: match (short, build) {
            (Some(short), Some(build)) if short != build => Some(format!("{short} ({build})")),
            (short, build) => short.or(build),
        },
    })
}

pub fn is_app(path: &Path) -> bool {
    (path.extension()).is_some_and(|ext| ext.eq_ignore_ascii_case("app")) && path.is_dir()
}

/// Who signed `app` and where it runs. Asks `codesign`, which takes a moment.
pub fn signature(app: &Path) -> Signature {
    let out = Command::new("/usr/bin/codesign")
        .arg("-dvv")
        .arg(app)
        .stdin(Stdio::null())
        .output();
    let said = out.map_or_else(
        |_| String::new(),
        |out| String::from_utf8_lossy(&out.stderr).into_owned(),
    );
    parse(&said)
}

fn parse(said: &str) -> Signature {
    let value = |key: &str| {
        (said.lines())
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
            .map(str::to_owned)
    };
    let format = value("Format").unwrap_or_default();
    let (silicon, intel) = (format.contains("arm64"), format.contains("x86_64"));
    let signed_by = value("Authority")
        .map(|who| match who.as_str() {
            "Software Signing" | "macOS Software Signing" => "Apple".to_owned(),
            "Apple Mac OS Application Signing" => "the App Store".to_owned(),
            _ => (who.strip_prefix("Developer ID Application: "))
                .unwrap_or(&who)
                .to_owned(),
        })
        .or_else(|| (value("Signature")? == "adhoc").then(|| "nobody (made on a Mac)".to_owned()));
    Signature {
        runs_on: match (silicon, intel) {
            (true, true) => "Apple silicon and Intel",
            (true, false) => "Apple silicon",
            (false, true) => "Intel",
            (false, false) => "",
        }
        .into(),
        signed_by,
        notarised: value("Notarization Ticket").is_some(),
    }
}

/// Files and folders in `library` (`~/Library`) that belong to `app` and to nothing else, as far
/// as their names say: its identifier, or exactly its name. Folders several apps share aren't
/// looked into.
pub fn leftovers(app: &App, library: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut add = |path: PathBuf| {
        if std::fs::symlink_metadata(&path).is_ok() && !found.contains(&path) {
            found.push(path);
        }
    };
    // "com" alone, or Apple's own, would be everybody's.
    let id = (app.id.as_deref()).filter(|id| {
        id.split('.').filter(|part| !part.is_empty()).count() >= 2
            && !id.contains('/')
            && !id.starts_with("com.apple.")
    });
    if let Some(id) = id {
        for (folder, suffix) in [
            ("Application Support", ""),
            ("Application Scripts", ""),
            ("Caches", ""),
            ("Containers", ""),
            ("Cookies", ".binarycookies"),
            ("HTTPStorages", ""),
            ("HTTPStorages", ".binarycookies"),
            ("LaunchAgents", ".plist"),
            ("Logs", ""),
            ("Preferences", ".plist"),
            ("Saved Application State", ".savedState"),
            ("WebKit", ""),
        ] {
            add(library.join(folder).join(format!("{id}{suffix}")));
        }
        // `TEAM.com.example.app` or `group.com.example.app`.
        let groups = std::fs::read_dir(library.join("Group Containers"));
        for group in groups.into_iter().flatten().flatten() {
            let name = group.file_name();
            let owner = name.to_str().and_then(|name| name.strip_suffix(id));
            let team = |text: &str| !text.is_empty() && !text.trim_end_matches('.').contains('.');
            if owner.is_some_and(|owner| owner.ends_with('.') && team(owner)) {
                add(group.path());
            }
        }
        if !app.name.is_empty() && !app.name.contains('/') && app.name != "." && app.name != ".." {
            for folder in ["Application Support", "Caches", "Logs"] {
                add(library.join(folder).join(&app.name));
            }
        }
    }
    found.sort();
    found
}

/// What `path` takes on the disk, with everything in it.
pub fn size(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    let own = meta.blocks() * 512;
    if !meta.is_dir() {
        return own;
    }
    let inside = std::fs::read_dir(path).into_iter().flatten().flatten();
    own + inside.map(|entry| size(&entry.path())).sum::<u64>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_codesign_says() {
        let chrome = "Identifier=com.google.Chrome\n\
            Format=app bundle with Mach-O universal (x86_64 arm64)\n\
            Authority=Developer ID Application: Google LLC (EQHXZ8M8AV)\n\
            Authority=Apple Root CA\nNotarization Ticket=stapled\n";
        assert_eq!(
            parse(chrome),
            Signature {
                runs_on: "Apple silicon and Intel".into(),
                signed_by: Some("Google LLC (EQHXZ8M8AV)".into()),
                notarised: true,
            }
        );
        let own = parse("Format=app bundle with Mach-O thin (arm64)\nSignature=adhoc\n");
        assert_eq!(own.runs_on, "Apple silicon");
        assert!(own.signed_by.unwrap().starts_with("nobody") && !own.notarised);
        assert_eq!(
            parse("x: code object is not signed at all"),
            Signature::default()
        );
    }

    #[test]
    fn an_app_of_the_system() {
        let app = read(Path::new("/System/Applications/TextEdit.app")).unwrap();
        assert_eq!(app.id.as_deref(), Some("com.apple.TextEdit"));
        assert!(app.version.is_some() && app.name == "TextEdit");
        let signature = signature(Path::new("/System/Applications/TextEdit.app"));
        assert_eq!(signature.signed_by.as_deref(), Some("Apple"));
        assert!(read(Path::new("/tmp")).is_none());
    }

    #[test]
    fn only_what_is_surely_its_own_is_left_over() {
        let library = tempfile::tempdir().unwrap();
        let make = |path: &str| {
            let path = library.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "x").unwrap();
            path
        };
        let mut own = [
            "Application Support/Tool",
            "Caches/org.example.tool",
            "Group Containers/AB12.org.example.tool",
            "Group Containers/group.org.example.tool",
            "Preferences/org.example.tool.plist",
            "Saved Application State/org.example.tool.savedState",
        ]
        .map(make);
        own.sort();
        for other in [
            "Application Support/Tool Two",
            "Application Support/Example",
            "Caches/org.example.toolbox",
            "Group Containers/group.com.other.org.example.tool",
            "Group Containers/org.example.tool",
            "Preferences/org.example.tool.other.plist",
        ] {
            make(other);
        }
        let app = |id: &str| App {
            name: "Tool".into(),
            id: Some(id.into()),
            version: None,
        };
        assert_eq!(leftovers(&app("org.example.tool"), library.path()), own);
        for vague in ["org", "", "..", "com.apple.tool", "a/../b.c"] {
            assert!(leftovers(&app(vague), library.path()).is_empty(), "{vague}");
        }
        let unnamed = App {
            name: "Tool".into(),
            ..App::default()
        };
        assert!(leftovers(&unnamed, library.path()).is_empty());
    }
}
