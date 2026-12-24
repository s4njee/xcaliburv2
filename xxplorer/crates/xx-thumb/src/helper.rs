//! What the `xxplorer-thumbnailer` helper process does for one file:
//!
//! ```text
//! xxplorer-thumbnailer CACHE_ROOT FLAVOR MIME[;PARENT…] PATH
//! ```
//!
//! It caps its own memory and CPU (children inherit the limits), lowers its priority, on Linux
//! gives up what the work doesn't need (`sandbox`), then
//! decodes with the built-in decoders or an installed `.thumbnailer`, and writes the cache
//! entry, or a failure entry so the file isn't retried until it changes.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};
use xx_core::cloud;

use crate::cache::{self, Flavor, Lookup, Source};
use crate::generate;
use crate::thumbnailers;

/// Per-helper limits (plan §6.3: "sandboxed with a timeout and a 512 MB rlimit").
pub const DATA_LIMIT: u64 = 512 * 1024 * 1024;
pub const CPU_SECONDS: u64 = 20;
pub const EXTERNAL_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Stored(PathBuf),
    /// Already fresh in the cache (another program or an earlier request made it).
    Cached(PathBuf),
}

/// Exit codes the UI interprets.
pub const EXIT_OK: i32 = 0;
pub const EXIT_FAILED: i32 = 2;
pub const EXIT_USAGE: i32 = 64;

pub fn confine() {
    cloud::never_download();
    use rustix::process::{Resource, Rlimit, setpriority_process, setrlimit};
    let cap = |r, v| {
        let _ = setrlimit(
            r,
            Rlimit {
                current: Some(v),
                maximum: Some(v),
            },
        );
    };
    cap(Resource::Data, DATA_LIMIT);
    cap(Resource::Cpu, CPU_SECONDS);
    cap(Resource::Core, 0);
    let _ = setpriority_process(None, 10);
}

/// Whether to give up, for good, what the work ahead doesn't need. For a process that makes one
/// thumbnail and ends; the limits would stay with a caller that goes on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sandbox {
    On,
    Off,
}

impl Sandbox {
    /// Before the first byte of `source` is decoded here.
    #[cfg_attr(target_os = "macos", allow(unused_variables))]
    fn decode_only(self, source: &Path, cache: &Path) -> anyhow::Result<()> {
        #[cfg(target_os = "linux")]
        if self == Sandbox::On {
            cache::ensure_dir(cache)?;
            crate::sandbox::decode_only(source, cache).context("Can't confine the decoder")?;
        }
        Ok(())
    }
}

/// Generate one thumbnail. `mimes` is the file's type followed by its ancestors.
pub fn generate(
    root: &Path,
    flavor: Flavor,
    mimes: &[String],
    path: &Path,
) -> anyhow::Result<Outcome> {
    generate_in(Sandbox::Off, root, flavor, mimes, path)
}

fn generate_in(
    sandbox: Sandbox,
    root: &Path,
    flavor: Flavor,
    mimes: &[String],
    path: &Path,
) -> anyhow::Result<Outcome> {
    let src = Source::of(path)?;
    if cache::should_skip(path, root) {
        bail!("Not thumbnailing the thumbnail cache");
    }
    if let Lookup::Fresh(p) = cache::lookup(root, flavor, &src) {
        return Ok(Outcome::Cached(p));
    }
    cloud::local(path)?;
    let max = flavor.size();
    let mime = mimes.first().map(String::as_str).unwrap_or_default();
    let thumb = if generate::builtin_supports(mime) {
        sandbox.decode_only(path, root)?;
        generate::builtin_thumb(path, mime, max)
    } else {
        external(sandbox, root, &thumbnailers::load(), mimes, &src, max).map(|image| {
            generate::Thumb {
                image,
                original: None,
            }
        })
    };
    match thumb {
        Ok(t) => {
            let extra: Vec<(&str, String)> = t
                .original
                .map(|(w, h)| {
                    vec![
                        ("Thumb::Image::Width", w.to_string()),
                        ("Thumb::Image::Height", h.to_string()),
                    ]
                })
                .unwrap_or_default();
            let img = t.image;
            let p = cache::store(
                root,
                flavor,
                &src,
                Some(mime),
                img.width(),
                img.height(),
                img.as_raw(),
                &extra,
            )?;
            Ok(Outcome::Stored(p))
        }
        Err(err) => {
            // Don't remember a failure when the file changed under us, or when its contents
            // weren't here; just report it.
            let elsewhere = err
                .chain()
                .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
                .any(cloud::is_refusal);
            if !elsewhere
                && !cloud::online_only(path)
                && Source::of(path).is_ok_and(|now| now == src)
            {
                let _ = cache::store_failure(root, &src);
            }
            Err(err)
        }
    }
}

/// Larger than any PNG of a thumbnail's size.
const EXTERNAL_BYTES: u64 = 64 * 1024 * 1024;

