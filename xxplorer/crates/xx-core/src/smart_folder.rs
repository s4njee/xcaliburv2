//! Finder's Smart Folders (MAC-X3): `.savedSearch` property lists, read and written. A Smart
//! Folder is a Spotlight query (`RawQuery`) and where to look (`SearchScopes`): folders, or
//! `kMDQueryScopeComputer`, `kMDQueryScopeHome` and `kMDQueryScopeMyFiles`. Finder keeps them in
//! `~/Library/Saved Searches`.
//!
//! A search saved by xxplorer is written in the same form, with the query as a "Raw query" row
//! Finder shows, and our own query beside it (`XxplorerQuery`), so we read back exactly what
//! was typed. A Finder query is shown in our language as far as [`translate`] can say it; the
//! rest is named. Either way it runs as Spotlight's own query, so the results are Finder's.

use std::io;
use std::path::{Path, PathBuf};

use plist::{Dictionary, Value};

/// Where a Smart Folder looks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Every volume Spotlight indexes (Finder's "This Mac").
    Computer,
    /// The home folder (also `kMDQueryScopeMyFiles`, Finder's "Recents" and "My Files").
    Home,
    Folder(PathBuf),
    /// A scope we don't search, such as the network, by name.
    Other(String),
}

impl Scope {
    fn parse(text: &str) -> Scope {
        match text {
            "kMDQueryScopeComputer" | "kMDQueryScopeComputerIndexed" => Scope::Computer,
            "kMDQueryScopeHome" | "kMDQueryScopeMyFiles" => Scope::Home,
            path if path.starts_with('/') => Scope::Folder(PathBuf::from(path)),
            other => Scope::Other(other.to_owned()),
        }
    }

    fn token(&self) -> String {
        match self {
            Scope::Computer => "kMDQueryScopeComputer".into(),
            Scope::Home => "kMDQueryScopeHome".into(),
            Scope::Folder(path) => path.to_string_lossy().into_owned(),
            Scope::Other(name) => name.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmartFolder {
    /// The file's name without `.savedSearch`.
    pub name: String,
    pub file: PathBuf,
    /// Spotlight's query.
    pub raw_query: String,
    pub scopes: Vec<Scope>,
    /// Finder leaves out system files (`FinderFilesOnly`, `UserFilesOnly`).
    pub user_files_only: bool,
    /// What was typed in xxplorer, when xxplorer saved it.
    pub ours: Option<String>,
}

/// `~/Library/Saved Searches`, where Finder saves Smart Folders.
pub fn folder(home: &Path) -> PathBuf {
    home.join("Library/Saved Searches")
}

/// Every Smart Folder in `dir` that can be read, by name.
pub fn list(dir: &Path) -> Vec<SmartFolder> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<SmartFolder> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "savedSearch"))
        .filter_map(|path| read(&path).ok())
        .collect();
    found.sort_by_key(|folder| folder.name.to_lowercase());
    found
}

/// Read a `.savedSearch` file (XML or binary).
pub fn read(file: &Path) -> anyhow::Result<SmartFolder> {
    let value = Value::from_file(file)?;
    let root = value
        .as_dictionary()
        .ok_or_else(|| anyhow::anyhow!("not a Smart Folder"))?;
    let raw_dict = root.get("RawQueryDict").and_then(Value::as_dictionary);
    let raw_query = raw_dict
        .and_then(|dict| dict.get("RawQuery"))
        .or_else(|| root.get("RawQuery"))
        .and_then(Value::as_string)
        .ok_or_else(|| anyhow::anyhow!("no query in it"))?
        .to_owned();
    let strings = |value: Option<&Value>| -> Vec<String> {
        value
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_string)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut scopes = strings(raw_dict.and_then(|dict| dict.get("SearchScopes")));
    if scopes.is_empty() {
        let criteria = root.get("SearchCriteria").and_then(Value::as_dictionary);
        scopes = strings(criteria.and_then(|dict| dict.get("FXScopeArrayOfPaths")));
    }
    let flag = |key: &str| {
        raw_dict
            .and_then(|dict| dict.get(key))
            .and_then(Value::as_boolean)
            .unwrap_or(false)
    };
    let name = file
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(SmartFolder {
        name,
        file: file.to_owned(),
        raw_query,
        scopes: if scopes.is_empty() {
            vec![Scope::Computer]
        } else {
            scopes.iter().map(|scope| Scope::parse(scope)).collect()
        },
        user_files_only: flag("FinderFilesOnly") || flag("UserFilesOnly"),
        ours: root
            .get("XxplorerQuery")
            .and_then(Value::as_string)
            .map(str::to_owned),
    })
}

