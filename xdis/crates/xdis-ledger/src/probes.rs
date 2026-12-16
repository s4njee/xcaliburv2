//! Stored `ffprobe` results and scene lists (schema V4, backlog-ffmpeg.md F1.1 and F2.2), as JSON
//! the media crate writes and reads. The ledger only checks that the file and the row's version
//! are unchanged; it never looks inside.

use std::path::Path;

use rusqlite::{params, OptionalExtension};

use crate::runs::path_blob;
use crate::{FileStamp, Ledger, Result};

impl Ledger {
    pub fn video_quality_probe(&self, identity: &str, crf: u8) -> Result<Option<String>> {
        Ok(self.conn().query_row(
            "SELECT score_json FROM video_quality_probes WHERE identity = ?1 AND crf = ?2",
            params![identity, crf], |r| r.get(0),
        ).optional()?)
    }

    pub fn store_video_quality_probe(&mut self, identity: &str, crf: u8, json: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute("INSERT OR REPLACE INTO video_quality_probes VALUES (?1, ?2, ?3)",
                params![identity, crf, json])?;
            Ok(())
        })
    }

    /// A checked chunk manifest for this source/encoder identity and span number.
    pub fn video_chunk(&self, identity: &str, chunk: u32) -> Result<Option<String>> {
        Ok(self.conn().query_row(
            "SELECT manifest_json FROM video_chunks WHERE identity = ?1 AND chunk = ?2",
            params![identity, chunk], |r| r.get(0),
        ).optional()?)
    }

    /// Record a chunk only after its encoded file is durable and fully verified.
    pub fn store_video_chunk(&mut self, identity: &str, chunk: u32, json: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute("INSERT OR REPLACE INTO video_chunks VALUES (?1, ?2, ?3)",
                params![identity, chunk, json])?;
            Ok(())
        })
    }

    /// The probe stored for `path`, if the file still has `stamp` and it was taken by probe
    /// `version`.
    pub fn probe(&self, path: &Path, stamp: FileStamp, version: u32) -> Result<Option<String>> {
        let [size, mtime, dev, ino, ctime] = stamp.to_sql();
        Ok(self
            .conn()
            .query_row(
                "SELECT probe_json FROM probes WHERE path = ?1 AND size = ?2 AND mtime_ns = ?3
                 AND dev = ?4 AND ino = ?5 AND ctime_ns = ?6 AND version = ?7",
                params![path_blob(path), size, mtime, dev, ino, ctime, version],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Stores the probe of `path`, replacing any older one.
    pub fn store_probe(&mut self, path: &Path, stamp: FileStamp, version: u32, json: &str, at: i64) -> Result<()> {
        let [size, mtime, dev, ino, ctime] = stamp.to_sql();
        self.write(|tx| {
            tx.execute(
                "INSERT OR REPLACE INTO probes (path, size, mtime_ns, dev, ino, ctime_ns, version, probe_json, probed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![path_blob(path), size, mtime, dev, ino, ctime, version, json, at],
            )?;
            Ok(())
        })
    }
}

impl Ledger {
    /// The newest scene list stored for `path` under any detector, as `(detector, frames JSON)`,
    /// if the file still has `stamp` and the list was made by scene `version`.
    pub fn scenes(&self, path: &Path, stamp: FileStamp, version: u32) -> Result<Option<(String, String)>> {
        let [size, mtime, dev, ino, ctime] = stamp.to_sql();
        Ok(self
            .conn()
            .query_row(
                "SELECT detector, frames_json FROM scenes WHERE path = ?1 AND size = ?2 AND mtime_ns = ?3
                 AND dev = ?4 AND ino = ?5 AND ctime_ns = ?6 AND version = ?7
                 ORDER BY detected_at DESC LIMIT 1",
                params![path_blob(path), size, mtime, dev, ino, ctime, version],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// The scene list stored for `path` under `detector`, if the file still has `stamp`.
    pub fn scenes_by(&self, path: &Path, stamp: FileStamp, version: u32, detector: &str) -> Result<Option<String>> {
        let [size, mtime, dev, ino, ctime] = stamp.to_sql();
        Ok(self
            .conn()
            .query_row(
                "SELECT frames_json FROM scenes WHERE path = ?1 AND detector = ?2 AND size = ?3 AND mtime_ns = ?4
                 AND dev = ?5 AND ino = ?6 AND ctime_ns = ?7 AND version = ?8",
                params![path_blob(path), detector, size, mtime, dev, ino, ctime, version],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Stores the scene list of `path` made by `detector`, replacing an older one.
    #[allow(clippy::too_many_arguments)]
    pub fn store_scenes(
        &mut self,
        path: &Path,
        stamp: FileStamp,
        version: u32,
        detector: &str,
        json: &str,
        at: i64,
    ) -> Result<()> {
        let [size, mtime, dev, ino, ctime] = stamp.to_sql();
        self.write(|tx| {
            tx.execute(
                "INSERT OR REPLACE INTO scenes (path, detector, size, mtime_ns, dev, ino, ctime_ns, version, frames_json, detected_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![path_blob(path), detector, size, mtime, dev, ino, ctime, version, json, at],
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(size: u64) -> FileStamp {
        FileStamp { size, mtime_ns: 5, dev: 1, ino: 2, ctime_ns: 6 }
    }

    #[test]
    fn v4_migrates_and_checkpoints_video_chunks_by_identity_and_index() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("xdis.db");
        let mut old = Ledger {
            conn: crate::open_database(&path, &crate::schema::MIGRATIONS[..4]).unwrap(),
            path: path.clone(),
        };
        let source = Path::new("/films/test.mkv");
        old.store_probe(source, stamp(10), 1, "{}", 1).unwrap();
        drop(old);
        let mut ledger = Ledger::open(&path).unwrap();
        assert_eq!(ledger.probe(source, stamp(10), 1).unwrap().as_deref(), Some("{}"));
        ledger.store_video_chunk("test", 2, "{\"frames\":10}").unwrap();
        ledger.store_video_chunk("test", 2, "{\"frames\":11}").unwrap();
        assert_eq!(ledger.video_chunk("test", 2).unwrap().as_deref(), Some("{\"frames\":11}"));
        assert_eq!(ledger.video_chunk("other", 2).unwrap(), None);
        assert_eq!(ledger.video_chunk("test", 1).unwrap(), None);
    }

    #[test]
    fn a_probe_is_found_only_for_the_same_file_and_version() {
        let dir = tempfile::tempdir().unwrap();
        let mut ledger = Ledger::open(&dir.path().join("xdis.db")).unwrap();
        let path = Path::new("/films/a.mkv");
        assert_eq!(ledger.probe(path, stamp(10), 1).unwrap(), None);
        ledger.store_probe(path, stamp(10), 1, "{\"a\":1}", 7).unwrap();
        assert_eq!(ledger.probe(path, stamp(10), 1).unwrap().as_deref(), Some("{\"a\":1}"));
        assert_eq!(ledger.probe(path, stamp(11), 1).unwrap(), None, "the file changed");
        assert_eq!(ledger.probe(path, stamp(10), 2).unwrap(), None, "a newer probe shape");
        ledger.store_probe(path, stamp(11), 1, "{\"a\":2}", 8).unwrap();
        assert_eq!(ledger.probe(path, stamp(11), 1).unwrap().as_deref(), Some("{\"a\":2}"));
    }

    #[test]
    fn the_newest_scene_list_for_the_same_file_wins() {
        let dir = tempfile::tempdir().unwrap();
        let mut ledger = Ledger::open(&dir.path().join("xdis.db")).unwrap();
        let path = Path::new("/films/a.mkv");
        assert_eq!(ledger.scenes(path, stamp(10), 1).unwrap(), None);
        ledger.store_scenes(path, stamp(10), 1, "t=10", "[5]", 7).unwrap();
        ledger.store_scenes(path, stamp(10), 1, "t=20", "[9]", 8).unwrap();
        assert_eq!(ledger.scenes(path, stamp(10), 1).unwrap(), Some(("t=20".into(), "[9]".into())));
        assert_eq!(ledger.scenes_by(path, stamp(10), 1, "t=10").unwrap().as_deref(), Some("[5]"));
        assert_eq!(ledger.scenes(path, stamp(11), 1).unwrap(), None, "the file changed");
    }
}
