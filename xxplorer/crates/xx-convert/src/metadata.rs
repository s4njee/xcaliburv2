//! Allowlisted video metadata and output-relative chapter markers.
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{Media, VideoJob};

pub(crate) const CHAPTERS_FILE: &str = "chapters.ffmeta";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum ChapterMode {
    #[default]
    None,
    Source,
    EveryMinutes(u16),
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoMetadata {
    pub keep_date: bool,
    pub keep_camera: bool,
    pub keep_location: bool,
    pub chapters: ChapterMode,
    pub title: Option<String>,
}

impl VideoJob {
    pub fn metadata_options(&self) -> VideoMetadata {
        self.metadata.clone().unwrap_or_else(|| {
            // Earlier presets explicitly offered one "keep source tags and chapters" toggle.
            if self.keep_metadata {
                VideoMetadata {
                    keep_date: true,
                    keep_camera: true,
                    keep_location: true,
                    chapters: ChapterMode::Source,
                    title: None,
                }
            } else {
                VideoMetadata::default()
            }
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct VideoFacts {
    pub taken: Option<jiff::Timestamp>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub location: Option<String>,
    apple_taken: Option<String>,
}

impl VideoFacts {
    pub(crate) fn from_tags(mut get: impl FnMut(&[&str]) -> Option<String>) -> Self {
        let apple_taken = get(&["com.apple.quicktime.creationdate"])
            .filter(|text| xx_core::media::video_capture_time(text).is_some());
        let taken = apple_taken
            .as_deref()
            .and_then(xx_core::media::video_capture_time)
            .or_else(|| {
                get(&["creation_time", "date"])
                    .as_deref()
                    .and_then(xx_core::media::video_capture_time)
            });
        Self {
            taken,
            make: get(&["com.apple.quicktime.make", "make"]),
            model: get(&["com.apple.quicktime.model", "model"]),
            location: get(&[
                "com.apple.quicktime.location.ISO6709",
                "location",
                "location-eng",
            ]),
            apple_taken,
        }
    }

    pub fn camera(&self) -> Option<String> {
        match (&self.make, &self.model) {
            (Some(make), Some(model))
                if !model.to_lowercase().starts_with(&make.to_lowercase()) =>
            {
                Some(format!("{make} {model}"))
            }
            (_, Some(model)) => Some(model.clone()),
            (Some(make), None) => Some(make.clone()),
            _ => None,
        }
    }

    pub fn location_label(&self) -> Option<String> {
        let value = self.location.as_deref()?;
        if let Some((lat, lon)) = location_coordinates(value) {
            Some(format!(
                "{:.2}° {} · {:.2}° {}",
                lat.abs(),
                if lat < 0. { "S" } else { "N" },
                lon.abs(),
                if lon < 0. { "W" } else { "E" }
            ))
        } else {
            Some(value.into())
        }
    }
}

fn location_coordinates(value: &str) -> Option<(f64, f64)> {
    if !value.starts_with(['+', '-']) {
        return None;
    }
    let value = value.strip_suffix('/').unwrap_or(value);
    let boundary = value.get(1..)?.find(['+', '-'])? + 1;
    let (lat, rest) = value.split_at(boundary);
    let lon = rest
        .get(1..)?
        .find(['+', '-'])
        .map_or(rest, |altitude| &rest[..altitude + 1]);
    let (lat, lon) = (lat.parse::<f64>().ok()?, lon.parse::<f64>().ok()?);
    (lat.abs() <= 90. && lon.abs() <= 180.).then_some((lat, lon))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Chapter {
    pub start_ms: u64,
    pub end_ms: u64,
    pub title: Option<String>,
}

#[derive(Default)]
pub(crate) struct MuxMetadata {
    pub tags: Vec<(&'static str, String)>,
    pub chapters: Vec<Chapter>,
    /// Use MP4's mdta atom for keys like make/model that its normal TV tags can't store.
    pub use_mdta: bool,
}

impl VideoMetadata {
    pub fn validate(&self, range_length_ms: Option<u64>) -> Result<()> {
        if let Some(title) = &self.title {
            ensure!(
                title.len() <= 512 && !title.chars().any(char::is_control),
                "Title must be a single line, at most 512 bytes"
            );
        }
        if let ChapterMode::EveryMinutes(minutes) = self.chapters {
            ensure!(
                (1..=1440).contains(&minutes),
                "Chapter interval must be 1–1440 minutes"
            );
            let length =
                range_length_ms.context("Generating chapter markers requires a known duration")?;
            ensure!(
                length.div_ceil(u64::from(minutes) * 60_000) <= 4096,
                "Increase the interval to use at most 4096 chapters"
            );
        }
        Ok(())
    }

    pub(crate) fn plan(
        &self,
        media: &Media,
        start_ms: u64,
        end_ms: Option<u64>,
    ) -> Result<MuxMetadata> {
        let end_ms = end_ms.or(media.duration_ms);
        let duration = end_ms.map(|end| end.saturating_sub(start_ms));
        self.validate(duration)?;
        let mut mux = MuxMetadata::default();
        let facts = &media.facts;
        if self.keep_date
            && let Some(taken) = facts.taken
        {
            mux.tags.push(("creation_time", taken.to_string()));
            if let Some(original) = &facts.apple_taken {
                mux.tags
                    .push(("com.apple.quicktime.creationdate", original.clone()));
                mux.use_mdta = true;
            }
        }
        if self.keep_camera {
            if let Some(make) = &facts.make {
                mux.tags.push(("com.apple.quicktime.make", make.clone()));
                mux.use_mdta = true;
            }
            if let Some(model) = &facts.model {
                mux.tags.push(("com.apple.quicktime.model", model.clone()));
                mux.use_mdta = true;
            }
        }
        if self.keep_location
            && let Some(location) = &facts.location
        {
            // Only a deliberately selected location field is written. No arbitrary
            // source tags are passed to FFmpeg's metadata mapping.
            mux.tags.push(("location", location.clone()));
            if location_coordinates(location).is_none() {
                mux.use_mdta = true;
            }
        }
        if let Some(title) = self
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            mux.tags.push(("title", title.to_string()));
        }
        mux.chapters = match self.chapters {
            ChapterMode::None => Vec::new(),
            ChapterMode::Source => {
                let max_end = end_ms.unwrap_or(u64::MAX);
                media
                    .chapters
                    .iter()
                    .filter_map(|chapter| {
                        let start = chapter.start_ms.max(start_ms);
                        let end = chapter.end_ms.min(max_end);
                        (start < end).then(|| Chapter {
                            start_ms: start - start_ms,
                            end_ms: end - start_ms,
                            title: chapter.title.clone(),
                        })
                    })
                    .collect()
            }
            ChapterMode::EveryMinutes(minutes) => {
                let length = duration.expect("checked duration");
                let interval = u64::from(minutes) * 60_000;
                (0..length.div_ceil(interval))
                    .map(|i| Chapter {
                        start_ms: i * interval,
                        end_ms: (i + 1).saturating_mul(interval).min(length),
                        title: Some(format!("Chapter {}", i + 1)),
                    })
                    .collect()
            }
        };
        Ok(mux)
    }
}

impl MuxMetadata {
    pub fn write_chapters(&self, stage: &Path) -> Result<()> {
        if self.chapters.is_empty() {
            return Ok(());
        }
        let mut text = String::from(";FFMETADATA1\n");
        for chapter in &self.chapters {
            writeln!(
                text,
                "[CHAPTER]\nTIMEBASE=1/1000\nSTART={}\nEND={}",
                chapter.start_ms, chapter.end_ms
            )?;
            if let Some(title) = &chapter.title {
                text.push_str("title=");
                for c in title.chars() {
                    match c {
                        '\r' | '\n' => text.push(' '),
                        '\0' => {}
                        '\\' | '=' | ';' | '#' => {
                            text.push('\\');
                            text.push(c);
                        }
                        _ => text.push(c),
                    }
                }
                text.push('\n');
            }
        }
        std::fs::write(stage.join(CHAPTERS_FILE), text)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chapter(start_ms: u64, end_ms: u64, title: &str) -> Chapter {
        Chapter {
            start_ms,
            end_ms,
            title: Some(title.into()),
        }
    }

    #[test]
    fn source_markers_clip_and_rebase_and_cannot_inject_metadata() {
        let media = Media {
            chapters: vec![
                chapter(0, 1000, "Opening"),
                chapter(1000, 3000, "More=1;#\\\n[CHAPTER]"),
                chapter(3000, 4000, "Omitted"),
            ],
            ..Media::default()
        };
        let options = VideoMetadata {
            chapters: ChapterMode::Source,
            ..VideoMetadata::default()
        };
        let plan = options.plan(&media, 500, Some(2800)).unwrap();
        assert_eq!(
            plan.chapters,
            [
                chapter(0, 500, "Opening"),
                chapter(500, 2300, "More=1;#\\\n[CHAPTER]")
            ]
        );
        let tmp = tempfile::tempdir().unwrap();
        plan.write_chapters(tmp.path()).unwrap();
        let text = std::fs::read_to_string(tmp.path().join(CHAPTERS_FILE)).unwrap();
        assert_eq!(text.lines().filter(|line| *line == "[CHAPTER]").count(), 2);
        assert!(text.contains(r"title=More\=1\;\#\\ [CHAPTER]"));
    }

    #[test]
    fn interval_markers_use_the_trimmed_output_length() {
        let opts = VideoMetadata {
            chapters: ChapterMode::EveryMinutes(1),
            ..VideoMetadata::default()
        };
        let media = Media {
            duration_ms: Some(170_000),
            ..Media::default()
        };
        let plan = opts.plan(&media, 10_000, Some(139_000)).unwrap();
        assert_eq!(
            plan.chapters,
            [
                chapter(0, 60_000, "Chapter 1"),
                chapter(60_000, 120_000, "Chapter 2"),
                chapter(120_000, 129_000, "Chapter 3")
            ]
        );
        assert!(opts.validate(None).is_err());
        assert!(opts.validate(Some(u64::MAX)).is_err());
    }
}
