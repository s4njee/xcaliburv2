//! Quitting while jobs run asks first (MAC-H5): ⌘Q, the menu's Quit, and on a Mac a log out or
//! restart, which AppKit sends through `xx_sys::quit`. Unfinished copies, moves and other
//! journaled jobs carry on the next time xxplorer opens.

use gpui::{App, PromptLevel};

pub(crate) fn init(cx: &mut App) {
    let asks = xx_sys::quit::install();
    cx.spawn(async move |cx| {
        while asks.recv().await.is_ok() {
            cx.update(request);
        }
    })
    .detach();
}

/// The question, for the number of jobs and downloads still running.
fn question(jobs: usize, downloads: usize) -> (String, &'static str) {
    if jobs == 0 {
        return (
            if downloads == 1 {
                "A download is still running. Quit anyway?".into()
            } else {
                format!("{downloads} downloads are still running. Quit anyway?")
            },
            "They pause now. Resume them in Downloads the next time xxplorer opens.",
        );
    }
    let jobs = jobs + downloads;
    (
        if jobs == 1 {
            "A job is still running. Quit anyway?".into()
        } else {
            format!("{jobs} jobs are still running. Quit anyway?")
        },
        "They stop now. Copies, moves and other unfinished jobs carry on the next time xxplorer opens.",
    )
}

/// Quit now, or ask first when jobs are running.
pub(crate) fn request(cx: &mut App) {
    let jobs = crate::operations::running_jobs(cx);
    let window = cx.active_window().or_else(|| cx.windows().first().copied());
    let downloads = crate::downloads::running(cx);
    let (Some(window), true) = (window, jobs + downloads > 0) else {
        xx_sys::quit::allow();
        cx.quit();
        return;
    };
    let (message, detail) = question(jobs, downloads);
    let shown = window.update(cx, |_, window, cx| {
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            Some(detail),
            &["Quit", "Cancel"],
            cx,
        );
        cx.spawn(async move |cx| {
            if answer.await == Ok(0) {
                xx_sys::quit::allow();
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
    if shown.is_err() {
        xx_sys::quit::allow();
        cx.quit();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_question_counts_the_jobs() {
        assert_eq!(
            super::question(1, 0).0,
            "A job is still running. Quit anyway?"
        );
        assert_eq!(
            super::question(2, 1).0,
            "3 jobs are still running. Quit anyway?"
        );
        assert_eq!(
            super::question(0, 2).0,
            "2 downloads are still running. Quit anyway?"
        );
    }
}
