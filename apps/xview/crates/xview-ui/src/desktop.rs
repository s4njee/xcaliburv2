//! Desktop integration is independent of the file manager's implementation.
use std::{
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use gpui::{AppContext, Context, Task, Window};

const FILE_MANAGER: &str = "org.freedesktop.FileManager1";
const OBJECT_PATH: &str = "/org/freedesktop/FileManager1";

pub fn reveal(source: &Path) -> io::Result<()> {
    let uri = url::Url::from_file_path(source)
        .map_err(|()| io::Error::new(io::ErrorKind::InvalidInput, "File path must be absolute"))?;
    if let Ok(connection) = zbus::blocking::connection::Builder::session()
        .and_then(|builder| builder.method_timeout(Duration::from_secs(2)).build())
        && connection
            .call_method(
                Some(FILE_MANAGER),
                OBJECT_PATH,
                Some(FILE_MANAGER),
                "ShowItems",
                &(vec![uri.as_str()], ""),
            )
            .is_ok()
    {
        return Ok(());
    }
    let folder = source.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "The file has no parent folder")
    })?;
    show_folder(folder)
}

fn show_folder(folder: &Path) -> io::Result<()> {
    let result = Command::new("xdg-open")
        .arg(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if result.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("xdg-open stopped ({result})")))
    }
}

/// Tells one state of a file from another.
pub type Revision = (u64, u64, u64, i64, i64, i64, i64);

pub fn revision(path: &Path) -> Option<Revision> {
    let meta = std::fs::metadata(path).ok()?;
    Some((
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
    ))
}

pub async fn source_revision(path: PathBuf, cx: &gpui::AsyncWindowContext) -> Option<Revision> {
    cx.background_executor()
        .spawn(async move { revision(&path) })
        .await
}

pub fn open_folder<T: 'static>(path: PathBuf, window: &mut Window, cx: &mut Context<T>) {
    let task = cx.background_spawn(async move { show_folder(&path) });
    let task = cx.background_spawn(async move { task.await.map_err(|error| error.to_string()) });
    warn("Could not open the folder", task, window, cx);
}

/// Ask the person which app opens the file.
pub fn open_with<T: 'static>(path: PathBuf, window: &mut Window, cx: &mut Context<T>) {
    let open = cx.background_spawn(async move { std::fs::File::open(path) });
    let task = cx.spawn(async move |_, _| {
        let file = open.await.map_err(|error| error.to_string())?;
        let request = ashpd::desktop::open_uri::OpenFileRequest::default()
            .ask(true)
            .send_file(&file)
            .await
            .map_err(|error| error.to_string())?;
        match request.response() {
            Ok(()) | Err(ashpd::Error::Response(_)) => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    });
    warn("Could not open the app chooser", task, window, cx);
}

fn warn<T: 'static>(
    title: &'static str,
    task: Task<Result<(), String>>,
    window: &mut Window,
    cx: &mut Context<T>,
) {
    cx.spawn_in(window, async move |this, cx| {
        if let Err(error) = task.await {
            let _ = this.update_in(cx, |_, window, cx| {
                let level = gpui::PromptLevel::Warning;
                drop(window.prompt(level, title, Some(&error), &["OK"], cx));
            });
        }
    })
    .detach();
}
