//! Permission names for `xv server allow/deny` and `devices` (XV-303).

use anyhow::Result;
use xv_viewer::core::Permissions;

use crate::exit::{Code, fail};

/// Every name, as `devices` prints them.
pub const NAMES: [&str; 8] = [
    "view",
    "control",
    "audio",
    "clipboard-read",
    "clipboard-write",
    "file-send",
    "file-receive",
    "chat",
];

pub fn names(p: Permissions) -> Vec<String> {
    let on = [
        p.view,
        p.control,
        p.audio,
        p.clipboard_read,
        p.clipboard_write,
        p.file_send,
        p.file_receive,
        p.chat,
    ];
    NAMES
        .iter()
        .zip(on)
        .filter(|(_, on)| *on)
        .map(|(n, _)| n.to_string())
        .collect()
}

/// Turns `name` on or off. "clipboard", "files" and "all" cover several. Taking away view takes
/// everything; giving anything else gives view too. Giving files gives chat as well, which carries a
/// viewer's requests for the shared folder.
pub fn apply(mut p: Permissions, name: &str, allow: bool) -> Result<Permissions> {
    let name = name.to_ascii_lowercase();
    let fields: Vec<&str> = match name.as_str() {
        "clipboard" => vec!["clipboard-read", "clipboard-write"],
        "files" | "file" if allow => vec!["file-send", "file-receive", "chat"],
        "files" | "file" => vec!["file-send", "file-receive"],
        "all" => NAMES.to_vec(),
        n if NAMES.contains(&n) => vec![NAMES.iter().copied().find(|x| *x == n).unwrap()],
        _ => {
            return Err(fail(
                Code::Usage,
                format!(
                    "unknown permission \"{name}\"; use {}, clipboard, files or all",
                    NAMES.join(", ")
                ),
            ));
        }
    };
    for field in fields {
        let slot = match field {
            "view" => &mut p.view,
            "control" => &mut p.control,
            "audio" => &mut p.audio,
            "clipboard-read" => &mut p.clipboard_read,
            "clipboard-write" => &mut p.clipboard_write,
            "file-send" => &mut p.file_send,
            "file-receive" => &mut p.file_receive,
            _ => &mut p.chat,
        };
        *slot = allow;
    }
    if allow {
        p.view = true;
    } else if !p.view {
        p = Permissions::default();
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_and_view_rules() {
        let p = apply(Permissions::basic(true, false, false), "clipboard", true).unwrap();
        assert_eq!(names(p), ["view", "clipboard-read", "clipboard-write"]);
        let p = apply(p, "view", false).unwrap();
        assert!(names(p).is_empty(), "no view means nothing");
        let p = apply(Permissions::default(), "control", true).unwrap();
        assert_eq!(names(p), ["view", "control"]);
        assert!(apply(p, "telepathy", true).is_err());
    }
}