fn external(
    sandbox: Sandbox,
    root: &Path,
    all: &[thumbnailers::Thumbnailer],
    mimes: &[String],
    src: &Source,
    max: u32,
) -> anyhow::Result<image::RgbaImage> {
    let t = thumbnailers::find(all, mimes).context("No thumbnailer for this type")?;
    let dir = tempfile::Builder::new()
        .prefix("xxplorer-thumb-")
        .tempdir()?;
    let out = dir.path().join("out.png");
    let argv = thumbnailers::command(t, &src.path, &src.uri, &out, max);
    let own = (sandbox == Sandbox::On).then(|| dir.path());
    thumbnailers::run(&argv, EXTERNAL_TIMEOUT, own)?;
    // Only a plain file: a link or a pipe left there could lead anywhere, or nowhere.
    let written = std::fs::symlink_metadata(&out).ok();
    if !written.is_some_and(|meta| meta.is_file() && meta.len() <= EXTERNAL_BYTES) {
        bail!("{} wrote no usable image", t.id);
    }
    let png = std::fs::read(&out)?;
    drop(dir);
    sandbox.decode_only(&src.path, root)?;
    generate::load_png(&png, max).with_context(|| format!("{} wrote no usable image", t.id))
}

/// Quick Look's zoomable render: built-in decoders only, up to `FULL_SIZE` px, into
/// `full_root` (xxplorer's own cache).
pub fn generate_full(full_root: &Path, mime: &str, path: &Path) -> anyhow::Result<PathBuf> {
    generate_full_in(Sandbox::Off, full_root, mime, path)
}

fn generate_full_in(
    sandbox: Sandbox,
    full_root: &Path,
    mime: &str,
    path: &Path,
) -> anyhow::Result<PathBuf> {
    let builtin = generate::builtin_supports(mime);
    // ImageIO reads HEIC, camera raw files and more.
    let system = cfg!(target_os = "macos") && mime.starts_with("image/") && !builtin;
    if !(builtin || system) || mime == generate::DIRECTORY {
        bail!("No full-size renderer for {mime}");
    }
    let src = Source::of(path)?;
    if let Some(p) = cache::lookup_full(full_root, &src) {
        return Ok(p);
    }
    cloud::local(path)?;
    sandbox.decode_only(path, full_root)?;
    #[cfg(target_os = "macos")]
    let img = if system {
        let read = xx_sys::quick_look::picture(path, cache::FULL_SIZE);
        read.and_then(|read| image::RgbaImage::from_raw(read.width, read.height, read.rgba))
            .context("The system can't read this picture")?
    } else {
        generate::builtin(path, mime, cache::FULL_SIZE)?
    };
    #[cfg(target_os = "linux")]
    let img = generate::builtin(path, mime, cache::FULL_SIZE)?;
    Ok(cache::store_full(
        full_root,
        &src,
        img.width(),
        img.height(),
        img.as_raw(),
    )?)
}

