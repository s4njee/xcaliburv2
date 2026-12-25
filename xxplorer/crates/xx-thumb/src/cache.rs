//! The freedesktop Thumbnail Managing Standard cache, shared with Dolphin/KIO and GNOME:
//! `$XDG_CACHE_HOME/thumbnails/{normal,large,x-large,xx-large}/<md5(uri)>.png`, each PNG
//! carrying `Thumb::URI` and `Thumb::MTime`; failures go to `fail/<app>-<version>/`.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use md5::{Digest, Md5};

/// Our failure subdirectory (spec: `fail/<program>-<version>`).
pub const FAIL_DIR: &str = "xxplorer-1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Flavor {
    Normal,
    Large,
    XLarge,
    XXLarge,
}

impl Flavor {
    pub const ALL: [Flavor; 4] = [
        Flavor::Normal,
        Flavor::Large,
        Flavor::XLarge,
        Flavor::XXLarge,
    ];

    /// Maximum edge in pixels.
    pub fn size(self) -> u32 {
        match self {
            Flavor::Normal => 128,
            Flavor::Large => 256,
            Flavor::XLarge => 512,
            Flavor::XXLarge => 1024,
        }
    }

    pub fn dir(self) -> &'static str {
        match self {
            Flavor::Normal => "normal",
            Flavor::Large => "large",
            Flavor::XLarge => "x-large",
            Flavor::XXLarge => "xx-large",
        }
    }

    /// Smallest flavor whose images are at least `px` on the long edge.
    pub fn for_pixels(px: f32) -> Self {
        Flavor::ALL
            .into_iter()
            .find(|f| f.size() as f32 >= px)
            .unwrap_or(Flavor::XXLarge)
    }

    pub fn parse(s: &str) -> Option<Self> {
        Flavor::ALL.into_iter().find(|f| f.dir() == s)
    }
}

/// Our own folder in this user's local app data.
#[cfg(windows)]
pub fn cache_root() -> PathBuf {
    xx_core::paths::cache_home().join("thumbnails")
}

/// `$XDG_CACHE_HOME/thumbnails`. Nobody shares it on a Mac, so there it is in our own folder.
#[cfg(unix)]
pub fn cache_root() -> PathBuf {
    let own = if cfg!(target_os = "macos") {
        "xxplorer/thumbnails"
    } else {
        "thumbnails"
    };
    xx_desktop::xdg::cache_home().join(own)
}

/// Delete the oldest of our cached pictures under `root` until they take `keep` bytes, once
/// they take more than `limit`. Only for folders nobody shares.
pub fn prune(root: &Path, limit: u64, keep: u64) {
    let pictures = |folder: PathBuf| fs::read_dir(folder).into_iter().flatten().flatten();
    let mut all: Vec<(std::time::SystemTime, u64, PathBuf)> = Flavor::ALL
        .into_iter()
        .map(|flavor| root.join(flavor.dir()))
        .chain([root.join("fail").join(FAIL_DIR), root.to_path_buf()])
        .flat_map(pictures)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "png"))
        .filter_map(|entry| {
            let meta = entry.metadata().ok().filter(fs::Metadata::is_file)?;
            Some((meta.modified().ok()?, meta.len(), entry.path()))
        })
        .collect();
    let mut total: u64 = all.iter().map(|(_, size, _)| size).sum();
    if total <= limit {
        return;
    }
    all.sort();
    for (_, size, path) in all {
        if total <= keep {
            break;
        }
        if fs::remove_file(path).is_ok() {
            total -= size;
        }
    }
}

/// What the shared thumbnail folders hold (S27): pictures and their bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub files: u64,
    pub bytes: u64,
}

