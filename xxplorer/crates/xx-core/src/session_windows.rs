//! Windows adapter for the shared session schema. Never opens legacy state for recovery.

use super::{SCHEMA, SessionStore};
use crate::{path_codec, windows_path::validate_persisted_path};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, types::Type};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

const APPLICATION_ID: u32 = 0x58585053;
const FORMAT_VERSION: u32 = 1;
/// The tables of the others that keep something in this database (see [`super::prepare`]).
const QUEUES: [&str; 2] = ["session_conversion_waiting", "session_download"];

/// Make the database if there is none, and mark one as ours that has only the queues in it.
pub(super) fn prepare(path: &Path) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    if let Err(error) = std::fs::symlink_metadata(path) {
        if error.kind() != io::ErrorKind::NotFound {
            return Err(error.into());
        }
        // Initialize privately. A failure or concurrent startup must not leave an empty or
        // partly initialized database at the final name, nor replace an existing database.
        let temporary = tempfile::Builder::new()
            .prefix(".session-")
            .tempfile_in(parent)?
            .into_temp_path();
        {
            let mut conn = connect(&temporary)?;
            let tx = conn.transaction()?;
            tx.execute_batch(SCHEMA)?;
            tx.pragma_update(None, "application_id", APPLICATION_ID)?;
            tx.pragma_update(None, "user_version", FORMAT_VERSION)?;
            tx.commit()?;
            conn.close().map_err(|(_, error)| error)?;
        }
        if let Err(error) = temporary.persist_noclobber(path)
            && error.error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(error.into());
        }
        return Ok(());
    }
    if marks(path)? == Some((0, 0)) {
        adopt(path)?;
    }
    Ok(())
}

/// Until 2026-12-26 a queue that opened first made the database without the marks, and no
/// workspace was ever saved there. What isn't only the queues' is left alone.
fn adopt(path: &Path) -> anyhow::Result<()> {
    let mut conn = connect(path)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let id: u32 = tx.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let others: i64 = tx.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite\\_%' ESCAPE '\\'
         AND name NOT IN (?, ?)",
        QUEUES,
        |row| row.get(0),
    )?;
    if id != 0 || others > 0 {
        return Ok(());
    }
    tx.execute_batch(SCHEMA)?;
    tx.pragma_update(None, "application_id", APPLICATION_ID)?;
    tx.pragma_update(None, "user_version", FORMAT_VERSION)?;
    tx.commit()?;
    Ok(())
}

pub(super) fn open(path: &Path) -> anyhow::Result<SessionStore> {
    prepare(path)?;
    check_header(path)?;
    let conn = connect(path)?;
    verify_format(&conn)?;
    let store = SessionStore(conn);
    // Do not hand a writable store to an autosaver if a previous snapshot cannot be read.
    store.load()?;
    Ok(store)
}

fn connect(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    conn.busy_timeout(Duration::from_secs(2))?;
    Ok(conn)
}

fn unsupported() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_NOTADB),
        Some("Unrecognized or unsupported Windows session database".into()),
    )
}

/// The version and application of a database, or None for a file that is none. An empty file is
/// a new database.
fn marks(path: &Path) -> io::Result<Option<(u32, u32)>> {
    // SQLite's file header stores user_version at 60 and application_id at 68 (big endian).
    // Check before SQLite can try to recover a hot rollback journal in a foreign database.
    // SQLite itself still validates and recovers a recognized database when it is opened.
    let mut file = std::fs::File::open(path)?;
    if file.metadata()?.len() == 0 {
        return Ok(Some((0, 0)));
    }
    let mut header = [0; 72];
    match file.read_exact(&mut header) {
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        done => done?,
    }
    let number = |at: usize| u32::from_be_bytes([0, 1, 2, 3].map(|i| header[at + i]));
    Ok(header
        .starts_with(b"SQLite format 3\0")
        .then(|| (number(60), number(68))))
}

fn check_header(path: &Path) -> anyhow::Result<()> {
    if marks(path)? != Some((FORMAT_VERSION, APPLICATION_ID)) {
        return Err(unsupported().into());
    }
    Ok(())
}

pub(super) fn verify_format(conn: &Connection) -> rusqlite::Result<()> {
    let id: u32 = conn.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if id != APPLICATION_ID || version != FORMAT_VERSION {
        return Err(unsupported());
    }
    Ok(())
}

fn input_error(error: impl std::error::Error + Send + Sync + 'static) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(error))
}

fn stored_error(
    column: usize,
    error: impl std::error::Error + Send + Sync + 'static,
) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(column, Type::Blob, Box::new(error))
}

pub(super) fn encode_path(path: &Path) -> rusqlite::Result<Vec<u8>> {
    validate_persisted_path(path).map_err(input_error)?;
    path_codec::encode(path.as_os_str()).map_err(input_error)
}

pub(super) fn encode_selection(paths: &[PathBuf]) -> rusqlite::Result<Vec<u8>> {
    for path in paths {
        validate_persisted_path(path).map_err(input_error)?;
    }
    path_codec::encode_list(paths).map_err(input_error)
}

pub(super) fn decode_path(bytes: Vec<u8>, column: usize) -> rusqlite::Result<PathBuf> {
    let path: PathBuf = path_codec::decode(&bytes)
        .map_err(|e| stored_error(column, e))?
        .into();
    validate_persisted_path(&path).map_err(|e| stored_error(column, e))?;
    Ok(path)
}

