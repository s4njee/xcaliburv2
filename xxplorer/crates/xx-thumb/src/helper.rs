//! What the `xxplorer-thumbnailer` helper process does for one file:
//!
//! ```text
//! xxplorer-thumbnailer CACHE_ROOT FLAVOR MIME[;PARENT…] PATH
//! xxplorer-thumbnailer play PATH      (see `media`)
//! ```
//!
//! It caps its own memory and CPU (children inherit the limits; on Windows it can have none), lowers its priority, then
//! decodes with the built-in decoders, an installed `.thumbnailer` (in a Linux sandbox), or the
//! Windows provider and document fallbacks. It writes a cache entry or records a failure so the
//! file isn't retried until it changes.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(unix)]
use anyhow::Context;
use anyhow::bail;
use xx_core::cloud;

use crate::cache::{self, Flavor, Lookup, Source};
use crate::generate;
#[cfg(unix)]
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

/// Limits this process for good. One that Windows can't limit ends here: it is about to decode
/// somebody else's file.
#[cfg(windows)]
pub fn confine() {
    cloud::never_download();
    if let Err(error) = xx_winapi::limits::confine(DATA_LIMIT as usize, CPU_SECONDS as u32) {
        eprintln!("The helper can't be limited: {error}");
        std::process::exit(EXIT_FAILED);
    }
}

#[cfg(unix)]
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

/// Ends a helper with the app that started it, however the app ends, until this is dropped.
#[cfg(windows)]
pub use xx_winapi::limits::Bound;

/// Where to meet a file's contents. [`Sandbox::On`] forks, so it is for the helper, which has
/// one thread.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sandbox {
    On,
    Off,
}

