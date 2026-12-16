//! Content previews for the preview pane and Quick Look (plan §6.10, `docs/research.md` idea 21):
//! SQLite tables, JSON/YAML/TOML as trees, CSV as a table, hex for binaries, 3D models, and
//! `.desktop` and systemd files explained in words. Headless: the UI only draws what these
//! return. Every reader has a size or count limit, and none of them writes to the file.

use xx_core::cloud;

pub mod csv;
pub mod explain;
pub mod hex;
pub mod model;
pub mod sqlite;
pub mod tree;

/// Bytes read for a structured preview (tree, table, explanation, model): past this, the text
/// excerpt is shown instead.
pub const READ_LIMIT: u64 = 16 * 1024 * 1024;

/// Which preview a file gets beyond its text excerpt or thumbnail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Sqlite,
    Tree(tree::Format),
    /// CSV, or with `b'\t'` TSV.
    Table(u8),
    DesktopEntry,
    SystemdUnit,
    Model(model::Format),
}

/// The preview kind for a file named `name` (bytes) of type `mime`, if any.
pub fn detect(name: &[u8], mime: Option<&str>) -> Option<Kind> {
    let ext = name
        .iter()
        .rposition(|&b| b == b'.')
        .filter(|&i| i > 0)
        .map(|i| name[i + 1..].to_ascii_lowercase())
        .unwrap_or_default();
    let by_mime = mime.and_then(|m| match m {
        "application/vnd.sqlite3" | "application/x-sqlite3" => Some(Kind::Sqlite),
        "application/json" | "application/geo+json" => Some(Kind::Tree(tree::Format::Json)),
        "application/yaml" | "application/x-yaml" | "text/yaml" | "text/x-yaml" => {
            Some(Kind::Tree(tree::Format::Yaml))
        }
        "application/toml" | "text/x-toml" => Some(Kind::Tree(tree::Format::Toml)),
        "text/csv" => Some(Kind::Table(b',')),
        "text/tab-separated-values" => Some(Kind::Table(b'\t')),
        "application/x-desktop" => Some(Kind::DesktopEntry),
        "text/x-systemd-unit" => Some(Kind::SystemdUnit),
        "model/stl" | "model/x.stl-ascii" | "model/x.stl-binary" | "application/sla" => {
            Some(Kind::Model(model::Format::Stl))
        }
        "model/obj" => Some(Kind::Model(model::Format::Obj)),
        "model/gltf+json" => Some(Kind::Model(model::Format::Gltf)),
        "model/gltf-binary" => Some(Kind::Model(model::Format::Glb)),
        m if m.ends_with("+json") => Some(Kind::Tree(tree::Format::Json)),
        _ => None,
    });
    by_mime.or(match ext.as_slice() {
        b"sqlite" | b"sqlite3" | b"db3" => Some(Kind::Sqlite),
        b"json" | b"geojson" => Some(Kind::Tree(tree::Format::Json)),
        b"yaml" | b"yml" => Some(Kind::Tree(tree::Format::Yaml)),
        b"toml" => Some(Kind::Tree(tree::Format::Toml)),
        b"csv" => Some(Kind::Table(b',')),
        b"tsv" | b"tab" => Some(Kind::Table(b'\t')),
        b"desktop" => Some(Kind::DesktopEntry),
        b"service" | b"socket" | b"timer" | b"mount" | b"automount" | b"path" | b"target"
        | b"slice" => Some(Kind::SystemdUnit),
        b"stl" => Some(Kind::Model(model::Format::Stl)),
        b"obj" => Some(Kind::Model(model::Format::Obj)),
        b"gltf" => Some(Kind::Model(model::Format::Gltf)),
        b"glb" => Some(Kind::Model(model::Format::Glb)),
        _ => None,
    })
}

/// Read at most [`READ_LIMIT`] bytes of `path`; `None` if it's longer. An online-only file is
/// refused, not downloaded, as by every reader in this crate.
pub fn read_limited(path: &std::path::Path) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    let _local = cloud::no_downloads();
    cloud::local(path)?;
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let mut data = Vec::new();
    file.take(READ_LIMIT + 1).read_to_end(&mut data)?;
    Ok((data.len() as u64 <= READ_LIMIT).then_some(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_by_type_then_name() {
        assert_eq!(
            detect(b"places.sqlite", Some("application/vnd.sqlite3")),
            Some(Kind::Sqlite)
        );
        assert_eq!(
            detect(b"x.db", Some("application/vnd.sqlite3")),
            Some(Kind::Sqlite)
        );
        assert_eq!(detect(b"x.db", Some("application/octet-stream")), None);
        assert_eq!(
            detect(b"Cargo.toml", Some("text/plain")),
            Some(Kind::Tree(tree::Format::Toml))
        );
        assert_eq!(
            detect(b"manifest.webmanifest", Some("application/manifest+json")),
            Some(Kind::Tree(tree::Format::Json))
        );
        assert_eq!(detect(b"a.TSV", None), Some(Kind::Table(b'\t')));
        assert_eq!(detect(b"sshd.service", None), Some(Kind::SystemdUnit));
        assert_eq!(
            detect(b"teapot.GLB", None),
            Some(Kind::Model(model::Format::Glb))
        );
        assert_eq!(detect(b".json", None), None, "a dotfile has no extension");
        assert_eq!(
            detect(b"\xff.yml", None),
            Some(Kind::Tree(tree::Format::Yaml))
        );
    }
}
