//! shared-mime-info lookups (plan §6.2): MIME type from a file name via `globs2`, then from
//! content via `magic` when no glob matches, aliases, subclass parents, and the human comment
//! ("TOML document") from the per-type XML. Systems without that database (macOS) get the types
//! in `mime_builtin.txt`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use xx_core::entry::{self as fsmode, Entry, EntryKind};

use crate::glob;
use crate::magic::{self, Magic};
#[cfg(windows)]
use crate::windows_types::System;

pub const DIRECTORY: &str = "inode/directory";
pub const OCTET_STREAM: &str = "application/octet-stream";

/// The types used when the system has no shared-mime-info database.
const BUILTIN: &str = include_str!("mime_builtin.txt");

#[derive(Debug, Clone)]
struct Glob {
    weight: u32,
    mime: String,
    pattern: String,
    case_sensitive: bool,
}

#[derive(Default)]
pub struct MimeDb {
    /// `*.ext` globs keyed by lower-cased (or exact, if case-sensitive) extension.
    suffix: HashMap<String, Vec<Glob>>,
    /// Literal names ("Makefile").
    literal: HashMap<String, Vec<Glob>>,
    /// Everything else, matched with fnmatch.
    other: Vec<Glob>,
    aliases: HashMap<String, String>,
    parents: HashMap<String, Vec<String>>,
    /// `icons` and `generic-icons` files: mime → icon name.
    icons: HashMap<String, String>,
    generic_icons: HashMap<String, String>,
    /// Where `<media>/<sub>.xml` lives, per base dir.
    mime_dirs: Vec<PathBuf>,
    comments: Mutex<HashMap<String, Option<String>>>,
    /// Parsed on first use: most folders never need it.
    magic: OnceLock<Magic>,
    interned: Mutex<HashSet<Arc<str>>>,
    /// What a Mac or Windows says about types the built-in table doesn't have.
    #[cfg(any(target_os = "macos", windows))]
    system: Option<System>,
}

#[cfg(target_os = "macos")]
#[derive(Default)]
struct System {
    /// By extension in lower case.
    types: Mutex<HashMap<String, Option<Arc<crate::uti::SystemType>>>>,
    /// Finder's kinds, by extension and whether it's a folder.
    kinds: Mutex<HashMap<(String, bool), Option<String>>>,
}

#[cfg(target_os = "macos")]
impl System {
    fn by_extension(&self, name: &str) -> Option<Arc<crate::uti::SystemType>> {
        let extension = extension(name)?.to_lowercase();
        let mut types = self.types.lock().unwrap();
        (types.entry(extension))
            .or_insert_with_key(|extension| crate::uti::for_extension(extension).map(Arc::new))
            .clone()
    }

    fn by_mime(&self, mime: &str) -> Option<Arc<crate::uti::SystemType>> {
        let types = self.types.lock().unwrap();
        types.values().flatten().find(|t| t.mime == mime).cloned()
    }

    /// Finder's word for what `e` is; `None` where it has nothing to say but "Document".
    fn kind(&self, e: &Entry) -> Option<String> {
        if e.is_symlink {
            return Some("Alias".into());
        }
        let Some(extension) = extension(&e.display_name) else {
            // Nothing to go by but the item itself.
            let program = e.is_regular_file() && e.mode & 0o111 != 0;
            return program.then(|| crate::uti::kind(&e.path)).flatten();
        };
        if !e.is_dir && self.by_extension(&e.display_name).is_none() {
            return None;
        }
        let key = (extension.to_lowercase(), e.is_dir);
        if let Some(known) = self.kinds.lock().unwrap().get(&key) {
            return known.clone();
        }
        let kind = crate::uti::kind(&e.path);
        // Asked again for the next one if this item has just gone.
        if kind.is_some() {
            self.kinds.lock().unwrap().insert(key, kind.clone());
        }
        kind
    }
}

