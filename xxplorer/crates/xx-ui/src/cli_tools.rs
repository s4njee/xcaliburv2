//! App menu ▸ Install Command-Line Tools… (MAC-H9): `xxplorer PATH`, `xxdu` and `xximg` in Terminal.
//! The scripts are xx_sys::cli_tools'; this asks, writes them, and says where they went.

use std::path::{Path, PathBuf};

use gpui::{App, PromptLevel};
use xx_sys::cli_tools;

/// The bundle this program runs from: `….app/Contents/MacOS/xxplorer`.
fn bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let app = exe.parent()?.parent()?.parent()?;
    (app.extension()? == "app").then(|| app.to_owned())
}

fn tell(level: PromptLevel, message: String, detail: Option<String>, cx: &mut App) {
    let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) else {
        return;
    };
    let _ = window.update(cx, |_, window, cx| {
        // Only OK: nothing waits for the answer.
        drop(window.prompt(level, &message, detail.as_deref(), &["OK"], cx));
    });
}

fn installed_note(dir: &Path) -> Option<String> {
    (!cli_tools::on_login_path(dir)).then(|| {
        format!(
            "{} isn't on your PATH yet. Add this line to ~/.zprofile, then open a new Terminal window:\n\nexport PATH=\"{}:$PATH\"",
            dir.display(),
            dir.display()
        )
    })
}

pub(crate) fn run(cx: &mut App) {
    let Some(app) = bundle() else {
        tell(
            PromptLevel::Info,
            "Command-line tools come with the installed app.".into(),
            Some("Open xxplorer from Applications and try again.".into()),
            cx,
        );
        return;
    };
    let home = xx_desktop::xdg::home();
    let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) else {
        return;
    };
    let (question, detail, buttons) = match cli_tools::installed(&home) {
        Some(dir) => (
            "The command-line tools are installed.".to_owned(),
            format!("xxplorer, xxdu and xximg are in {}.", dir.display()),
            ["Reinstall", "Remove", "Cancel"].as_slice(),
        ),
        None => {
            let dir = cli_tools::choose(&home);
            (
                "Install the command-line tools?".to_owned(),
                format!(
                    "Puts xxplorer, xxdu and xximg in {}. “xxplorer PATH” in Terminal opens it here.",
                    dir.display()
                ),
                ["Install", "Cancel"].as_slice(),
            )
        }
    };
    let Ok(answer) = window.update(cx, |_, window, cx| {
        window.prompt(PromptLevel::Info, &question, Some(&detail), buttons, cx)
    }) else {
        return;
    };
    let remove = buttons.len() == 3;
    cx.spawn(async move |cx| {
        let choice = answer.await.ok();
        cx.update(|cx| match (choice, remove) {
            (Some(0), _) => {
                let dir = cli_tools::installed(&home).unwrap_or_else(|| cli_tools::choose(&home));
                match cli_tools::install(&app, &dir) {
                    Ok(_) => tell(
                        PromptLevel::Info,
                        "Command-line tools installed.".into(),
                        installed_note(&dir),
                        cx,
                    ),
                    Err(error) => tell(
                        PromptLevel::Warning,
                        "The command-line tools weren't installed.".into(),
                        Some(error.to_string()),
                        cx,
                    ),
                }
            }
            (Some(1), true) => {
                if let Some(dir) = cli_tools::installed(&home)
                    && let Err(error) = cli_tools::remove(&dir)
                {
                    tell(
                        PromptLevel::Warning,
                        "The command-line tools weren't removed.".into(),
                        Some(error.to_string()),
                        cx,
                    );
                }
            }
            _ => {}
        });
    })
    .detach();
}