/// The freedesktop folders under `root`: each size's, and every program's `fail/` folder.
/// Nothing else under it, and no link is followed.
fn shared_folders(root: &Path) -> Vec<PathBuf> {
    let is_dir = |path: &Path| fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
    let mut folders: Vec<PathBuf> = Flavor::ALL
        .into_iter()
        .map(|flavor| root.join(flavor.dir()))
        .filter(|folder| is_dir(folder))
        .collect();
    let fail = root.join("fail");
    if is_dir(&fail) {
        folders.extend(
            fs::read_dir(&fail)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .filter(|folder| is_dir(folder)),
        );
    }
    folders
}

/// The thumbnails (`.png` files, not links) directly in `folder`, with their sizes.
fn pictures_in(folder: &Path) -> impl Iterator<Item = (PathBuf, u64)> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)
                .ok()
                .filter(fs::Metadata::is_file)?;
            path.extension()
                .is_some_and(|ext| ext == "png")
                .then_some((path, meta.len()))
        })
}

/// How much the shared thumbnail folders under `root` hold. Blocking: call it in the
/// background.
pub fn usage(root: &Path) -> Usage {
    let mut usage = Usage::default();
    for folder in shared_folders(root) {
        for (_, bytes) in pictures_in(&folder) {
            usage.files += 1;
            usage.bytes += bytes;
        }
    }
    usage
}

/// Delete every thumbnail in the shared folders under `root` (Settings' Clear thumbnails,
/// S27), and only those: the folders stay, and so does anything else under `root`. What was
/// deleted. Every program makes them again as needed. Blocking.
pub fn clear(root: &Path) -> Usage {
    let mut cleared = Usage::default();
    for folder in shared_folders(root) {
        for (path, bytes) in pictures_in(&folder) {
            if fs::remove_file(&path).is_ok() {
                cleared.files += 1;
                cleared.bytes += bytes;
            }
        }
    }
    cleared
}

