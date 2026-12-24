//! What `xdis2 watch` knows of the files in its folders (backlog.md G22.3).

use super::*;
use std::os::unix::ffi::OsStrExt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    /// Not looked into yet: it may still grow.
    New,
    Added,
    Refused,
}

impl Seen {
    fn name(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Added => "added",
            Self::Refused => "refused",
        }
    }
}

/// A file as it was when it was last looked at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Watched {
    pub size: u64,
    pub mtime_ns: i64,
    /// Since when it has this size and time.
    pub since_ms: i64,
    pub seen: Seen,
    /// The settings that it was judged by.
    pub settings: String,
}

impl Store {
    pub fn watched(&self, path: &Path) -> Result<Option<Watched>> {
        self.conn
            .query_row(
                "SELECT size, mtime_ns, since_ms, seen, settings FROM watched WHERE path = ?1",
                [path.as_os_str().as_bytes()],
                |r| {
                    Ok(Watched {
                        size: r.get::<_, i64>(0)? as u64,
                        mtime_ns: r.get(1)?,
                        since_ms: r.get(2)?,
                        seen: match r.get::<_, String>(3)?.as_str() {
                            "added" => Seen::Added,
                            "refused" => Seen::Refused,
                            _ => Seen::New,
                        },
                        settings: r.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn note_watched(&mut self, path: &Path, file: &Watched) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO watched (path, size, mtime_ns, since_ms, seen, settings)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                path.as_os_str().as_bytes(),
                file.size as i64,
                file.mtime_ns,
                file.since_ms,
                file.seen.name(),
                file.settings
            ],
        )?;
        Ok(())
    }
}
