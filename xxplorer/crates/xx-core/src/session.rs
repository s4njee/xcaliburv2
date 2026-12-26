//! Persistent window and tab layout, and each pane's selection and scroll (B19). Paths use
//! SQLite BLOBs. Legacy Unix data stays byte-exact, including NUL-delimited selections. Windows
//! uses tagged native path tokens in a separate versioned database (WIN-C01).

#[cfg(unix)]
use std::borrow::Cow;
#[cfg(unix)]
use std::ffi::OsString;
#[cfg(unix)]
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::time::Duration;

use rusqlite::{Connection, params};

pub use crate::history::PaneView;

#[derive(Clone, Debug, PartialEq)]
pub struct TabState {
    pub left: PathBuf,
    pub right: Option<PathBuf>,
    pub right_active: bool,
    pub split_ratio: f32,
    pub left_view: PaneView,
    pub right_view: PaneView,
    /// Pinned (UI-13): narrow, among the first tabs, and kept by Close other tabs.
    pub pinned: bool,
    /// A Disk Usage tab of `left`.
    pub disk_usage: bool,
}

impl TabState {
    pub fn single(path: PathBuf) -> Self {
        Self {
            left: path,
            right: None,
            right_active: false,
            split_ratio: 0.5,
            left_view: PaneView::default(),
            right_view: PaneView::default(),
            pinned: false,
            disk_usage: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowMode {
    #[default]
    Normal,
    Maximized,
    Fullscreen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub mode: WindowMode,
    /// The display `x` and `y` are counted from, where positions are per display (macOS).
    pub display: Option<u128>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowState {
    pub tabs: Vec<TabState>,
    pub active_tab: usize,
    pub geometry: Option<Geometry>,
    pub sidebar_visible: bool,
    /// What the system itself wants to know to put the window back: on macOS, its Space.
    pub native: Option<Vec<u8>>,
}

impl WindowState {
    pub fn single(path: PathBuf) -> Self {
        Self {
            tabs: vec![TabState::single(path)],
            active_tab: 0,
            geometry: None,
            sidebar_visible: true,
            native: None,
        }
    }
}

pub struct SessionStore(Connection);

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS session_window (
                 position INTEGER PRIMARY KEY, active_tab INTEGER NOT NULL,
                 sidebar_visible INTEGER NOT NULL, x INTEGER, y INTEGER, width INTEGER,
                 height INTEGER, mode INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS session_tab (
                 window_position INTEGER NOT NULL REFERENCES session_window(position),
                 position INTEGER NOT NULL, left_path BLOB NOT NULL, right_path BLOB,
                 right_active INTEGER NOT NULL, split_ratio REAL NOT NULL,
                 PRIMARY KEY (window_position, position)
             );
             CREATE TABLE IF NOT EXISTS session_pane (
                 window_position INTEGER NOT NULL, tab_position INTEGER NOT NULL,
                 side INTEGER NOT NULL, scroll REAL NOT NULL, selection BLOB NOT NULL,
                 PRIMARY KEY (window_position, tab_position, side)
             );
             CREATE TABLE IF NOT EXISTS session_native (
                 window_position INTEGER PRIMARY KEY, display BLOB, state BLOB
             );
             -- Tables of their own, so a session saved before pinning still loads unchanged.
             CREATE TABLE IF NOT EXISTS session_pinned (
                 window_position INTEGER NOT NULL, tab_position INTEGER NOT NULL,
                 PRIMARY KEY (window_position, tab_position)
             );
             CREATE TABLE IF NOT EXISTS session_disk_usage (
                 window_position INTEGER NOT NULL, tab_position INTEGER NOT NULL,
                 PRIMARY KEY (window_position, tab_position)
             );";

/// Call before another store opens the session's database at `path` for its own tables: on
/// Windows a database made without its marks is refused by [`SessionStore::open`].
pub fn prepare(path: &Path) -> anyhow::Result<()> {
    #[cfg(windows)]
    windows::prepare(path)?;
    let _ = path;
    Ok(())
}

impl SessionStore {
    /// The database's name in the state folder.
    pub const FILE: &str = if cfg!(windows) {
        "state.windows-v1.sqlite"
    } else {
        "state.sqlite"
    };

    #[cfg(unix)]
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(2))?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self(conn))
    }

    /// Open or create Windows' own database, without opening the legacy Linux basename.
    #[cfg(windows)]
    pub fn open_in(state_dir: &Path) -> anyhow::Result<Self> {
        windows::open(&state_dir.join(Self::FILE))
    }

    /// Open the database at `path`, which is [`Self::FILE`] in the state folder.
    #[cfg(windows)]
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        windows::open(path)
    }

    #[cfg(windows)]
    pub fn open_default() -> anyhow::Result<Self> {
        Self::open_in(&crate::dirs::windows::local_app_dir()?)
    }

    pub fn load(&self) -> rusqlite::Result<Vec<WindowState>> {
        let mut windows = self.0.prepare(
            "SELECT position, active_tab, sidebar_visible, x, y, width, height, mode, display,
                    state
             FROM session_window LEFT JOIN session_native ON window_position = position
             ORDER BY position",
        )?;
        let mut tabs = self.0.prepare(
            "SELECT left_path, right_path, right_active, split_ratio, position
             FROM session_tab WHERE window_position = ? ORDER BY position",
        )?;
        let mut pinned = self
            .0
            .prepare("SELECT tab_position FROM session_pinned WHERE window_position = ?")?;
        let mut disk_usage = self
            .0
            .prepare("SELECT tab_position FROM session_disk_usage WHERE window_position = ?")?;
        let mut panes = self.0.prepare(
            "SELECT side, scroll, selection FROM session_pane
             WHERE window_position = ? AND tab_position = ?",
        )?;
        let windows = windows.query_map([], |row| {
            let mode = match row.get::<_, i32>(7)? {
                1 => WindowMode::Maximized,
                2 => WindowMode::Fullscreen,
                _ => WindowMode::Normal,
            };
            let geometry = match (row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?) {
                (Some(x), Some(y), Some(width), Some(height)) if width > 0 && height > 0 => {
                    Some(Geometry {
                        x,
                        y,
                        width,
                        height,
                        mode,
                        display: (row.get::<_, Option<Vec<u8>>>(8)?)
                            .and_then(|id| id.try_into().ok())
                            .map(u128::from_be_bytes),
                    })
                }
                _ => None,
            };
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get(2)?,
                geometry,
                row.get::<_, Option<Vec<u8>>>(9)?,
            ))
        })?;
        let mut out = Vec::new();
        for window in windows {
            let (position, active_tab, sidebar_visible, geometry, native) = window?;
            let mut tabs = tabs
                .query_map([position], |row| {
                    let left = decode_path(row.get(0)?, 0)?;
                    let right = row
                        .get::<_, Option<Vec<u8>>>(1)?
                        .map(|bytes| decode_path(bytes, 1))
                        .transpose()?;
                    let right_active = right.is_some() && row.get(2)?;
                    let split_ratio = row.get::<_, f32>(3)?;
                    Ok((
                        row.get::<_, i64>(4)?,
                        TabState {
                            left,
                            right,
                            right_active,
                            split_ratio,
                            left_view: PaneView::default(),
                            right_view: PaneView::default(),
                            pinned: false,
                            disk_usage: false,
                        },
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let pinned_rows = pinned
                .query_map([position], |row| row.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let disk_usage_rows = disk_usage
                .query_map([position], |row| row.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (tab_position, tab) in &mut tabs {
                tab.disk_usage = disk_usage_rows.contains(tab_position);
                tab.pinned = pinned_rows.contains(tab_position);
            }
            for (tab_position, tab) in &mut tabs {
                let views = panes.query_map(params![position, *tab_position], |row| {
                    let view = PaneView {
                        scroll: row.get::<_, f32>(1)?.max(0.),
                        selection: decode_selection(&row.get::<_, Vec<u8>>(2)?, 2)?,
                    };
                    Ok((row.get::<_, i64>(0)?, view))
                })?;
                for view in views {
                    match view? {
                        (0, view) => tab.left_view = view,
                        (_, view) => tab.right_view = view,
                    }
                }
            }
            let tabs: Vec<TabState> = tabs.into_iter().map(|(_, tab)| tab).collect();
            if !tabs.is_empty() {
                out.push(WindowState {
                    active_tab: usize::try_from(active_tab)
                        .unwrap_or_default()
                        .min(tabs.len() - 1),
                    tabs,
                    geometry,
                    sidebar_visible,
                    native,
                });
            }
        }
        Ok(out)
    }

    /// One transaction makes the ordered workspace visible as a unit after a crash.
    pub fn save(&mut self, windows: &[WindowState]) -> rusqlite::Result<()> {
        #[cfg(unix)]
        let tx = self.0.transaction()?;
        #[cfg(windows)]
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        #[cfg(windows)]
        self::windows::verify_format(&tx)?;
        tx.execute_batch(
            "DELETE FROM session_pane; DELETE FROM session_tab; DELETE FROM session_window;
             DELETE FROM session_native;",
        )?;
        tx.execute("DELETE FROM session_pinned", [])?;
        tx.execute("DELETE FROM session_disk_usage", [])?;
        {
            let mut window_stmt = tx.prepare(
                "INSERT INTO session_window
                 (position, active_tab, sidebar_visible, x, y, width, height, mode)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )?;
            let mut tab_stmt = tx.prepare(
                "INSERT INTO session_tab
                 (window_position, position, left_path, right_path, right_active, split_ratio)
                 VALUES (?, ?, ?, ?, ?, ?)",
            )?;
            let mut pane_stmt = tx.prepare(
                "INSERT INTO session_pane (window_position, tab_position, side, scroll, selection)
                 VALUES (?, ?, ?, ?, ?)",
            )?;
            for (position, window) in windows.iter().enumerate() {
                let g = window.geometry;
                let mode = match g.map(|g| g.mode).unwrap_or_default() {
                    WindowMode::Normal => 0,
                    WindowMode::Maximized => 1,
                    WindowMode::Fullscreen => 2,
                };
                window_stmt.execute(params![
                    position as i64,
                    window.active_tab as i64,
                    window.sidebar_visible,
                    g.map(|g| g.x),
                    g.map(|g| g.y),
                    g.map(|g| g.width),
                    g.map(|g| g.height),
                    mode,
                ])?;
                let display = g.and_then(|g| g.display).map(u128::to_be_bytes);
                if display.is_some() || window.native.is_some() {
                    tx.execute(
                        "INSERT INTO session_native (window_position, display, state)
                         VALUES (?, ?, ?)",
                        params![
                            position as i64,
                            display.as_ref().map(|id| id.as_slice()),
                            window.native,
                        ],
                    )?;
                }
                for (index, tab) in window.tabs.iter().enumerate() {
                    tab_stmt.execute(params![
                        position as i64,
                        index as i64,
                        encode_path(&tab.left)?,
                        tab.right.as_deref().map(encode_path).transpose()?,
                        tab.right_active,
                        tab.split_ratio,
                    ])?;
                    if tab.pinned {
                        tx.execute(
                            "INSERT INTO session_pinned (window_position, tab_position)
                             VALUES (?, ?)",
                            params![position as i64, index as i64],
                        )?;
                    }
                    if tab.disk_usage {
                        tx.execute(
                            "INSERT INTO session_disk_usage (window_position, tab_position)
                             VALUES (?, ?)",
                            params![position as i64, index as i64],
                        )?;
                    }
                    let right = tab.right.as_ref().map(|_| &tab.right_view);
                    for (side, view) in
                        std::iter::once((0, &tab.left_view)).chain(right.map(|view| (1, view)))
                    {
                        if *view != PaneView::default() {
                            pane_stmt.execute(params![
                                position as i64,
                                index as i64,
                                side,
                                view.scroll,
                                encode_selection(&view.selection)?,
                            ])?;
                        }
                    }
                }
            }
        }
        tx.commit()
    }
}

#[cfg(unix)]
fn encode_path(path: &Path) -> rusqlite::Result<Cow<'_, [u8]>> {
    Ok(Cow::Borrowed(path.as_os_str().as_bytes()))
}

#[cfg(unix)]
fn decode_path(bytes: Vec<u8>, _: usize) -> rusqlite::Result<PathBuf> {
    Ok(OsString::from_vec(bytes).into())
}

#[cfg(unix)]
fn encode_selection(paths: &[PathBuf]) -> rusqlite::Result<Vec<u8>> {
    Ok(paths
        .iter()
        .map(|p| p.as_os_str().as_bytes())
        .collect::<Vec<_>>()
        .join(&0))
}

#[cfg(unix)]
fn decode_selection(bytes: &[u8], column: usize) -> rusqlite::Result<Vec<PathBuf>> {
    bytes
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| decode_path(p.to_vec(), column))
        .collect()
}

#[cfg(windows)]
#[path = "session_windows.rs"]
mod windows;
#[cfg(windows)]
use windows::{decode_path, decode_selection, encode_path, encode_selection};

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn round_trip_preserves_windows_order_split_and_byte_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        let weird = decode_path(b"/tmp/tab\t\n\xff".to_vec(), 0).unwrap();
        let mut first = WindowState::single("/one".into());
        first.tabs.push(TabState {
            left: weird.clone(),
            right: Some("/two".into()),
            right_active: true,
            split_ratio: 0.375,
            left_view: PaneView {
                selection: vec![weird.join("a\tb"), weird.join("c")],
                scroll: 312.5,
            },
            right_view: PaneView {
                selection: vec!["/two/x".into()],
                scroll: 0.,
            },
            pinned: false,
            disk_usage: true,
        });
        first.tabs[0].pinned = true;
        first.active_tab = 1;
        first.sidebar_visible = false;
        first.native = Some(vec![0, 1, 255]);
        first.geometry = Some(Geometry {
            x: -20,
            y: 40,
            width: 1130,
            height: 830,
            mode: WindowMode::Maximized,
            display: Some(u128::MAX - 7),
        });
        let second = WindowState::single("/three".into());
        let mut store = SessionStore::open(&path).unwrap();
        store.save(&[first.clone(), second.clone()]).unwrap();
        let mut store = SessionStore::open(&path).unwrap();
        assert_eq!(store.load().unwrap(), [first, second.clone()]);
        store.save(std::slice::from_ref(&second)).unwrap();
        assert_eq!(store.load().unwrap(), [second]);
    }
}