/// The file's URI as the spec (and GLib/KIO) write it: `file://` plus the absolute path with
/// every byte percent-encoded except unreserved characters and `!$&'()*+,;=:@/`.
pub fn file_uri(path: &Path) -> String {
    let mut out = String::from("file://");
    #[cfg(unix)]
    let bytes = path.as_os_str().as_encoded_bytes();
    #[cfg(windows)]
    let bytes = &*windows_uri_path(path);
    for &b in bytes {
        let keep = b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@/".contains(&b);
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `/C:/a/b` or, on another computer, `server/share/b`: what follows `file://`. Half a UTF-16
/// pair keeps its three bytes, so two such names stay different.
#[cfg(windows)]
fn windows_uri_path(path: &Path) -> Vec<u8> {
    let slashes: Vec<u8> = (path.as_os_str().as_encoded_bytes().iter())
        .map(|&b| if b == b'\\' { b'/' } else { b })
        .collect();
    let plain = slashes.strip_prefix(b"//?/").unwrap_or(&slashes);
    if let Some(share) = plain.strip_prefix(b"UNC/").or(plain.strip_prefix(b"//")) {
        return share.to_vec();
    }
    [b"/", plain].concat()
}

pub fn hash_name(uri: &str) -> String {
    let digest = Md5::digest(uri.as_bytes());
    let mut name = String::with_capacity(36);
    for b in digest {
        name.push_str(&format!("{b:02x}"));
    }
    name.push_str(".png");
    name
}

/// Quick Look's zoomable renders (up to [`FULL_SIZE`] px). Not a spec flavor, so they live in
/// xxplorer's own cache rather than the shared thumbnail directories.
pub const FULL_SIZE: u32 = 4096;

#[cfg(unix)]
pub fn full_root() -> PathBuf {
    xx_desktop::xdg::cache_home().join("xxplorer/full")
}

#[cfg(windows)]
pub fn full_root() -> PathBuf {
    xx_core::paths::cache_home().join("full")
}

/// A current full-size render of `src` in `full_root`, if any.
pub fn lookup_full(full_root: &Path, src: &Source) -> Option<PathBuf> {
    let p = full_root.join(hash_name(&src.uri));
    (p.is_file() && matches(&p, src)).then_some(p)
}

pub fn store_full(
    full_root: &Path,
    src: &Source,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> io::Result<PathBuf> {
    write_png(
        &full_root.join(hash_name(&src.uri)),
        src,
        None,
        width,
        height,
        rgba,
        &[],
    )
}

pub fn thumb_path(root: &Path, flavor: Flavor, uri: &str) -> PathBuf {
    root.join(flavor.dir()).join(hash_name(uri))
}

pub fn fail_path(root: &Path, uri: &str) -> PathBuf {
    root.join("fail").join(FAIL_DIR).join(hash_name(uri))
}

/// What a thumbnail must match to be current.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub path: PathBuf,
    pub uri: String,
    /// Modification time in whole seconds (`Thumb::MTime`).
    pub mtime: i64,
    pub size: u64,
}

impl Source {
    pub fn of(path: &Path) -> io::Result<Self> {
        let meta = fs::metadata(path)?;
        Ok(Self {
            path: path.to_path_buf(),
            uri: file_uri(path),
            mtime: whole_seconds(&meta)?,
            size: meta.len(),
        })
    }
}

#[cfg(unix)]
fn whole_seconds(meta: &fs::Metadata) -> io::Result<i64> {
    Ok(std::os::unix::fs::MetadataExt::mtime(meta))
}

#[cfg(not(unix))]
fn whole_seconds(meta: &fs::Metadata) -> io::Result<i64> {
    let since = meta.modified()?.duration_since(std::time::UNIX_EPOCH);
    Ok(since.map_or_else(
        |before| -(before.duration().as_secs() as i64),
        |since| since.as_secs() as i64,
    ))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup {
    /// A current thumbnail, possibly from a larger flavor than asked for.
    Fresh(PathBuf),
    /// We (this version) failed on this exact file before; don't retry.
    Failed,
    Missing,
}

/// tEXt chunks of a PNG (bounded: thumbnails are small, metadata comes before pixel data).
pub fn text_chunks(path: &Path) -> io::Result<HashMap<String, String>> {
    let mut head = Vec::with_capacity(4096);
    File::open(path)?.take(256 * 1024).read_to_end(&mut head)?;
    let mut out = HashMap::new();
    if !head.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Ok(out);
    }
    let mut i = 8;
    while i + 8 <= head.len() {
        let len = u32::from_be_bytes(head[i..i + 4].try_into().unwrap()) as usize;
        let kind = &head[i + 4..i + 8];
        let Some(data) = head.get(i + 8..i + 8 + len) else {
            break;
        };
        if kind == b"tEXt"
            && let Some(nul) = data.iter().position(|&b| b == 0)
        {
            // tEXt is Latin-1; URIs are ASCII after escaping.
            let key: String = data[..nul].iter().map(|&b| b as char).collect();
            let value: String = data[nul + 1..].iter().map(|&b| b as char).collect();
            out.insert(key, value);
        }
        if kind == b"IDAT" || kind == b"IEND" {
            break;
        }
        i += 12 + len;
    }
    Ok(out)
}

fn matches(path: &Path, src: &Source) -> bool {
    let Ok(text) = text_chunks(path) else {
        return false;
    };
    // KIO (Dolphin) omits the spec's mandatory Thumb::URI; the file name is already
    // md5(uri), so a missing key is accepted and only a different URI is rejected.
    text.get("Thumb::URI").is_none_or(|uri| *uri == src.uri)
        && text
            .get("Thumb::MTime")
            .and_then(|m| m.trim().parse::<i64>().ok())
            == Some(src.mtime)
        && text
            .get("Thumb::Size")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .is_none_or(|s| s == src.size)
}

/// Find a current thumbnail of at least `flavor`'s size (larger ones scale down fine).
pub fn lookup(root: &Path, flavor: Flavor, src: &Source) -> Lookup {
    for f in Flavor::ALL.into_iter().filter(|f| *f >= flavor) {
        let p = thumb_path(root, f, &src.uri);
        if p.is_file() && matches(&p, src) {
            return Lookup::Fresh(p);
        }
    }
    let fail = fail_path(root, &src.uri);
    if fail.is_file() && matches(&fail, src) {
        return Lookup::Failed;
    }
    Lookup::Missing
}

pub(crate) fn ensure_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    // On Windows it inherits the app data folder's access, which is this user's.
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(dir)
}

/// Write an RGBA thumbnail atomically (private temp file, then rename), mode 0600 as the spec
/// asks, with the metadata other readers validate.
#[allow(clippy::too_many_arguments)]
pub fn store(
    root: &Path,
    flavor: Flavor,
    src: &Source,
    mime: Option<&str>,
    width: u32,
    height: u32,
    rgba: &[u8],
    extra: &[(&str, String)],
) -> io::Result<PathBuf> {
    write_png(
        &thumb_path(root, flavor, &src.uri),
        src,
        mime,
        width,
        height,
        rgba,
        extra,
    )
}

/// Record that this file couldn't be thumbnailed (a 1×1 transparent PNG with metadata).
pub fn store_failure(root: &Path, src: &Source) -> io::Result<PathBuf> {
    write_png(
        &fail_path(root, &src.uri),
        src,
        None,
        1,
        1,
        &[0, 0, 0, 0],
        &[],
    )
}

/// The original image's size, when the generator knew it (spec: `Thumb::Image::Width/Height`).
pub fn image_dimensions(thumb: &Path) -> Option<(u32, u32)> {
    let text = text_chunks(thumb).ok()?;
    Some((
        text.get("Thumb::Image::Width")?.parse().ok()?,
        text.get("Thumb::Image::Height")?.parse().ok()?,
    ))
}

fn write_png(
    target: &Path,
    src: &Source,
    mime: Option<&str>,
    width: u32,
    height: u32,
    rgba: &[u8],
    extra: &[(&str, String)],
) -> io::Result<PathBuf> {
    let dir = target.parent().expect("cache paths have a parent");
    ensure_dir(dir)?;
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600));
    let mut tmp = builder
        .prefix(".xxplorer-")
        .suffix(".png")
        .tempfile_in(dir)?;
    {
        let mut enc = png::Encoder::new(tmp.as_file_mut(), width, height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let text = |e: &mut png::Encoder<_>, k: &str, v: &str| {
            e.add_text_chunk(k.to_string(), v.to_string())
                .map_err(io::Error::other)
        };
        text(&mut enc, "Thumb::URI", &src.uri)?;
        text(&mut enc, "Thumb::MTime", &src.mtime.to_string())?;
        text(&mut enc, "Thumb::Size", &src.size.to_string())?;
        if let Some(m) = mime {
            text(&mut enc, "Thumb::Mimetype", m)?;
        }
        text(&mut enc, "Software", "xxplorer")?;
        for (k, v) in extra {
            text(&mut enc, k, v)?;
        }
        let mut w = enc.write_header().map_err(io::Error::other)?;
        w.write_image_data(rgba).map_err(io::Error::other)?;
        w.finish().map_err(io::Error::other)?;
    }
    tmp.as_file_mut().flush()?;
    tmp.persist(target).map_err(|e| e.error)?;
    Ok(target.to_path_buf())
}

