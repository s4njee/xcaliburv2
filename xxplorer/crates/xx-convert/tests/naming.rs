use std::ffi::OsString;
use std::fs::{self, File, FileTimes};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, UNIX_EPOCH};

use xx_convert::{
    Codec, Format, ImageGeometry, ImageJob, ImageResize, Job, Output, Progress, Rotation, Tools,
    VideoGeometry, VideoJob, VideoSize, execute, preview_names, probe_image, probe_video,
};
use xx_ops::JobControl;

/// Windows has only text in names.
fn name(bytes: &[u8]) -> OsString {
    #[cfg(unix)]
    return std::os::unix::ffi::OsStringExt::from_vec(bytes.to_vec());
    #[cfg(windows)]
    String::from_utf8_lossy(bytes).into_owned().into()
}

fn present(tool: &str) -> bool {
    Command::new(tool)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
}

fn run(command: &mut Command) {
    let process = command.output().unwrap();
    assert!(
        process.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&process.stderr)
    );
}

fn photo(path: &Path, width: u32, height: u32) {
    run(Command::new("vips").arg("black").arg(path).args([
        width.to_string(),
        height.to_string(),
        "--bands=3".into(),
    ]));
}

#[test]
fn mixed_batch_names_match_the_written_geometry_and_original_dates() {
    let tools = Tools::cached();
    if !tools.image_available(Format::Png) || !present("vipsheader") || !present("exiv2") {
        eprintln!(
            "Skipping image naming fixture: libvips CLI with PNG support and Exiv2 are required"
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let camera = dir.path().join("camera.jpg");
    let bare = dir.path().join(name(b"bare-\xff.png"));
    // vips treats its output as text, so generate a clean alias before renaming.
    let png = dir.path().join("bare.png");
    photo(&camera, 401, 301);
    photo(&png, 331, 159);
    fs::rename(png, &bare).unwrap();
    run(Command::new("exiv2")
        .args([
            "-Mset Exif.Photo.DateTimeOriginal Ascii 2020:08:03 01:02:03",
            "-Mset Exif.Photo.OffsetTimeOriginal Ascii +14:00",
            "-Mset Exif.Image.Orientation Short 6",
            "mo",
        ])
        .arg(&camera));
    let mtime = UNIX_EPOCH + Duration::from_secs(946_684_800);
    for path in [&camera, &bare] {
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(mtime))
            .unwrap();
    }
    let original = fs::read(&camera).unwrap();
    let export = dir.path().join(name(b"export-\xff"));
    fs::create_dir(&export).unwrap();
    let image = ImageJob {
        format: Format::Png,
        metadata: Some(Default::default()),
        geometry: Some(ImageGeometry {
            resize: ImageResize::Longest(170),
            rotation: Rotation::Clockwise90,
            ..ImageGeometry::default()
        }),
        output: Output {
            folder: Some(export.clone()),
            pattern: "{n}-{name}-{date}-{w}x{h}".into(),
            ..Output::default()
        },
        ..ImageJob::default()
    };
    let job = Job::Image(image);
    let control = JobControl::default();
    let paths = [camera.clone(), bare];
    let expected = [
        export.join("1-camera-2020-08-03-170x128.png"),
        export.join(name(b"2-bare-\xff-2000-01-01-82x170.png")),
    ];
    assert_eq!(
        preview_names(tools, &job.name_plan_request().unwrap(), &paths, &control).unwrap(),
        expected
    );
    assert!(fs::read_dir(&export).unwrap().next().is_none());
    let report = execute(tools, &job, &paths, &control, |_| {}).unwrap();
    assert_eq!(report.outputs, expected);
    for (path, expected) in report.outputs.iter().zip([(170, 128), (82, 170)]) {
        assert_eq!(
            probe_image(tools, path, &control).unwrap().dimensions,
            expected
        );
        assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), mtime);
    }
    assert_eq!(fs::read(camera).unwrap(), original);
}

#[test]
fn collisions_from_dates_and_dimensions_fail_before_the_first_encode() {
    let tools = Tools::cached();
    if !tools.image_available(Format::Png) || !present("vipsheader") {
        eprintln!("Skipping collision fixture: libvips CLI with PNG support is required");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let paths = [dir.path().join("red.png"), dir.path().join("blue.png")];
    photo(&paths[0], 64, 48);
    fs::copy(&paths[0], &paths[1]).unwrap();
    for path in &paths {
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(UNIX_EPOCH))
            .unwrap();
    }
    let image = ImageJob {
        format: Format::Png,
        output: Output {
            pattern: "{date}-{w}x{h}".into(),
            subfolder: Some("not-created".into()),
            ..Output::default()
        },
        ..ImageJob::default()
    };
    let job = Job::Image(image);
    let control = JobControl::default();
    let expected = "1970-01-01-64x48.png";
    for err in [
        preview_names(tools, &job.name_plan_request().unwrap(), &paths, &control).unwrap_err(),
        execute(tools, &job, &paths, &control, |phase| {
            assert!(matches!(phase, Progress::Waiting))
        })
        .unwrap_err(),
    ] {
        let display = format!("{err:#}");
        assert!(
            display.contains(expected) && display.contains("adding {n}"),
            "{display}"
        );
    }
    assert!(!dir.path().join("not-created").exists());
}

#[test]
fn video_names_use_the_metadata_date_and_encoded_dimensions() {
    let tools = Tools::cached();
    if !tools.video_available(Codec::H264) || !present("ffprobe") {
        eprintln!("Skipping video naming fixture: FFmpeg with libx264 and FFprobe are required");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // Planned names have symlinks resolved, and macOS's temporary folder is behind one.
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let source = root.join("clip.mp4");
    run(Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=640x360:r=15:d=0.4",
            "-c:v",
            "libx264",
            "-metadata",
            "creation_time=2023-06-22T12:34:56Z",
        ])
        .arg(&source));
    let job = Job::video(VideoJob {
        geometry: Some(VideoGeometry {
            size: VideoSize::Custom {
                width: 379,
                height: 203,
                keep_aspect: false,
            },
            ..VideoGeometry::default()
        }),
        output: Output {
            pattern: "{name}-{date}-{w}x{h}".into(),
            ..Output::default()
        },
        audio: false,
        ..VideoJob::default()
    });
    let paths = [source];
    let control = JobControl::default();
    let expected = root.join("clip-2023-06-22-378x202.mp4");
    let request = job.name_plan_request().unwrap();
    assert_eq!(
        preview_names(tools, &request, &paths, &control).unwrap(),
        std::slice::from_ref(&expected)
    );
    let result = execute(tools, &job, &paths, &control, |_| {}).unwrap();
    assert_eq!(result.outputs, std::slice::from_ref(&expected));
    assert_eq!(
        probe_video(tools, &expected, &control).unwrap().dimensions,
        Some((378, 202))
    );
}
