//! Desktop entries and default applications (plan §6.2): `.desktop` parsing, the application
//! index over XDG data dirs, and the `mimeapps.list` cascade with desktop-specific lists.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::mime::MimeDb;

pub const XVIEW_DESKTOP_ID: &str = "dev.xcalibur.xview.desktop";

#[derive(Debug, Clone, PartialEq)]
pub struct DesktopEntry {
    /// Desktop file ID, e.g. `org.kde.kate.desktop`.
    pub id: String,
    pub path: PathBuf,
    pub name: String,
    pub exec: Option<String>,
    pub icon: Option<String>,
    pub terminal: bool,
    pub no_display: bool,
    pub hidden: bool,
    pub mime_types: Vec<String>,
    pub working_dir: Option<PathBuf>,
    pub try_exec: Option<String>,
}

/// Parse the `[Desktop Entry]` group. `locale` like `de_DE` picks `Name[de_DE]`, `Name[de]`.
pub fn parse_desktop_entry(
    id: &str,
    path: &Path,
    text: &str,
    locale: &str,
) -> Option<DesktopEntry> {
    let mut in_group = false;
    let mut kv: HashMap<String, String> = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            in_group = line == "[Desktop Entry]";
            continue;
        }
        if in_group && let Some((k, v)) = line.split_once('=') {
            kv.entry(k.trim().to_string())
                .or_insert_with(|| unescape(v.trim()));
        }
    }
    if kv.get("Type").map(String::as_str) != Some("Application") {
        return None;
    }
    let lang = locale.split(['.', '@']).next().unwrap_or("");
    let short = lang.split('_').next().unwrap_or("");
    let localized = |key: &str| {
        [
            format!("{key}[{lang}]"),
            format!("{key}[{short}]"),
            key.to_string(),
        ]
        .into_iter()
        .find_map(|k| kv.get(&k).filter(|v| !v.is_empty()).cloned())
    };
    let flag = |key: &str| kv.get(key).is_some_and(|v| v == "true");
    Some(DesktopEntry {
        id: id.to_string(),
        path: path.to_path_buf(),
        name: localized("Name")?,
        exec: kv.get("Exec").cloned(),
        icon: kv.get("Icon").cloned(),
        terminal: flag("Terminal"),
        no_display: flag("NoDisplay"),
        hidden: flag("Hidden"),
        mime_types: list(kv.get("MimeType").map(String::as_str).unwrap_or("")),
        working_dir: kv.get("Path").filter(|p| !p.is_empty()).map(PathBuf::from),
        try_exec: kv.get("TryExec").cloned(),
    })
}

/// Desktop-entry string unescaping (`\s \n \t \r \\`). `\;` stays for list splitting.
pub(crate) fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

pub(crate) fn list(v: &str) -> Vec<String> {
    v.split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

pub(crate) fn which(prog: &str) -> bool {
    if prog.contains('/') {
        return Path::new(prog).exists();
    }
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(prog).is_file()))
        .unwrap_or(false)
}

fn xview_exec_valid(entry: &DesktopEntry) -> bool {
    let Some(args) = entry.exec.as_deref().and_then(crate::launch::tokenize) else {
        return false;
    };
    !entry.terminal
        && args.iter().any(|arg| arg == "%F")
        && args
            .first()
            .is_some_and(|program| executable(&program.replace("%%", "%")))
}

fn executable(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let executable = |path: &Path| {
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        executable(Path::new(program))
    } else {
        std::env::var_os("PATH").is_some_and(|paths| {
            std::env::split_paths(&paths).any(|dir| executable(&dir.join(program)))
        })
    }
}

#[derive(Default)]
struct MimeApps {
    defaults: HashMap<String, Vec<String>>,
    added: HashMap<String, Vec<String>>,
    removed: HashMap<String, HashSet<String>>,
}

