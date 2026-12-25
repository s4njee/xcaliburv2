//! Pictures of the window, which the app draws itself. They need no permission
//! to record the screen, and the window can be behind others.

use crate::window::MainWindow;
use gpui::{App, AsyncApp, WindowHandle};
use std::io::BufRead;
use std::path::Path;
use std::time::Duration;

/// Does what the lines of standard input say, and ends with them: `wait SECONDS`,
/// `go SECTION`, `keys KEYS`, `job` for the newest job, `edit PLAN`, `tab TAB`, `save`,
/// `restore`, `file ROW` of the snapshot browser, `storage DIALOG` of the first repository,
/// `guide ACTION`, and `shot FILE`.
pub(crate) fn follow(window: WindowHandle<MainWindow>, cx: &App) {
    let (sender, lines) = async_channel::unbounded();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            let _ = sender.send_blocking(line);
        }
    });
    cx.spawn(async move |cx| {
        while let Ok(line) = lines.recv().await {
            if let Err(error) = act(&line, window, cx).await {
                eprintln!("{line}: {error:#}");
            }
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

async fn act(line: &str, window: WindowHandle<MainWindow>, cx: &mut AsyncApp) -> gpui::Result<()> {
    let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
    match word {
        "wait" => {
            let time = Duration::from_secs_f32(rest.parse()?);
            cx.background_executor().timer(time).await;
        }
        "go" => window.update(cx, |this, _, cx| {
            let sections = [
                "Overview",
                "Plans",
                "Jobs",
                "Snapshots",
                "Repositories",
                "Settings",
                "Set up",
            ];
            if let Some(section) = sections.into_iter().find(|it| *it == rest) {
                this.go(section, cx);
            }
        })?,
        "size" => window.update(cx, |_, _, cx| {
            if let Ok(size) = rest.parse() {
                let _ = crate::look::choose(size, cx);
            }
        })?,
        "search" => window.update(cx, |this, _, cx| {
            let field = this.search.read(cx).field.clone();
            field.update(cx, |field, cx| field.set_value(rest, cx));
            this.search.update(cx, |search, cx| search.search(rest, cx));
        })?,
        "channel" => window.update(cx, |this, _, cx| {
            if let Some(settings) = &this.settings {
                let channel = xb_proto::Channel {
                    kind: xb_proto::ChannelKind::Email,
                    ..Default::default()
                };
                settings.update(cx, |it, cx| it.change(channel, true, cx));
            }
        })?,
        "job" => window.update(cx, |this, _, cx| {
            let model = this.model.read(cx);
            let newest = model.jobs.keys().next_back().copied();
            if let Some(job) = newest {
                this.show_job(job, cx);
            }
        })?,
        "file" => window.update(cx, |this, _, cx| {
            if let (Some((browser, _)), Ok(row)) = (&this.browser, rest.parse()) {
                browser.update(cx, |browser, cx| browser.click(row, cx));
            }
        })?,
        "restore" => window.update(cx, |this, _, cx| {
            if let Some((browser, _)) = &this.browser {
                browser.update(cx, |browser, cx| browser.restore(rest == "archive", cx));
            }
        })?,
        "storage" => window.update(cx, |this, _, cx| {
            use crate::storage::Task;
            let model = this.model.read(cx);
            let Some(name) = model.repositories.first().map(|it| it.name.clone()) else {
                return;
            };
            let task = match rest {
                "add" => Task::Add,
                "key" => Task::AddKey(name),
                "kit" => Task::Kit(name),
                "prune" => Task::Prune(name),
                "replicate" => Task::Replicate(Some(name)),
                _ => return,
            };
            this.manage(task, cx);
        })?,
        "guide" => window.update(cx, |this, _, cx| {
            if let Some((guide, _)) = &this.guide {
                guide.update(cx, |guide, cx| guide.drive(rest, cx));
            }
        })?,
        "place" => window.update(cx, |this, _, cx| {
            if let Some((restorer, _)) = &this.restorer {
                restorer.update(cx, |it, cx| it.choose_original(cx));
            }
        })?,
        "edit" => window.update(cx, |this, _, cx| this.edit_plan(rest, cx))?,
        "save" => window.update(cx, |this, _, cx| {
            if let Some((editor, _)) = &this.editor {
                editor.update(cx, |editor, cx| editor.save(cx));
            }
        })?,
        "tab" => window.update(cx, |this, _, cx| {
            let tab = crate::form::TABS.into_iter();
            let tab = tab.into_iter().find(|it| format!("{it:?}") == rest);
            if let (Some((editor, _)), Some(tab)) = (&this.editor, tab) {
                editor.update(cx, |editor, cx| editor.show(tab, cx));
            }
        })?,
        "keys" => gpui::AnyWindowHandle::from(window).update(cx, |_, window, cx| {
            for key in rest.split(' ') {
                if let Ok(key) = gpui::Keystroke::parse(key) {
                    window.dispatch_keystroke(key, cx);
                }
            }
        })?,
        "shot" => {
            // Without a hold on the view, which draws itself.
            let window = gpui::AnyWindowHandle::from(window);
            let image = window.update(cx, |_, window, cx| {
                window.draw(cx).clear(cx);
                window.render_to_image()
            })??;
            image.save(Path::new(rest))?;
        }
        _ => eprintln!("no command {line}"),
    }
    Ok(())
}
