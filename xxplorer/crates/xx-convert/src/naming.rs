//! Filename patterns depend only on source facts, output geometry and destination.
use std::ffi::{OsStr, OsString};
use std::fs::Metadata;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use xx_ops::JobControl;

use crate::{Codec, CropInsets, ImageGeometry, Job, Media, Tools, VideoGeometry, VideoJob};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NamePlanRequest {
    pub(crate) folder: Option<PathBuf>,
    pub(crate) subfolder: Option<String>,
    pattern: String,
    extension: &'static str,
    facts: WantedFacts,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WantedFacts {
    None,
    Image {
        geometry: Option<ImageGeometry>,
        date: bool,
    },
    Video {
        sizing: Option<VideoSizing>,
        date: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum VideoSizing {
    Copy,
    Encode(VideoGeometry, u64, Option<u64>),
}

#[derive(Default)]
pub(crate) struct NameFacts {
    pub(crate) date: Option<Date>,
    pub(crate) size: Option<(u32, u32)>,
    pub(crate) video: Option<Media>,
    pub(crate) crop: Option<CropInsets>,
}

impl Job {
    /// Validate the pattern and keep only settings that can affect a name. The
    /// UI can key an asynchronous preflight on this without reacting to changes
    /// such as quality, bitrate or whether the output keeps its mtime.
    pub fn name_plan_request(&self) -> Result<NamePlanRequest> {
        let output = self.output();
        ensure!(
            output.folder.is_none() || output.subfolder.is_none(),
            "Choose one output location"
        );
        if let Some(folder) = &output.folder {
            ensure!(
                folder.is_absolute() && !folder.as_os_str().as_encoded_bytes().contains(&0),
                "Use an absolute destination folder"
            );
        }
        if let Some(folder) = &output.subfolder {
            ensure!(
                single_name(Path::new(folder)),
                "Use a single subfolder name"
            );
        }
        let pattern = Pattern::parse(&output.pattern)?;
        let (size, date) = (pattern.needs_size(), pattern.parts.contains(&Part::Date));
        let facts = match self {
            _ if !(size || date) => WantedFacts::None,
            Job::Image(image) => WantedFacts::Image {
                geometry: size.then(|| image.geometry()),
                date,
            },
            Job::Video(video) => WantedFacts::Video {
                sizing: size.then(|| {
                    if video.codec == Codec::Copy {
                        VideoSizing::Copy
                    } else {
                        let geometry = video.geometry();
                        let (start, end) = if geometry.crop.detects() {
                            (video.start_ms, video.end_ms)
                        } else {
                            (0, None)
                        };
                        VideoSizing::Encode(geometry, start, end)
                    }
                }),
                date,
            },
        };
        Ok(NamePlanRequest {
            folder: output.folder.clone(),
            subfolder: output.subfolder.clone(),
            pattern: output.pattern.clone(),
            extension: self.extension(),
            facts,
        })
    }
}

impl crate::ImageJob {
    pub fn uses_dimension_tokens(&self) -> bool {
        Pattern::parse(&self.output.pattern).is_ok_and(|pattern| pattern.needs_size())
    }
}

impl NamePlanRequest {
    pub(crate) fn pattern(&self) -> Result<Pattern<'_>> {
        Pattern::parse(&self.pattern)
    }

    pub(crate) fn reads_source_facts(&self) -> bool {
        self.facts != WantedFacts::None
    }

    pub(crate) fn read_facts(
        &self,
        tools: &Tools,
        source: &Path,
        metadata: &Metadata,
        control: &JobControl,
    ) -> Result<NameFacts> {
        let fallback = || -> Result<Date> {
            Ok(Timestamp::try_from(metadata.modified()?)?
                .to_zoned(TimeZone::UTC)
                .date())
        };
        match self.facts {
            WantedFacts::None => Ok(NameFacts::default()),
            WantedFacts::Image { geometry, date } => {
                let info = crate::image_geometry::probe_image_info(tools, source, control)?;
                let date = if date {
                    Some(info.date.map_or_else(fallback, Ok)?)
                } else {
                    None
                };
                let size = geometry
                    .map(|geometry| geometry.plan(info.header).map(|plan| plan.output))
                    .transpose()?;
                Ok(NameFacts {
                    date,
                    size,
                    ..NameFacts::default()
                })
            }
            WantedFacts::Video { sizing, date } => {
                let media = crate::probe_video(tools, source, control)?;
                let date = if date {
                    Some(
                        media
                            .facts
                            .taken
                            .map(|taken| taken.to_zoned(TimeZone::UTC).date())
                            .map_or_else(fallback, Ok)?,
                    )
                } else {
                    None
                };
                let (size, crop) = match sizing {
                    None => (None, None),
                    Some(VideoSizing::Copy) => (
                        Some(
                            media
                                .dimensions
                                .context("Could not read source dimensions")?,
                        ),
                        None,
                    ),
                    Some(VideoSizing::Encode(geometry, start_ms, end_ms)) => {
                        let video = VideoJob {
                            geometry: Some(geometry),
                            start_ms,
                            end_ms,
                            ..VideoJob::default()
                        };
                        let crop =
                            crate::run::measure_crop(tools, &video, &media, source, control)?;
                        (
                            Some(geometry.plan_with_crop(&media, crop)?.storage),
                            Some(crop),
                        )
                    }
                };
                Ok(NameFacts {
                    date,
                    size,
                    video: Some(media),
                    crop,
                })
            }
        }
    }

    pub(crate) fn file_name(
        &self,
        pattern: &Pattern<'_>,
        stem: &OsStr,
        index: usize,
        facts: &NameFacts,
    ) -> Result<OsString> {
        pattern.expand(stem, index, facts, self.extension)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Part<'a> {
    Literal(&'a str),
    Name,
    Number,
    Date,
    Width,
    Height,
}

pub(crate) struct Pattern<'a> {
    parts: Vec<Part<'a>>,
}

impl<'a> Pattern<'a> {
    pub(crate) fn parse(mut rest: &'a str) -> Result<Self> {
        ensure!(!rest.trim().is_empty(), "Enter a file name pattern");
        ensure!(
            !rest.contains(['/', '\0']),
            "Output must be a file name, not a path"
        );
        let mut parts = Vec::new();
        while let Some((before, after)) = rest.split_once('{') {
            ensure!(!before.contains('}'), "Unexpected }} in file name pattern");
            parts.push(Part::Literal(before));
            let (token, suffix) = after
                .split_once('}')
                .context("Incomplete filename placeholder")?;
            parts.push(match token {
                "name" => Part::Name,
                "n" => Part::Number,
                "date" => Part::Date,
                "w" => Part::Width,
                "h" => Part::Height,
                _ => bail!("Unknown filename placeholder: {{{token}}}"),
            });
            rest = suffix;
        }
        ensure!(!rest.contains('}'), "Unexpected }} in file name pattern");
        parts.push(Part::Literal(rest));
        Ok(Self { parts })
    }

    pub(crate) fn needs_size(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part, Part::Width | Part::Height))
    }

    fn expand(
        &self,
        stem: &OsStr,
        index: usize,
        facts: &NameFacts,
        extension: &str,
    ) -> Result<OsString> {
        let mut name = OsString::new();
        for part in &self.parts {
            match *part {
                Part::Literal(text) => name.push(text),
                Part::Name => name.push(stem),
                Part::Number => name.push(index.to_string()),
                Part::Date => name.push(
                    facts
                        .date
                        .context("Could not read the source date")?
                        .to_string(),
                ),
                Part::Width => name.push(
                    facts
                        .size
                        .context("Could not plan output dimensions")?
                        .0
                        .to_string(),
                ),
                Part::Height => name.push(
                    facts
                        .size
                        .context("Could not plan output dimensions")?
                        .1
                        .to_string(),
                ),
            }
        }
        ensure!(
            single_name(Path::new(&name)),
            "Output must be a file name, not a path"
        );
        name.push(".");
        name.push(extension);
        // A colon would write to a hidden stream of a file, and `CON` to the console.
        #[cfg(windows)]
        xx_core::windows_path::validate_new_name(&name)?;
        Ok(name)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{ImageJob, Output};
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn patterns_expand_raw_source_bytes_date_and_size_only_once() {
        let stem = OsString::from_vec(b"-a{n}[keep]\n\xff".to_vec());
        let facts = NameFacts {
            date: Some("2020-08-03".parse().unwrap()),
            size: Some((345, 571)),
            ..NameFacts::default()
        };
        assert_eq!(
            Pattern::parse("{name}-{n}-{date}-{w}x{h}")
                .unwrap()
                .expand(&stem, 2, &facts, "png")
                .unwrap()
                .as_encoded_bytes(),
            b"-a{n}[keep]\n\xff-2-2020-08-03-345x571.png"
        );
        for invalid in [
            "../{name}",
            "a\0b",
            "",
            "  ",
            "{x}",
            "{name",
            "x}",
            "{{name}}",
        ] {
            assert!(Pattern::parse(invalid).is_err(), "{invalid:?}");
        }
        assert!(
            Pattern::parse("..")
                .unwrap()
                .expand(&stem, 1, &facts, "png")
                .is_err()
        );
        assert!(
            Pattern::parse("{w}")
                .unwrap()
                .expand(&stem, 1, &NameFacts::default(), "png")
                .is_err()
        );
    }

    #[test]
    fn absolute_folder_serialization_is_byte_safe_and_accepts_old_strings() {
        let path = PathBuf::from(OsString::from_vec(b"/absolute/bad\xff folder".to_vec()));
        let output = Output {
            folder: Some(path.clone()),
            ..Output::default()
        };
        let round_trip: Output = toml::from_str(&toml::to_string(&output).unwrap()).unwrap();
        assert_eq!(round_trip.folder, Some(path));
        let old = r#"folder = "/old/folder"
pattern = "{name}"
existing = "Number"
keep_mtime = true
"#;
        assert_eq!(
            toml::from_str::<Output>(old).unwrap().folder.as_deref(),
            Some(Path::new("/old/folder"))
        );
    }

    #[test]
    fn naming_key_ignores_non_naming_settings() {
        let mut image = ImageJob::default();
        image.output.pattern = "{name}-{date}-{w}x{h}".into();
        let first = Job::Image(image.clone()).name_plan_request().unwrap();
        image.quality = 43;
        image.output.keep_mtime = !image.output.keep_mtime;
        assert_eq!(
            first,
            Job::Image(image.clone()).name_plan_request().unwrap()
        );
        image.longest_edge = Some(700);
        assert_ne!(first, Job::Image(image).name_plan_request().unwrap());
    }
}

pub(crate) fn single_name(path: &Path) -> bool {
    !path.as_os_str().as_encoded_bytes().contains(&0)
        && matches!(path.components().next(), Some(Component::Normal(name)) if name == path.as_os_str())
}

pub(crate) mod folder_path {
    use crate::platform::{path_from_bytes, path_to_bytes};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::path::PathBuf;

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Storage {
        Text(String),
        Bytes(Vec<u8>),
    }

    pub fn serialize<S: Serializer>(
        folder: &Option<PathBuf>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match folder {
            None => serializer.serialize_none(),
            Some(path) => match path.to_str() {
                Some(text) => text.serialize(serializer),
                None => path_to_bytes(path)
                    .map_err(serde::ser::Error::custom)?
                    .serialize(serializer),
            },
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<PathBuf>, D::Error> {
        Option::<Storage>::deserialize(deserializer)?
            .map(|storage| match storage {
                Storage::Text(path) => Ok(path.into()),
                Storage::Bytes(bytes) => path_from_bytes(bytes),
            })
            .transpose()
            .map_err(serde::de::Error::custom)
    }
}