pub(super) fn decode_selection(bytes: &[u8], column: usize) -> rusqlite::Result<Vec<PathBuf>> {
    let paths = path_codec::decode_list(bytes).map_err(|e| stored_error(column, e))?;
    for path in &paths {
        validate_persisted_path(path).map_err(|e| stored_error(column, e))?;
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Geometry, PaneView, TabState, WindowMode, WindowState};
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    #[test]
    fn session_reopens_native_ntfs_paths_and_split_selection() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let folder = root.join(OsString::from_wide(&[0x61, 0xd800, 0x2e]));
        std::fs::create_dir(&folder)?;
        let file = folder.join(OsString::from_wide(&[0x62, 0xdfff, 0x20]));
        std::fs::write(&file, b"fixture")?;
        let unc = PathBuf::from(r"\\?\UNC\unused-server\share\two");
        let mut first = WindowState::single(root);
        first.tabs.push(TabState {
            left: folder,
            right: Some(unc.clone()),
            right_active: true,
            split_ratio: 0.625,
            left_view: PaneView {
                selection: vec![file.clone()],
                scroll: 24.0,
            },
            right_view: PaneView {
                selection: vec![],
                scroll: 88.0,
            },
            pinned: true,
            disk_usage: false,
        });
        first.active_tab = 1;
        first.geometry = Some(Geometry {
            x: -7,
            y: 11,
            width: 900,
            height: 700,
            mode: WindowMode::Maximized,
            display: None,
        });
        first.sidebar_visible = false;
        let snapshot = [first, WindowState::single(unc)];
        SessionStore::open_in(tmp.path())?.save(&snapshot)?;
        let reopened = SessionStore::open_in(tmp.path())?;
        let restored = reopened.load()?;
        assert_eq!(restored, snapshot);
        let selected = &restored[0].tabs[1].left_view.selection[0];
        assert!(
            selected
                .as_os_str()
                .encode_wide()
                .eq(file.as_os_str().encode_wide())
        );
        assert_eq!(std::fs::read(selected)?, b"fixture");
        let selection: Vec<u8> = reopened.0.query_row(
            "SELECT selection FROM session_pane WHERE window_position=0 AND tab_position=1 AND side=0",
            [], |r| r.get(0)
        )?;
        assert!(selection.starts_with(b"XXL\x01\x01\0\0\0XXP\x01\x02"));
        Ok(())
    }

    #[test]
    fn legacy_and_future_databases_are_not_reinitialized() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let legacy = include_bytes!("../tests/fixtures/linux-v1/session.sqlite");
        let legacy_path = tmp.path().join("state.sqlite");
        let path = tmp.path().join("state.windows-v1.sqlite");
        std::fs::write(&legacy_path, legacy)?;
        drop(SessionStore::open_in(tmp.path())?);
        assert_eq!(std::fs::read(&legacy_path)?, legacy);
        {
            let conn = Connection::open(&path)?;
            conn.pragma_update(None, "user_version", FORMAT_VERSION + 1)?;
        }
        let future = std::fs::read(&path)?;
        assert!(SessionStore::open_in(tmp.path()).is_err());
        assert_eq!(std::fs::read(&path)?, future);
        std::fs::write(&path, legacy)?;
        assert!(SessionStore::open_in(tmp.path()).is_err());
        assert_eq!(std::fs::read(&path)?, legacy);
        Ok(())
    }

    #[test]
    fn a_database_the_queues_made_is_taken_over() -> anyhow::Result<()> {
        let state = [WindowState::single(r"C:\base".into())];
        // One of an earlier version, one whose maker was stopped at once, and none at all.
        for made in [Some(true), Some(false), None] {
            let tmp = tempfile::tempdir()?;
            let path = tmp.path().join(SessionStore::FILE);
            if let Some(filled) = made {
                std::fs::write(&path, b"")?;
                if filled {
                    Connection::open(&path)?.execute_batch(
                        "CREATE TABLE session_download (id INTEGER PRIMARY KEY AUTOINCREMENT);
                         INSERT INTO session_download VALUES (7);",
                    )?;
                }
            }
            super::super::prepare(&path)?;
            SessionStore::open(&path)?.save(&state)?;
            let store = SessionStore::open(&path)?;
            assert_eq!(store.load()?, state, "{made:?}");
            if made == Some(true) {
                let kept: i64 =
                    (store.0).query_row("SELECT id FROM session_download", [], |r| r.get(0))?;
                assert_eq!(kept, 7);
            }
        }
        Ok(())
    }

    #[test]
    fn corrupt_selection_refuses_reopen_without_rewriting() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("state.windows-v1.sqlite");
        {
            let mut store = SessionStore::open_in(tmp.path())?;
            let mut state = WindowState::single(r"C:\base".into());
            state.tabs[0]
                .left_view
                .selection
                .push(r"C:\base\child".into());
            store.save(&[state])?;
            store
                .0
                .execute("UPDATE session_pane SET selection=x'00'", [])?;
        }
        let malformed = std::fs::read(&path)?;
        assert!(SessionStore::open_in(tmp.path()).is_err());
        assert_eq!(std::fs::read(path)?, malformed);
        Ok(())
    }

    #[test]
    fn rejected_path_rolls_back_the_whole_snapshot() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut store = SessionStore::open_in(tmp.path())?;
        let initial = [WindowState::single(r"C:\old".into())];
        store.save(&initial)?;
        for path in [
            r"C:relative",
            r"\rooted",
            r"\\.\C:\dev",
            r"C:\base\name:stream",
            r"C:\base\..\elsewhere",
        ] {
            let invalid = [
                WindowState::single(r"C:\first".into()),
                WindowState::single(path.into()),
            ];
            assert!(store.save(&invalid).is_err(), "{path}");
            assert_eq!(store.load()?, initial);
        }
        Ok(())
    }
}
