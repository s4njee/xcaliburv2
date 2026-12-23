//! Converting on a Mac without Homebrew (MAC-Z5), with the real ImageIO helper, `avconvert` and
//! VideoToolbox. "Without Homebrew" is a search path of /usr/bin and /bin only; the fixtures
//! themselves are made with this Mac's tools (sips always, FFmpeg where installed).
#![cfg(target_os = "macos")]

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;

use exif::{Field, In, Reader, Tag, Value};
use xx_convert::{
    AVCONVERT, Codec, Container, Format, ImageJob, ImageMetadata, Job, Progress, Tools,
    VIDEOTOOLBOX, VideoJob, execute, probe_image, probe_video,
};
use xx_ops::JobControl;

/// The tools a Mac without Homebrew has, plus the ImageIO helper xxplorer ships.
fn clean_mac() -> Tools {
    let helper = Path::new(env!("CARGO_BIN_EXE_xx-imageio"));
    let path = format!(
        "{}:/usr/bin:/bin:/usr/sbin:/sbin",
        helper.parent().unwrap().display()
    );
    Tools::detect_in(path.as_ref())
}

fn ffmpeg() -> Option<PathBuf> {
    ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
}

fn run(command: &mut Command) -> String {
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn convert(tools: &Tools, job: Job, source: &Path) -> anyhow::Result<(PathBuf, Vec<Progress>)> {
    let mut events = Vec::new();
    let report = execute(
        tools,
        &job,
        &[source.to_owned()],
        &JobControl::default(),
        |p| events.push(p),
    )?;
    Ok((
        report.outputs.into_iter().next().expect("an output"),
        events,
    ))
}

/// A 400×225 JPEG whose EXIF says it was turned (orientation 6), with a camera and a location.
fn photo(dir: &Path) -> PathBuf {
    let base = dir.join("base.jpg");
    run(Command::new("/usr/bin/sips")
        .args([
            "-s",
            "format",
            "jpeg",
            "-z",
            "225",
            "400",
            "/System/Library/Desktop Pictures/Mac Blue.heic",
            "--out",
        ])
        .arg(&base));
    let fields = [
        Field {
            tag: Tag::Make,
            ifd_num: In::PRIMARY,
            value: Value::Ascii(vec![b"Acme".to_vec()]),
        },
        Field {
            tag: Tag::Orientation,
            ifd_num: In::PRIMARY,
            value: Value::Short(vec![6]),
        },
        Field {
            tag: Tag::DateTimeOriginal,
            ifd_num: In::PRIMARY,
            value: Value::Ascii(vec![b"2024:05:06 07:08:09".to_vec()]),
        },
        Field {
            tag: Tag::GPSLatitudeRef,
            ifd_num: In::PRIMARY,
            value: Value::Ascii(vec![b"N".to_vec()]),
        },
        Field {
            tag: Tag::GPSLatitude,
            ifd_num: In::PRIMARY,
            value: Value::Rational(vec![(51, 1).into(), (30, 1).into(), (0, 1).into()]),
        },
    ];
    let mut writer = exif::experimental::Writer::new();
    for field in &fields {
        writer.push_field(field);
    }
    let mut tiff = Cursor::new(Vec::new());
    writer.write(&mut tiff, false).unwrap();
    let jpeg = fs::read(&base).unwrap();
    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend(tiff.into_inner());
    let mut out = jpeg[..2].to_vec();
    out.extend([0xff, 0xe1]);
    out.extend(u16::try_from(app1.len() + 2).unwrap().to_be_bytes());
    out.extend(app1);
    out.extend(&jpeg[2..]);
    let photo = dir.join("photo.jpg");
    fs::write(&photo, out).unwrap();
    assert!(exif_of(&photo).is_some_and(|e| e.get_field(Tag::GPSLatitude, In::PRIMARY).is_some()));
    photo
}

fn exif_of(path: &Path) -> Option<exif::Exif> {
    let file = fs::File::open(path).ok()?;
    Reader::new()
        .read_from_container(&mut std::io::BufReader::new(file))
        .ok()
}

fn size_of(path: &Path) -> (u32, u32) {
    let out = run(Command::new("/usr/bin/sips")
        .args(["-g", "pixelWidth", "-g", "pixelHeight"])
        .arg(path));
    let value = |key: &str| {
        out.lines()
            .find_map(|l| l.trim().strip_prefix(key))
            .and_then(|v| v.trim().parse().ok())
            .unwrap()
    };
    (value("pixelWidth:"), value("pixelHeight:"))
}

#[test]
fn a_clean_mac_converts_photos_with_imageio() {
    if !Path::new("/System/Library/Desktop Pictures/Mac Blue.heic").exists() {
        eprintln!("skipped: no system picture to start from");
        return;
    }
    let tools = clean_mac();
    for format in [Format::Jpeg, Format::Heic, Format::Png, Format::Tiff] {
        assert!(tools.image_available(format), "{format:?}");
    }
    assert!(!tools.image_available(Format::WebP) && !tools.image_available(Format::Jxl));
    let dir = tempfile::tempdir().unwrap();
    let source = photo(dir.path());

    // A private copy: upright pixels, and no camera or location left.
    let job = ImageJob {
        format: Format::Jpeg,
        quality: 80,
        ..ImageJob::default()
    };
    let (plain, _) = convert(&tools, Job::Image(job.clone()), &source).unwrap();
    assert_eq!(size_of(&plain), (225, 400), "turned upright");
    let exif = exif_of(&plain);
    let tag = |t| {
        exif.as_ref().and_then(|e| {
            e.get_field(t, In::PRIMARY)
                .map(|f| f.display_value().to_string())
        })
    };
    assert_eq!(tag(Tag::Make), None);
    assert_eq!(tag(Tag::GPSLatitude), None);
    assert!(
        tag(Tag::Orientation).is_none_or(|o| o.contains("row 0 at top")),
        "{:?}",
        tag(Tag::Orientation)
    );

    // Keeping the camera but not the location.
    let sharing = ImageJob {
        metadata: Some(ImageMetadata::SHARING),
        ..job.clone()
    };
    let (shared, _) = convert(&tools, Job::Image(sharing), &source).unwrap();
    let exif = exif_of(&shared).expect("EXIF kept");
    assert!(exif.get_field(Tag::Make, In::PRIMARY).is_some());
    assert!(exif.get_field(Tag::GPSLatitude, In::PRIMARY).is_none());

    // Everything, as HEIC, scaled down.
    let all = ImageJob {
        format: Format::Heic,
        metadata: Some(ImageMetadata::ALL),
        longest_edge: Some(200),
        ..job.clone()
    };
    let (heic, _) = convert(&tools, Job::Image(all), &source).unwrap();
    assert!(
        run(Command::new("/usr/bin/sips")
            .args(["-g", "format"])
            .arg(&heic))
        .contains("heic")
    );
    let (w, h) = size_of(&heic);
    assert!(h == 200 && (112..=113).contains(&w), "{w}×{h}");
    let exif = exif_of(&heic).expect("EXIF kept");
    assert!(exif.get_field(Tag::GPSLatitude, In::PRIMARY).is_some());

    // The header, for sizes and names, and the comparison with its measured size.
    let control = JobControl::default();
    let header = probe_image(&tools, &source, &control).unwrap();
    assert_eq!(header.dimensions, (400, 225));
    assert_eq!(header.orientation, 6);
    let named = ImageJob {
        output: xx_convert::Output {
            pattern: "{date} {w}x{h}".into(),
            ..Default::default()
        },
        ..job.clone()
    };
    let (named, _) = convert(&tools, Job::Image(named), &source).unwrap();
    assert_eq!(named.file_name().unwrap(), "2024-05-06 225x400.jpg");
    let shown = xx_convert::preview_image(&tools, &source, &job, &control).unwrap();
    assert!(shown.is_whole());
    assert_eq!(shown.output, (225, 400));
    assert_eq!(shown.sample_bytes, fs::metadata(&plain).unwrap().len());
    assert_eq!(size_of(&shown.before()), (225, 400));
    assert_eq!(size_of(&shown.after()), (225, 400));

    // What only libvips does is refused, and nothing is written.
    let before = fs::read_dir(dir.path()).unwrap().count();
    let lossless = ImageJob {
        format: Format::Heic,
        lossless: true,
        ..job
    };
    let error = convert(&tools, Job::Image(lossless), &source).unwrap_err();
    assert!(format!("{error:#}").contains("libvips"), "{error:#}");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), before);

    // A file macOS can't read is an error, not an empty image.
    let junk = dir.path().join("junk.jpg");
    fs::write(&junk, b"not an image").unwrap();
    let job = ImageJob {
        format: Format::Png,
        ..ImageJob::default()
    };
    assert!(convert(&tools, Job::Image(job), &junk).is_err());
}

