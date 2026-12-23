//! Converting on a Mac without Homebrew (MAC-Z5). Video goes through `avconvert`, AVFoundation's
//! own converter in /usr/bin, which encodes on Apple's hardware. Images go through `xx-imageio`,
//! a helper shipped beside xxplorer that calls ImageIO (it reads HEIC, AVIF and camera RAW).
//!
//! Both run as child processes, like FFmpeg and libvips, so a bad file can't take the app down
//! and a job can be cancelled. Each is used only when its Homebrew counterpart is missing; what
//! they can't do (filters, subtitles, colour conversion) is refused with the reason, not dropped.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use xx_ops::JobControl;

use crate::process::{Deadline, supervise};
use crate::{AudioStream, Codec, Format, ImageJob, Media, PassMode, VideoJob, mp4_colour};

/// The ImageIO helper's program name.
pub(crate) const IMAGEIO: &str = "xx-imageio";

/// The formats `helper --formats` says ImageIO can write here (AVIF needs macOS 15 or later).
pub(crate) fn writable_formats(helper: &Path) -> Vec<Format> {
    let mut formats = Vec::new();
    let _ = supervise(
        Command::new(helper).arg("--formats"),
        &JobControl::default(),
        Deadline::Wall(Duration::from_secs(5)),
        false,
        |line| {
            formats.extend(
                Format::ALL
                    .into_iter()
                    .filter(|format| format.extension() == line.trim()),
            );
            false
        },
    );
    formats
}

/// What a movie holds, read from its own boxes: AVFoundation reads only MP4 and QuickTime.
pub(crate) fn probe(source: &Path) -> Result<Media> {
    let movie = mp4_colour::movie(source)
        .context("Without FFmpeg, only MP4 and QuickTime movies can be converted")?;
    let codec = movie.codec.map(|code| {
        match &code {
            b"avc1" | b"avc3" => "h264",
            b"hvc1" | b"hev1" | b"dvh1" | b"dvhe" => "hevc",
            b"apch" | b"apcn" | b"apcs" | b"apco" | b"ap4h" | b"ap4x" => "prores",
            b"av01" => "av1",
            b"vp09" => "vp9",
            b"mp4v" => "mpeg4",
            _ => return String::from_utf8_lossy(&code).trim().to_owned(),
        }
        .to_owned()
    });
    let mut media = Media {
        duration_ms: movie.duration_ms,
        dimensions: movie.dimensions,
        codec,
        audio: if movie.has_audio {
            vec![AudioStream::default()]
        } else {
            Vec::new()
        },
        ..Media::default()
    };
    ensure!(
        media.dimensions.is_some(),
        "This movie has no video track AVFoundation can read"
    );
    crate::tools::fill_colour(&mut media, movie.colour);
    Ok(media)
}

/// Refuse the settings `avconvert` can't carry out, naming the first one.
pub(crate) fn validate(job: &VideoJob, media: &Media) -> Result<()> {
    let needs = |what: &str| format!("{what} needs FFmpeg. Install it, or turn that setting off");
    ensure!(
        matches!(job.codec, Codec::VtH264 | Codec::VtHevc | Codec::VtProRes),
        "Without FFmpeg, a Mac converts to H.264, H.265 or ProRes"
    );
    ensure!(
        job.codec.accepts(job.container) && job.container.quicktime(),
        "{} goes in {}",
        job.codec.label(),
        if job.codec == Codec::VtProRes {
            "MOV"
        } else {
            "MP4 or MOV"
        }
    );
    ensure!(job.filters == Default::default(), needs("Filtering"));
    ensure!(job.subtitles.is_empty(), needs("Subtitles"));
    ensure!(
        job.fps == crate::Fps::Source,
        needs("Changing the frame rate")
    );
    ensure!(
        job.audio && job.audio_tracks.is_none() && job.audio_codec == crate::AudioCodec::Auto,
        needs("Choosing audio tracks or codecs")
    );
    ensure!(job.extra_options.trim().is_empty(), needs("Extra options"));
    ensure!(
        job.encoder_options == Default::default(),
        needs("Encoder profiles and levels")
    );
    let geometry = job.geometry();
    ensure!(
        geometry.crop == Default::default()
            && geometry.rotation == Default::default()
            && !geometry.flip
            && geometry.anamorphic == Default::default()
            && !matches!(geometry.size, crate::VideoSize::Custom { .. }),
        needs("Cropping, rotating or an exact size")
    );
    preset(job, media).map(drop)
}

