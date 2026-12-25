//! Recent files and folders (plan §5 "Recents", §6.4 `recent:`, M7): read-only, from the two
//! places desktop apps record them.
//! - `~/.local/share/recently-used.xbel`, the freedesktop bookmark file GTK and many other apps
//!   write;
//! - KDE's activity manager database (`kactivitymanagerd/resources/database`), which Dolphin,
//!   Kate, Okular and other Plasma apps feed.
//!
//! Both are merged by path, newest use first. Nothing is written to either.
//!
//! Windows keeps a folder of shortcuts instead, one for each file or folder used.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use quick_xml::Reader;
use quick_xml::events::Event;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recent {
    pub path: PathBuf,
    /// When it was last opened or saved, by any app.
    pub used: SystemTime,
    /// The app that used it last, when the source says.
    pub app: Option<String>,
}

/// File entries of a `recently-used.xbel`: `file://` bookmarks only, last use taken as the
/// latest of the bookmark's and its applications' timestamps.
pub fn from_xbel(text: &str) -> Vec<Recent> {
    let mut reader = Reader::from_str(text);
    let mut out = Vec::new();
    let mut current: Option<Recent> = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                let attr = |key: &str| {
                    e.attributes()
                        .flatten()
                        .find(|a| a.key.local_name().as_ref() == key)
                        .and_then(|a| {
                            a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                .ok()
                                .map(|v| v.into_owned())
                        })
                };
                match e.name().local_name().as_ref() {
                    "bookmark" => {
                        if let Some(done) = current.take() {
                            out.push(done);
                        }
                        let path = attr("href").and_then(|href| file_path(&href));
                        let used = [attr("modified"), attr("visited"), attr("added")]
                            .into_iter()
                            .flatten()
                            .filter_map(|t| timestamp(&t))
                            .max();
                        current = path.map(|path| Recent {
                            path,
                            used: used.unwrap_or(UNIX_EPOCH),
                            app: None,
                        });
                    }
                    "application" => {
                        if let Some(recent) = &mut current
                            && let Some(when) = attr("modified").and_then(|t| timestamp(&t))
                            && when >= recent.used
                        {
                            recent.used = when;
                            recent.app = attr("name");
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::End(e)) if e.name().local_name().as_ref() == "bookmark" => {
                if let Some(done) = current.take() {
                    out.push(done);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    if let Some(done) = current {
        out.push(done);
    }
    out
}

/// Resources in KDE's activity database: local paths and `file://` URLs, last use from
/// `lastUpdate`, the app from `initiatingAgent`. The database is opened read-only. `activity`
/// asks for what was used in that one only.
pub fn from_activities(db: &Path, activity: Option<&str>) -> Vec<Recent> {
    use rusqlite::{Connection, OpenFlags};
    let Ok(conn) = Connection::open_with_flags(
        db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return Vec::new();
    };
    let query = "SELECT targettedResource, initiatingAgent, MAX(lastUpdate) \
                 FROM ResourceScoreCache WHERE ?1 IS NULL OR usedActivity IN (?1, ':global') \
                 GROUP BY targettedResource";
    let Ok(mut stmt) = conn.prepare(query) else {
        return Vec::new();
    };
    let rows = stmt.query_map([activity], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, i64>(2)?,
        ))
    });
    let Ok(rows) = rows else {
        return Vec::new();
    };
    rows.flatten()
        .filter_map(|(resource, agent, when)| {
            let path = if resource.starts_with('/') {
                PathBuf::from(resource)
            } else {
                file_path(&resource)?
            };
            Some(Recent {
                path,
                used: UNIX_EPOCH + Duration::from_secs(when.max(0) as u64),
                app: agent
                    .filter(|a| !a.is_empty() && a != ":global")
                    .map(|a| a.trim_start_matches("org.kde.").to_owned()),
            })
        })
        .collect()
}

/// The activities that all of `paths` are linked to, by id: links for every app, as Dolphin
/// makes them. The database has canonical paths.
pub fn linked_activities(data_home: &Path, paths: &[PathBuf]) -> Vec<String> {
    use rusqlite::{Connection, OpenFlags};
    let find = || {
        let conn = Connection::open_with_flags(
            data_home.join(ACTIVITIES_DB),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(Duration::from_millis(50))?;
        let mut stmt = conn.prepare(
            "SELECT usedActivity FROM ResourceLink \
             WHERE targettedResource = ?1 AND initiatingAgent = ':global'",
        )?;
        let mut common: Option<Vec<String>> = None;
        for path in paths {
            let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
            // A name that isn't text can't be linked.
            let Some(path) = path.to_str() else {
                return Ok(Vec::new());
            };
            let of_this: Vec<String> =
                (stmt.query_map([path], |row| row.get(0))?).collect::<rusqlite::Result<_>>()?;
            let common = common.get_or_insert_with(|| of_this.clone());
            common.retain(|id| of_this.contains(id));
            if common.is_empty() {
                break;
            }
        }
        Ok(common.unwrap_or_default())
    };
    // No database, or an older one: nothing is linked.
    find().unwrap_or_else(|_: rusqlite::Error| Vec::new())
}

/// Merge lists by path, keeping the latest use, newest first.
pub fn merge(lists: impl IntoIterator<Item = Vec<Recent>>) -> Vec<Recent> {
    let mut by_path: HashMap<PathBuf, Recent> = HashMap::new();
    for recent in lists.into_iter().flatten() {
        match by_path.get(&recent.path) {
            Some(have) if have.used >= recent.used => {}
            _ => {
                by_path.insert(recent.path.clone(), recent);
            }
        }
    }
    let mut all: Vec<Recent> = by_path.into_values().collect();
    all.sort_by(|a, b| b.used.cmp(&a.used).then_with(|| a.path.cmp(&b.path)));
    all
}

/// The activity manager's database, under the data home.
const ACTIVITIES_DB: &str = "kactivitymanagerd/resources/database";

/// Everything recorded, from the standard locations under `data_home`. With an `activity`,
/// without what was used in other activities only (B25). GTK's apps don't say in which one a
/// file was used, so what no activity knows stays.
pub fn all(data_home: &Path, activity: Option<&str>) -> Vec<Recent> {
    let xbel = std::fs::read_to_string(data_home.join("recently-used.xbel"))
        .map(|text| from_xbel(&text))
        .unwrap_or_default();
    let db = data_home.join(ACTIVITIES_DB);
    let kde = from_activities(&db, activity);
    let mut xbel = xbel;
    if activity.is_some() {
        let here: HashSet<&Path> = kde.iter().map(|recent| &*recent.path).collect();
        let elsewhere: HashSet<PathBuf> = (from_activities(&db, None).into_iter())
            .map(|recent| recent.path)
            .filter(|path| !here.contains(&**path))
            .collect();
        xbel.retain(|recent| !elsewhere.contains(&recent.path));
    }
    merge([xbel, kde])
}

/// What Windows' own list has, or nothing if it is turned off there.
#[cfg(windows)]
pub fn all_windows() -> Vec<Recent> {
    use xx_winapi::known_folders::{KnownFolder, keeps_recent};
    let folder = KnownFolder::Recent.path().ok();
    folder
        .filter(|_| keeps_recent())
        .map_or_else(Vec::new, |folder| from_shortcuts(&folder))
}

/// Where the newest shortcuts in `folder` lead. A shortcut is written again with each use, so its
/// date is that of the last one. No item is looked at: some are on computers that are off.
#[cfg(windows)]
pub fn from_shortcuts(folder: &Path) -> Vec<Recent> {
    /// More than any view shows.
    const NEWEST: usize = 600;
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut links: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|entry| {
            let name = PathBuf::from(entry.file_name());
            (name.extension()).is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"))
        })
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    links.sort_by(|a, b| b.cmp(a));
    links.truncate(NEWEST);
    let (dates, files): (Vec<_>, Vec<_>) = links.into_iter().unzip();
    let targets = xx_winapi::shortcut::targets(&files).unwrap_or_default();
    let recent = (dates.into_iter().zip(targets))
        .filter_map(|(used, target)| Some((used, target?)))
        // Nobody can tell later that this was a folder without asking the other computer.
        .filter(|(_, target)| !target.directory || !xx_winapi::volumes::is_remote(&target.path))
        .map(|(used, target)| Recent {
            path: target.path,
            used,
            app: None,
        });
    merge([recent.collect()])
}

/// Recent files that still exist, newest first, at most `limit`.
pub fn files(recents: &[Recent], limit: usize) -> Vec<Recent> {
    files_or(recents, limit, |_| false)
}

/// [`files`], also keeping those `unreachable` says are where they can't be looked at now: on
/// a share that isn't mounted (share backlog N15). Those are left unread.
pub fn files_or(
    recents: &[Recent],
    limit: usize,
    unreachable: impl Fn(&Path) -> bool,
) -> Vec<Recent> {
    recents
        .iter()
        .filter(|r| unreachable(&r.path) || std::fs::metadata(&r.path).is_ok_and(|m| m.is_file()))
        .take(limit)
        .cloned()
        .collect()
}

/// Recent folders that still exist: folders recorded themselves (Dolphin records visits) and
/// the folders of recent files, each at its latest use, newest first.
pub fn folders(recents: &[Recent], home: &Path, limit: usize) -> Vec<Recent> {
    let mut found: Vec<Recent> = Vec::new();
    for recent in recents {
        let folder = match std::fs::metadata(&recent.path) {
            Ok(meta) if meta.is_dir() => recent.path.clone(),
            Ok(_) => match recent.path.parent() {
                Some(parent) => parent.to_owned(),
                None => continue,
            },
            Err(_) => continue,
        };
        if folder == home || found.iter().any(|have| have.path == folder) {
            continue;
        }
        found.push(Recent {
            path: folder,
            used: recent.used,
            app: recent.app.clone(),
        });
        if found.len() == limit {
            break;
        }
    }
    found
}

fn file_path(href: &str) -> Option<PathBuf> {
    url::Url::parse(href)
        .ok()
        .filter(|u| u.scheme() == "file")?
        .to_file_path()
        .ok()
}

fn timestamp(text: &str) -> Option<SystemTime> {
    let ts: jiff::Timestamp = text.parse().ok()?;
    Some(SystemTime::from(ts))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const XBEL: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xbel version="1.0" xmlns:bookmark="http://www.freedesktop.org/standards/desktop-bookmarks" xmlns:mime="http://www.freedesktop.org/standards/shared-mime-info">
  <bookmark href="file:///home/u/report%20q3.pdf" added="2026-11-01T10:00:00Z" modified="2026-11-01T10:00:00Z" visited="2026-11-01T10:00:00Z">
    <info><metadata owner="http://freedesktop.org">
      <mime:mime-type type="application/pdf"/>
      <bookmark:applications>
        <bookmark:application name="Okular" exec="okular %u" modified="2026-11-30T09:00:00Z" count="3"/>
        <bookmark:application name="firefox" exec="firefox %u" modified="2026-11-02T09:00:00Z" count="1"/>
      </bookmark:applications>
    </metadata></info>
  </bookmark>
  <bookmark href="https://example.com/page" added="2026-11-01T10:00:00Z" modified="2026-11-01T10:00:00Z" visited="2026-11-01T10:00:00Z"/>
  <bookmark href="file:///home/u/notes.txt" added="2026-10-01T10:00:00Z" modified="2026-10-02T10:00:00Z" visited="2026-10-01T10:00:00Z"/>
</xbel>"#;

    fn at(text: &str) -> SystemTime {
        timestamp(text).unwrap()
    }

    #[test]
    fn xbel_files_with_their_latest_use() {
        let list = from_xbel(XBEL);
        assert_eq!(list.len(), 2, "the https bookmark is not a file");
        assert_eq!(list[0].path, PathBuf::from("/home/u/report q3.pdf"));
        assert_eq!(list[0].used, at("2026-11-30T09:00:00Z"));
        assert_eq!(list[0].app.as_deref(), Some("Okular"));
        assert_eq!(list[1].path, PathBuf::from("/home/u/notes.txt"));
        assert_eq!(list[1].used, at("2026-10-02T10:00:00Z"));
        assert!(from_xbel("not xml at all").is_empty());
    }

    /// B25: links are for every item of a selection, and a file used in another activity only
    /// goes from Recents even if GTK's list has it too.
    #[test]
    fn activities_have_their_links_and_their_recent_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (a, b) = (root.join("a.txt"), root.join("it's b.txt"));
        std::fs::write(&a, "").unwrap();
        std::fs::write(&b, "").unwrap();
        std::os::unix::fs::symlink(&b, root.join("to-b")).unwrap();
        assert!(linked_activities(&root, std::slice::from_ref(&a)).is_empty());
        std::fs::create_dir_all(root.join(ACTIVITIES_DB).parent().unwrap()).unwrap();
        let conn = rusqlite::Connection::open(root.join(ACTIVITIES_DB)).unwrap();
        conn.execute_batch(
            "CREATE TABLE ResourceLink (usedActivity TEXT, initiatingAgent TEXT, \
             targettedResource TEXT);
             CREATE TABLE ResourceScoreCache (usedActivity TEXT, initiatingAgent TEXT, \
             targettedResource TEXT, lastUpdate INTEGER);",
        )
        .unwrap();
        for (activity, agent, path) in [
            ("home", ":global", &a),
            ("work", ":global", &a),
            ("work", ":global", &b),
            ("home", "org.kde.gwenview", &b),
        ] {
            let row = (activity, agent, path.to_str().unwrap());
            conn.execute("INSERT INTO ResourceLink VALUES (?1, ?2, ?3)", row)
                .unwrap();
        }
        let linked = |paths: &[PathBuf]| linked_activities(&root, paths);
        assert_eq!(linked(&[a.clone(), b.clone()]), ["work"]);
        assert_eq!(linked(&[root.join("to-b")]), ["work"], "the link's file");
        assert!(linked(&[a.clone(), root.join("gone")]).is_empty());

        for (activity, path) in [("home", &a), ("work", &b)] {
            let row = (activity, path.to_str().unwrap());
            conn.execute(
                "INSERT INTO ResourceScoreCache VALUES (?1, 'x', ?2, 5)",
                row,
            )
            .unwrap();
        }
        let mark = |name: &str| {
            format!(
                "<bookmark href=\"file://{}/{name}\" added=\"2026-11-01T10:00:00Z\"/>",
                root.display()
            )
        };
        let xbel = format!("<xbel>{}{}</xbel>", mark("it's%20b.txt"), mark("gimp.png"));
        std::fs::write(root.join("recently-used.xbel"), xbel).unwrap();
        let names = |activity| {
            let mut names: Vec<_> = (all(&root, activity).into_iter())
                .map(|recent| recent.path.file_name().unwrap().to_owned())
                .collect();
            names.sort();
            names
        };
        assert_eq!(names(None), ["a.txt", "gimp.png", "it's b.txt"]);
        assert_eq!(names(Some("home")), ["a.txt", "gimp.png"]);
        assert_eq!(names(Some("work")), ["gimp.png", "it's b.txt"]);
    }

    #[test]
    fn kde_activity_database_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("database");
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE ResourceScoreCache (usedActivity TEXT, initiatingAgent TEXT, \
                 targettedResource TEXT, scoreType INTEGER, cachedScore FLOAT, firstUpdate \
                 INTEGER, lastUpdate INTEGER, PRIMARY KEY(usedActivity, initiatingAgent, \
                 targettedResource));
                 INSERT INTO ResourceScoreCache VALUES ('a', 'org.kde.dolphin', '/home/u/Projects', 0, 1, 10, 1764500000);
                 INSERT INTO ResourceScoreCache VALUES ('a', 'org.kde.kate', 'file:///home/u/notes.txt', 0, 1, 10, 1764600000);
                 INSERT INTO ResourceScoreCache VALUES ('b', 'org.kde.kate', 'file:///home/u/notes.txt', 0, 1, 10, 1764400000);
                 INSERT INTO ResourceScoreCache VALUES ('a', ':global', 'applications:org.kde.kate', 0, 1, 10, 1764600000);",
            )
            .unwrap();
        }
        let other = from_activities(&db, Some("b"));
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].path, PathBuf::from("/home/u/notes.txt"));
        assert_eq!(
            other[0].used,
            UNIX_EPOCH + Duration::from_secs(1764400000),
            "when it was used there"
        );
        let mut list = from_activities(&db, None);
        list.sort_by(|a, b| a.path.cmp(&b.path));
        assert_eq!(list.len(), 2, "app launches aren't files");
        assert_eq!(list[0].path, PathBuf::from("/home/u/Projects"));
        assert_eq!(list[0].app.as_deref(), Some("dolphin"));
        assert_eq!(list[1].path, PathBuf::from("/home/u/notes.txt"));
        assert_eq!(
            list[1].used,
            UNIX_EPOCH + Duration::from_secs(1764600000),
            "the latest of its rows"
        );
        assert!(from_activities(&dir.path().join("missing"), None).is_empty());
    }

    #[test]
    fn merged_newest_first_without_repeats() {
        let merged = merge([
            from_xbel(XBEL),
            vec![Recent {
                path: PathBuf::from("/home/u/notes.txt"),
                used: at("2026-12-01T00:00:00Z"),
                app: Some("kate".into()),
            }],
        ]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].path, PathBuf::from("/home/u/notes.txt"));
        assert_eq!(merged[0].app.as_deref(), Some("kate"));
    }

    #[test]
    fn files_and_folders_that_still_exist() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_owned();
        std::fs::create_dir_all(home.join("docs/2026")).unwrap();
        std::fs::write(home.join("docs/a.txt"), b"a").unwrap();
        std::fs::write(home.join("b.txt"), b"b").unwrap();
        let t = |s: u64| UNIX_EPOCH + Duration::from_secs(s);
        let recents = merge([vec![
            Recent {
                path: home.join("docs/a.txt"),
                used: t(30),
                app: None,
            },
            Recent {
                path: home.join("gone.txt"),
                used: t(25),
                app: None,
            },
            Recent {
                path: home.join("docs/2026"),
                used: t(20),
                app: None,
            },
            Recent {
                path: home.join("b.txt"),
                used: t(10),
                app: None,
            },
        ]]);
        let files = files(&recents, 10);
        assert_eq!(
            files.iter().map(|r| r.path.clone()).collect::<Vec<_>>(),
            [home.join("docs/a.txt"), home.join("b.txt")]
        );
        let folders = folders(&recents, &home, 10);
        assert_eq!(
            folders.iter().map(|r| r.path.clone()).collect::<Vec<_>>(),
            [home.join("docs"), home.join("docs/2026")],
            "a file's folder, a recorded folder; home itself is left out"
        );
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn shortcuts_newest_first_and_each_place_once() {
        let folder = tempfile::tempdir().unwrap();
        let temp = tempfile::tempdir().unwrap();
        // The Shell spells names like `RUNNER~1` out, so start from the full ones.
        let there = std::fs::canonicalize(temp.path()).unwrap();
        let there = Path::new(there.to_str().unwrap().trim_start_matches(r"\\?\"));
        let at = |seconds| UNIX_EPOCH + Duration::from_secs(1_700_000_000 + seconds);
        let link = |name: &str, target: &Path, used: u64| {
            let path = folder.path().join(name);
            std::fs::write(&path, xx_winapi::shortcut::encode(target).unwrap()).unwrap();
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(at(used)).unwrap();
        };
        let (old, new) = (there.join("old.txt"), there.join("new.txt"));
        std::fs::write(&old, b"").unwrap();
        std::fs::write(&new, b"").unwrap();
        link("old.lnk", &old, 10);
        link("new.LNK", &new, 20);
        link("old (2).lnk", &old, 5);
        link("folder.lnk", there, 1);
        std::fs::write(folder.path().join("desktop.ini"), b"").unwrap();
        std::fs::write(folder.path().join("broken.lnk"), b"no").unwrap();
        let found: Vec<_> = (from_shortcuts(folder.path()).into_iter())
            .map(|recent| (recent.path, recent.used))
            .collect();
        let folder = there.to_owned();
        assert_eq!(found, [(new, at(20)), (old, at(10)), (folder, at(1))]);
    }

    #[test]
    fn the_real_list_can_be_read() {
        all_windows();
    }
}