impl MimeApps {
    /// Earlier files take precedence (defaults: first file that names a usable app wins; added
    /// associations accumulate; removals apply to lower-precedence files only, which we
    /// approximate by applying them globally to "added" and MimeType= candidates).
    fn read(&mut self, path: &Path) {
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let mut group = "";
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') || line.is_empty() {
                continue;
            }
            if line.starts_with('[') {
                group = match line {
                    "[Default Applications]" => "d",
                    "[Added Associations]" => "a",
                    "[Removed Associations]" => "r",
                    _ => "",
                };
                continue;
            }
            let Some((mime, apps)) = line.split_once('=') else {
                continue;
            };
            let apps = list(apps);
            match group {
                "d" => self.defaults.entry(mime.into()).or_default().extend(apps),
                "a" => self.added.entry(mime.into()).or_default().extend(apps),
                "r" => self.removed.entry(mime.into()).or_default().extend(apps),
                _ => {}
            }
        }
    }
}

pub struct AppIndex {
    apps: HashMap<String, DesktopEntry>,
    /// MimeType= associations in directory precedence order (like mimeinfo.cache).
    by_mime: HashMap<String, Vec<String>>,
    mimeapps: MimeApps,
}

impl AppIndex {
    pub fn load() -> Self {
        let locale = std::env::var("LC_MESSAGES")
            .or_else(|_| std::env::var("LANG"))
            .unwrap_or_default();
        let app_dirs: Vec<PathBuf> = crate::xdg::data_search_path()
            .into_iter()
            .map(|d| d.join("applications"))
            .collect();
        let mut lists = Vec::new();
        let desktops = crate::xdg::current_desktops();
        for dir in std::iter::once(crate::xdg::config_home()).chain(crate::xdg::config_dirs()) {
            for d in &desktops {
                lists.push(dir.join(format!("{d}-mimeapps.list")));
            }
            lists.push(dir.join("mimeapps.list"));
        }
        for dir in &app_dirs {
            for d in &desktops {
                lists.push(dir.join(format!("{d}-mimeapps.list")));
            }
            lists.push(dir.join("mimeapps.list"));
        }
        Self::load_from(&app_dirs, &lists, &locale)
    }

    pub fn load_from(app_dirs: &[PathBuf], mimeapps_lists: &[PathBuf], locale: &str) -> Self {
        let mut apps: HashMap<String, DesktopEntry> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        for dir in app_dirs {
            walk(dir, dir, &mut |id, path| {
                if apps.contains_key(&id) {
                    return; // shadowed by a higher-precedence directory
                }
                let Ok(text) = std::fs::read_to_string(path) else {
                    return;
                };
                if let Some(e) = parse_desktop_entry(&id, path, &text, locale) {
                    order.push(id.clone());
                    apps.insert(id, e);
                }
            });
        }
        let mut by_mime: HashMap<String, Vec<String>> = HashMap::new();
        for id in &order {
            let e = &apps[id];
            if e.hidden {
                continue;
            }
            for m in &e.mime_types {
                by_mime.entry(m.clone()).or_default().push(id.clone());
            }
        }
        let mut mimeapps = MimeApps::default();
        for l in mimeapps_lists {
            mimeapps.read(l);
        }
        Self {
            apps,
            by_mime,
            mimeapps,
        }
    }