/// Don't thumbnail the thumbnail cache itself (spec), nor partial transfer stages.
pub fn should_skip(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
        || path
            .file_name()
            .is_some_and(|n| n.as_encoded_bytes().starts_with(b".xxpart-"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// S27: the size counts, and clearing deletes, only the thumbnails in the freedesktop
    /// folders: not their folders, not other files, not what a link points to.
    #[test]
    fn clearing_deletes_only_the_shared_thumbnails() {
        let root = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let write = |path: PathBuf, bytes: usize| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, vec![0u8; bytes]).unwrap();
            path
        };
        let r = root.path();
        let kept = [
            write(r.join("notes.txt"), 7),
            write(r.join("loose.png"), 7),
            write(r.join("normal/partial.tmp"), 7),
            write(r.join("other/a.png"), 7),
            write(elsewhere.path().join("target.png"), 7),
        ];
        let gone = [
            write(r.join("normal/a.png"), 10),
            write(r.join("large/b.png"), 20),
            write(r.join("xx-large/c.png"), 30),
            write(r.join("fail/gnome-thumbnail-factory/d.png"), 40),
            write(r.join("fail").join(FAIL_DIR).join("e.png"), 50),
        ];
        #[cfg(unix)]
        use std::os::unix::fs::{symlink as symlink_dir, symlink as symlink_file};
        #[cfg(windows)]
        use std::os::windows::fs::{symlink_dir, symlink_file};
        symlink_file(&kept[4], r.join("normal/link.png")).unwrap();
        symlink_dir(elsewhere.path(), r.join("x-large")).unwrap();
        assert_eq!(
            usage(r),
            Usage {
                files: 5,
                bytes: 150
            }
        );
        assert_eq!(
            clear(r),
            Usage {
                files: 5,
                bytes: 150
            }
        );
        assert!(gone.iter().all(|path| !path.exists()));
        assert!(kept.iter().all(|path| path.exists()), "{kept:?}");
        assert!(r.join("normal").is_dir() && r.join("fail").join(FAIL_DIR).is_dir());
        assert!(
            r.join("normal/link.png").symlink_metadata().is_ok(),
            "links stay"
        );
        assert_eq!(usage(r), Usage::default());
        assert_eq!(usage(&r.join("missing")), Usage::default());
    }

    #[test]
    fn pruning_takes_the_oldest_and_only_pictures() {
        let root = tempfile::tempdir().unwrap();
        let make = |name: &str, age: u64| {
            let path = root.path().join("large").join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, [0; 100]).unwrap();
            let then = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(then)
                .unwrap();
            path
        };
        let (old, new, other) = (make("a.png", 99), make("b.png", 1), make("notes.txt", 999));
        prune(root.path(), 200, 100);
        assert!(old.exists(), "under the limit");
        prune(root.path(), 150, 100);
        assert!(!old.exists() && new.exists() && other.exists());
    }

    #[cfg(windows)]
    #[test]
    fn windows_uris_name_the_drive_or_the_server() {
        let uri = |path: &str| file_uri(Path::new(path));
        assert_eq!(uri(r"C:\Users\u\a b.png"), "file:///C:/Users/u/a%20b.png");
        assert_eq!(uri(r"\\?\C:\a.png"), "file:///C:/a.png");
        assert_eq!(uri(r"\\nas\media\é.png"), "file://nas/media/%C3%A9.png");
        assert_eq!(uri(r"\\?\UNC\nas\media\x"), "file://nas/media/x");
    }

    #[cfg(unix)]
    #[test]
    fn uris_escape_like_glib_and_kio() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        assert_eq!(
            file_uri(Path::new("/home/u/a b.png")),
            "file:///home/u/a%20b.png"
        );
        assert_eq!(
            file_uri(Path::new("/x/[1]#?%|é.jpg")),
            "file:///x/%5B1%5D%23%3F%25%7C%C3%A9.jpg"
        );
        assert_eq!(
            file_uri(Path::new("/x/!$&'()*+,;=:@~-_.jpg")),
            "file:///x/!$&'()*+,;=:@~-_.jpg"
        );
        let raw = Path::new(OsStr::from_bytes(b"/x/\xff"));
        assert_eq!(file_uri(raw), "file:///x/%FF");
        // The spec's own example.
        assert_eq!(
            hash_name("file:///home/jens/photos/me.png"),
            "c6ee772d9e49320e97ec29a7eb5b1697.png"
        );
    }

    #[test]
    fn store_lookup_invalidation_and_failures() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("thumbnails");
        let file = d.path().join("pic.png");
        fs::write(&file, b"x").unwrap();
        let src = Source::of(&file).unwrap();
        assert_eq!(lookup(&root, Flavor::Normal, &src), Lookup::Missing);

        let p = store(
            &root,
            Flavor::Large,
            &src,
            Some("image/png"),
            2,
            1,
            &[255; 8],
            &[
                ("Thumb::Image::Width", "4000".into()),
                ("Thumb::Image::Height", "2000".into()),
            ],
        )
        .unwrap();
        assert_eq!(image_dimensions(&p), Some((4000, 2000)));
        assert_eq!(p.parent().unwrap(), root.join("large"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let mode = |path: &Path| fs::metadata(path).unwrap().mode() & 0o777;
            assert_eq!(mode(&p), 0o600);
            assert_eq!(mode(&root.join("large")), 0o700);
        }
        // A larger flavor satisfies a smaller request, not the other way round.
        assert_eq!(
            lookup(&root, Flavor::Normal, &src),
            Lookup::Fresh(p.clone())
        );
        assert_eq!(lookup(&root, Flavor::XLarge, &src), Lookup::Missing);
        let text = text_chunks(&p).unwrap();
        assert_eq!(text["Thumb::URI"], src.uri);
        assert_eq!(text["Thumb::Mimetype"], "image/png");

        // A changed file makes the thumbnail stale.
        let newer = Source {
            mtime: src.mtime + 5,
            ..src.clone()
        };
        assert_eq!(lookup(&root, Flavor::Normal, &newer), Lookup::Missing);

        store_failure(&root, &newer).unwrap();
        assert_eq!(lookup(&root, Flavor::XLarge, &newer), Lookup::Failed);
        assert!(fail_path(&root, &src.uri).starts_with(root.join("fail").join(FAIL_DIR)));
        // The decoded PNG is a valid image.
        let img = image::open(&p).unwrap();
        assert_eq!((img.width(), img.height()), (2, 1));
    }

    #[test]
    fn kio_thumbnails_without_uri_are_accepted() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("thumbnails");
        let file = d.path().join("k.png");
        fs::write(&file, b"x").unwrap();
        let src = Source::of(&file).unwrap();
        // What Dolphin writes: MTime, Size and Mimetype, no URI.
        let p = thumb_path(&root, Flavor::Normal, &src.uri);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        let mut bytes = Vec::new();
        {
            let mut e = png::Encoder::new(&mut bytes, 1, 1);
            e.set_color(png::ColorType::Rgba);
            e.add_text_chunk("Thumb::MTime".into(), src.mtime.to_string())
                .unwrap();
            e.add_text_chunk("Thumb::Size".into(), src.size.to_string())
                .unwrap();
            let mut w = e.write_header().unwrap();
            w.write_image_data(&[0, 0, 0, 255]).unwrap();
        }
        fs::write(&p, &bytes).unwrap();
        assert_eq!(
            lookup(&root, Flavor::Normal, &src),
            Lookup::Fresh(p.clone())
        );
        // A thumbnail naming another file is still refused.
        let other = Source {
            uri: "file:///elsewhere".into(),
            ..src.clone()
        };
        let q = thumb_path(&root, Flavor::Normal, &other.uri);
        store(&root, Flavor::Normal, &src, None, 1, 1, &[0; 4], &[]).unwrap();
        fs::copy(thumb_path(&root, Flavor::Normal, &src.uri), &q).unwrap();
        assert_eq!(lookup(&root, Flavor::Normal, &other), Lookup::Missing);
    }

    #[test]
    fn flavors() {
        assert_eq!(Flavor::for_pixels(64.), Flavor::Normal);
        assert_eq!(Flavor::for_pixels(200.), Flavor::Large);
        assert_eq!(Flavor::for_pixels(2000.), Flavor::XXLarge);
        assert!(should_skip(
            Path::new("/c/thumbnails/normal/x.png"),
            Path::new("/c/thumbnails")
        ));
        assert!(should_skip(
            Path::new("/d/.xxpart-job-1"),
            Path::new("/c/thumbnails")
        ));
    }
}
