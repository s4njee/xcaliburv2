//! "Open with": the apps for a file, and opening it with one. Linux has desktop entries
//! (`xx_desktop::apps`), a Mac has Launch Services (`xx_sys::openers`, MAC-S2). An app's id is
//! its desktop file's name, or the path of the app.

use std::path::{Path, PathBuf};

use gpui::App;
use mkit::context_menu::MenuItem;

#[derive(Clone, Debug, PartialEq)]
pub struct Opener {
    pub id: String,
    pub name: String,
}

/// More than this in a menu helps nobody; "Other application…" has the rest.
const IN_MENU: usize = 12;

#[cfg(target_os = "linux")]
mod system {
    use super::*;

    fn opener(entry: &xx_desktop::apps::DesktopEntry) -> Opener {
        Opener {
            id: entry.id.clone(),
            name: entry.name.clone(),
        }
    }

    pub fn for_file(_: &Path, mime: &str, cx: &App) -> Vec<Opener> {
        let Some(desktop) = cx.try_global::<crate::Desktop>() else {
            return Vec::new();
        };
        let apps = desktop.apps.apps_for(&desktop.mime, mime);
        apps.into_iter().map(opener).collect()
    }

    pub fn default(_: &Path, mime: &str, cx: &App) -> Option<Opener> {
        let desktop = cx.try_global::<crate::Desktop>()?;
        desktop.apps.default_for(&desktop.mime, mime).map(opener)
    }

    pub fn all(cx: &App) -> Vec<Opener> {
        let desktop = cx.try_global::<crate::Desktop>();
        desktop.map_or_else(Vec::new, |d| d.apps.all().into_iter().map(opener).collect())
    }

    pub fn picture(app: &Opener, cx: &App) -> Option<PathBuf> {
        let desktop = cx.try_global::<crate::Desktop>()?;
        crate::app_icon(desktop.apps.get(&app.id)?, 16., cx)
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::*;

    fn opener(app: xx_sys::openers::Opener) -> Opener {
        Opener {
            id: app.path.to_string_lossy().into_owned(),
            name: app.name,
        }
    }

    pub fn for_file(file: &Path, _: &str, _: &App) -> Vec<Opener> {
        let apps = xx_sys::openers::for_file(file);
        apps.into_iter().map(opener).collect()
    }

    pub fn default(file: &Path, _: &str, _: &App) -> Option<Opener> {
        let path = xx_sys::openers::default(file)?;
        Some(opener(xx_sys::openers::Opener {
            name: xx_sys::openers::name(&path),
            path,
        }))
    }

    pub fn all(_: &App) -> Vec<Opener> {
        xx_sys::openers::all().into_iter().map(opener).collect()
    }

    pub fn picture(app: &Opener, _: &App) -> Option<PathBuf> {
        let path = Path::new(&app.id);
        kept_picture(path, 0, || xx_sys::icons::draw(path, 32))
    }
}

/// The apps Windows recommends; its own window of them ([`choose`]) has the rest.
#[cfg(windows)]
mod system {
    use super::*;
    use xx_sys::openers::Icon;

    fn opener(app: xx_sys::openers::Opener) -> Opener {
        Opener {
            id: app.id,
            name: app.name,
        }
    }

    pub fn for_file(file: &Path, mime: &str, _: &App) -> Vec<Opener> {
        if mime == xx_desktop::mime::DIRECTORY {
            return Vec::new();
        }
        let apps = xx_sys::openers::for_file(file);
        apps.into_iter().map(opener).collect()
    }

    pub fn default(file: &Path, _: &str, _: &App) -> Option<Opener> {
        xx_sys::openers::default(file).map(opener)
    }

    pub fn for_menu(file: &Path) -> (Vec<Opener>, Option<Opener>) {
        let (apps, default) = xx_sys::openers::for_menu(file);
        (apps.into_iter().map(opener).collect(), default.map(opener))
    }

    pub fn picture(app: &Opener, _: &App) -> Option<PathBuf> {
        match xx_sys::openers::icon(&app.id)? {
            Icon::File(file) => Some(file),
            Icon::Inside(file, index) => {
                kept_picture(&file, index, || xx_sys::openers::draw(&file, index, 32))
            }
        }
    }
}

/// An app's icon in a file, drawn once and again when the app changes.
#[cfg(not(target_os = "linux"))]
fn kept_picture(app: &Path, index: i32, draw: impl FnOnce() -> Option<Vec<u8>>) -> Option<PathBuf> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let changed = std::fs::metadata(app).ok()?.modified().ok()?;
    let mut hasher = DefaultHasher::new();
    (app, index, changed).hash(&mut hasher);
    let folder = xx_desktop::xdg::cache_home().join("xxplorer/app-icons");
    let file = folder.join(format!("{:016x}.png", hasher.finish()));
    if !file.exists() {
        let png = draw()?;
        std::fs::create_dir_all(&folder).ok()?;
        std::fs::write(&file, png).ok()?;
    }
    Some(file)
}

#[cfg(unix)]
pub use system::all;
pub use system::{default, for_file};

/// Open `dir` in a terminal. Not for the UI thread.
pub fn open_terminal(
    dir: &Path,
    app: xx_core::terminal::TerminalApp,
    token: Option<String>,
) -> std::io::Result<()> {
    #[cfg(unix)]
    return xx_desktop::launch::open_terminal(dir, app, token);
    #[cfg(windows)]
    {
        drop(token);
        xx_sys::windows_terminal::open(dir, app)
    }
}

