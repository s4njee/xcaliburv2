//! SQLite databases: their tables and views, and the first rows of one. Opened read-only with
//! `query_only` and `trusted_schema = OFF` (a view can't call functions with side effects), and
//! every query is interrupted after a time budget, so a huge table or a hostile view can't hang
//! the preview.

use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, InterruptHandle, OpenFlags};
use xx_core::cloud;

/// Time for all row counts together; tables left uncounted show no count.
const COUNT_BUDGET: Duration = Duration::from_millis(500);
/// Time for reading one table's rows.
const ROWS_BUDGET: Duration = Duration::from_secs(2);
/// Characters shown of a text value.
const CELL_CHARS: usize = 200;
/// Tables listed.
const MAX_TABLES: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub name: String,
    pub view: bool,
    pub columns: Vec<String>,
    /// `None` when counting took too long.
    pub rows: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Database {
    pub tables: Vec<Table>,
    /// The database is in WAL mode, or another program has it open.
    pub journal: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rows {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// There are more rows than were read.
    pub more: bool,
}

/// Interrupts a connection's running statement after `budget`, unless dropped first.
struct Deadline(Option<mpsc::Sender<()>>);

impl Deadline {
    fn new(handle: InterruptHandle, budget: Duration) -> Self {
        let (tx, rx) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            if rx.recv_timeout(budget) == Err(mpsc::RecvTimeoutError::Timeout) {
                handle.interrupt();
            }
        });
        Deadline(Some(tx))
    }
}

impl Drop for Deadline {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(());
        }
    }
}

fn connect(path: &Path) -> Result<Connection, String> {
    cloud::local(path).map_err(|e| e.to_string())?;
    // Not a database at all: say so rather than SQLite's "file is not a database" later.
    let mut head = [0u8; 16];
    use std::io::Read;
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut head))
        .map_err(|e| e.to_string())?;
    if &head != b"SQLite format 3\0" {
        return Err("Not an SQLite database".into());
    }
    #[cfg(windows)]
    for suffix in ["-wal", "-shm", "-journal"] {
        // Read-only SQLite can still open these itself. Windows has no thread-level
        // no-download policy to pass on to those opens.
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        let sidecar = Path::new(&sidecar);
        if cloud::online_only(sidecar) {
            let name = sidecar.file_name().unwrap_or(sidecar.as_os_str());
            return Err(format!(
                "{} is online only. Download it before previewing this database.",
                name.to_string_lossy()
            ));
        }
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| e.to_string())?;
    conn.pragma_update(None, "query_only", true)
        .map_err(|e| e.to_string())?;
    conn.pragma_update(None, "trusted_schema", false)
        .map_err(|e| e.to_string())?;
    Ok(conn)
}

/// `name` as an SQL identifier.
fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// The tables and views in the database at `path`, with their columns and row counts.
pub fn open(path: &Path) -> Result<Database, String> {
    let _local = cloud::no_downloads();
    let conn = connect(path)?;
    let mut tables: Vec<Table> = {
        let mut stmt = conn
            .prepare(
                "SELECT name, type FROM sqlite_schema \
                 WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .map_err(|e| e.to_string())?;
        stmt.query_map([], |r| {
            Ok(Table {
                name: r.get(0)?,
                view: r.get::<_, String>(1)? == "view",
                columns: Vec::new(),
                rows: None,
            })
        })
        .map_err(|e| e.to_string())?
        .take(MAX_TABLES)
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?
    };
    for t in &mut tables {
        t.columns = conn
            .prepare(&format!("PRAGMA table_info({})", quote(&t.name)))
            .and_then(|mut s| {
                s.query_map([], |r| r.get::<_, String>(1))?
                    .collect::<Result<Vec<_>, _>>()
            })
            .unwrap_or_default();
    }
    // Tables are counted, views aren't (a view can be any query).
    let start = std::time::Instant::now();
    for t in tables.iter_mut().filter(|t| !t.view) {
        let Some(left) = COUNT_BUDGET.checked_sub(start.elapsed()) else {
            break;
        };
        let _deadline = Deadline::new(conn.get_interrupt_handle(), left);
        t.rows = conn
            .query_row(
                &format!("SELECT count(*) FROM {}", quote(&t.name)),
                [],
                |r| r.get::<_, i64>(0),
            )
            .ok()
            .map(|n| n.max(0) as u64);
    }
    let journal: Option<String> = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0)).ok();
    Ok(Database { tables, journal })
}

/// The first `limit` rows of `table`.
pub fn rows(path: &Path, table: &str, limit: usize) -> Result<Rows, String> {
    let _local = cloud::no_downloads();
    let conn = connect(path)?;
    let _deadline = Deadline::new(conn.get_interrupt_handle(), ROWS_BUDGET);
    let mut stmt = conn
        .prepare(&format!("SELECT * FROM {} LIMIT ?1", quote(table)))
        .map_err(|e| e.to_string())?;
    let columns: Vec<String> = stmt.column_names().map(str::to_owned).collect();
    let n = columns.len();
    let mut query = stmt.query([limit as i64 + 1]).map_err(|e| e.to_string())?;
    let mut out = Rows {
        columns,
        ..Rows::default()
    };
    while let Some(row) = query.next().map_err(|e| e.to_string())? {
        if out.rows.len() == limit {
            out.more = true;
            break;
        }
        out.rows.push(
            (0..n)
                .map(|i| row.get_ref(i).map(cell).unwrap_or_default())
                .collect(),
        );
    }
    Ok(out)
}

