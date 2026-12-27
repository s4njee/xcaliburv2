//! Media and document metadata for the list view's extra columns (`docs/research.md`, "Media
//! and document columns"). Read off the UI thread by `xx-meta`; this is only the data.

use std::time::SystemTime;

/// What a file says about itself. Every field is optional: a photo has dimensions and a camera,
/// a song a length and an artist, a PDF pages and authors. `Media::default()` means "read, and
/// nothing found", which [`crate::Entry::media`] keeps apart from "not read yet" (None).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Media {
    /// Pixels as shown (EXIF rotation applied).
    pub dimensions: Option<(u32, u32)>,
    /// The EXIF transform already applied to image dimensions, if present.
    pub image_orientation: Option<u8>,
    /// When the photo or video was taken, in Unix seconds.
    pub taken: Option<i64>,
    pub camera: Option<Box<str>>,
    /// Audio and video length in milliseconds.
    pub duration_ms: Option<u64>,
    /// Kilobits per second.
    pub bitrate: Option<u32>,
    pub artist: Option<Box<str>>,
    pub album: Option<Box<str>>,
    /// The song's number on its album (V21).
    pub track: Option<u32>,
    pub title: Option<Box<str>>,
    pub pages: Option<u32>,
    pub authors: Option<Box<str>>,
}

impl Media {
    pub fn is_empty(&self) -> bool {
        *self == Media::default()
    }

    pub fn taken_time(&self) -> Option<SystemTime> {
        crate::dates::from_unix(self.taken?)
    }
}

/// Capture dates from FFmpeg. Some MOV/MP4 files expose both the movie header date
/// and an mdta tag joined with a semicolon. Pick the first valid, non-epoch date.
pub fn video_capture_time(tag: &str) -> Option<jiff::Timestamp> {
    tag.split(';')
        .filter_map(|part| part.trim().parse::<jiff::Timestamp>().ok())
        .find(|date| date.as_second() > 86_400)
}

/// "3:07", or "1:02:03" past an hour.
pub fn format_duration(ms: u64) -> String {
    let s = ms.saturating_add(500) / 1000;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;

    #[test]
    fn durations() {
        assert_eq!(format_duration(0), "0:00");
        assert_eq!(format_duration(187_400), "3:07");
        assert_eq!(format_duration(59_600), "1:00");
        assert_eq!(format_duration(3_723_000), "1:02:03");
    }

    #[test]
    fn video_dates_accept_quicktime_offsets_and_merged_mp4_tags() {
        let capture = video_capture_time("1970-01-01T00:00:00Z;2025-01-02T04:00:00-0500").unwrap();
        assert_eq!(
            capture,
            "2025-01-02T09:00:00Z".parse::<jiff::Timestamp>().unwrap()
        );
        assert!(video_capture_time("1970-01-01T00:00:00Z;invalid").is_none());
    }

    #[test]
    fn taken_time() {
        let m = Media {
            taken: Some(-10),
            ..Media::default()
        };
        assert_eq!(m.taken_time(), Some(UNIX_EPOCH - Duration::from_secs(10)));
        assert!(Media::default().is_empty());
        assert_eq!(Media::default().taken_time(), None);
        // A photo may claim any year. Windows' own times start in 1601.
        let old = Media {
            taken: Some(-20_000_000_000),
            ..Media::default()
        };
        assert_eq!(old.taken_time().is_none(), cfg!(windows));
    }
}
