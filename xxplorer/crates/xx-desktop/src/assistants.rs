//! "Open Claude Here" and "Open ChatGPT Here": the desktop apps started on a folder, like Open
//! Terminal Here.
//!
//! - **Claude** opens a new Claude Code session in the folder through its documented link,
//!   `claude://code/new?folder=PATH` (Anthropic's "Open Claude Desktop with a link"; the app
//!   builds the same link for its own "new session in folder" shortcuts). Claude asks before
//!   trusting a folder that arrives by link.
//! - **ChatGPT** (the app with Codex) has no folder link (`codex://` takes none). On Linux it is
//!   started with `--open-project DIR`, which opens a new thread in that folder; a bare path
//!   argument is only taken for its document types (CSV, DOCX…). On a Mac the folder is opened
//!   with the app (`open -a`), which declares `public.folder`: it adds the folder as a project and
//!   opens a new task there. Both read in the app's own code.
//!
//! The menu offers each only when the app is installed: its desktop entry on Linux, its bundle
//! in `/Applications` or `~/Applications` on a Mac.

use std::ffi::OsString;
use std::io;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Assistant {
    Claude,
    ChatGpt,
}

impl Assistant {
    pub const ALL: [Assistant; 2] = [Assistant::Claude, Assistant::ChatGpt];

    /// For menu ids: `assistant:claude`.
    pub fn token(self) -> &'static str {
        match self {
            Assistant::Claude => "claude",
            Assistant::ChatGpt => "chatgpt",
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.token() == token)
    }

    pub fn name(self) -> &'static str {
        match self {
            Assistant::Claude => "Claude",
            Assistant::ChatGpt => "ChatGPT",
        }
    }

    /// "Open Claude Here", beside "Open Terminal Here".
    pub fn menu_label(self) -> String {
        format!("Open {} Here", self.name())
    }

    /// The Linux desktop entries it is installed as, in order of preference.
    pub fn desktop_ids(self) -> &'static [&'static str] {
        match self {
            Assistant::Claude => &["com.anthropic.Claude.desktop", "claude-desktop.desktop"],
            Assistant::ChatGpt => &["chatgpt.desktop", "chatgpt-desktop.desktop"],
        }
    }

    /// The Mac app's bundle name.
    pub fn mac_app(self) -> &'static str {
        match self {
            Assistant::Claude => "Claude.app",
            Assistant::ChatGpt => "ChatGPT.app",
        }
    }
}

/// Bytes a URL query value keeps as they are (RFC 3986 unreserved, plus `/`, which every
/// browser and Electron leave alone in a query).
fn keep(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/')
}

/// Claude's link for a new Code session in `dir`. `None` for a folder whose name isn't UTF-8:
/// the link's folder is read as UTF-8 text, so it couldn't name the folder.
pub fn claude_link(dir: &Path) -> Option<String> {
    let text = dir.to_str()?;
    let mut out = String::from("claude://code/new?folder=");
    for b in text.bytes() {
        if keep(b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    Some(out)
}

/// What to run, given the app's program (its desktop entry's `Exec`, first word).
pub fn argv(assistant: Assistant, program: OsString, dir: &Path) -> io::Result<Vec<OsString>> {
    Ok(match assistant {
        Assistant::Claude => vec![
            program,
            claude_link(dir)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Claude can't open a folder whose name isn't valid text",
                    )
                })?
                .into(),
        ],
        Assistant::ChatGpt => vec![program, "--open-project".into(), dir.as_os_str().to_owned()],
    })
}

/// The installed desktop entry for `assistant`.
pub fn entry(
    apps: &crate::apps::AppIndex,
    assistant: Assistant,
) -> Option<&crate::apps::DesktopEntry> {
    assistant.desktop_ids().iter().find_map(|id| apps.get(id))
}

/// Whether the app is installed, for the menu.
#[cfg(target_os = "linux")]
pub fn installed(apps: &crate::apps::AppIndex, assistant: Assistant) -> bool {
    entry(apps, assistant).is_some()
}

/// The installed Mac app.
#[cfg(target_os = "macos")]
pub fn mac_bundle(assistant: Assistant) -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    [
        Some(PathBuf::from("/Applications")),
        home.map(|h| h.join("Applications")),
    ]
    .into_iter()
    .flatten()
    .map(|dir| dir.join(assistant.mac_app()))
    .find(|app| app.is_dir())
}

#[cfg(target_os = "macos")]
pub fn installed(_: &crate::apps::AppIndex, assistant: Assistant) -> bool {
    mac_bundle(assistant).is_some()
}

/// Not looked for on Windows yet.
#[cfg(windows)]
pub fn installed(_: &crate::apps::AppIndex, _: Assistant) -> bool {
    false
}

