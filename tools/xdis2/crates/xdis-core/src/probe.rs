//! ffprobe's JSON (`-show_streams -show_format -show_chapters -of json`), as far as xdis reads it.
//! Unknown fields are ignored: ffprobe adds them between versions.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Probe {
    #[serde(default)]
    pub streams: Vec<Stream>,
    #[serde(default)]
    pub chapters: Vec<Chapter>,
    /// With `-show_frames`: the first frames of the video, for metadata that HEVC carries only
    /// in its pictures (mastering display, light levels, HDR10+, Dolby Vision RPUs).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub frames: Vec<Frame>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Frame {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub side_data_list: Vec<SideData>,
}

/// One of ffprobe's side data records: its type and its fields as ffprobe writes them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SideData {
    pub side_data_type: String,
    #[serde(flatten)]
    pub fields: BTreeMap<String, serde_json::Value>,
}

impl SideData {
    pub const MASTERING: &str = "Mastering display metadata";
    pub const LIGHT: &str = "Content light level metadata";
    pub const DOVI_CONFIG: &str = "DOVI configuration record";
    pub const DOVI: &str = "Dolby Vision Metadata";
    pub const DOVI_RPU: &str = "Dolby Vision RPU Data";
    pub const HDR10_PLUS: &str = "HDR Dynamic Metadata SMPTE2094-40 (HDR10+)";

    /// A whole-number field: `756` or `"756"`.
    pub fn int(&self, key: &str) -> Option<i64> {
        match self.fields.get(key)? {
            serde_json::Value::Number(n) => n.as_i64(),
            serde_json::Value::String(s) => s.parse().ok(),
            _ => None,
        }
    }

    /// A rational field, `"35400/50000"`, as a number.
    pub fn ratio(&self, key: &str) -> Option<f64> {
        let text = match self.fields.get(key)? {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Number(n) => n.to_string(),
            _ => return None,
        };
        let (n, d) = text.split_once('/').unwrap_or((&text, "1"));
        let (n, d): (f64, f64) = (n.trim().parse().ok()?, d.trim().parse().ok()?);
        (d != 0.0 && (n / d).is_finite()).then_some(n / d)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stream {
    pub index: u32,
    pub codec_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codec_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avg_frame_rate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_base: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field_order: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pix_fmt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_range: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_space: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_primaries: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_transfer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_layout: Option<String>,
    /// With `-count_packets`: a string of digits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nb_read_packets: Option<String>,
    /// With `-count_frames`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nb_read_frames: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub disposition: BTreeMap<String, i64>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub tags: BTreeMap<String, String>,
    /// The stream's own side data: a Dolby Vision configuration record, or the container's
    /// mastering display and light levels.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub side_data_list: Vec<SideData>,
}

impl Stream {
    pub fn is(&self, kind: &str) -> bool {
        self.codec_type == kind
    }

    pub fn disposition(&self, key: &str) -> bool {
        self.disposition.get(key).is_some_and(|&v| v != 0)
    }

    pub fn language(&self) -> Option<&str> {
        self.tags
            .get("language")
            .map(String::as_str)
            .filter(|l| !l.is_empty() && *l != "und")
    }

    pub fn title(&self) -> Option<&str> {
        self.tags.get("title").map(String::as_str)
    }

    pub fn packets(&self) -> Option<u64> {
        self.nb_read_packets.as_deref()?.parse().ok()
    }

    pub fn frames(&self) -> Option<u64> {
        self.nb_read_frames.as_deref()?.parse().ok()
    }

    pub fn side_data(&self, kind: &str) -> Option<&SideData> {
        self.side_data_list
            .iter()
            .find(|d| d.side_data_type == kind)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chapter {
    pub time_base: String,
    pub start: i64,
    pub end: i64,
}

impl Chapter {
    /// Start and end in nanoseconds, rounded down, so chapters written with different time bases
    /// compare.
    pub fn nanos(&self) -> Option<(i128, i128)> {
        let (n, d) = self.time_base.split_once('/')?;
        let (n, d): (i128, i128) = (n.parse().ok()?, d.parse().ok()?);
        if d == 0 {
            return None;
        }
        let at = |t: i64| i128::from(t) * n * 1_000_000_000 / d;
        Some((at(self.start), at(self.end)))
    }
}

impl Probe {
    pub fn parse(json: &[u8]) -> Result<Probe, String> {
        serde_json::from_slice(json).map_err(|e| format!("ffprobe output: {e}"))
    }

    /// Streams of one type, in file order: their position is the ordinal FFmpeg's `0:a:N` uses.
    pub fn of(&self, kind: &str) -> Vec<&Stream> {
        self.streams.iter().filter(|s| s.is(kind)).collect()
    }

    /// A side data record of the first probed frame that has one of this type.
    pub fn frame_side_data(&self, kind: &str) -> Option<&SideData> {
        self.frames
            .iter()
            .flat_map(|f| &f.side_data_list)
            .find(|d| d.side_data_type == kind)
    }

    /// Chapter boundaries in nanoseconds.
    pub fn chapter_times(&self) -> Vec<Option<(i128, i128)>> {
        self.chapters.iter().map(Chapter::nanos).collect()
    }

    /// Whether two chapter lists agree to within two milliseconds at every boundary: Matroska
    /// rounds both the source's times and the output's.
    pub fn same_chapters(&self, other: &Probe) -> bool {
        let (a, b) = (self.chapter_times(), other.chapter_times());
        a.len() == b.len()
            && a.iter().zip(&b).all(|pair| match pair {
                (Some((s1, e1)), Some((s2, e2))) => {
                    (s1 - s2).abs() <= 2_000_000 && (e1 - e2).abs() <= 2_000_000
                }
                _ => false,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ffprobe_and_compares_chapters_across_time_bases() {
        let a = Probe::parse(
            br#"{"streams":[{"index":0,"codec_type":"video","extra":1,"disposition":{"default":1}}],
                 "chapters":[{"time_base":"1/1000000000","start":0,"end":5005000000,"id":1}]}"#,
        )
        .unwrap();
        let b =
            Probe::parse(br#"{"chapters":[{"time_base":"1/1000","start":0,"end":5005}]}"#).unwrap();
        assert!(a.same_chapters(&b));
        assert!(a.streams[0].disposition("default"));
        let c =
            Probe::parse(br#"{"chapters":[{"time_base":"1/1000","start":0,"end":5100}]}"#).unwrap();
        assert!(!a.same_chapters(&c));
    }
}