fn movie(dir: &Path) -> Option<PathBuf> {
    let ffmpeg = ffmpeg()?;
    let source = dir.join("clip.mp4");
    run(Command::new(ffmpeg)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=1280x720:r=30:d=4",
            "-f",
            "lavfi",
            "-i",
            "sine=d=4",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
        ])
        .arg(&source));
    Some(source)
}

fn streams(path: &Path) -> String {
    let ffprobe = ffmpeg().unwrap().with_file_name("ffprobe");
    run(Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_name,profile,width,height,pix_fmt:format=duration",
            "-of",
            "compact",
        ])
        .arg(path))
}

#[test]
fn a_clean_mac_converts_movies_with_avconvert() {
    let dir = tempfile::tempdir().unwrap();
    let Some(source) = movie(dir.path()) else {
        eprintln!("skipped: no FFmpeg to make the test movie");
        return;
    };
    let tools = clean_mac();
    let native: Vec<_> = tools
        .hardware
        .iter()
        .filter(|h| h.device == AVCONVERT)
        .map(|h| h.codec)
        .collect();
    assert_eq!(native, [Codec::VtH264, Codec::VtHevc, Codec::VtProRes]);
    let media = probe_video(&tools, &source, &JobControl::default()).unwrap();
    assert_eq!(media.dimensions, Some((1280, 720)));
    assert!(
        media
            .duration_ms
            .is_some_and(|ms| (3900..=4100).contains(&ms)),
        "{:?}",
        media.duration_ms
    );
    assert_eq!(media.codec.as_deref(), Some("h264"));
    assert_eq!(media.audio.len(), 1);

    let job = |codec, container| VideoJob {
        codec,
        container,
        device: Some(AVCONVERT.into()),
        fps: xx_convert::Fps::Source,
        ..VideoJob::default()
    };
    // Trimmed H.264, with progress.
    let trimmed = VideoJob {
        start_ms: 1000,
        end_ms: Some(3000),
        ..job(Codec::VtH264, Container::Mp4)
    };
    let (h264, events) = convert(&tools, Job::video(trimmed), &source).unwrap();
    let info = streams(&h264);
    assert!(
        info.contains("codec_name=h264|") && info.contains("width=1280"),
        "{info}"
    );
    assert!(info.contains("codec_name=aac"), "{info}");
    let duration: f64 = info
        .split("duration=")
        .nth(1)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!((1.9..=2.1).contains(&duration), "{duration}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Progress::Encoding { .. }))
    );

    let (hevc, _) = convert(
        &tools,
        Job::video(job(Codec::VtHevc, Container::Mp4)),
        &source,
    )
    .unwrap();
    assert!(streams(&hevc).contains("codec_name=hevc|"));

    let (prores, _) = convert(
        &tools,
        Job::video(job(Codec::VtProRes, Container::Mov)),
        &source,
    )
    .unwrap();
    assert!(prores.extension().is_some_and(|e| e == "mov"));
    assert!(streams(&prores).contains("codec_name=prores|"));

    let wrong = job(Codec::VtProRes, Container::Mp4);
    assert!(convert(&tools, Job::video(wrong), &source).is_err());
    let paced = VideoJob {
        fps: xx_convert::Fps::Constant(24),
        ..job(Codec::VtH264, Container::Mp4)
    };
    let error = convert(&tools, Job::video(paced), &source).unwrap_err();
    assert!(format!("{error:#}").contains("FFmpeg"), "{error:#}");

    // Something AVFoundation can't open.
    let mkv = dir.path().join("clip.mkv");
    fs::write(&mkv, b"\x1a\x45\xdf\xa3 not really").unwrap();
    assert!(convert(&tools, Job::video(job(Codec::VtH264, Container::Mp4)), &mkv).is_err());
}

