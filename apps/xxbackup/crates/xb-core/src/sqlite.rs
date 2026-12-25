//! What the local caches have in common. Everything in them can be made
//! again, so a database that is no good is deleted.

use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode};
use std::io;
use std::path::Path;
use std::time::Duration;

pub(crate) fn failed(error: rusqlite::Error) -> io::Error {
    io::Error::other(error)
}

/// Another process has the database. It is not broken, and deleting it
/// would take it away from under that process.
pub(crate) fn is_busy(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    )
}

/// Open the database at `path` and prepare it with `init`, which fails if it
/// has another schema.
pub(crate) fn open<T>(
    path: &Path,
    init: impl Fn(Connection) -> rusqlite::Result<T>,
) -> io::Result<T> {
    let attempt = || {
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(30))?;
        // A crash may lose recent writes.
        db.pragma_update(None, "synchronous", "OFF")?;
        // Otherwise it can plan a statement again for each new value.
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG, true)?;
        init(db)
    };
    match attempt() {
        Ok(opened) => return Ok(opened),
        Err(error) if is_busy(&error) => return Err(failed(error)),
        Err(_) => {}
    }
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match std::fs::remove_file(&name) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    attempt().map_err(failed)
}