impl Sandbox {
    /// Decode what was opened, at most `max` wide and high.
    fn decode(
        self,
        max: u32,
        work: impl FnOnce() -> anyhow::Result<generate::Thumb>,
    ) -> anyhow::Result<generate::Thumb> {
        #[cfg(target_os = "linux")]
        if self == Sandbox::On {
            return crate::sandbox::decode(max, work);
        }
        let _ = max;
        work()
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
        generate::Opened::open(path, mime).and_then(|file| sandbox.decode(max, || file.decode(max)))
    } else {
        #[cfg(unix)]
        {
            external(sandbox, &thumbnailers::load(), mimes, &src, max).map(|image| {
                generate::Thumb {
                    image,
                    original: None,
                }
            })
        }
        #[cfg(windows)]
        windows_thumbnail(path, max)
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
#[cfg(unix)]
const EXTERNAL_BYTES: u64 = 64 * 1024 * 1024;

/// Whether the Windows helper can draw files like this one. It opens nothing.
#[cfg(windows)]
pub fn windows_supports(path: &Path) -> bool {
    xx_winapi::thumbnails::known(path)
        || (!xx_winapi::volumes::is_remote(path) && crate::documents::kind(path).is_some())
}

#[cfg(windows)]
fn windows_thumbnail(path: &Path, max: u32) -> anyhow::Result<generate::Thumb> {
    use xx_winapi::thumbnails;
    let started = std::time::Instant::now();
    let fallback = crate::documents::kind(path).filter(|_| !xx_winapi::volumes::is_remote(path));
    let drawn = if thumbnails::known(path) {
        match thumbnails::draw(path, max, EXTERNAL_TIMEOUT) {
            Ok(drawn) => drawn,
            Err(error)
                if error.kind() == std::io::ErrorKind::TimedOut || cloud::is_refusal(&error) =>
            {
                return Err(error.into());
            }
            Err(error) => {
                let Some(kind) = fallback else {
                    return Err(error.into());
                };
                return crate::documents::draw(
                    path,
                    kind,
                    max,
                    EXTERNAL_TIMEOUT.saturating_sub(started.elapsed()),
                );
            }
        }
    } else if let Some(kind) = fallback {
        return crate::documents::draw(path, kind, max, EXTERNAL_TIMEOUT);
    } else {
        bail!("No thumbnailer for this type");
    };
    let image = image::RgbaImage::from_raw(drawn.width, drawn.height, drawn.pixels)
        .ok_or_else(|| anyhow::anyhow!("The installed thumbnailer gave no usable picture"))?;
    Ok(generate::Thumb {
        image: generate::fit(image.into(), max),
        original: None,
    })
}

#[cfg(unix)]
fn external(
    sandbox: Sandbox,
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
    let decoded = sandbox.decode(max, || {
        Ok(generate::Thumb {
            image: generate::load_png(&png, max)?,
            original: None,
        })
    });
    decoded
        .map(|thumb| thumb.image)
        .with_context(|| format!("{} wrote no usable image", t.id))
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
    let decode = || {
        let file = generate::Opened::open(path, mime)?;
        let thumb = sandbox.decode(cache::FULL_SIZE, || file.decode(cache::FULL_SIZE))?;
        anyhow::Ok(thumb.image)
    };
    #[cfg(target_os = "macos")]
    let img = if system {
        let read = xx_sys::quick_look::picture(path, cache::FULL_SIZE);
        read.and_then(|read| image::RgbaImage::from_raw(read.width, read.height, read.rgba))
            .context("The system can't read this picture")?
    } else {
        decode()?
    };
    #[cfg(not(target_os = "macos"))]
    let img = decode()?;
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
    if let [play, path] = args
        && play == "play"
    {
        return crate::media::main(Path::new(path));
    }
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

    /// A small file that decodes to 360 MB, which the decoder's own limit allows, and has to be
    /// turned, which takes as much again.
    fn huge_when_turned() -> Vec<u8> {
        use std::io::Write;
        let (width, height) = (10_000_u32, 9_000);
        let mut file = Vec::new();
        let mut info = png::Info::with_size(width, height);
        info.color_type = png::ColorType::Rgba;
        info.bit_depth = png::BitDepth::Eight;
        // Exif with one entry: orientation 6, a quarter turn.
        let exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        info.exif_metadata = Some(exif.as_slice().into());
        let mut writer = png::Encoder::with_info(&mut file, info)
            .unwrap()
            .write_header()
            .unwrap();
        let mut rows = writer.stream_writer().unwrap();
        let row = vec![0; width as usize * 4];
        for _ in 0..height {
            rows.write_all(&row).unwrap();
        }
        rows.finish().unwrap();
        writer.finish().unwrap();
        file
    }

    /// Drawing it takes longer than anybody waits.
    const ENDLESS: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="256" height="256"><filter id="f"><feTurbulence baseFrequency="0" numOctaves="2000000000"/></filter><rect width="256" height="256" filter="url(#f)"/></svg>"#;

    /// WIN-V01: a picture that needs too much memory or time ends the helper, with its limits on,
    /// and nothing else. This process stands for the app.
    #[test]
    fn hostile_pictures_end_only_the_helper() {
        const DIR: &str = "XX_THUMB_HOSTILE_DIR";
        const FILE: &str = "XX_THUMB_HOSTILE_FILE";
        if let (Some(dir), Some(file)) = (std::env::var_os(DIR), std::env::var_os(FILE)) {
            let dir = Path::new(&dir);
            let mime = if file == "endless.svg" {
                "image/svg+xml"
            } else {
                "image/png"
            };
            let (root, file) = (dir.join("thumbnails"), dir.join(file));
            std::process::exit(main(&[
                root.into(),
                "large".into(),
                mime.into(),
                file.into(),
            ]));
        }
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("huge.png"), huge_when_turned()).unwrap();
        std::fs::write(d.path().join("endless.svg"), ENDLESS).unwrap();
        RgbaImage::from_pixel(600, 300, image::Rgba([1, 2, 3, 255]))
            .save(d.path().join("good.png"))
            .unwrap();
        let start = |file: &str| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "helper::tests::hostile_pictures_end_only_the_helper",
                ])
                .arg("--nocapture")
                .env(DIR, d.path())
                .env(FILE, file)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap()
        };
        let mut hostile = vec![("endless.svg", start("endless.svg"))];
        // macOS has no limit on memory that holds.
        if !cfg!(target_os = "macos") {
            hostile.push(("huge.png", start("huge.png")));
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(300);
        for (file, mut helper) in hostile {
            let status = loop {
                if let Some(status) = helper.try_wait().unwrap() {
                    break status;
                }
                if std::time::Instant::now() > deadline {
                    let _ = helper.kill();
                    let _ = helper.wait();
                    panic!("{file}: the helper goes on");
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            println!("{file}: {status}");
            // Killed by the limit, not ended by a decoder's own checks.
            #[cfg(unix)]
            if file == "endless.svg" && cfg!(target_os = "macos") {
                use std::os::unix::process::ExitStatusExt;
                assert!(status.signal().is_some(), "{status}");
            }
            assert!(!status.success(), "{file}");
            let src = Source::of(&d.path().join(file)).unwrap();
            let made = cache::lookup(&d.path().join("thumbnails"), Flavor::Large, &src);
            assert!(!matches!(made, Lookup::Fresh(_)), "{file}");
        }
        assert!(start("good.png").wait().unwrap().success(), "the next one");
    }

    /// The helper's own `main` in a process of its own, since it can't take its limits off.
    #[cfg(windows)]
    #[test]
    fn the_confined_helper_makes_pictures() {
        const DIR: &str = "XX_THUMB_HELPER_DIR";
        if let Some(dir) = std::env::var_os(DIR) {
            let dir = Path::new(&dir);
            let made = |mimes: &str, name: &str| {
                let (root, file) = (dir.join("thumbnails"), dir.join(name));
                main(&[root.into(), "large".into(), mimes.into(), file.into()])
            };
            assert_eq!(made("image/png", "a b.png"), EXIT_OK);
            assert_eq!(made("image/svg+xml", "c.svg"), EXIT_OK);
            assert_eq!(made("image/png", "bad.png"), EXIT_FAILED);
            assert_eq!(made("video/mp4", "d.xx-nobody"), EXIT_FAILED);
            // As if we couldn't read it ourselves: Windows' own program does.
            assert_eq!(made("application/x-other", "e.bmp"), EXIT_OK);
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let picture = d.path().join("a b.png");
        RgbaImage::from_pixel(3000, 2000, image::Rgba([1, 2, 3, 255]))
            .save(&picture)
            .unwrap();
        std::fs::write(d.path().join("bad.png"), "nope").unwrap();
        std::fs::write(d.path().join("d.xx-nobody"), "no thumbnailer").unwrap();
        RgbaImage::from_pixel(300, 200, image::Rgba([1, 2, 3, 255]))
            .save(d.path().join("e.bmp"))
            .unwrap();
        std::fs::write(
            d.path().join("c.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"><rect width="9" height="9"/></svg>"#,
        )
        .unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "helper::tests::the_confined_helper_makes_pictures",
            ])
            .arg("--nocapture")
            .env(DIR, d.path())
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        assert!(String::from_utf8_lossy(&child.stdout).contains("1 passed"));
        let src = Source::of(&picture).unwrap();
        let root = d.path().join("thumbnails");
        assert!(matches!(
            cache::lookup(&root, Flavor::Large, &src),
            Lookup::Fresh(_)
        ));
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
            generate_in(Sandbox::On, &root, Flavor::Large, &mimes, &path)
                .map_err(|error| format!("{error:#}"))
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
        generate_full_in(Sandbox::On, &full, "image/png", &picture).unwrap();
    }

    /// An installed thumbnailer makes its picture, and can't change the file it was given.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_installed_thumbnailer_works_confined() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("a.odd");
        RgbaImage::from_pixel(300, 300, image::Rgba([9, 8, 7, 255]))
            .save_with_format(&file, image::ImageFormat::Png)
            .unwrap();
        let before = std::fs::read(&file).unwrap();
        let with = |exec: &str| {
            let text = format!("[Thumbnailer Entry]\nExec={exec}\nMimeType=x/odd;\n");
            let all = vec![thumbnailers::parse("odd", &text).unwrap()];
            let src = Source::of(&file).unwrap();
            external(Sandbox::On, &all, &["x/odd".into()], &src, 128)
                .map_err(|error| format!("{error:#}"))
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