#[test]
fn videotoolbox_encodes_through_ffmpeg_where_it_is_installed() {
    let dir = tempfile::tempdir().unwrap();
    let Some(source) = movie(dir.path()) else {
        eprintln!("skipped: no FFmpeg");
        return;
    };
    let path = format!(
        "{}:/usr/bin:/bin",
        ffmpeg().unwrap().parent().unwrap().display()
    );
    let tools = Tools::detect_in(path.as_ref());
    let found: Vec<_> = tools
        .hardware
        .iter()
        .filter(|h| h.device == VIDEOTOOLBOX)
        .map(|h| h.codec)
        .collect();
    if !found.contains(&Codec::VtHevc) {
        eprintln!("skipped: this FFmpeg has no working VideoToolbox HEVC encoder ({found:?})");
        return;
    }
    assert!(
        tools.hardware.iter().all(|h| h.device != AVCONVERT),
        "avconvert only stands in for FFmpeg"
    );
    let job = |codec, container| VideoJob {
        codec,
        container,
        device: Some(VIDEOTOOLBOX.into()),
        height: Some(480),
        fps: xx_convert::Fps::Source,
        ..VideoJob::default()
    };
    let (hevc, _) = convert(
        &tools,
        Job::video(job(Codec::VtHevc, Container::Mp4)),
        &source,
    )
    .unwrap();
    let info = streams(&hevc);
    assert!(
        info.contains("codec_name=hevc|profile=Main|") && info.contains("height=480"),
        "{info}"
    );
    if found.contains(&Codec::VtHevc10) {
        let (ten, _) = convert(
            &tools,
            Job::video(job(Codec::VtHevc10, Container::Mp4)),
            &source,
        )
        .unwrap();
        assert!(
            streams(&ten).contains("profile=Main 10"),
            "{}",
            streams(&ten)
        );
    }
    if found.contains(&Codec::VtProRes) {
        let (prores, _) = convert(
            &tools,
            Job::video(job(Codec::VtProRes, Container::Mov)),
            &source,
        )
        .unwrap();
        let info = streams(&prores);
        assert!(
            info.contains("codec_name=prores|profile=Standard"),
            "{info}"
        );
    }
}

