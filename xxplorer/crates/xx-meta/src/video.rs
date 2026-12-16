//! Video: `ffprobe` (FFmpeg) for dimensions, length, bit rate and creation time. No Rust
//! crate reads every container; without FFmpeg, videos have no values.

use std::path::Path;

use crate::Media;

pub(crate) fn read(path: &Path) -> Option<Media> {
    // Absolute, so FFmpeg can't take the name for an option or a protocol ("http:…").
    if !path.is_absolute() {
        return None;
    }
    #[cfg(target_os = "macos")]
    if let Some(clip) = xx_sys::media::clip(path) {
        return Some(clip.media);
    }
    let out = crate::tool::run(
        "ffprobe",
        &[
            "-v".as_ref(),
            "error".as_ref(),
            "-select_streams".as_ref(),
            "v:0".as_ref(),
            "-show_entries".as_ref(),
            "stream=width,height:stream_tags=rotate:stream_side_data=rotation:\
             format=duration,bit_rate:format_tags=creation_time,com.apple.quicktime.creationdate,COM.APPLE.QUICKTIME.CREATIONDATE"
                .as_ref(),
            "-of".as_ref(),
            "default=noprint_wrappers=1".as_ref(),
            path.as_os_str(),
        ],
    )?;
    Some(parse(&out))
}

/// `ffprobe -of default=noprint_wrappers=1` output: `key=value` lines, tags as `TAG:key=`.
pub(crate) fn parse(out: &str) -> Media {
    let mut media = Media::default();
    let (mut width, mut height, mut rotation) = (None, None, 0i64);
    let mut quicktime_date = None;
    for line in out.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.strip_prefix("TAG:").unwrap_or(key);
        let value = value.trim();
        match key {
            "width" => width = value.parse::<u32>().ok().filter(|w| *w > 0),
            "height" => height = value.parse::<u32>().ok().filter(|h| *h > 0),
            "rotate" | "rotation" => {
                if let Ok(r) = value.parse::<f64>() {
                    rotation = r as i64;
                }
            }
            "duration" => {
                media.duration_ms = value
                    .parse::<f64>()
                    .ok()
                    .filter(|d| d.is_finite() && *d > 0.)
                    .map(|d| (d * 1000.).round() as u64);
            }
            "bit_rate" => {
                media.bitrate = value
                    .parse::<u64>()
                    .ok()
                    .map(|b| u32::try_from(b / 1000).unwrap_or(u32::MAX))
                    .filter(|b| *b > 0);
            }
            "creation_time" => {
                media.taken = xx_core::media::video_capture_time(value).map(|t| t.as_second());
            }
            key if key.eq_ignore_ascii_case("com.apple.quicktime.creationdate") => {
                quicktime_date = xx_core::media::video_capture_time(value).map(|t| t.as_second());
            }
            _ => {}
        }
    }
    if let (Some(w), Some(h)) = (width, height) {
        media.dimensions = Some(if rotation.rem_euclid(180) == 90 {
            (h, w)
        } else {
            (w, h)
        });
    }
    media.taken = quicktime_date.or(media.taken);
    media
}
