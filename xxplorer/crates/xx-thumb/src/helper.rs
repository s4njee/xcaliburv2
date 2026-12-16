//! What the `xxplorer-thumbnailer` helper process does for one file:
//!
//! ```text
//! xxplorer-thumbnailer CACHE_ROOT FLAVOR MIME[;PARENT…] PATH
//! ```
//!
//! It caps its own memory and CPU (children inherit the limits), lowers its priority, then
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

/// Generate one thumbnail. `mimes` is the file's type followed by its ancestors.
pub fn generate(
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
        generate::builtin_thumb(path, mime, max)
    } else {
        external(mimes, &src, max).map(|image| generate::Thumb {
            image,
            original: None,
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

fn external(mimes: &[String], src: &Source, max: u32) -> anyhow::Result<image::RgbaImage> {
    let all = thumbnailers::load();
    let t = thumbnailers::find(&all, mimes).context("No thumbnailer for this type")?;
    let dir = tempfile::Builder::new()
        .prefix("xxplorer-thumb-")
        .tempdir()?;
    let out = dir.path().join("out.png");
    let argv = thumbnailers::command(t, &src.path, &src.uri, &out, max);
    thumbnailers::run(&argv, EXTERNAL_TIMEOUT)?;
    generate::load_png(&out, max).with_context(|| format!("{} wrote no usable image", t.id))
}

/// Quick Look's zoomable render: built-in decoders only, up to `FULL_SIZE` px, into
/// `full_root` (xxplorer's own cache).
pub fn generate_full(full_root: &Path, mime: &str, path: &Path) -> anyhow::Result<PathBuf> {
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
        return match generate_full(Path::new(root), mime, Path::new(path)) {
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
    match generate(Path::new(root), flavor, &mimes, Path::new(path)) {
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
}