/// Write a Smart Folder Finder opens: `raw_query` in `scope`, with `ours` (what was typed) for
/// xxplorer. Atomic: a temporary file beside it, then a rename.
pub fn write(file: &Path, raw_query: &str, scope: &Scope, ours: &str) -> io::Result<()> {
    let text = |text: &str| Value::String(text.to_owned());
    let scopes = Value::Array(vec![text(&scope.token())]);
    let folder = match scope {
        Scope::Folder(path) => path.to_string_lossy().into_owned(),
        _ => "/Users".into(),
    };
    let mut raw_dict = Dictionary::new();
    raw_dict.insert("FinderFilesOnly".into(), Value::Boolean(true));
    raw_dict.insert("RawQuery".into(), text(raw_query));
    raw_dict.insert("SearchScopes".into(), scopes.clone());
    raw_dict.insert("UserFilesOnly".into(), Value::Boolean(true));
    // The row Finder shows: "Raw query" and the query, as in its own canned searches.
    let mut slice = Dictionary::new();
    slice.insert(
        "criteria".into(),
        Value::Array(vec![
            text("com_apple_RawQueryAttribute"),
            Value::Integer(104.into()),
        ]),
    );
    slice.insert(
        "displayValues".into(),
        Value::Array(vec![text("Raw query"), text(raw_query)]),
    );
    slice.insert("rowType".into(), Value::Integer(0.into()));
    slice.insert("subrows".into(), Value::Array(Vec::new()));
    let mut criteria = Dictionary::new();
    criteria.insert("AnyAttributeContains".into(), text(""));
    criteria.insert(
        "CurrentFolderPath".into(),
        Value::Array(vec![text(&folder)]),
    );
    criteria.insert(
        "FXCriteriaSlices".into(),
        Value::Array(vec![Value::Dictionary(slice)]),
    );
    criteria.insert("FXScope".into(), Value::Integer(1_396_925_814.into()));
    criteria.insert("FXScopeArrayOfPaths".into(), scopes);
    let mut root = Dictionary::new();
    root.insert("CompatibleVersion".into(), Value::Integer(1.into()));
    root.insert("RawQuery".into(), text(raw_query));
    root.insert("RawQueryDict".into(), Value::Dictionary(raw_dict));
    root.insert("SearchCriteria".into(), Value::Dictionary(criteria));
    root.insert("XxplorerQuery".into(), text(ours));
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = file.as_os_str().to_owned();
    tmp.push(".tmp");
    Value::Dictionary(root)
        .to_file_xml(&tmp)
        .map_err(io::Error::other)?;
    std::fs::rename(&tmp, file)
}

/// A Spotlight query in xxplorer's language, as far as it goes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Translation {
    /// Our query for the parts that translate.
    pub text: String,
    /// The parts that don't, as Spotlight wrote them.
    pub left_out: Vec<String>,
}

/// Say `raw` in our query language (`kind:image modified:<7d report`): the conditions joined
/// by `&&` that map onto one of our terms. Alternatives (`||`), negations and attributes we
/// have no term for are listed in `left_out`.
pub fn translate(raw: &str) -> Translation {
    let mut out = Translation::default();
    let mut terms: Vec<String> = Vec::new();
    for clause in split_and(raw) {
        match term(&clause) {
            Some(Some(term)) => terms.push(term),
            Some(None) => {}
            None => out.left_out.push(clause),
        }
    }
    out.text = terms.join(" ");
    out
}

