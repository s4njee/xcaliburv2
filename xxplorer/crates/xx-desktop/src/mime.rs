//! shared-mime-info lookups (plan §6.2): MIME type from a file name via `globs2`, then from
//! content via `magic` when no glob matches, aliases, subclass parents, and the human comment
//! ("TOML document") from the per-type XML.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use xx_core::entry::{self as fsmode, Entry, EntryKind};

use crate::glob;
use crate::magic::{self, Magic};

pub const DIRECTORY: &str = "inode/directory";
pub const OCTET_STREAM: &str = "application/octet-stream";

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
}

impl MimeDb {
    /// Load from `$XDG_DATA_HOME/mime` and each `$XDG_DATA_DIRS/mime`.
    pub fn load() -> Self {
        Self::load_from(
            crate::xdg::data_search_path()
                .into_iter()
                .map(|d| d.join("mime")),
        )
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
        self.guess_from_name(&name)
            .map(|m| self.canonical(m).to_string())
            .unwrap_or_else(|| OCTET_STREAM.into())
    }

    /// Direct parents per `subclasses`, plus the implicit ones from the spec
    /// (`text/*` → `text/plain`, everything non-dir → `application/octet-stream`).
    pub fn parents(&self, mime: &str) -> Vec<String> {
        let mut v = self.parents.get(mime).cloned().unwrap_or_default();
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
        let mime = self.guess_entry(e);
        let name = self.describe(&mime, &e.display_name);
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
        let fifo = dir.path().join("fifo");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        let fe = xx_core::fs::stat_entry(&fifo).unwrap();
        assert_eq!(db.guess_entry(&fe), "inode/fifo");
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
