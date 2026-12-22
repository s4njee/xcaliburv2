//! Desktop integration is independent of the file manager's implementation.
use std::{
    io,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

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