/// The clauses of `raw` joined by `&&` at the top level, with their outer parentheses gone.
/// A clause that is itself an `&&` inside parentheses is split too.
fn split_and(raw: &str) -> Vec<String> {
    let text = strip_parens(raw.trim());
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut quoted = false;
    let mut start = 0;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if quoted => i += 1,
            b'"' => quoted = !quoted,
            b'(' if !quoted => depth += 1,
            b')' if !quoted => depth -= 1,
            b'&' if !quoted && depth == 0 && bytes.get(i + 1) == Some(&b'&') => {
                parts.push(text[start..i].trim().to_owned());
                start = i + 2;
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(text[start..].trim().to_owned());
    let mut out = Vec::new();
    for part in parts.into_iter().filter(|part| !part.is_empty()) {
        let inner = strip_parens(&part);
        if inner != part && top_level(inner, "&&") {
            out.extend(split_and(inner));
        } else {
            out.push(inner.to_owned());
        }
    }
    out
}

/// `text` without parentheses round all of it.
fn strip_parens(mut text: &str) -> &str {
    loop {
        let t = text.trim();
        if !(t.starts_with('(') && t.ends_with(')')) {
            return t;
        }
        // Only when the first parenthesis closes at the very end.
        let mut depth = 0;
        let mut quoted = false;
        let mut closes_at_end = true;
        for (i, c) in t.char_indices() {
            match c {
                '"' => quoted = !quoted,
                '(' if !quoted => depth += 1,
                ')' if !quoted => {
                    depth -= 1;
                    if depth == 0 && i != t.len() - 1 {
                        closes_at_end = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if !closes_at_end {
            return t;
        }
        text = &t[1..t.len() - 1];
    }
}

/// Whether `operator` appears in `text` outside quotes and parentheses.
fn top_level(text: &str, operator: &str) -> bool {
    let mut depth = 0;
    let mut quoted = false;
    for (i, c) in text.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => depth -= 1,
            _ if !quoted && depth == 0 && text[i..].starts_with(operator) => return true,
            _ => {}
        }
    }
    false
}

/// One condition as our term: `Some(Some(term))`; `Some(None)` for one that changes nothing
/// (`true`); `None` when we can't say it.
fn term(clause: &str) -> Option<Option<String>> {
    let clause = clause.trim();
    if clause == "true" {
        return Some(None);
    }
    if top_level(clause, "||") || clause.starts_with('!') {
        return None;
    }
    let (attribute, op, value) = condition(clause)?;
    let (value, flags) = value_and_flags(value);
    // Case, diacritics and word starts don't change what our terms mean; other flags do.
    if !flags.chars().all(|f| matches!(f, 'c' | 'd' | 'w')) {
        return None;
    }
    let word = |value: &str| -> Option<String> {
        let word = value.trim_matches('*');
        (!word.is_empty() && !word.contains(['*', '?'])).then(|| quote(word))
    };
    Some(Some(match (attribute, op) {
        ("kMDItemFSName" | "kMDItemDisplayName", "=" | "==") => word(&value)?,
        ("kMDItemTextContent", "=" | "==") => format!("content:{}", word(&value)?),
        ("kMDItemUserTags", "=" | "==") if !value.contains('*') => format!("tag:{}", quote(&value)),
        ("kMDItemFinderComment", "=" | "==") => format!("comment:{}", word(&value)?),
        ("kMDItemAuthors", "=" | "==") => format!("author:{}", word(&value)?),
        ("kMDItemAcquisitionMake" | "kMDItemAcquisitionModel", "=" | "==") => {
            format!("camera:{}", word(&value)?)
        }
        ("kMDItemContentTypeTree" | "kMDItemContentType", "=" | "==") => {
            let kind = match value.as_str() {
                "public.image" => "kind:image",
                "public.movie" | "public.video" => "kind:video",
                "public.audio" => "kind:audio",
                "public.folder" => "kind:folder",
                "public.archive" => "kind:archive",
                "public.disk-image" => "kind:diskimage",
                "public.source-code" => "kind:code",
                "com.adobe.pdf" => "ext:pdf",
                _ => return None,
            };
            kind.to_owned()
        }
        ("kMDItemFSSize" | "kMDItemPhysicalSize", ">" | ">=" | "<" | "<=") => {
            let bytes: u64 = value.parse().ok()?;
            format!("size:{op}{bytes}")
        }
        (
            "kMDItemFSContentChangeDate" | "kMDItemContentModificationDate",
            ">" | ">=" | "<" | "<=",
        ) => format!("modified:{}", date(op, &value)?),
        _ => return None,
    }))
}

/// `attribute op value`, with `op` one of `==`, `=`, `!=`, `>=`, `<=`, `>`, `<`.
fn condition(clause: &str) -> Option<(&str, &str, &str)> {
    for op in ["==", "!=", ">=", "<=", "=", ">", "<"] {
        if let Some(at) = clause.find(op) {
            let attribute = clause[..at].trim();
            if attribute.is_empty() || attribute.contains(char::is_whitespace) {
                continue;
            }
            if op == "!=" {
                return None;
            }
            return Some((attribute, op, clause[at + op.len()..].trim()));
        }
    }
    None
}

/// A value without its quotes, and the flags after it (`"report*"cdw` → `report*`, `cdw`).
fn value_and_flags(value: &str) -> (String, String) {
    let Some(rest) = value.strip_prefix('"') else {
        return (value.to_owned(), String::new());
    };
    let mut text = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => text.extend(chars.next()),
            '"' => break,
            c => text.push(c),
        }
    }
    (text, chars.collect())
}

/// `$time.today(-7)` and friends, as our date words; dates as `YYYY-MM-DD`.
fn date(op: &str, value: &str) -> Option<String> {
    let older = op.starts_with('<');
    let days = |n: &str| -> Option<String> {
        let n: i64 = n.trim().trim_end_matches('d').parse().ok()?;
        Some(format!("{}{}d", if older { ">" } else { "<" }, -n))
    };
    if let Some(inner) = value
        .strip_prefix("$time.today(")
        .and_then(|v| v.strip_suffix(')'))
    {
        return days(inner);
    }
    if !older {
        let word = match value {
            "$time.today" => "today",
            "$time.this_week" => "this-week",
            "$time.this_month" => "this-month",
            "$time.this_year" => "this-year",
            _ => "",
        };
        if !word.is_empty() {
            return Some(word.into());
        }
    }
    let iso = value
        .strip_prefix("$time.iso(")
        .and_then(|v| v.strip_suffix(')'))?;
    let day = iso.get(..10)?;
    Some(format!("{op}{day}"))
}

/// A word or phrase as our query writes it.
fn quote(text: &str) -> String {
    if text.contains(char::is_whitespace) {
        format!("\"{text}\"")
    } else {
        text.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finder_queries_translate_as_far_as_they_go() {
        let t = translate(
            "(true) && (((kMDItemContentTypeTree = \"public.image\"cd) && \
             (kMDItemFSContentChangeDate >= $time.today(-7))) && \
             (kMDItemDisplayName = \"*holiday*\"cdw))",
        );
        assert_eq!(t.text, "kind:image modified:<7d holiday");
        assert!(t.left_out.is_empty(), "{t:?}");
        let t = translate(
            "(kMDItemUserTags = \"To do\"cd) && ((kMDItemContentTypeTree = public.content) || \
             (kMDItemContentTypeTree = public.archive)) && (kMDItemFSSize > 1000000)",
        );
        assert_eq!(t.text, "tag:\"To do\" size:>1000000");
        assert_eq!(
            t.left_out,
            [
                "(kMDItemContentTypeTree = public.content) || (kMDItemContentTypeTree = public.archive)"
            ]
        );
        let t = translate("kMDItemShareOwner=*");
        assert_eq!(t.text, "");
        assert_eq!(t.left_out, ["kMDItemShareOwner=*"]);
        let t = translate(
            "(** = \"invoice*\"cdw) && (kMDItemFSContentChangeDate < $time.iso(2026-01-01T00:00:00Z))",
        );
        assert_eq!(t.text, "modified:<2026-01-01");
        assert_eq!(t.left_out, ["** = \"invoice*\"cdw"]);
    }

    #[test]
    fn written_folders_read_back_and_look_like_finders() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Big videos.savedSearch");
        let raw = "(kMDItemContentTypeTree == \"public.movie\") && (kMDItemFSSize >= 1000000001)";
        write(
            &file,
            raw,
            &Scope::Folder("/Users/me/Movies".into()),
            "kind:video size:>1GB",
        )
        .unwrap();
        let read_back = read(&file).unwrap();
        assert_eq!(read_back.name, "Big videos");
        assert_eq!(read_back.raw_query, raw);
        assert_eq!(read_back.scopes, [Scope::Folder("/Users/me/Movies".into())]);
        assert!(read_back.user_files_only);
        assert_eq!(read_back.ours.as_deref(), Some("kind:video size:>1GB"));
        // Finder's shape: the query at the top, in RawQueryDict, and as a "Raw query" row.
        let xml = std::fs::read_to_string(&file).unwrap();
        for key in [
            "CompatibleVersion",
            "RawQueryDict",
            "SearchScopes",
            "FXCriteriaSlices",
            "com_apple_RawQueryAttribute",
        ] {
            assert!(xml.contains(key), "{key} in {xml}");
        }
        assert!(xml.contains("&amp;&amp;"), "{xml}");
        assert_eq!(list(dir.path()), [read_back]);
        // A whole-Mac search, and the scopes Finder writes.
        write(&file, "true", &Scope::Computer, "x").unwrap();
        assert_eq!(read(&file).unwrap().scopes, [Scope::Computer]);
        assert_eq!(Scope::parse("kMDQueryScopeMyFiles"), Scope::Home);
        assert_eq!(
            Scope::parse("kMDQueryScopeNetwork"),
            Scope::Other("kMDQueryScopeNetwork".into())
        );
        assert!(read(&dir.path().join("missing.savedSearch")).is_err());
    }
}