/// `png` of `a.png`; none for `.profile`.
#[cfg(any(target_os = "macos", windows))]
pub(crate) fn extension(name: &str) -> Option<&str> {
    let (stem, extension) = name.rsplit_once('.')?;
    (!stem.is_empty() && !extension.is_empty()).then_some(extension)
}

impl MimeDb {
    /// Load from `$XDG_DATA_HOME/mime` and each `$XDG_DATA_DIRS/mime`, or the built-in types
    /// if none of them has any.
    pub fn load() -> Self {
        Self::load_or_builtin(
            crate::xdg::data_search_path()
                .into_iter()
                .map(|d| d.join("mime")),
        )
    }

    fn load_or_builtin(dirs: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut db = Self::load_from(dirs);
        if db.suffix.is_empty() && db.literal.is_empty() && db.other.is_empty() {
            db.add_builtin();
        }
        db
    }

    fn add_builtin(&mut self) {
        for line in BUILTIN.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut fields = line.split('|');
            let mut next = || fields.next().unwrap_or_default();
            let (mime, comment, parents, icon, patterns) = (next(), next(), next(), next(), next());
            for pattern in patterns.split_whitespace() {
                self.add_glob(Glob {
                    weight: 50,
                    mime: mime.into(),
                    pattern: pattern.into(),
                    case_sensitive: false,
                });
            }
            if !parents.is_empty() {
                let parents = parents.split_whitespace().map(String::from).collect();
                self.parents.insert(mime.into(), parents);
            }
            if !icon.is_empty() {
                self.generic_icons.insert(mime.into(), icon.into());
            }
            self.comments
                .get_mut()
                .unwrap()
                .insert(mime.into(), Some(comment.into()));
        }
        self.magic = OnceLock::from(Magic::builtin());
        #[cfg(any(target_os = "macos", windows))]
        {
            self.system = Some(System::default());
        }
    }

    /// The type an installed app declares for a name the table doesn't know.
    #[cfg(target_os = "macos")]
    fn system_type(&self, name: &str) -> Option<String> {
        let found = self.system.as_ref()?.by_extension(name)?;
        Some(found.mime.clone())
    }

    #[cfg(windows)]
    fn system_type(&self, name: &str) -> Option<String> {
        self.system.as_ref()?.by_name(name)?.mime.clone()
    }

    pub fn load_from(dirs: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut db = MimeDb::default();
        let mut seen_globs: HashMap<(String, String), ()> = HashMap::new();
        for dir in dirs {
            if !dir.is_dir() {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(dir.join("globs2")) {
                for line in text.lines() {
                    if line.starts_with('#') {
                        continue;
                    }
                    let mut parts = line.splitn(4, ':');
                    let (Some(w), Some(mime), Some(pattern)) =
                        (parts.next(), parts.next(), parts.next())
                    else {
                        continue;
                    };
                    if pattern == "__NOGLOBS__" {
                        continue;
                    }
                    // First directory wins for an identical (mime, pattern) pair.
                    if seen_globs
                        .insert((mime.into(), pattern.into()), ())
                        .is_some()
                    {
                        continue;
                    }
                    let flags = parts.next().unwrap_or("");
                    db.add_glob(Glob {
                        weight: w.parse().unwrap_or(50),
                        mime: mime.into(),
                        pattern: pattern.into(),
                        case_sensitive: flags.split(',').any(|f| f == "cs"),
                    });
                }
            }
            for (file, map) in [("aliases", &mut db.aliases)] {
                if let Ok(text) = std::fs::read_to_string(dir.join(file)) {
                    for line in text.lines() {
                        if let Some((a, b)) = line.split_once(' ') {
                            map.entry(a.into()).or_insert_with(|| b.into());
                        }
                    }
                }
            }
            for (file, map) in [
                ("icons", &mut db.icons),
                ("generic-icons", &mut db.generic_icons),
            ] {
                if let Ok(text) = std::fs::read_to_string(dir.join(file)) {
                    for line in text.lines() {
                        if let Some((m, icon)) = line.split_once(':') {
                            map.entry(m.into()).or_insert_with(|| icon.into());
                        }
                    }
                }
            }
            if let Ok(text) = std::fs::read_to_string(dir.join("subclasses")) {
                for line in text.lines() {
                    if let Some((child, parent)) = line.split_once(' ') {
                        db.parents
                            .entry(child.into())
                            .or_default()
                            .push(parent.into());
                    }
                }
            }
            db.mime_dirs.push(dir);
        }
        db
    }

    fn add_glob(&mut self, g: Glob) {
        let p = &g.pattern;
        let is_simple_suffix =
            p.starts_with("*.") && !p[2..].contains(['*', '?', '[']) && !p[2..].is_empty();
        if is_simple_suffix {
            let ext = if g.case_sensitive {
                p[2..].to_string()
            } else {
                p[2..].to_lowercase()
            };
            self.suffix.entry(ext).or_default().push(g);
        } else if !p.contains(['*', '?', '[']) {
            let key = if g.case_sensitive {
                p.clone()
            } else {
                p.to_lowercase()
            };
            self.literal.entry(key).or_default().push(g);
        } else {
            self.other.push(g);
        }
    }

    /// Canonical name for `mime` (resolves aliases such as `application/x-pdf`).
    pub fn canonical<'a>(&'a self, mime: &'a str) -> &'a str {
        self.aliases.get(mime).map(String::as_str).unwrap_or(mime)
    }

    /// Guess from a file name: literal names, then the longest matching suffix (so
    /// `x.tar.gz` beats `*.gz`), then other globs; ties broken by weight.
    pub fn guess_from_name(&self, name: &str) -> Option<&str> {
        let lower = name.to_lowercase();
        let lit: Vec<&Glob> = self
            .literal
            .get(name)
            .into_iter()
            .chain(self.literal.get(&lower))
            .flatten()
            .filter(|g| !g.case_sensitive || g.pattern == name)
            .collect();
        if let Some(m) = pick(&lit) {
            return Some(m);
        }
        // Try every suffix after a dot, longest first.
        for (i, _) in name.match_indices('.') {
            let ext = &name[i + 1..];
            let ext_lower = &lower[i + 1..];
            let hits: Vec<&Glob> = self
                .suffix
                .get(ext)
                .into_iter()
                .chain(self.suffix.get(ext_lower))
                .flatten()
                .filter(|g| !g.case_sensitive || g.pattern[2..] == *ext)
                .collect();
            if let Some(m) = pick(&hits) {
                return Some(m);
            }
        }
        let others: Vec<&Glob> = self
            .other
            .iter()
            .filter(|g| {
                if g.case_sensitive {
                    glob::matches(&g.pattern, name)
                } else {
                    glob::matches(&g.pattern.to_lowercase(), &lower)
                }
            })
            .collect();
        pick(&others)
    }

    /// MIME type for a path. Directories are `inode/directory`.
    pub fn guess(&self, path: &Path, is_dir: bool) -> String {
        if is_dir {
            return DIRECTORY.into();
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default();
        let guess = self
            .guess_from_name(&name)
            .map(|m| self.canonical(m).to_string());
        #[cfg(any(target_os = "macos", windows))]
        let guess = guess.or_else(|| self.system_type(&name));
        guess.unwrap_or_else(|| OCTET_STREAM.into())
    }

    /// Direct parents per `subclasses`, plus the implicit ones from the spec
    /// (`text/*` → `text/plain`, everything non-dir → `application/octet-stream`).
    pub fn parents(&self, mime: &str) -> Vec<String> {
        let mut v = self.parents.get(mime).cloned().unwrap_or_default();
        #[cfg(any(target_os = "macos", windows))]
        if v.is_empty()
            && let Some(found) = self.system.as_ref().and_then(|system| system.by_mime(mime))
        {
            v.extend(found.parents.iter().filter(|p| *p != mime).cloned());
        }
        if mime.starts_with("text/") && mime != "text/plain" && !v.iter().any(|p| p == "text/plain")
        {
            v.push("text/plain".into());
        }
        if mime != OCTET_STREAM && mime != DIRECTORY && !mime.starts_with("inode/") {
            v.push(OCTET_STREAM.into());
        }
        v
    }

    /// `mime` and all its ancestors, nearest first, without duplicates.
    pub fn ancestry(&self, mime: &str) -> Vec<String> {
        let mut out = vec![mime.to_string()];
        let mut i = 0;
        while i < out.len() {
            for p in self.parents(&out[i]) {
                if !out.contains(&p) {
                    out.push(p);
                }
            }
            i += 1;
        }
        // Keep the catch-all last.
        if let Some(pos) = out.iter().position(|m| m == OCTET_STREAM) {
            let o = out.remove(pos);
            out.push(o);
        }
        out
    }

    /// Untranslated `<comment>` from `<media>/<sub>.xml`, cached. Localisation comes later.
    pub fn comment(&self, mime: &str) -> Option<String> {
        if let Some(c) = self.comments.lock().unwrap().get(mime) {
            return c.clone();
        }
        let found = self.mime_dirs.iter().find_map(|d| {
            let text = std::fs::read_to_string(d.join(format!("{mime}.xml"))).ok()?;
            untranslated_comment(&text)
        });
        self.comments
            .lock()
            .unwrap()
            .insert(mime.to_string(), found.clone());
        found
    }

    fn magic(&self) -> &Magic {
        self.magic.get_or_init(|| {
            let files: Vec<PathBuf> = self.mime_dirs.iter().map(|d| d.join("magic")).collect();
            Magic::load_from(files.iter().map(PathBuf::as_path))
        })
    }

    /// MIME type from content alone (`magic`, then the text heuristic).
    pub fn sniff(&self, data: &[u8]) -> &str {
        if let Some(m) = self.magic().sniff(data) {
            return self.canonical(m);
        }
        if magic::looks_like_text(data) {
            "text/plain"
        } else {
            OCTET_STREAM
        }
    }

    /// Full guess for a listed entry, as Dolphin/KIO does it: special files by mode, then
    /// globs, then (for regular files only) content. Reads at most [`magic::MAX_READ`] bytes,
    /// and only when no glob matched. Call off the UI thread.
    pub fn guess_entry(&self, e: &Entry) -> String {
        if e.is_dir {
            return DIRECTORY.into();
        }
        match e.mode & fsmode::S_IFMT {
            fsmode::S_IFIFO => return "inode/fifo".into(),
            fsmode::S_IFSOCK => return "inode/socket".into(),
            fsmode::S_IFCHR => return "inode/chardevice".into(),
            fsmode::S_IFBLK => return "inode/blockdevice".into(),
            fsmode::S_IFLNK => return "inode/symlink".into(), // dangling link
            _ => {}
        }
        if let Some(m) = self.guess_from_name(&e.display_name) {
            return self.canonical(m).to_string();
        }
        if !e.is_regular_file() {
            return OCTET_STREAM.into();
        }
        #[cfg(any(target_os = "macos", windows))]
        if let Some(mime) = self.system_type(&e.display_name) {
            return mime;
        }
        if e.size == 0 {
            return "application/x-zerosize".into();
        }
        let want = self.magic().extent().max(512);
        match magic::read_head(&e.path, want) {
            Ok(data) => self.sniff(&data).to_string(),
            Err(_) => OCTET_STREAM.into(),
        }
    }

    /// Icon names to try for `mime`, best first (shared-mime-info "Icons"): the type's own
    /// icon, its `-`-joined name, the same for each ancestor, then the generic icon.
    pub fn icon_names(&self, mime: &str) -> Vec<String> {
        if mime == DIRECTORY {
            return vec!["folder".into()];
        }
        let mut out: Vec<String> = Vec::new();
        let mut push = |n: String| {
            if !out.contains(&n) {
                out.push(n);
            }
        };
        let ancestry = self.ancestry(mime);
        for m in &ancestry {
            if m == OCTET_STREAM {
                continue;
            }
            if let Some(i) = self.icons.get(m) {
                push(i.clone());
            }
            push(m.replace('/', "-"));
        }
        if let Some(g) = self.generic_icons.get(mime) {
            push(g.clone());
        }
        if let Some((media, _)) = mime.split_once('/') {
            push(format!("{media}-x-generic"));
        }
        push("application-octet-stream".into());
        push("unknown".into());
        out
    }

    /// One shared copy of `s` (type names repeat across thousands of entries).
    pub fn intern(&self, s: &str) -> Arc<str> {
        let mut set = self.interned.lock().unwrap();
        if let Some(a) = set.get(s) {
            return a.clone();
        }
        let a: Arc<str> = Arc::from(s);
        set.insert(a.clone());
        a
    }

    /// Fill `mime`, `type_name` and a better `kind` for an entry (lister and watcher threads).
    pub fn annotate(&self, e: &mut Entry) {
        // Windows says itself that a file is a shortcut.
        if e.is_alias && cfg!(not(windows)) {
            // Neither its name nor its contents say what it is, only its original does.
            e.type_name = Some(self.intern("Alias"));
            e.mime = Some(self.intern(OCTET_STREAM));
            return;
        }
        let mime = self.guess_entry(e);
        let name = self.describe(&mime, &e.display_name);
        #[cfg(target_os = "macos")]
        let name = (self.system.as_ref().and_then(|system| system.kind(e))).unwrap_or(name);
        // Our own words for the types in the table; contents alone never say as much as an app.
        #[cfg(windows)]
        let name = (!e.is_dir && self.guess_from_name(&e.display_name).is_none())
            .then(|| self.system.as_ref()?.by_name(&e.display_name)?.name.clone())
            .flatten()
            .unwrap_or(name);
        if e.kind == EntryKind::Other
            && let Some(k) = EntryKind::from_mime(&mime)
        {
            e.kind = k;
        }
        e.type_name = Some(self.intern(&name));
        e.mime = Some(self.intern(&mime));
    }

    /// Comment, or a fallback like "TOML file" / "Folder" / "File".
    pub fn describe(&self, mime: &str, name: &str) -> String {
        if mime == DIRECTORY {
            return "Folder".into();
        }
        // octet-stream's comment is just "unknown"; an extension label says more.
        if mime != OCTET_STREAM
            && let Some(c) = self.comment(mime)
        {
            return c;
        }
        #[cfg(target_os = "macos")]
        if let Some(found) = self.system.as_ref().and_then(|system| system.by_mime(mime))
            && let Some(comment) = &found.comment
        {
            return comment.clone();
        }
        match name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => format!("{} file", ext.to_uppercase()),
            _ => "File".into(),
        }
    }
}