/// Entry point for the helper binary. Returns the process exit code.
pub fn main(args: &[OsString]) -> i32 {
    let [root, flavor, mimes, path] = args else {
        eprintln!("usage: xxplorer-thumbnailer CACHE_ROOT FLAVOR MIME[;PARENT…] PATH");
        return EXIT_USAGE;
    };
    let (Some(flavor), Some(mimes)) = (flavor.to_str(), mimes.to_str()) else {
        eprintln!("Thumbnail flavor and MIME types must be text");
        return EXIT_USAGE;
    };
    if flavor == "full" {
        confine();
        let mime = mimes.split(';').next().unwrap_or_default();
        return match generate_full_in(Sandbox::On, Path::new(root), mime, Path::new(path)) {
            Ok(_) => EXIT_OK,
            Err(err) => {
                eprintln!("{err:#}");
                EXIT_FAILED
            }
        };
    }
    let Some(flavor) = Flavor::parse(flavor) else {
        eprintln!("unknown flavor {flavor}");
        return EXIT_USAGE;
    };
    confine();
    let mimes: Vec<String> = mimes
        .split(';')
        .filter(|m| !m.is_empty())
        .map(String::from)
        .collect();
    match generate_in(
        Sandbox::On,
        Path::new(root),
        flavor,
        &mimes,
        Path::new(path),
    ) {
        Ok(_) => EXIT_OK,
        Err(err) => {
            eprintln!("{err:#}");
            EXIT_FAILED
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbaImage;

    #[test]
    fn full_renders_go_to_the_private_cache() {
        let d = tempfile::tempdir().unwrap();
        let full = d.path().join("xxplorer-full");
        let pic = d.path().join("huge.png");
        RgbaImage::from_pixel(5000, 100, image::Rgba([9, 9, 9, 255]))
            .save(&pic)
            .unwrap();
        let p = generate_full(&full, "image/png", &pic).unwrap();
        assert!(p.starts_with(&full));
        let img = image::open(&p).unwrap();
        assert_eq!(img.width(), cache::FULL_SIZE);
        assert_eq!(
            generate_full(&full, "image/png", &pic).unwrap(),
            p,
            "reused"
        );
        assert!(generate_full(&full, "video/mp4", &pic).is_err());
    }

    #[test]
    fn generates_once_then_reuses_and_records_failures() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("thumbnails");
        let pic = d.path().join("pic.png");
        RgbaImage::from_pixel(600, 300, image::Rgba([1, 2, 3, 255]))
            .save(&pic)
            .unwrap();
        let mimes = vec!["image/png".to_string()];
        let first = generate(&root, Flavor::Large, &mimes, &pic).unwrap();
        let Outcome::Stored(p) = first else {
            panic!("expected a new thumbnail")
        };
        let img = image::open(&p).unwrap();
        assert_eq!((img.width(), img.height()), (256, 128));
        assert_eq!(
            generate(&root, Flavor::Normal, &mimes, &pic).unwrap(),
            Outcome::Cached(p)
        );

        let bad = d.path().join("bad.png");
        std::fs::write(&bad, b"nope").unwrap();
        assert!(generate(&root, Flavor::Normal, &mimes, &bad).is_err());
        let src = Source::of(&bad).unwrap();
        assert_eq!(cache::lookup(&root, Flavor::Normal, &src), Lookup::Failed);

        let unknown = d.path().join("x.weird");
        std::fs::write(&unknown, b"?").unwrap();
        assert!(
            generate(
                &root,
                Flavor::Normal,
                &["application/x-weird".into()],
                &unknown
            )
            .is_err()
        );
    }

    /// Everything the helper makes itself still works with its limits on.
    #[cfg(target_os = "linux")]
    #[test]
    fn every_built_in_kind_works_confined() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("new/thumbnails");
        let folder = d.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        let picture = RgbaImage::from_pixel(900, 300, image::Rgba([1, 2, 3, 255]));
        let picture = image::DynamicImage::from(picture).to_rgb8();
        for name in ["a.png", "b.jpg", "c.gif", "d.webp", "e.tiff", "f.bmp"] {
            picture.save(folder.join(name)).unwrap();
        }
        std::fs::write(
            folder.join("g.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"><rect width="9" height="9"/></svg>"#,
        )
        .unwrap();
        std::fs::write(folder.join("bad.png"), "nope").unwrap();
        let confined = |mime: &str, path: PathBuf| {
            let (root, mimes) = (root.clone(), vec![mime.to_owned()]);
            // The limits stay with the thread.
            std::thread::spawn(move || {
                let made = generate_in(Sandbox::On, &root, Flavor::Large, &mimes, &path);
                assert!(std::fs::read_dir("/etc").is_err() || !landlock());
                made.map_err(|error| format!("{error:#}"))
            })
            .join()
            .unwrap()
        };
        for (name, mime) in [
            ("a.png", "image/png"),
            ("b.jpg", "image/jpeg"),
            ("c.gif", "image/gif"),
            ("d.webp", "image/webp"),
            ("e.tiff", "image/tiff"),
            ("f.bmp", "image/bmp"),
            ("g.svg", "image/svg+xml"),
        ] {
            let made = confined(mime, folder.join(name));
            assert!(matches!(made, Ok(Outcome::Stored(_))), "{name}: {made:?}");
        }
        let made = confined(generate::DIRECTORY, folder.clone());
        assert!(matches!(made, Ok(Outcome::Stored(_))), "{made:?}");
        // A failure is remembered from inside too.
        let bad = folder.join("bad.png");
        assert!(confined("image/png", bad.clone()).is_err());
        let src = Source::of(&bad).unwrap();
        assert_eq!(cache::lookup(&root, Flavor::Large, &src), Lookup::Failed);

        let full = d.path().join("full");
        let picture = folder.join("a.png");
        std::thread::spawn(move || {
            generate_full_in(Sandbox::On, &full, "image/png", &picture).unwrap();
        })
        .join()
        .unwrap();
    }

    /// An installed thumbnailer makes its picture, and can't change the file it was given.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_installed_thumbnailer_works_confined() {
        let d = tempfile::tempdir().unwrap();
        let (root, file) = (d.path().join("thumbnails"), d.path().join("a.odd"));
        RgbaImage::from_pixel(300, 300, image::Rgba([9, 8, 7, 255]))
            .save_with_format(&file, image::ImageFormat::Png)
            .unwrap();
        let before = std::fs::read(&file).unwrap();
        let with = |exec: &str| {
            let text = format!("[Thumbnailer Entry]\nExec={exec}\nMimeType=x/odd;\n");
            let all = vec![thumbnailers::parse("odd", &text).unwrap()];
            let (root, src) = (root.clone(), Source::of(&file).unwrap());
            std::thread::spawn(move || {
                external(Sandbox::On, &root, &all, &["x/odd".into()], &src, 128)
                    .map_err(|error| format!("{error:#}"))
            })
            .join()
            .unwrap()
        };
        let image = with("cp %i %o").unwrap();
        assert_eq!((image.width(), image.height()), (128, 128));
        assert!(with("ln -s %i %o").unwrap_err().contains("no usable image"));
        assert!(with("mkfifo %o").unwrap_err().contains("no usable image"));
        if landlock() {
            assert!(with("cp /dev/null %i").is_err());
            assert_eq!(std::fs::read(&file).unwrap(), before);
        }
    }

    #[cfg(target_os = "linux")]
    fn landlock() -> bool {
        crate::sandbox::landlock_version() > 0
    }
}
