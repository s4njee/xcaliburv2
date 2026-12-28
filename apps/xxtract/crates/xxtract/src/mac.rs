//! The app on a Mac: one process, which Finder hands archives and services to.

use gpui::{App, Menu, MenuItem, WindowHandle};
use xt_ui::{
    MainWindow,
    mac::{self, Request},
};

use crate::Launch;

/// How long a file or service that macOS announced at launch may take to arrive.
const REQUEST_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

fn file_paths(urls: &[String]) -> Vec<std::path::PathBuf> {
    urls.iter()
        .filter_map(|url| url::Url::parse(url).ok()?.to_file_path().ok())
        .collect()
}

pub(crate) fn run(launch: Launch) {
    let (tx, rx) = async_channel::unbounded();
    mac::prepare(tx.clone());
    let first = tx.clone();
    let app = gpui_platform::application().with_assets(xt_ui::assets::Assets);
    app.on_open_urls({
        let tx = tx.clone();
        move |urls| {
            let _ = tx.try_send(Request::Open(file_paths(&urls)));
        }
    });
    app.on_reopen(move |cx| {
        if cx.windows().is_empty() {
            let _ = tx.try_send(Request::Open(Vec::new()));
        }
        cx.activate(true);
    });
    app.run(move |cx| {
        xt_ui::init(cx);
        mac::offer_services();
        cx.set_menus([Menu::new("xxtract").items([MenuItem::action("Quit xxtract", xt_ui::Quit)])]);
        cx.on_action(|_: &xt_ui::Quit, cx| {
            for window in cx.windows() {
                if let Some(window) = window.downcast::<MainWindow>() {
                    let _ = window.update(cx, |root, window, cx| root.close(window, cx));
                }
            }
            quit_when_done(cx);
        });
        cx.on_window_closed(|cx, _| quit_when_done(cx)).detach();

        let mut browse = None;
        let started = match launch {
            Launch::Gallery => xt_ui::open_window(true, Vec::new(), cx).map(|_| ()),
            Launch::Desktop(action, paths) => {
                xt_ui::open_desktop_window(action, paths, cx).map(|_| ())
            }
            Launch::Archives(paths) if !paths.is_empty() => {
                xt_ui::open_window(false, paths, cx).map(|window| browse = Some(window))
            }
            // Finder may have started the app for a service: that is known a turn later.
            Launch::Archives(_) => {
                cx.spawn(async move |cx| {
                    if !mac::plain_launch() {
                        // What it was started for opens a window. If nothing comes, open ours.
                        cx.background_executor().timer(REQUEST_WAIT).await;
                        if !cx.update(|cx| cx.windows().is_empty()) {
                            return;
                        }
                    }
                    let _ = first.try_send(Request::Open(Vec::new()));
                })
                .detach();
                Ok(())
            }
            Launch::Help | Launch::MimeTypes => unreachable!(),
        };
        if let Err(error) = started {
            tracing::error!(%error, "could not open xxtract");
            cx.quit();
            return;
        }
        cx.spawn(async move |cx| {
            while let Ok(request) = rx.recv().await {
                cx.update(|cx| handle(request, &mut browse, cx));
            }
        })
        .detach();
        cx.activate(true);
    });
}

fn quit_when_done(cx: &mut App) {
    if cx.windows().is_empty() {
        cx.quit();
    }
}

fn handle(request: Request, browse: &mut Option<WindowHandle<MainWindow>>, cx: &mut App) {
    let opened = match request {
        Request::Open(paths) => {
            let mut paths = Some(paths);
            let reused = browse.as_ref().is_some_and(|window| {
                window
                    .update(cx, |root, window, cx| {
                        root.handoff(paths.take().unwrap_or_default(), None, window, cx);
                    })
                    .is_ok()
            });
            if reused {
                Ok(())
            } else {
                xt_ui::open_window(false, paths.unwrap_or_default(), cx)
                    .map(|window| *browse = Some(window))
            }
        }
        // The files are gone from the pasteboard: nothing to do, and maybe nothing to stay for.
        Request::Desktop(_, paths) if paths.is_empty() => {
            quit_when_done(cx);
            Ok(())
        }
        Request::Desktop(action, paths) => {
            xt_ui::open_desktop_window(action, paths, cx).map(|_| ())
        }
    };
    if let Err(error) = opened {
        tracing::error!(%error, "could not open a window");
        quit_when_done(cx);
    }
    cx.activate(true);
}

#[cfg(test)]
#[test]
fn finder_urls_become_paths() {
    assert_eq!(
        file_paths(&[
            "file:///tmp/a%20book.7z".into(),
            "https://example.com/a.zip".into()
        ]),
        [std::path::PathBuf::from("/tmp/a book.7z")]
    );
}