#[cfg(windows)]
pub fn open(
    _: &crate::apps::AppIndex,
    assistant: Assistant,
    _: &Path,
    _: Option<String>,
) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("{} isn't installed", assistant.name()),
    ))
}

/// Start the app on `dir`.
#[cfg(target_os = "linux")]
pub fn open(
    apps: &crate::apps::AppIndex,
    assistant: Assistant,
    dir: &Path,
    token: Option<String>,
) -> io::Result<()> {
    let entry = entry(apps, assistant).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} isn't installed", assistant.name()),
        )
    })?;
    let program = (entry.exec.as_deref())
        .and_then(crate::launch::tokenize)
        .and_then(|words| words.into_iter().next())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad Exec line"))?;
    let argv = argv(assistant, program.into(), dir)?;
    let opts = crate::launch::Launch {
        cwd: Some(dir.to_path_buf()),
        activation_token: token,
        app_id: entry.id.clone(),
    };
    let cmd =
        crate::launch::command(&argv, &opts).ok_or_else(|| io::Error::other("nothing to run"))?;
    crate::launch::spawn_detached(cmd)
}

/// Start the app on `dir`: Claude through its link, ChatGPT with the folder as a document.
#[cfg(target_os = "macos")]
pub fn open(
    _: &crate::apps::AppIndex,
    assistant: Assistant,
    dir: &Path,
    _: Option<String>,
) -> io::Result<()> {
    let app = mac_bundle(assistant).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} isn't installed", assistant.name()),
        )
    })?;
    let mut open = std::process::Command::new("/usr/bin/open");
    open.arg("-a").arg(&app);
    // `open -a APP URL` hands the link to that app, not whichever handles claude:// first.
    match assistant {
        Assistant::Claude => open.args(argv(assistant, OsString::new(), dir)?.into_iter().skip(1)),
        Assistant::ChatGpt => open.arg(dir),
    };
    let out = open.output()?;
    if out.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{} didn't open ({})",
            assistant.name(),
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn claude_links_carry_the_folder_encoded() {
        assert_eq!(
            claude_link(Path::new("/home/me/Projects/xcalibur")).unwrap(),
            "claude://code/new?folder=/home/me/Projects/xcalibur"
        );
        // Spaces, & and # can't end the value or start another; accents are UTF-8 bytes.
        assert_eq!(
            claude_link(Path::new("/Users/me/My Work & Co #1/café")).unwrap(),
            "claude://code/new?folder=/Users/me/My%20Work%20%26%20Co%20%231/caf%C3%A9"
        );
        {
            use std::os::unix::ffi::OsStrExt;
            let bytes = Path::new(std::ffi::OsStr::from_bytes(b"/tmp/\xff"));
            assert_eq!(claude_link(bytes), None);
            assert!(argv(Assistant::Claude, "claude-desktop".into(), bytes).is_err());
        }
        // ChatGPT takes the folder as it is, bytes and all, after its own flag.
        assert_eq!(
            argv(Assistant::ChatGpt, "chatgpt".into(), Path::new("/a b/c")).unwrap(),
            ["chatgpt", "--open-project", "/a b/c"].map(OsString::from)
        );
        assert_eq!(Assistant::from_token("chatgpt"), Some(Assistant::ChatGpt));
        assert_eq!(Assistant::Claude.menu_label(), "Open Claude Here");
    }

    #[test]
    fn installed_apps_are_found_by_their_desktop_entries() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("com.anthropic.Claude.desktop"),
            "[Desktop Entry]\nType=Application\nName=Claude\nExec=claude-desktop %U\n",
        )
        .unwrap();
        let apps = crate::apps::AppIndex::load_from(&[dir.path().to_path_buf()], &[], "C");
        assert!(entry(&apps, Assistant::Claude).is_some());
        assert!(entry(&apps, Assistant::ChatGpt).is_none());
    }

    /// Opens the installed apps for real, on the folder in `XX_ASSISTANT_DIR` (one app with
    /// `XX_ASSISTANT=claude` or `chatgpt`). A manual check: it opens windows.
    #[test]
    #[ignore]
    fn opens_the_installed_apps() {
        let Some(dir) = std::env::var_os("XX_ASSISTANT_DIR") else {
            return;
        };
        let only = std::env::var("XX_ASSISTANT").ok();
        let apps = crate::apps::AppIndex::load();
        for assistant in Assistant::ALL {
            if only.as_deref().is_some_and(|o| o != assistant.token()) {
                continue;
            }
            assert!(
                installed(&apps, assistant),
                "{} isn't installed",
                assistant.name()
            );
            open(&apps, assistant, Path::new(&dir), None).unwrap();
        }
    }
}