/// Windows' own "How do you want to open this file?".
#[cfg(windows)]
pub fn choose(file: PathBuf, cx: &mut App, failed: impl FnOnce(String, &mut App) + 'static) {
    use gpui::AppContext;
    let task = cx.background_spawn(async move { xx_desktop::executables::choose_app(&file) });
    cx.spawn(async move |cx| {
        if let Err(error) = task.await {
            cx.update(|cx| failed(error.to_string(), cx));
        }
    })
    .detach();
}

/// The icon of Claude's or ChatGPT's app, for "Open Claude Here" and "Open ChatGPT Here".
pub fn assistant_picture(
    assistant: xx_desktop::assistants::Assistant,
    cx: &App,
) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    let id = {
        let desktop = cx.try_global::<crate::Desktop>()?;
        xx_desktop::assistants::entry(&desktop.apps, assistant)?
            .id
            .clone()
    };
    #[cfg(windows)]
    let id = String::new();
    #[cfg(target_os = "macos")]
    let id = xx_desktop::assistants::mac_bundle(assistant)?
        .to_string_lossy()
        .into_owned();
    system::picture(
        &Opener {
            id,
            name: assistant.name().into(),
        },
        cx,
    )
}

/// The apps for a file as `with:…` menu items.
pub fn menu_items(file: &Path, mime: &str, cx: &App) -> Vec<MenuItem> {
    #[cfg(windows)]
    let (apps, default, unlisted_default) = {
        if mime == xx_desktop::mime::DIRECTORY {
            return Vec::new();
        }
        let (apps, default) = system::for_menu(file);
        let unlisted_default = if default.is_none() {
            xx_sys::openers::default_name(file)
        } else {
            None
        };
        (apps, default, unlisted_default)
    };
    #[cfg(not(windows))]
    let (apps, default, unlisted_default) = (for_file(file, mime, cx), None, None);

    application_items(apps, default, unlisted_default, |app| {
        system::picture(app, cx)
    })
}

fn application_items(
    apps: Vec<Opener>,
    default: Option<Opener>,
    unlisted_default: Option<String>,
    picture: impl Fn(&Opener) -> Option<PathBuf>,
) -> Vec<MenuItem> {
    let mut seen = std::collections::HashSet::new();
    let default_id = default.as_ref().map(|app| app.id.clone());
    let mut items: Vec<_> = default
        .into_iter()
        .chain(apps)
        .filter(|app| seen.insert(app.name.clone()))
        .take(IN_MENU)
        .map(|app| {
            let label = if default_id.as_ref() == Some(&app.id) {
                format!("{} (default)", app.name)
            } else {
                app.name.clone()
            };
            let item = MenuItem::new(format!("with:{}", app.id), label);
            match picture(&app) {
                Some(picture) => item.image(picture),
                None => item,
            }
        })
        .collect();
    if let Some(name) = unlisted_default {
        items.insert(
            0,
            MenuItem::new("current-default-app", format!("{name} (default)")).disabled(true),
        );
    }
    items
}

/// Open `files` with the app `id`. `failed` hears why they couldn't be.
pub fn open(
    id: &str,
    files: Vec<PathBuf>,
    cwd: Option<PathBuf>,
    cx: &mut App,
    failed: impl FnOnce(String, &mut App) + 'static,
) {
    #[cfg(target_os = "linux")]
    {
        use gpui::AppContext;
        // Nothing here comes back with an answer: the app starts on its own.
        drop(failed);
        let entry = (cx.try_global::<crate::Desktop>()).and_then(|d| d.apps.get(id).cloned());
        let Some(entry) = entry else { return };
        cx.background_spawn(async move {
            let token = xx_sys::activation::request_token(&entry.id);
            let opts = xx_desktop::launch::Launch {
                cwd,
                activation_token: token,
                app_id: entry.id.clone(),
            };
            if let Err(error) = xx_desktop::launch::launch(&entry, &files, &opts) {
                tracing::warn!("launching {}: {error}", entry.id);
            }
        })
        .detach();
    }
    #[cfg(windows)]
    {
        use gpui::AppContext;
        drop(cwd);
        let id = id.to_owned();
        let task = cx.background_spawn(async move {
            if !id.is_empty() {
                return xx_sys::openers::open(&id, &files);
            }
            // Each with the app Windows has for it.
            (files.iter()).try_for_each(|file| xx_desktop::executables::run(file, false, None))
        });
        cx.spawn(async move |cx| {
            if let Err(error) = task.await {
                tracing::warn!("opening a file: {error}");
                cx.update(|cx| failed(error.to_string(), cx));
            }
        })
        .detach();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = cwd;
        let answer = xx_sys::openers::open(Path::new(id), &files);
        cx.spawn(async move |cx| {
            if let Ok(Err(why)) = answer.recv().await {
                cx.update(|cx| failed(why, cx));
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_app_is_first_and_shown_once() {
        let default = Opener {
            id: "reader".into(),
            name: "Reader".into(),
        };
        let alternative = Opener {
            id: "editor".into(),
            name: "Editor".into(),
        };
        let items = application_items(
            vec![alternative.clone(), default.clone()],
            Some(default),
            None,
            |_| Some(PathBuf::from("app.png")),
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].label, "Reader (default)");
        assert_eq!(items[0].id, "with:reader");
        assert!(items[0].image.is_some());
        assert_eq!(items[1].label, "Editor");

        let items = application_items(vec![alternative], None, Some("Reader".into()), |_| None);
        assert_eq!(items[0].label, "Reader (default)");
        assert!(items[0].disabled);
        assert_eq!(items[1].id, "with:editor");
    }
}