    /// Every app that can open files, by name: launchable (an `Exec=`), not hidden or
    /// NoDisplay. For "Open with ▸ Other Application…" (B11).
    pub fn all(&self) -> Vec<&DesktopEntry> {
        let mut apps: Vec<&DesktopEntry> = self
            .apps
            .values()
            .filter(|a| a.exec.is_some() && !a.hidden && !a.no_display)
            .collect();
        apps.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        });
        apps
    }

    pub fn get(&self, id: &str) -> Option<&DesktopEntry> {
        self.apps.get(id)
    }

    pub fn usable(&self, id: &str) -> Option<&DesktopEntry> {
        self.apps
            .get(id)
            .filter(|e| !e.hidden && e.exec.is_some())
            .filter(|e| e.try_exec.as_deref().is_none_or(which))
            .filter(|e| e.id != XVIEW_DESKTOP_ID || xview_exec_valid(e))
    }

    /// xview's explicit handoff entry. It accepts the entire selection in one invocation.
    pub fn xview(&self) -> Option<&DesktopEntry> {
        self.usable(XVIEW_DESKTOP_ID)
            .filter(|entry| !entry.no_display)
    }

    /// The default app for `mime`, walking the subclass ancestry (so `application/toml` falls
    /// back to `text/plain`'s default).
    pub fn default_for(&self, db: &MimeDb, mime: &str) -> Option<&DesktopEntry> {
        for m in db.ancestry(mime) {
            if let Some(ids) = self.mimeapps.defaults.get(&m)
                && let Some(e) = ids.iter().find_map(|id| self.usable(id))
            {
                return Some(e);
            }
            // xview opts in to file associations through an explicit desktop preference.
            if let Some(e) = self
                .candidates_exact(&m)
                .into_iter()
                .find(|e| e.id != XVIEW_DESKTOP_ID)
            {
                return Some(e);
            }
        }
        None
    }

    fn candidates_exact(&self, mime: &str) -> Vec<&DesktopEntry> {
        let removed = self.mimeapps.removed.get(mime);
        let mut seen = HashSet::new();
        self.mimeapps
            .added
            .get(mime)
            .into_iter()
            .flatten()
            .chain(self.by_mime.get(mime).into_iter().flatten())
            .filter(|id| removed.is_none_or(|r| !r.contains(*id)))
            .filter(|id| seen.insert((*id).clone()))
            .filter_map(|id| self.usable(id))
            .collect()
    }

    /// "Open with" list: default first, then every app associated with `mime` or an ancestor
    /// (except the octet-stream catch-all), de-duplicated.
    pub fn apps_for(&self, db: &MimeDb, mime: &str) -> Vec<&DesktopEntry> {
        let mut ids: Vec<String> = Vec::new();
        if let Some(d) = self.default_for(db, mime) {
            ids.push(d.id.clone());
        }
        for m in db.ancestry(mime) {
            if m == crate::mime::OCTET_STREAM {
                continue;
            }
            for e in self.candidates_exact(&m) {
                if !ids.contains(&e.id) {
                    ids.push(e.id.clone());
                }
            }
        }
        ids.iter().filter_map(|id| self.apps.get(id)).collect()
    }
}