/// A disk image mounted read-only, detached again when dropped.
struct ReadOnlyDisk(PathBuf);

impl Drop for ReadOnlyDisk {
    fn drop(&mut self) {
        let _ = Command::new("/usr/bin/hdiutil")
            .args(["detach", "-quiet", "-force"])
            .arg(&self.0)
            .status();
    }
}

/// CV-1203: nothing is encoded for a disk or a folder that can't take the result.
#[test]
fn read_only_destinations_are_refused_before_anything_is_encoded() {
    use std::os::unix::fs::PermissionsExt;

    if !Path::new("/System/Library/Desktop Pictures/Mac Blue.heic").exists() {
        eprintln!("skipped: no system picture to start from");
        return;
    }
    let tools = clean_mac();
    let job = |folder: Option<PathBuf>| {
        Job::Image(ImageJob {
            format: Format::Jpeg,
            output: xx_convert::Output {
                folder,
                pattern: "{name} small".into(),
                ..Default::default()
            },
            ..ImageJob::default()
        })
    };
    let dir = tempfile::tempdir().unwrap();
    let pictures = dir.path().join("pictures");
    fs::create_dir(&pictures).unwrap();
    let source = photo(&pictures);

    let locked = dir.path().join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
    let refused = convert(&tools, job(Some(locked.clone())), &source).unwrap_err();
    assert!(
        format!("{refused:#}").contains("Cannot stage data in"),
        "{refused:#}"
    );
    assert_eq!(fs::read_dir(&locked).unwrap().count(), 0);

    let (image, mount) = (dir.path().join("disk.dmg"), dir.path().join("disk"));
    run(Command::new("/usr/bin/hdiutil")
        .args(["create", "-quiet", "-fs", "HFS+", "-srcfolder"])
        .arg(&pictures)
        .arg(&image));
    fs::create_dir(&mount).unwrap();
    run(Command::new("/usr/bin/hdiutil")
        .args([
            "attach",
            "-quiet",
            "-readonly",
            "-nobrowse",
            "-noautoopen",
            "-mountpoint",
        ])
        .arg(&mount)
        .arg(&image));
    let disk = ReadOnlyDisk(mount);
    // Beside the picture on the disk, and into the disk from elsewhere.
    for (folder, from) in [
        (None, disk.0.join("photo.jpg")),
        (Some(disk.0.clone()), source.clone()),
    ] {
        let refused = convert(&tools, job(folder), &from).unwrap_err();
        assert!(format!("{refused:#}").contains("read-only"), "{refused:#}");
    }
    // From the disk to a folder that can be written.
    let (copy, _) = convert(
        &tools,
        job(Some(pictures.clone())),
        &disk.0.join("photo.jpg"),
    )
    .unwrap();
    assert!(copy.starts_with(pictures.canonicalize().unwrap()));
}
