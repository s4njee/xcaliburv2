//! What the desktop says when downloads end while xxplorer is behind other windows (DL-03.9).
use std::path::PathBuf;

use gpui::Context;
use xx_ops::downloads::{DownloadRow, DownloadState};
use xx_sys::notifications::Notice;

use super::Downloads;

/// One notice for what ended since the last look, and the files its Show in Folder selects.
fn notice(ended: &[DownloadRow]) -> (Notice, Vec<PathBuf>) {
    let done: Vec<_> = (ended.iter())
        .filter(|row| row.state == DownloadState::Done)
        .collect();
    let name = |row: &DownloadRow| row.name.to_string_lossy().into_owned();
    let failed = ended.len() - done.len();
    let notice = match (ended, done.len()) {
        ([row], 1) => Notice::new("Download finished", name(row)),
        ([row], _) => {
            let why = match &row.state {
                DownloadState::Failed(why) => why.as_str(),
                _ => "",
            };
            Notice::new("Download failed", format!("{}\n{why}", name(row)))
        }
        (_, 0) => Notice::new(
            format!("{failed} downloads failed"),
            "See Downloads for why.",
        ),
        (_, _) if failed > 0 => Notice::new(
            "Downloads finished",
            format!("{} finished, {failed} failed.", done.len()),
        ),
        (_, count) => Notice::new(
            format!("{count} downloads finished"),
            done.iter()
                .take(3)
                .map(|row| name(row))
                .collect::<Vec<_>>()
                .join(", ")
                + if count > 3 { "…" } else { "" },
        ),
    };
    let notice = if done.is_empty() {
        notice.icon("dialog-warning")
    } else {
        notice
    };
    // One folder can be shown: the first file's.
    let mut files: Vec<_> = done.iter().map(|row| row.path()).collect();
    if let Some(folder) = files
        .first()
        .and_then(|file| file.parent())
        .map(PathBuf::from)
    {
        files.retain(|file| file.parent() == Some(folder.as_path()));
    }
    (notice, files)
}

pub(super) fn post(ended: &[DownloadRow], cx: &mut Context<Downloads>) {
    let (notice, files) = notice(ended);
    #[cfg(any(target_os = "macos", windows))]
    crate::notices::post(notice, files, None, cx);
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        use gpui::AppContext;
        use xx_sys::notifications::{self, Answer};
        const SHOW: &str = "show";
        let shown = !files.is_empty();
        let notice = if shown {
            notice.action(SHOW, "Show in Folder")
        } else {
            notice
        };
        let sent = cx.background_spawn(async move {
            let bus = xx_sys::session_bus()?;
            let answer = if shown {
                notifications::notify_and_wait_async(&bus, &notice).await
            } else {
                notifications::notify(&bus, &notice).map(|_| Answer::Closed)
            };
            answer
                .inspect_err(|error| tracing::debug!("download notice not shown: {error}"))
                .ok()
        });
        cx.spawn(async move |_, cx| {
            if matches!(sent.await, Some(Answer::Action(key)) if key == SHOW) {
                cx.update(|cx| {
                    crate::handle_request(
                        xx_sys::dbus::Request::Open {
                            paths: files,
                            select: true,
                            target: xx_sys::dbus::OpenTarget::Current,
                            activation_token: None,
                        },
                        cx,
                    );
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::downloads::tests::row;

    #[test]
    fn a_notice_says_what_ended_and_shows_only_what_is_there() {
        let done = row(1, DownloadState::Done, 10, Some(10));
        let failed = row(2, DownloadState::Failed("No file there.".into()), 0, None);
        let (one, files) = notice(std::slice::from_ref(&done));
        assert_eq!(
            (one.summary.as_str(), one.body.as_str()),
            ("Download finished", "file.iso")
        );
        assert_eq!(files, [done.path()]);
        let (one, files) = notice(std::slice::from_ref(&failed));
        assert_eq!(one.summary, "Download failed");
        assert_eq!(one.body, "file.iso\nNo file there.");
        assert!(files.is_empty());
        let (both, files) = notice(&[failed, done.clone()]);
        assert_eq!(both.body, "1 finished, 1 failed.");
        assert_eq!(files.len(), 1);
        let mut elsewhere = done.clone();
        elsewhere.folder = "/other".into();
        let (two, files) = notice(&[done.clone(), elsewhere]);
        assert_eq!(two.summary, "2 downloads finished");
        assert_eq!(files, [done.path()], "one folder is shown");
    }
}