/// The `avconvert` preset for a job: a size box (it never enlarges), or the highest quality.
fn preset(job: &VideoJob, media: &Media) -> Result<&'static str> {
    let limit = match job.geometry().size {
        crate::VideoSize::Limit(height) => Some(height),
        _ => None,
    };
    // A limit the source already fits needs no box.
    let limit = limit.filter(|&h| media.dimensions.is_none_or(|(_, source)| source > h));
    Ok(match (job.codec, limit) {
        (Codec::VtProRes, None) => "PresetAppleProRes422LPCM",
        (Codec::VtProRes, Some(_)) => bail!("ProRes without FFmpeg keeps the source's size"),
        (Codec::VtH264, None) => "PresetHighestQuality",
        (Codec::VtH264, Some(h)) => match h {
            2160.. => "Preset3840x2160",
            1080.. => "Preset1920x1080",
            720.. => "Preset1280x720",
            540.. => "Preset960x540",
            480.. => "Preset640x480",
            _ => bail!("H.264 without FFmpeg goes no smaller than 480 lines"),
        },
        (_, None) => "PresetHEVCHighestQuality",
        (_, Some(h)) => match h {
            4320.. => "PresetHEVC7680x4320",
            2160.. => "PresetHEVC3840x2160",
            1080.. => "PresetHEVC1920x1080",
            _ => bail!("H.265 without FFmpeg goes no smaller than 1080 lines; choose H.264"),
        },
    })
}

/// The `avconvert` run for a validated job, writing `encoded` in the current directory.
pub(crate) fn video_command(
    avconvert: &Path,
    job: &VideoJob,
    media: &Media,
    source: &Path,
    encoded: &str,
) -> Result<Command> {
    let mut command = Command::new(avconvert);
    command.arg("--source").arg(source).args([
        "--output",
        encoded,
        "--preset",
        preset(job, media)?,
        "--progress",
    ]);
    if job.start_ms > 0 {
        command.args(["--start", &seconds(job.start_ms)]);
    }
    if let Some(end) = job.end_ms {
        command.args(["--duration", &seconds(end.saturating_sub(job.start_ms))]);
    }
    if job.passes != PassMode::Single {
        command.arg("--multiPass");
    }
    if !job.faststart {
        command.arg("--disableFastStart");
    }
    let metadata = job.metadata_options();
    // AVFoundation's filter removes location, camera and personal tags together.
    if metadata.keep_location || metadata.keep_camera {
        command.arg("--disableMetadataFilter");
    }
    Ok(command)
}