fn pick<'a>(cands: &[&'a Glob]) -> Option<&'a str> {
    cands
        .iter()
        .max_by_key(|g| (g.pattern.len(), g.weight))
        .map(|g| g.mime.as_str())
}

fn untranslated_comment(xml: &str) -> Option<String> {
    use quick_xml::Reader;
    use quick_xml::events::Event;
    let mut r = Reader::from_str(xml);
    let mut in_comment = false;
    let mut text = String::new();
    loop {
        match r.read_event().ok()? {
            Event::Start(e) if e.name().as_ref() == "comment" => {
                in_comment = !e
                    .attributes()
                    .flatten()
                    .any(|a| a.key.as_ref() == "xml:lang");
                text.clear();
            }
            Event::Text(t) if in_comment => text.push_str(&t.xml10_content()),
            Event::GeneralRef(g) if in_comment => text.push_str(&crate::xml_ref_text(&g)),
            Event::End(_) if in_comment => return Some(text),
            Event::Eof => return None,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, MimeDb) {
        let d = tempfile::tempdir().unwrap();
        let m = d.path().join("mime");
        std::fs::create_dir_all(m.join("application")).unwrap();
        std::fs::write(
            m.join("globs2"),
            "# c\n50:application/toml:*.toml\n50:application/gzip:*.gz\n\
             50:application/x-compressed-tar:*.tar.gz\n50:text/x-makefile:makefile\n\
             50:text/x-makefile:Makefile:cs\n60:application/x-sharedlib:*.so.[0-9]*\n\
             50:text/x-csrc:*.c:cs\n50:text/x-c++src:*.C:cs\n0:model/x:__NOGLOBS__\n",
        )
        .unwrap();
        std::fs::write(m.join("aliases"), "application/x-toml application/toml\n").unwrap();
        std::fs::write(m.join("subclasses"), "application/toml text/plain\n").unwrap();
        std::fs::write(
            m.join("application/toml.xml"),
            r#"<?xml version="1.0"?><mime-type type="application/toml"><comment>TOML document</comment><comment xml:lang="de">TOML-Dokument</comment></mime-type>"#,
        )
        .unwrap();
        let db = MimeDb::load_from([m]);
        (d, db)
    }

    #[test]
    fn builtin_types_stand_in_for_a_missing_database() {
        let empty = tempfile::tempdir().unwrap();
        let db = MimeDb::load_or_builtin([empty.path().join("mime")]);
        for (name, mime, comment) in [
            ("IMG_1.JPG", "image/jpeg", "JPEG image"),
            ("clip.mov", "video/quicktime", "QuickTime video"),
            ("Cargo.toml", "application/toml", "TOML document"),
            ("main.swift", "text/x-swift", "Swift source code"),
            (
                "x.tar.gz",
                "application/x-compressed-tar",
                "tar archive (gzip-compressed)",
            ),
            ("Makefile", "text/x-makefile", "Makefile"),
        ] {
            assert_eq!(db.guess(Path::new(name), false), mime);
            assert_eq!(db.describe(mime, name), comment);
        }
        assert_eq!(
            db.ancestry("application/x-ipynb+json"),
            [
                "application/x-ipynb+json",
                "application/json",
                "text/plain",
                OCTET_STREAM
            ]
        );
        // Content decides for names without a known extension.
        assert_eq!(db.sniff(b"\x89PNG\r\n\x1a\n\0\0"), "image/png");
        assert_eq!(db.sniff(b"RIFF\x10\0\0\0WEBPVP8 "), "image/webp");
        assert_eq!(db.sniff(b"RIFF\x10\0\0\0????"), OCTET_STREAM);
        assert_eq!(db.sniff(b"#!/bin/sh\necho"), "text/x-shellscript");
        assert_eq!(
            db.sniff(b"\xcf\xfa\xed\xfe\x0c\0\0\x01"),
            "application/x-mach-binary"
        );
        assert_eq!(db.sniff(b"plain words"), "text/plain");

        // A database that has types replaces the built-in ones.
        let (d, _) = fixture();
        let db = MimeDb::load_or_builtin([d.path().join("mime")]);
        assert_eq!(db.guess_from_name("a.png"), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn kinds_match_finders_and_apps_add_types() {
        let empty = tempfile::tempdir().unwrap();
        let db = MimeDb::load_or_builtin([empty.path().join("mime")]);
        let folder = tempfile::tempdir().unwrap();
        let entry = |name: &str| {
            let mut e = xx_core::fs::stat_entry(&folder.path().join(name)).unwrap();
            db.annotate(&mut e);
            e
        };
        for name in [
            "a.mov",
            "b.scptd",
            "c.rs",
            "d",
            "e.scpt",
            "f.zzq",
            "g.applescript",
        ] {
            std::fs::write(folder.path().join(name), "words").unwrap();
        }
        std::os::unix::fs::symlink("a.mov", folder.path().join("link.mov")).unwrap();
        std::fs::create_dir(folder.path().join("b.app")).unwrap();
        std::fs::create_dir(folder.path().join("2026.12")).unwrap();
        for name in ["a.mov", "e.scpt", "g.applescript", "b.app", "2026.12"] {
            let finder = crate::uti::kind(&folder.path().join(name)).unwrap();
            assert_eq!(entry(name).type_name.as_deref(), Some(&*finder), "{name}");
        }
        assert_eq!(entry("link.mov").type_name.as_deref(), Some("Alias"));
        assert_eq!(entry("link.mov").mime.as_deref(), Some("video/quicktime"));
        // Finder only says "Document" to these.
        assert_eq!(entry("c.rs").type_name.as_deref(), Some("Rust source code"));
        assert_eq!(entry("f.zzq").mime.as_deref(), Some("text/plain"));
        let script = entry("g.applescript");
        let ancestry = db.ancestry(script.mime.as_deref().unwrap());
        assert!(
            ancestry.iter().any(|mime| mime == "text/plain"),
            "{ancestry:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn apps_add_types_on_windows() {
        let empty = tempfile::tempdir().unwrap();
        let db = MimeDb::load_or_builtin([empty.path().join("mime")]);
        let folder = tempfile::tempdir().unwrap();
        let entry = |name: &str| {
            std::fs::write(folder.path().join(name), "words").unwrap();
            let mut e = xx_core::fs::stat_entry(&folder.path().join(name)).unwrap();
            db.annotate(&mut e);
            println!("{name}: {:?}, {:?}", e.type_name, e.mime);
            e
        };
        // Windows itself registers these, and the table doesn't have them.
        for name in ["a.library-ms", "c.cpl"] {
            assert!(db.guess_from_name(name).is_none(), "{name}");
            let kind = entry(name).type_name.unwrap();
            assert!(!kind.ends_with(" file") && kind.len() > 4, "{name}: {kind}");
        }
        // Windows has a type for it, and no word but its extension.
        let contact = entry("b.contact");
        assert_eq!(contact.type_name.as_deref(), Some("CONTACT file"));
        assert_eq!(contact.mime.as_deref(), Some("text/x-ms-contact"));
        assert_eq!(entry("c.rs").type_name.as_deref(), Some("Rust source code"));
        assert_eq!(entry("f.zzq").mime.as_deref(), Some("text/plain"));
    }

    /// A mistyped line in `mime_builtin.txt` would only lose that type.
    #[test]
    fn builtin_table_is_well_formed() {
        let mut db = MimeDb::default();
        db.add_builtin();
        let mut patterns = HashSet::new();
        let mut without_icon = Vec::new();
        for line in BUILTIN.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = line.split('|').collect();
            assert_eq!(fields.len(), 5, "{line}");
            assert!(fields[0].contains('/') && !fields[1].is_empty(), "{line}");
            for pattern in fields[4].split_whitespace() {
                assert!(patterns.insert(pattern), "{pattern} is listed twice");
            }
            if crate::kind_icons::pick(&db.icon_names(fields[0])) == "unknown" {
                without_icon.push(fields[0]);
            }
        }
        assert!(without_icon.is_empty(), "no icon for {without_icon:?}");
    }

    #[test]
    fn entries_by_mode_glob_then_content() {
        let (d, _) = fixture();
        let m = d.path().join("mime");
        let mut magic = b"MIME-Magic\0\n[50:image/png]\n>0=\x00\x04\x89PNG\n".to_vec();
        magic.extend(b"[50:application/toml]\n>0=\x00\x04PNG!\n");
        std::fs::write(m.join("magic"), magic).unwrap();
        let db = MimeDb::load_from([m]);
        let dir = tempfile::tempdir().unwrap();
        let entry = |name: &str, data: &[u8]| {
            let p = dir.path().join(name);
            std::fs::write(&p, data).unwrap();
            xx_core::fs::stat_entry(&p).unwrap()
        };
        assert_eq!(db.guess_entry(&entry("pic", b"\x89PNG\r\n")), "image/png");
        assert_eq!(
            db.guess_entry(&entry("notes", b"plain words\n")),
            "text/plain"
        );
        assert_eq!(
            db.guess_entry(&entry("blob", b"\x00\x01\x02")),
            OCTET_STREAM
        );
        assert_eq!(
            db.guess_entry(&entry("empty", b"")),
            "application/x-zerosize"
        );
        // A matching glob wins over contradicting content.
        assert_eq!(
            db.guess_entry(&entry("a.toml", b"\x89PNG")),
            "application/toml"
        );
        #[cfg(unix)]
        {
            let fifo = dir.path().join("fifo");
            let made = std::process::Command::new("mkfifo").arg(&fifo).status();
            assert!(made.unwrap().success());
            let fe = xx_core::fs::stat_entry(&fifo).unwrap();
            assert_eq!(db.guess_entry(&fe), "inode/fifo");
        }
        let mut e = entry("pic2", b"\x89PNG....");
        db.annotate(&mut e);
        assert_eq!(e.kind, xx_core::EntryKind::Image);
        assert_eq!(e.mime.as_deref(), Some("image/png"));
        let mut e2 = entry("pic3", b"\x89PNG....");
        db.annotate(&mut e2);
        assert!(Arc::ptr_eq(
            e.mime.as_ref().unwrap(),
            e2.mime.as_ref().unwrap()
        ));
    }

    #[test]
    fn icon_name_fallbacks() {
        let (d, _) = fixture();
        let m = d.path().join("mime");
        std::fs::write(m.join("generic-icons"), "application/toml:text-x-generic\n").unwrap();
        let db = MimeDb::load_from([m]);
        assert_eq!(
            db.icon_names("application/toml"),
            [
                "application-toml",
                "text-plain",
                "text-x-generic",
                "application-x-generic",
                "application-octet-stream",
                "unknown"
            ]
        );
        assert_eq!(db.icon_names(DIRECTORY), ["folder"]);
    }

    #[test]
    fn globs() {
        let (_d, db) = fixture();
        assert_eq!(db.guess_from_name("Cargo.toml"), Some("application/toml"));
        assert_eq!(db.guess_from_name("CARGO.TOML"), Some("application/toml"));
        assert_eq!(
            db.guess_from_name("x.tar.gz"),
            Some("application/x-compressed-tar")
        );
        assert_eq!(db.guess_from_name("x.gz"), Some("application/gzip"));
        assert_eq!(db.guess_from_name("Makefile"), Some("text/x-makefile"));
        assert_eq!(
            db.guess_from_name("libz.so.1"),
            Some("application/x-sharedlib")
        );
        assert_eq!(db.guess_from_name("a.c"), Some("text/x-csrc"));
        assert_eq!(db.guess_from_name("a.C"), Some("text/x-c++src"));
        assert_eq!(db.guess_from_name("nothing"), None);
        assert_eq!(db.guess(Path::new("/x/dir"), true), DIRECTORY);
        assert_eq!(db.guess(Path::new("/x/blob"), false), OCTET_STREAM);
    }

    #[test]
    fn aliases_parents_comments() {
        let (_d, db) = fixture();
        assert_eq!(db.canonical("application/x-toml"), "application/toml");
        assert_eq!(
            db.ancestry("application/toml"),
            ["application/toml", "text/plain", OCTET_STREAM]
        );
        assert_eq!(
            db.comment("application/toml").as_deref(),
            Some("TOML document")
        );
        assert_eq!(
            db.describe("application/toml", "Cargo.toml"),
            "TOML document"
        );
        assert_eq!(db.describe("application/x-nope", "a.xyz"), "XYZ file");
        assert_eq!(db.describe(DIRECTORY, "src"), "Folder");
    }

    #[test]
    fn real_system_database_if_present() {
        if !Path::new("/usr/share/mime/globs2").exists() {
            return;
        }
        let db = MimeDb::load_from([PathBuf::from("/usr/share/mime")]);
        assert_eq!(db.guess(Path::new("README.md"), false), "text/markdown");
        assert_eq!(
            db.describe("text/markdown", "README.md"),
            "Markdown document"
        );
    }
}
