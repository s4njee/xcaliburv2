//! A job's frozen description (plan.md §3, "Spec"): everything needed to make and check one output
//! file, fixed when the job is added. Later edits to a recipe or profile change new jobs only.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::config::Tools;
use crate::decide::Decision;
use crate::path_serde::PathBytes;
use crate::settings::{Denoise, Settings};

/// A source file's identity, as legacy's `file_identity`: the same device, inode, size and
/// modification time mean the same bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SourceId {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime_ns: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spec {
    pub title: String,
    #[serde(with = "crate::path_serde")]
    pub source: PathBuf,
    pub source_id: SourceId,
    /// Hash of the source's first and last 16 MiB, present in newly planned jobs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_sample: Option<String>,
    /// The published file's full path.
    #[serde(with = "crate::path_serde")]
    pub output: PathBuf,
    pub settings: Settings,
    pub decision: Decision,
    /// `ffmpeg -version`'s version word, the same on every host that works on the job.
    pub ffmpeg_version: String,
    /// The title's own `[tools]`, over the settings file's. Not part of the identity.
    #[serde(default, skip_serializing_if = "is_default")]
    pub tools: Tools,
    /// Streams that are taken from the published file instead of made again. Not part of the
    /// identity either: they are what would be made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reuse: Option<Reuse>,
}

/// The published file whose picture goes into a new one (G20).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reuse {
    #[serde(with = "crate::path_serde")]
    pub file: PathBuf,
    /// Its sound too.
    pub audio: bool,
    /// Its subtitles are read again, so the new text must have a line wherever the old one has.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub same_text: bool,
}

fn is_default(t: &Tools) -> bool {
    *t == Tools::default()
}

impl Spec {
    /// The per-chunk admission charge before FFmpeg's usage appears in host telemetry.
    pub fn encode_memory_mib(&self) -> u64 {
        if self.decision.qtgmc || self.decision.script.is_some() {
            3500
        } else {
            1600
        }
    }

    /// The size of the made picture.
    pub fn picture(&self) -> (u32, u32) {
        self.decision.picture(self.settings.video.height)
    }

    /// What the encoded video depends on: the source, the picture settings, the FFmpeg version
    /// and `salt` (the pipeline's scripts). Verified chunks are kept by this key.
    pub fn video_key(&self, salt: &str) -> String {
        let v = &self.settings.video;
        let d = &self.decision;
        let mut parts = serde_json::json!([
            "video/1",
            PathBytes(&self.source),
            self.source_id,
            v.crf,
            v.preset,
            // The place of `lp`, which does not change the video: chunks with the usual 3 stay valid.
            3,
            d.qtgmc,
            d.video_index,
            d.rate,
            d.frames,
            d.pix_fmt,
            d.color_args,
            d.chunks,
            self.ffmpeg_version,
            salt,
        ]);
        let list = parts.as_array_mut().expect("built as a list");
        if let Some(params) = &v.svt_av1_params {
            list.push(serde_json::json!({ "svt_av1_params": params }));
        }
        if d.assume_rate {
            list.push(serde_json::json!("assume_rate"));
        }
        if let Some(crop) = &d.crop {
            list.push(serde_json::json!({ "crop": crop }));
        }
        if let Some(script) = &d.script {
            list.push(serde_json::json!({ "script": script }));
        }
        if v.denoise != Denoise::None {
            list.push(serde_json::json!({ "denoise": v.denoise }));
        }
        if self.picture() != d.part() {
            list.push(serde_json::json!({ "scale": self.picture() }));
        }
        if d.tag_frames {
            // Chunks from before have converted colours.
            list.push(serde_json::json!("tag_frames"));
        }
        if let Some(hdr) = &d.hdr {
            // Tagged, with its metadata in every chunk: never an SDR chunk's.
            list.push(serde_json::json!({ "hdr": hdr }));
        }
        crate::hash_hex(parts.to_string().as_bytes())
    }

    /// The job's identity: the video key, the sound and subtitle decisions, and the output
    /// folder. The output's file name is left out, so renaming keeps the work (plan.md G1.5).
    pub fn identity(&self, salt: &str) -> String {
        let mut parts = serde_json::json!([
            "job/1",
            self.video_key(salt),
            self.decision.audio,
            self.decision.subtitles,
            self.output.parent().map(PathBytes),
        ]);
        if let Some(dovi) = &self.decision.dovi {
            // Another file of the same encoded video.
            let list = parts.as_array_mut().expect("built as a list");
            list.push(serde_json::json!({ "dovi": dovi }));
        }
        crate::hash_hex(parts.to_string().as_bytes())
    }

    /// The key of what the user and the readers said about the source's subtitles. It stays the
    /// same when the source moves or its disk is mounted again.
    pub fn reading_key(&self) -> String {
        let parts = serde_json::json!(["reading/1", self.source_id.size, self.source_id.mtime_ns]);
        crate::hash_hex(parts.to_string().as_bytes())
    }

    /// The source's key for host caches: the same file staged once for every job that uses it.
    pub fn source_key(&self) -> String {
        let parts = match &self.source_sample {
            Some(sample) => serde_json::json!([
                "source/2",
                self.source_id.size,
                self.source_id.mtime_ns,
                sample
            ]),
            None => serde_json::json!(["source/1", PathBytes(&self.source), self.source_id]),
        };
        crate::hash_hex(parts.to_string().as_bytes())[..24].to_string()
    }
}
