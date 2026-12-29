use std::path::{Path, PathBuf};

use gpui::Context;
#[cfg(all(unix, not(target_os = "macos")))]
use gpui::{AppContext, ClipboardItem};
use xx_sys::jobview::Outcome;
use xx_sys::notifications::Notice;
#[cfg(all(unix, not(target_os = "macos")))]
use xx_sys::notifications::{self, Answer};

use super::Operations;

const REVEAL: &str = "reveal-output";
const COPY: &str = "copy-details";

enum Action {
    Reveal(Vec<PathBuf>),
    Copy(#[cfg(all(unix, not(target_os = "macos")))] String),
}

pub(super) fn finish(
    outcome: &Outcome,
    summary: &str,
    destination: &Path,
    outputs: Vec<PathBuf>,
    cx: &mut Context<Operations>,
) {
    let (notice, action) = match outcome {
        Outcome::Cancelled => return,
        Outcome::Done => success(summary, destination, outputs),
        Outcome::Failed(details) => (
            Notice::new("Conversion failed", diagnostic_tail(details))
                .icon("dialog-warning")
                .action(COPY, "Copy details"),
            Some(Action::Copy(
                #[cfg(all(unix, not(target_os = "macos")))]
                details.clone(),
            )),
        ),
    };
    // A Mac and Windows have no D-Bus: the system's notices, only while xxplorer is behind
    // (MAC-H2, WIN-S10).
    #[cfg(any(target_os = "macos", windows))]
    {
        if cx.active_window().is_none() {
            let reveal = match action {
                Some(Action::Reveal(paths)) => paths,
                _ => vec![destination.to_owned()],
            };
            let mut notice = notice;
            notice.actions.clear();
            crate::notices::post(notice, reveal, None, cx);
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    let sent = cx.background_spawn(async move {
        let bus = xx_sys::session_bus()?;
        match if action.is_some() {
            notifications::notify_and_wait_async(&bus, &notice).await
        } else {
            notifications::notify(&bus, &notice).map(|_| Answer::Closed)
        } {
            Ok(Answer::Action(key)) => match action {
                Some(Action::Reveal(paths)) if key == REVEAL => Some(Action::Reveal(paths)),
                Some(Action::Copy(details)) if key == COPY => Some(Action::Copy(details)),
                _ => None,
            },
            Ok(Answer::Closed) => None,
            Err(err) => {
                tracing::debug!("conversion notification not shown: {err}");
                None
            }
        }
    });
    #[cfg(all(unix, not(target_os = "macos")))]
    cx.spawn(async move |_, cx| match sent.await {
        Some(Action::Reveal(paths)) => {
            cx.update(|cx| {
                crate::handle_request(
                    xx_sys::dbus::Request::Open {
                        paths,
                        select: true,
                        target: xx_sys::dbus::OpenTarget::Current,
                        activation_token: None,
                    },
                    cx,
                );
            });
        }
        Some(Action::Copy(details)) => {
            // The notification server, not xxplorer, may have the Wayland seat.
            let copied = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                let text = details.clone();
                cx.background_spawn(async move { xx_sys::clipboard::publish_text(&text) })
                    .await
                    .inspect_err(|err| tracing::debug!("desktop clipboard unavailable: {err:#}"))
                    .is_ok()
            } else {
                false
            };
            if !copied {
                cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(details)));
            }
        }
        None => {}
    })
    .detach();
}

fn success(
    summary: &str,
    destination: &Path,
    mut outputs: Vec<PathBuf>,
) -> (Notice, Option<Action>) {
    let Some(first) = outputs.first() else {
        return (
            Notice::new(summary, destination.display().to_string()),
            None,
        );
    };
    let parent = first.parent().unwrap_or(destination).to_owned();
    let body = if outputs.len() == 1 {
        first
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    } else {
        parent.display().to_string()
    };
    // A batch can write next to sources in different folders. Reveal the first
    // output and select all of its batch companions in that same folder.
    outputs.retain(|path| path.parent() == Some(parent.as_path()));
    (
        Notice::new(summary, body).action(REVEAL, "Show in folder"),
        Some(Action::Reveal(outputs)),
    )
}

/// A notification has little room. The error chain ends in the tool stderr
/// tail when one is available. The clipboard gets the full captured details.
fn diagnostic_tail(details: &str) -> String {
    let mut lines = details
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .rev()
        .take(4)
        .collect::<Vec<_>>();
    lines.reverse();
    let tail = lines.join("\n");
    let start = tail.char_indices().rev().nth(699).map_or(0, |(i, _)| i);
    let clean = tail[start..]
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect::<String>();
    if start > 0 {
        format!("…{clean}")
    } else {
        clean
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    #[test]
    fn success_uses_actual_numbered_output_bytes_and_selects_companions_only() {
        let first = PathBuf::from(OsStr::from_bytes(b"/one/name\xff (2).webp"));
        let second = PathBuf::from("/two/elsewhere.webp");
        let third = PathBuf::from("/one/also.webp");
        let (notice, action) = success(
            "Converted 3 items",
            Path::new("/originals"),
            vec![first.clone(), second, third.clone()],
        );
        assert_eq!(notice.actions, [(REVEAL.into(), "Show in folder".into())]);
        assert!(matches!(action, Some(Action::Reveal(paths)) if paths == [first, third]));
        let (notice, action) = success("Skipped", Path::new("/originals"), Vec::new());
        assert!(notice.actions.is_empty() && action.is_none());
    }

    #[test]
    fn failure_shows_the_last_lines_and_keeps_utf8_boundaries() {
        assert_eq!(
            diagnostic_tail("source error\n1\n2\n3\nbad <sample> & bad\n\n"),
            "1\n2\n3\nbad <sample> & bad"
        );
        let body = diagnostic_tail(&format!("{}\x00\nlast error", "猫".repeat(1000)));
        assert!(body.starts_with("…猫") && body.ends_with("last error"));
        assert!(!body.contains('\x00') && body.chars().count() <= 701);
    }
}