fn walk(root: &Path, dir: &Path, f: &mut dyn FnMut(String, &Path)) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    items.sort();
    for p in items {
        if p.is_dir() {
            walk(root, &p, f);
        } else if p.extension().is_some_and(|e| e == "desktop") {
            let rel = p.strip_prefix(root).unwrap_or(&p);
            let id = rel.to_string_lossy().replace('/', "-");
            f(id, &p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, body: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(name), body).unwrap();
    }

    #[test]
    fn xview_is_available_without_becoming_an_implicit_default() {
        let root = tempfile::tempdir().unwrap();
        let apps = root.path().join("applications");
        let conf = root.path().join("mimeapps.list");
        let mime_db = MimeDb::load();
        let template = "[Desktop Entry]\nType=Application\nName=xview\nExec=/usr/bin/true -- %F\nMimeType=image/png;\n";
        write(&apps, XVIEW_DESKTOP_ID, template);
        let index = AppIndex::load_from(
            std::slice::from_ref(&apps),
            std::slice::from_ref(&conf),
            "C",
        );
        assert!(index.xview().is_some());
        assert_eq!(
            index.apps_for(&mime_db, "image/png")[0].id,
            XVIEW_DESKTOP_ID
        );
        assert!(index.default_for(&mime_db, "image/png").is_none());
        write(
            root.path(),
            "mimeapps.list",
            &format!("[Default Applications]\nimage/png={XVIEW_DESKTOP_ID};\n"),
        );
        let index = AppIndex::load_from(
            std::slice::from_ref(&apps),
            std::slice::from_ref(&conf),
            "C",
        );
        assert_eq!(
            index.default_for(&mime_db, "image/png").unwrap().id,
            XVIEW_DESKTOP_ID
        );
        write(
            &apps,
            XVIEW_DESKTOP_ID,
            &template.replace("/usr/bin/true", "/no-such-xview"),
        );
        let index = AppIndex::load_from(&[apps], &[conf], "C");
        assert!(index.xview().is_none());
        assert!(index.apps_for(&mime_db, "image/png").is_empty());
    }

    #[test]
    fn parse_localized_and_flags() {
        let text = "[Desktop Entry]\nType=Application\nName=Text Editor\nName[de]=Texteditor\n\
                    Exec=kate -b %U\nMimeType=text/plain;text/x-c;\nTerminal=false\n\
                    [Desktop Action new]\nName=New\nExec=other\n";
        let e = parse_desktop_entry("kate.desktop", Path::new("/x"), text, "de_DE.UTF-8").unwrap();
        assert_eq!(e.name, "Texteditor");
        assert_eq!(e.exec.as_deref(), Some("kate -b %U"));
        assert_eq!(e.mime_types, ["text/plain", "text/x-c"]);
        assert!(
            parse_desktop_entry(
                "l",
                Path::new("/x"),
                "[Desktop Entry]\nType=Link\nName=x\n",
                ""
            )
            .is_none()
        );
    }

    #[test]
    fn defaults_cascade_and_ancestry() {
        let d = tempfile::tempdir().unwrap();
        let user = d.path().join("user/applications");
        let sys = d.path().join("sys/applications");
        write(
            &sys,
            "kate.desktop",
            "[Desktop Entry]\nType=Application\nName=Kate\nExec=kate %U\nMimeType=text/plain;\n",
        );
        write(
            &sys,
            "gedit.desktop",
            "[Desktop Entry]\nType=Application\nName=Gedit\nExec=gedit %U\nMimeType=text/plain;application/toml;\n",
        );
        write(
            &sys,
            "kde-org.konsole.desktop",
            "[Desktop Entry]\nType=Application\nName=Konsole\nExec=konsole\n",
        );
        // User copy shadows the system one and hides it.
        write(
            &user,
            "gedit.desktop",
            "[Desktop Entry]\nType=Application\nName=Gedit\nExec=gedit\nHidden=true\n",
        );
        let cfg = d.path().join("cfg");
        write(
            &cfg,
            "mimeapps.list",
            "[Default Applications]\ntext/plain=missing.desktop;kate.desktop;\n",
        );

        let mime_dir = d.path().join("mime");
        write(&mime_dir, "globs2", "50:application/toml:*.toml\n");
        write(&mime_dir, "subclasses", "application/toml text/plain\n");
        let db = MimeDb::load_from([mime_dir]);

        let idx = AppIndex::load_from(&[user, sys], &[cfg.join("mimeapps.list")], "");
        assert!(
            idx.get("kde-org.konsole.desktop").is_some(),
            "subdir ids use '-'"
        );
        let names: Vec<_> = idx.all().iter().map(|e| e.name.clone()).collect();
        assert_eq!(
            names,
            ["Kate", "Konsole"],
            "by name; the hidden Gedit left out"
        );
        assert_eq!(
            idx.default_for(&db, "text/plain").unwrap().id,
            "kate.desktop"
        );
        // toml has no default of its own and gedit is hidden → falls back to text/plain.
        assert_eq!(
            idx.default_for(&db, "application/toml").unwrap().id,
            "kate.desktop"
        );
        let ids: Vec<_> = idx
            .apps_for(&db, "application/toml")
            .iter()
            .map(|e| e.id.clone())
            .collect();
        assert_eq!(ids, ["kate.desktop"]);
    }
}

/// Update a MIME default in the user's configuration. When the active desktop already has
/// an override for this type, write that entry so it continues to take precedence.
pub fn set_user_default_app(mime: &str, app_id: &str) -> std::io::Result<()> {
    let list = user_default_file(
        &crate::xdg::config_home(),
        &crate::xdg::current_desktops(),
        mime,
    );
    set_default_app(&list, mime, app_id)
}