fn seconds(ms: u64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

/// The percentage in an `avconvert --progress` line ("avconvert progress:  42.50% complete").
pub(crate) fn progress(line: &str) -> Option<f64> {
    let rest = line
        .trim_start_matches('\r')
        .strip_prefix("avconvert progress:")?;
    let percent = rest.trim().split('%').next()?.trim().parse::<f64>().ok()?;
    (0.0..=100.0).contains(&percent).then_some(percent)
}

/// The helper run for an image job, writing `encoded` in the current directory.
pub(crate) fn image_command(
    tools: &crate::Tools,
    image: &ImageJob,
    source: &Path,
    encoded: &str,
) -> Result<crate::run::PreparedImage> {
    let helper = tools
        .imageio
        .as_ref()
        .context("The ImageIO helper is missing")?;
    let needs = |what: &str| format!("{what} needs libvips. Install it, or turn that setting off");
    ensure!(
        tools.image_available(image.format),
        "This Mac can't write {} without libvips",
        image.format.label()
    );
    ensure!(
        !image.lossless || image.format.lossless_only(),
        needs(&format!("Lossless {}", image.format.label()))
    );
    ensure!(
        image.encoding.is_default(),
        needs("Bit depth, chroma and encoder options")
    );
    ensure!(
        image
            .colour
            .is_none_or(|colour| colour == Default::default()),
        needs("Colour conversion")
    );
    let geometry = image.geometry();
    let longest = match geometry.resize {
        crate::ImageResize::Keep => None,
        crate::ImageResize::Longest(edge) => Some(edge),
        _ => bail!(needs("Resizing to a box or a percentage")),
    };
    ensure!(
        geometry.crop == Default::default()
            && geometry.rotation == Default::default()
            && !geometry.flip
            && geometry.apply_orientation
            && geometry.sharpen == Default::default(),
        needs("Cropping, rotating or sharpening")
    );
    let mut command = Command::new(helper);
    command
        .arg("--in")
        .arg(source)
        .args(["--out", encoded, "--format", image.format.extension()]);
    if !image.format.lossless_only() {
        command.args([
            "--quality",
            &format!("{:.2}", f64::from(image.quality.min(100)) / 100.),
        ]);
    }
    if let Some(edge) = longest {
        command.args(["--longest", &edge.to_string()]);
    }
    let policy = image.metadata();
    for (keep, flag) in [
        (policy.exif, "--exif"),
        (policy.gps, "--gps"),
        (policy.xmp, "--xmp"),
        (policy.thumbnail, "--thumbnail"),
    ] {
        if keep {
            command.arg(flag);
        }
    }
    Ok(crate::run::PreparedImage {
        command,
        deadline: Instant::now() + Duration::from_secs(60),
        pixels: None,
        gain_headroom: None,
    })
}

/// Draw `before.png` and `after.png` from `input` and `encoded` in `stage`, no larger than
/// `edge`, for the comparison.
pub(crate) fn display_images(
    tools: &crate::Tools,
    stage: &Path,
    encoded: &str,
    edge: u32,
    control: &JobControl,
) -> Result<()> {
    let helper = tools
        .imageio
        .as_ref()
        .context("The ImageIO helper is missing")?;
    for (from, to) in [("input", "before.png"), (encoded, "after.png")] {
        let mut command = Command::new(helper);
        command
            .current_dir(stage)
            .args(["--in", from, "--out", to, "--format", "png", "--longest"])
            .arg(edge.to_string());
        crate::preview::run_step(
            &mut command,
            control,
            Deadline::Wall(Duration::from_secs(15)),
            "Preview failed",
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Container, ImageResize, VideoSize};

    fn hd() -> Media {
        Media {
            duration_ms: Some(4000),
            dimensions: Some((3840, 2160)),
            ..Media::default()
        }
    }

    fn job(codec: Codec, container: Container, height: Option<u32>) -> VideoJob {
        VideoJob {
            codec,
            container,
            height,
            device: Some(crate::tools::AVCONVERT.into()),
            ..VideoJob::default()
        }
    }

    #[test]
    fn a_height_limit_picks_the_largest_preset_that_fits_it() {
        let media = hd();
        for (codec, height, expected) in [
            (Codec::VtH264, Some(1080), "Preset1920x1080"),
            (Codec::VtH264, Some(1000), "Preset1280x720"),
            (Codec::VtH264, None, "PresetHighestQuality"),
            (Codec::VtHevc, Some(2160), "PresetHEVCHighestQuality"),
            (Codec::VtHevc, Some(1440), "PresetHEVC1920x1080"),
            (Codec::VtHevc, None, "PresetHEVCHighestQuality"),
        ] {
            let job = job(codec, Container::Mp4, height);
            assert_eq!(
                preset(&job, &media).unwrap(),
                expected,
                "{codec:?} {height:?}"
            );
        }
        let small = job(Codec::VtHevc, Container::Mp4, Some(720));
        assert!(
            preset(&small, &media)
                .unwrap_err()
                .to_string()
                .contains("H.264")
        );
        let prores = job(Codec::VtProRes, Container::Mov, Some(1080));
        assert!(preset(&prores, &media).is_err());
    }

    #[test]
    fn what_avconvert_cannot_do_is_refused_with_the_reason() {
        let media = hd();
        let fine = job(Codec::VtH264, Container::Mp4, Some(1080));
        validate(&fine, &media).unwrap();
        let mut prores = job(Codec::VtProRes, Container::Mp4, None);
        assert!(
            validate(&prores, &media)
                .unwrap_err()
                .to_string()
                .contains("MOV")
        );
        prores.container = Container::Mov;
        validate(&prores, &media).unwrap();
        let mut x264 = fine.clone();
        x264.codec = Codec::H264;
        assert!(validate(&x264, &media).is_err());
        let mut fps = fine.clone();
        fps.fps = crate::Fps::Constant(30);
        assert!(
            validate(&fps, &media)
                .unwrap_err()
                .to_string()
                .contains("frame rate")
        );
        let mut silent = fine.clone();
        silent.audio = false;
        assert!(validate(&silent, &media).is_err());
        let mut custom = fine;
        custom.geometry = Some(crate::VideoGeometry {
            size: VideoSize::Custom {
                width: 640,
                height: 480,
                keep_aspect: false,
            },
            ..Default::default()
        });
        assert!(validate(&custom, &media).is_err());
    }

    #[test]
    fn the_command_trims_and_keeps_metadata_only_when_asked() {
        let mut job = job(Codec::VtHevc, Container::Mp4, None);
        job.start_ms = 1500;
        job.end_ms = Some(4000);
        let args = |job: &VideoJob| {
            video_command(
                Path::new("/usr/bin/avconvert"),
                job,
                &hd(),
                Path::new("/a b.mov"),
                "encoded.mp4",
            )
            .unwrap()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
        };
        let plain = args(&job);
        assert_eq!(
            plain,
            [
                "--source",
                "/a b.mov",
                "--output",
                "encoded.mp4",
                "--preset",
                "PresetHEVCHighestQuality",
                "--progress",
                "--start",
                "1.500",
                "--duration",
                "2.500"
            ]
        );
        job.keep_metadata = true;
        assert!(args(&job).contains(&"--disableMetadataFilter".to_owned()));
    }

    #[test]
    fn progress_lines_are_read() {
        assert_eq!(
            progress("\ravconvert progress:  42.50% complete"),
            Some(42.5)
        );
        assert_eq!(
            progress("avconvert progress:  100.00% complete"),
            Some(100.0)
        );
        assert_eq!(progress("avconvert completed with error:0."), None);
    }

    #[test]
    fn image_settings_the_helper_cannot_honour_are_refused() {
        let tools = crate::Tools::test_imageio(&[Format::Jpeg, Format::Heic, Format::Png]);
        let source = Path::new("/photo.heic");
        let run = |job: &ImageJob| image_command(&tools, job, source, "encoded.jpg");
        let mut job = ImageJob {
            format: Format::Jpeg,
            quality: 80,
            longest_edge: Some(2048),
            ..ImageJob::default()
        };
        let args: Vec<_> = run(&job)
            .unwrap()
            .command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "--in",
                "/photo.heic",
                "--out",
                "encoded.jpg",
                "--format",
                "jpg",
                "--quality",
                "0.80",
                "--longest",
                "2048"
            ]
        );
        job.format = Format::WebP;
        assert!(run(&job).is_err());
        job.format = Format::Heic;
        job.lossless = true;
        assert!(run(&job).is_err());
        job.lossless = false;
        job.geometry = Some(crate::ImageGeometry {
            resize: ImageResize::Percent(50),
            ..Default::default()
        });
        assert!(run(&job).is_err());
    }
}
