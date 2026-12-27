//! Words that differ between the desktops (MAC-A5): what Plasma and Dolphin call things on
//! Linux, what macOS and Finder call them on the Mac, and what Windows and Explorer call them.

pub const MAC: bool = cfg!(target_os = "macos");

/// `linux` on Linux, `mac` on the Mac.
pub const fn pick(linux: &'static str, mac: &'static str) -> &'static str {
    if MAC { mac } else { linux }
}

/// `linux` on Linux, `other` where that desktop isn't.
pub const fn on_linux(linux: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "linux") {
        linux
    } else {
        other
    }
}

/// `windows` on Windows, `other` elsewhere.
pub const fn on_windows(windows: &'static str, other: &'static str) -> &'static str {
    if cfg!(windows) { windows } else { other }
}

/// `text` about the Trash, which is the Recycle Bin on Windows.
pub fn bin(text: impl Into<String>) -> String {
    let text = text.into();
    if cfg!(windows) {
        text.replace("Trash", "Recycle Bin")
    } else {
        text
    }
}

pub const MOVE_TO_TRASH: &str = on_windows("Move to Recycle Bin", "Move to Trash");
pub const EMPTY_TRASH: &str = on_windows("Empty Recycle Bin", "Empty Trash");
pub const PROPERTIES: &str = pick("Properties", "Get Info");

#[cfg(test)]
mod tests {
    use std::path::Path;

    /// The string literals of a Rust file outside its tests, comments and `pick`'s Linux side,
    /// with their lines.
    fn shown(text: &str) -> Vec<(usize, String)> {
        let linux = |(_, _, before): &(usize, String, String)| {
            before.ends_with("pick(") || before.ends_with("on_linux(")
        };
        let mut found = literals(text);
        found.retain(|literal| !linux(literal));
        found
            .into_iter()
            .map(|(line, text, _)| (line, text))
            .collect()
    }

    /// Each literal with its line and the code right before it, without the spaces.
    fn literals(text: &str) -> Vec<(usize, String, String)> {
        let text = text.split("#[cfg(test)]").next().unwrap();
        let mut out = Vec::new();
        let mut rest = text;
        let line = |rest: &str| 1 + text[..text.len() - rest.len()].matches('\n').count();
        while let Some(at) = rest.find(['"', '/', '\'']) {
            let before = &rest[..at];
            let here = &rest[at..];
            if here.starts_with("//") {
                rest = here.find('\n').map_or("", |end| &here[end..]);
            } else if let Some(after) = here.strip_prefix("'\"'") {
                rest = after;
            } else if let Some(body) = here.strip_prefix('"') {
                let raw = before.ends_with('#') || before.ends_with('r');
                let end = if raw && before.ends_with('#') {
                    body.find("\"#").unwrap_or(body.len() - 1)
                } else if raw {
                    body.find('"').unwrap_or(body.len() - 1)
                } else {
                    let mut escaped = false;
                    body.char_indices()
                        .find(|(_, c)| {
                            let end = *c == '"' && !escaped;
                            escaped = *c == '\\' && !escaped;
                            end
                        })
                        .map_or(body.len() - 1, |(at, _)| at)
                };
                let before = before.chars().filter(|c| !c.is_whitespace()).collect();
                out.push((line(here), body[..end].to_owned(), before));
                rest = &body[end + 1..];
            } else {
                rest = &here[1..];
            }
        }
        out
    }

    fn files(folder: &Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs")
                && !path.to_string_lossy().ends_with("tests.rs")
            {
                out.push(path);
            }
        }
    }

    /// Everything xx-ui can draw on a Mac is a literal here, in `pick`'s second argument or in
    /// a label from `xx-core` (tested there).
    #[test]
    fn no_linux_words_reach_the_mac() {
        let mut sources = Vec::new();
        files(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut sources,
        );
        let mut wrong = Vec::new();
        for file in sources {
            let text = std::fs::read_to_string(&file).unwrap();
            for (line, literal) in shown(&text) {
                let linux = [
                    "Plasma", "KDE", "Dolphin", "udisks", "systemd", "GNOME", "Kubuntu", "Super+",
                ]
                .iter()
                .any(|word| literal.contains(word));
                // Keys are drawn from the key map (`keymap::hint`).
                let keys = ["Ctrl+", "Alt+"].iter().any(|key| literal.contains(key));
                if linux || keys {
                    wrong.push(format!("{}:{line}: {literal:?}", file.display()));
                }
            }
        }
        // Log lines, which nobody is shown.
        wrong.retain(|found| !found.contains("udisks2 unavailable"));
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Windows has a Recycle Bin: a sentence with "Trash" goes through [`super::bin`], or is the
    /// other side of `on_windows`.
    #[test]
    fn windows_has_no_trash() {
        let mut sources = Vec::new();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        files(&src, &mut sources);
        // The menu bar, cleaning up after an app and the disk access are the Mac's; the limits
        // are Plasma's.
        let elsewhere = [
            "menubar.rs",
            "uninstall.rs",
            "welcome.rs",
            "trash_limits.rs",
        ];
        sources.retain(|file| !elsewhere.iter().any(|name| file.ends_with(name)));
        let mut wrong = Vec::new();
        for file in sources {
            let text = std::fs::read_to_string(&file).unwrap();
            let mut windows = String::new();
            for (line, literal, before) in literals(&text) {
                let said = literal.contains("Trash") && literal.contains(' ');
                let right = before.ends_with("bin(")
                    || before.ends_with("bin(format!(")
                    || before == "," && windows.contains("Recycle Bin")
                    // About the Trash that xxplorer had on the Mac.
                    || literal.contains("Finder")
                    || literal == "Move to the Trash"
                    // Only built for Linux.
                    || literal == "Trash limits"
                    || literal.contains("Dolphin");
                if said && !right {
                    wrong.push(format!("{}:{line}: {literal:?}", file.display()));
                }
                windows = literal;
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn the_scanner_reads_literals() {
        let text = "a(\"one\"); // \"no\"\nb(pick(\n  \"KDE\", \"Mac\")); c('\"', \"two\\\"x\")";
        assert_eq!(
            shown(text),
            [
                (1, "one".to_owned()),
                (3, "Mac".to_owned()),
                (3, "two\\\"x".to_owned())
            ]
        );
    }
}