fn user_default_file(dir: &Path, desktops: &[String], mime: &str) -> PathBuf {
    desktops
        .iter()
        .filter(|desktop| {
            desktop
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        })
        .map(|desktop| dir.join(format!("{desktop}-mimeapps.list")))
        .find(|path| {
            let mut configured = MimeApps::default();
            configured.read(path);
            configured.defaults.contains_key(mime)
        })
        .unwrap_or_else(|| dir.join("mimeapps.list"))
}

/// Make `app_id` the default for `mime` in a `mimeapps.list` (normally
/// `$XDG_CONFIG_HOME/mimeapps.list`): replaces or adds the type's line in
/// `[Default Applications]`, keeps every other line byte for byte, and writes atomically.
pub fn set_default_app(list: &Path, mime: &str, app_id: &str) -> std::io::Result<()> {
    static WRITE_DEFAULT: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = WRITE_DEFAULT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !mime.split_once('/').is_some_and(|(kind, subtype)| {
        let valid = |part: &str| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b))
        };
        valid(kind) && valid(subtype)
    }) || !app_id.ends_with(".desktop")
        || app_id.contains(['\n', '\r', '\0', ';', '='])
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Invalid MIME type or application ID",
        ));
    }
    let text = match std::fs::read_to_string(list) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    let header = lines
        .iter()
        .position(|l| l.trim() == "[Default Applications]");
    match header {
        Some(h) => {
            let end = lines[h + 1..]
                .iter()
                .position(|l| l.trim_start().starts_with('['))
                .map_or(lines.len(), |i| h + 1 + i);
            let existing = lines[h + 1..end]
                .iter()
                .position(|l| l.split_once('=').is_some_and(|(k, _)| k.trim() == mime));
            match existing {
                Some(i) => {
                    let line = &mut lines[h + 1 + i];
                    let ending = if line.ends_with("\r\n") {
                        "\r\n"
                    } else if line.ends_with('\n') {
                        "\n"
                    } else {
                        ""
                    };
                    *line = format!("{mime}={app_id};{ending}");
                }
                None => {
                    if !lines[h].ends_with('\n') {
                        lines[h].push_str(newline);
                    }
                    lines.insert(h + 1, format!("{mime}={app_id};{newline}"));
                }
            }
        }
        None => {
            if let Some(last) = lines.last_mut()
                && !last.trim().is_empty()
            {
                if !last.ends_with('\n') {
                    last.push_str(newline);
                }
                lines.push(newline.to_string());
            }
            lines.push(format!("[Default Applications]{newline}"));
            lines.push(format!("{mime}={app_id};{newline}"));
        }
    }
    let out = lines.concat();
    let dir = list.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut tmp, out.as_bytes())?;
    if let Ok(meta) = std::fs::metadata(list) {
        tmp.as_file().set_permissions(meta.permissions())?;
    }
    tmp.as_file().sync_all()?;
    tmp.persist(list).map_err(|e| e.error)?;
    std::fs::File::open(dir)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod set_default_tests {
    use super::*;

    #[test]
    fn replaces_inserts_and_creates_preserving_the_rest() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("mimeapps.list");
        std::fs::write(
            &f,
            "[Added Associations]\ntext/plain=kate.desktop;\n\n[Default Applications]\n\
             image/png=gwenview.desktop;\ntext/plain=kwrite.desktop;\n\n[Removed Associations]\nx/y=z;\n",
        )
        .unwrap();
        set_default_app(&f, "text/plain", "org.kde.kate.desktop").unwrap();
        set_default_app(&f, "video/mp4", "mpv.desktop").unwrap();
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            "[Added Associations]\ntext/plain=kate.desktop;\n\n[Default Applications]\n\
             video/mp4=mpv.desktop;\nimage/png=gwenview.desktop;\ntext/plain=org.kde.kate.desktop;\n\n\
             [Removed Associations]\nx/y=z;\n"
        );
        let fresh = d.path().join("sub/new.list");
        set_default_app(&fresh, "a/b", "c.desktop").unwrap();
        assert_eq!(
            std::fs::read_to_string(&fresh).unwrap(),
            "[Default Applications]\na/b=c.desktop;\n"
        );
    }

    #[test]
    fn preserves_unrelated_line_endings_and_rejects_invalid_fields() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("mimeapps.list");
        std::fs::write(
            &f,
            "# keep\r\n[Default Applications]\r\ntext/plain=old.desktop;\r\n# final",
        )
        .unwrap();
        set_default_app(&f, "text/plain", "new.desktop").unwrap();
        let expected = "# keep\r\n[Default Applications]\r\ntext/plain=new.desktop;\r\n# final";
        assert_eq!(std::fs::read_to_string(&f).unwrap(), expected);
        assert!(set_default_app(&f, "text/plain", "bad;new.desktop").is_err());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), expected);
    }

    #[test]
    fn updates_an_existing_desktop_override_before_the_generic_file() {
        let dir = tempfile::tempdir().unwrap();
        let kde = dir.path().join("kde-mimeapps.list");
        std::fs::write(&kde, "[Default Applications]\ntext/plain=old.desktop;\n").unwrap();
        let desks = ["plasma".to_string(), "kde".to_string()];
        assert_eq!(user_default_file(dir.path(), &desks, "text/plain"), kde);
        assert_eq!(
            user_default_file(dir.path(), &desks, "image/png"),
            dir.path().join("mimeapps.list")
        );
    }
}