/// A value as one line of text.
fn cell(v: ValueRef<'_>) -> String {
    match v {
        ValueRef::Null => "NULL".into(),
        ValueRef::Integer(i) => i.to_string(),
        ValueRef::Real(f) => f.to_string(),
        ValueRef::Text(t) => {
            let s = String::from_utf8_lossy(t);
            let mut out: String = s
                .chars()
                .take(CELL_CHARS)
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            if s.chars().nth(CELL_CHARS).is_some() {
                out.push('…');
            }
            out
        }
        ValueRef::Blob(b) => format!(
            "‹{} byte{} blob›",
            b.len(),
            if b.len() == 1 { "" } else { "s" }
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(path: &Path) {
        let c = Connection::open(path).unwrap();
        c.execute_batch(
            "CREATE TABLE \"odd \"\"name\" (id INTEGER PRIMARY KEY, title TEXT, data BLOB, score REAL);
             INSERT INTO \"odd \"\"name\" VALUES (1, 'first\nline', x'0102', 1.5);
             INSERT INTO \"odd \"\"name\" VALUES (2, NULL, NULL, NULL);
             INSERT INTO \"odd \"\"name\" VALUES (3, 'third', NULL, 2);
             CREATE TABLE empty (a);
             CREATE VIEW titles AS SELECT title FROM \"odd \"\"name\";",
        )
        .unwrap();
    }

    #[test]
    fn tables_columns_counts_and_rows() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("t.sqlite");
        sample(&path);
        let before = std::fs::read(&path).unwrap();
        let db = open(&path).unwrap();
        let names: Vec<_> = db.tables.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["empty", "odd \"name", "titles"]);
        let odd = &db.tables[1];
        assert_eq!(odd.columns, ["id", "title", "data", "score"]);
        assert_eq!(odd.rows, Some(3));
        assert_eq!(db.tables[0].rows, Some(0));
        assert!(db.tables[2].view);
        assert_eq!(db.tables[2].rows, None, "views aren't counted");

        let r = rows(&path, "odd \"name", 2).unwrap();
        assert_eq!(r.columns, ["id", "title", "data", "score"]);
        assert_eq!(
            r.rows,
            [
                vec!["1", "first line", "‹2 bytes blob›", "1.5"],
                vec!["2", "NULL", "NULL", "NULL"],
            ]
        );
        assert!(r.more);
        let all = rows(&path, "odd \"name", 10).unwrap();
        assert_eq!(all.rows.len(), 3);
        assert!(!all.more);
        assert_eq!(rows(&path, "titles", 10).unwrap().rows.len(), 3);
        // Reading never changes the file.
        assert_eq!(std::fs::read(&path).unwrap(), before);
        // A table that isn't there is an error, not a panic.
        assert!(rows(&path, "missing", 10).is_err());
    }

    #[test]
    fn refuses_what_isnt_sqlite() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("t.sqlite");
        std::fs::write(&path, b"hello, this is not a database at all").unwrap();
        assert_eq!(open(&path).unwrap_err(), "Not an SQLite database");
        std::fs::write(&path, b"short").unwrap();
        assert!(open(&path).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn preview_leaves_an_online_only_cloud_wal_undownloaded() {
        let source = tempfile::tempdir().unwrap();
        let original = source.path().join("ledger.sqlite");
        let writer = Connection::open(&original).unwrap();
        writer
            .execute_batch(
                "PRAGMA page_size=512;
                 PRAGMA journal_mode=WAL;
                 PRAGMA wal_autocheckpoint=0;
                 CREATE TABLE ledger (name TEXT);
                 PRAGMA wal_checkpoint(TRUNCATE);
                 INSERT INTO ledger VALUES ('from WAL');",
            )
            .unwrap();
        let wal = std::fs::read(source.path().join("ledger.sqlite-wal")).unwrap();
        assert!(!wal.is_empty());
        assert_eq!(rows(&original, "ledger", 1).unwrap().rows, [["from WAL"]]);

        let root = tempfile::tempdir().unwrap();
        let cloud = xx_winapi::test_cloud::Cloud::new(root.path()).unwrap();
        let local = root.path().join("café ledger.sqlite");
        std::fs::copy(original, &local).unwrap();
        let online = cloud.file("café ledger.sqlite-wal", &wal).unwrap();
        assert!(cloud::online_only(&online));

        let summary = open(&local);
        assert_eq!(cloud.downloads(), 0, "the summary read the write-ahead log");
        let message =
            "café ledger.sqlite-wal is online only. Download it before previewing this database.";
        assert_eq!(summary.unwrap_err(), message);
        assert_eq!(rows(&local, "ledger", 1).unwrap_err(), message);
        assert_eq!((cloud.downloads(), cloud.listings()), (0, 0));
        assert!(!root.path().join("café ledger.sqlite-shm").exists());

        assert_eq!(std::fs::read(&online).unwrap(), wal);
        assert_eq!(cloud.downloads(), 1);
        assert_eq!(open(&local).unwrap().tables[0].rows, Some(1));
        assert_eq!(rows(&local, "ledger", 1).unwrap().rows, [["from WAL"]]);
    }

    /// A view that would run forever is stopped by the deadline.
    #[test]
    fn slow_queries_are_interrupted() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("t.sqlite");
        let c = Connection::open(&path).unwrap();
        c.execute_batch(
            "CREATE VIEW forever AS WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) \
             SELECT count(*) FROM n;",
        )
        .unwrap();
        drop(c);
        let t = std::time::Instant::now();
        assert!(rows(&path, "forever", 10).is_err());
        assert!(t.elapsed() < ROWS_BUDGET + Duration::from_secs(2));
    }
}