/// xxplorer's desktop entry.
pub const XXPLORER_DESKTOP_ID: &str = "dev.xxplorer.Xxplorer.desktop";
/// What the default file manager opens: folders, and `smb:` and `nfs:` links. The same as
/// `scripts/install-local.sh --default`.
pub const FILE_MANAGER_TYPES: [&str; 3] = [
    crate::mime::DIRECTORY,
    "x-scheme-handler/smb",
    "x-scheme-handler/nfs",
];

/// Make xxplorer the user's default file manager (S38). Other apps then open folders with it.
pub fn make_default_file_manager() -> std::io::Result<()> {
    make_default_file_manager_in(&crate::xdg::config_home(), &crate::xdg::current_desktops())
}

fn make_default_file_manager_in(config: &Path, desktops: &[String]) -> std::io::Result<()> {
    for mime in FILE_MANAGER_TYPES {
        let list = user_default_file(config, desktops, mime);
        set_default_app(&list, mime, XXPLORER_DESKTOP_ID)?;
    }
    Ok(())
}

#[cfg(test)]
mod file_manager_tests {
    use super::*;

    #[test]
    fn xxplorer_becomes_the_default_for_folders_and_shares_only() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("mimeapps.list");
        let kde = dir.path().join("kde-mimeapps.list");
        std::fs::write(
            &plain,
            "# mine\n[Default Applications]\ntext/plain=kate.desktop;\n",
        )
        .unwrap();
        // The desktop's own list wins over the plain one, so that is where folders go.
        std::fs::write(
            &kde,
            "[Default Applications]\ninode/directory=org.kde.dolphin.desktop;\n",
        )
        .unwrap();
        make_default_file_manager_in(dir.path(), &["kde".into()]).unwrap();
        assert_eq!(
            std::fs::read_to_string(&kde).unwrap(),
            "[Default Applications]\ninode/directory=dev.xxplorer.Xxplorer.desktop;\n"
        );
        let text = std::fs::read_to_string(&plain).unwrap();
        assert!(
            text.starts_with("# mine\n[Default Applications]\n"),
            "{text}"
        );
        for line in [
            "text/plain=kate.desktop;",
            "x-scheme-handler/smb=dev.xxplorer.Xxplorer.desktop;",
            "x-scheme-handler/nfs=dev.xxplorer.Xxplorer.desktop;",
        ] {
            assert!(text.lines().any(|l| l == line), "{line} in {text}");
        }
        assert!(!text.contains("inode/directory"), "{text}");
    }
}
