//! Gain maps are separate images, not ICC metadata. Only use explicitly
//! verified input routes, and reconstruct both real endpoints for an AVIF keep.
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use xx_ops::JobControl;

use crate::{
    ColourProfile, Format, GainMapMode, ImageJob, Tools, image_colour,
    process::{Deadline, supervise},
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum GainCarrier {
    #[default]
    None,
    Avif,
    Jpeg,
    Heif,
}

impl GainCarrier {
    pub fn supported(self) -> bool {
        matches!(self, Self::Avif | Self::Jpeg)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GainSource {
    pub carrier: GainCarrier,
    pub blocked_profile: bool,
}

/// Inspect the actual base profile only for gain-bearing inputs. Plain image
/// batches keep the fast, header-only scan.
pub fn probe_gain_source(tools: &Tools, source: &Path) -> GainSource {
    let carrier = gain_map_carrier(source);
    let blocked_profile = carrier.supported()
        && !(|| -> Result<bool> {
            let stage = tempfile::tempdir()?;
            symlink(std::path::absolute(source)?, stage.path().join("input"))?;
            let header = image_colour::header(
                tools,
                stage.path(),
                "./input[fail-on=truncated]",
                false,
                &JobControl::default(),
                Instant::now() + Duration::from_secs(4),
            )?;
            Ok(!header.icc)
        })()
        .unwrap_or(false);
    GainSource {
        carrier,
        blocked_profile,
    }
}

/// A bounded header probe for AVIF's tone-map brand and the gain-map
/// descriptors in JPEG/HEIF. The actual decoder verifies before any export.
pub fn gain_map_carrier(path: &Path) -> GainCarrier {
    let Ok(file) = File::open(path) else {
        return GainCarrier::None;
    };
    let mut data = Vec::new();
    if file.take(128 * 1024).read_to_end(&mut data).is_err() {
        return GainCarrier::None;
    }
    carrier(&data)
}

fn carrier(data: &[u8]) -> GainCarrier {
    let has = |needle: &[u8]| data.windows(needle.len()).any(|chunk| chunk == needle);
    const ISO: &[u8] = b"urn:iso:std:iso:ts:21496:-1";
    if data.starts_with(&[0xff, 0xd8]) {
        if has(b"http://ns.adobe.com/hdr-gain-map/1.0/") || has(ISO) {
            return GainCarrier::Jpeg;
        }
    } else if data.get(4..8) == Some(b"ftyp") {
        let size = u32::from_be_bytes(*data.first_chunk::<4>().unwrap()) as usize;
        if let Some(brands) = data.get(8..size)
            && brands.len() >= 8
        {
            let brands = brands
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != 1)
                .map(|(_, brand)| brand);
            let avif = brands.clone().any(|b| matches!(b, b"avif" | b"avis"));
            if brands.clone().any(|b| b == b"tmap") {
                return if avif {
                    GainCarrier::Avif
                } else {
                    GainCarrier::Heif
                };
            }
            if !avif && (has(b"urn:com:apple:photo:2020:aux:hdrgainmap") || has(ISO)) {
                return GainCarrier::Heif;
            }
        }
    }
    GainCarrier::None
}

pub(crate) struct GainStages {
    pub(crate) sdr: PathBuf,
    pub(crate) hdr: Option<PathBuf>,
    pub(crate) headroom: Option<f64>,
    base_tags: String,
}

pub(crate) fn prepare(
    tools: &Tools,
    stage: &Path,
    job: &ImageJob,
    control: &JobControl,
    deadline: Instant,
) -> Result<Option<GainStages>> {
    let settings = job.colour();
    if settings.gain_map == GainMapMode::Drop {
        return Ok(None);
    }
    let carrier = gain_map_carrier(&stage.join("input"));
    if carrier == GainCarrier::None {
        return Ok(None);
    }
    let tool = match (&tools.avif_gain, carrier.supported()) {
        (Some(tool), true) => tool,
        _ if settings.gain_map == GainMapMode::Auto => return Ok(None),
        (None, _) => bail!("Install avifgainmaputil for HDR gain maps"),
        (_, false) => bail!("This HEIF gain-map carrier cannot be rendered by the installed tools"),
    };
    let facts = image_colour::header(
        tools,
        stage,
        "./input[fail-on=truncated]",
        false,
        control,
        deadline,
    )?;
    let semantics_allow_keep = job.format == Format::Avif
        && settings.profile == ColourProfile::Embedded
        && !settings.grayscale
        && !settings.auto_levels;
    let keep = match settings.gain_map {
        GainMapMode::Keep => {
            ensure!(
                semantics_allow_keep,
                "Keep HDR gain map requires AVIF, Keep embedded profile and no grayscale or auto levels"
            );
            true
        }
        GainMapMode::Auto if semantics_allow_keep && !facts.icc => true,
        GainMapMode::Auto if !matches!(facts.transfer, Some(16 | 18)) => return Ok(None),
        _ => false,
    };
    ensure!(
        !facts.icc,
        "The gain-map renderer cannot safely tone-map an embedded ICC profile. Choose Drop to use only the base image."
    );
    let input = if carrier == GainCarrier::Jpeg {
        symlink("input", stage.join("gain-source.jpg"))?;
        let result = supervise(
            Command::new(tool).current_dir(stage).args([
                "convert",
                "./gain-source.jpg",
                "./gain-source.avif",
                "-q",
                "100",
                "--qgain-map",
                "100",
                "-j",
                "2",
                "-s",
                "8",
            ]),
            control,
            remaining(deadline),
            true,
            |_| false,
        )?;
        ensure!(
            result.status.success(),
            "Could not read the JPEG gain map. {}",
            result.stderr
        );
        "./gain-source.avif"
    } else {
        "./input"
    };
    let hdr = if keep {
        let mut peak = 0f64;
        let result = supervise(
            Command::new(tool)
                .current_dir(stage)
                .args(["printmetadata", input, "-j", "2"]),
            control,
            remaining(deadline),
            true,
            |line| {
                let trimmed = line.trim_start();
                if (trimmed.starts_with("* Base headroom:")
                    || trimmed.starts_with("* Alternate headroom:"))
                    && let Some(value) = trimmed
                        .split_once(':')
                        .and_then(|(_, s)| s.split_whitespace().next())
                    && let Ok(value) = value.parse::<f64>()
                {
                    peak = peak.max(value);
                }
                false
            },
        )?;
        ensure!(
            result.status.success() && (0.01..=12.).contains(&peak),
            "Could not read the original HDR gain-map headroom. {}",
            result.stderr
        );
        Some(peak)
    } else {
        None
    };
    // Use the native SDR gamut when it is known and the user requested keep.
    // Otherwise normalize the SDR rendering to BT.709/sRGB.
    let base_tags = match (keep, facts.primaries, facts.transfer) {
        (true, Some(12), Some(13)) => "12/13/6",
        (true, Some(9), Some(13)) => "9/13/9",
        _ => "1/13/6",
    };
    let render = |path: &str, headroom: f64, tags: &str| -> Result<PathBuf> {
        let headroom = format!("{headroom:.6}");
        let result = supervise(
            Command::new(tool).current_dir(stage).args([
                "tonemap",
                input,
                path,
                "--headroom",
                &headroom,
                "--cicp-output",
                tags,
                "-q",
                "100",
                "--qalpha",
                "100",
                "-d",
                "12",
                "-y",
                "444",
                "-j",
                "2",
                "-s",
                "8",
            ]),
            control,
            remaining(deadline),
            true,
            |_| false,
        )?;
        ensure!(
            result.status.success(),
            "Gain-map rendering failed. {}",
            result.stderr
        );
        Ok(stage.join(path))
    };
    let sdr = render("./gain-sdr.avif", 0., base_tags)?;
    let hdr_path = hdr
        .map(|peak| render("./gain-hdr.avif", peak, "9/16/9"))
        .transpose()?;
    Ok(Some(GainStages {
        sdr,
        hdr: hdr_path,
        headroom: hdr,
        base_tags: base_tags.into(),
    }))
}

fn remaining(deadline: Instant) -> Deadline {
    Deadline::Wall(deadline.saturating_duration_since(Instant::now()))
}

pub(crate) fn verify(
    tools: &Tools,
    stage: &Path,
    encoded: &str,
    peak: f64,
    control: &JobControl,
    deadline: Instant,
) -> Result<()> {
    let tool = tools
        .avif_gain
        .as_ref()
        .context("Install avifgainmaputil for HDR gain maps")?;
    let inspect = || -> Result<(Fraction, Fraction)> {
        let mut base = None;
        let mut alt = None;
        let result = supervise(
            Command::new(tool)
                .current_dir(stage)
                .args(["printmetadata", encoded, "-j", "2"])
                .env("LC_ALL", "C"),
            control,
            remaining(deadline),
            true,
            |line| {
                let line = line.trim_start();
                let field = if line.starts_with("* Base headroom:") {
                    &mut base
                } else if line.starts_with("* Alternate headroom:") {
                    &mut alt
                } else {
                    return false;
                };
                *field = line.split_once("(as fraction: ").and_then(|(_, text)| {
                    let (n, d) = text.strip_suffix(')')?.split_once('/')?;
                    Some(Fraction(n.trim().parse().ok()?, d.trim().parse().ok()?))
                });
                false
            },
        )?;
        ensure!(
            result.status.success(),
            "The AVIF encoder did not retain the HDR gain map. {}",
            result.stderr
        );
        let (base, alt) = base
            .zip(alt)
            .context("The AVIF gain map has no display headroom")?;
        ensure!(
            base.1 != 0 && alt.1 != 0,
            "The AVIF gain-map headroom is invalid"
        );
        Ok((base, alt))
    };
    let (base, alt) = inspect()?;
    ensure!(
        base.0 == 0,
        "The encoded AVIF gain map did not use an SDR base"
    );
    if (alt.value() - peak).abs() > 0.000_01 {
        // libavif computes display headroom from the brightest pixel. That
        // changes the appearance curve, especially for darker crops. The
        // gain pixels were computed from both original endpoints, so retain
        // the declared HDR display headroom without recoding either image.
        let requested = Fraction((peak * 1_000_000.).round() as u32, 1_000_000);
        set_alternate_headroom(&stage.join(encoded), base, alt, requested)?;
        ensure!(
            inspect()? == (base, requested),
            "Could not verify the retained AVIF display headroom"
        );
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Fraction(u32, u32);

impl Fraction {
    fn value(self) -> f64 {
        f64::from(self.0) / f64::from(self.1)
    }
    fn bytes(self) -> [u8; 8] {
        let mut bytes = [0; 8];
        bytes[..4].copy_from_slice(&self.0.to_be_bytes());
        bytes[4..].copy_from_slice(&self.1.to_be_bytes());
        bytes
    }
}

/// Only called on files just written by the supervised libavif worker.
/// Read the bounded metadata, find the actual tmap item, and verify both
/// existing fractions against the decoder before changing eight bytes.
fn set_alternate_headroom(path: &Path, base: Fraction, old: Fraction, new: Fraction) -> Result<()> {
    let mut file = File::options().read(true).write(true).open(path)?;
    let mut prefix = Vec::new();
    (&mut file).take(2 * 1024 * 1024).read_to_end(&mut prefix)?;
    let meta = box_named(&prefix, b"meta")?
        .get(4..)
        .context("Invalid AVIF metadata box")?;
    let iinf = box_named(meta, b"iinf")?;
    let mut items = iinf
        .get(if iinf.first() == Some(&0) { 6.. } else { 8.. })
        .context("Invalid AVIF item index")?;
    let target = loop {
        let (name, entry) = next_box(&mut items)?;
        if name != *b"infe" {
            continue;
        }
        let n = match entry.first() {
            Some(2) => 2,
            Some(3) => 4,
            _ => continue,
        };
        if entry.get(6 + n..10 + n) == Some(b"tmap") {
            break integer(&mut entry.get(4..).context("Missing AVIF gain item")?, n)?;
        }
    };
    let iloc = box_named(meta, b"iloc")?;
    let version = *iloc.first().context("Invalid AVIF item locations")?;
    ensure!(version <= 2, "Unsupported AVIF item-location version");
    let sizes = iloc.get(4..6).context("Invalid AVIF item-location sizes")?;
    let offset_size = usize::from(sizes[0] >> 4);
    let length_size = usize::from(sizes[0] & 15);
    let base_size = usize::from(sizes[1] >> 4);
    let index_size = if version > 0 {
        usize::from(sizes[1] & 15)
    } else {
        0
    };
    let id_size = if version < 2 { 2 } else { 4 };
    let mut locations = &iloc[6..];
    let count = integer(&mut locations, id_size)?;
    for _ in 0..count {
        let id = integer(&mut locations, id_size)?;
        let method = if version > 0 {
            integer(&mut locations, 2)? & 15
        } else {
            0
        };
        let reference = integer(&mut locations, 2)?;
        let base_offset = integer(&mut locations, base_size)?;
        let extents = integer(&mut locations, 2)?;
        for _ in 0..extents {
            let _ = integer(&mut locations, index_size)?;
            let offset = integer(&mut locations, offset_size)?;
            let length = integer(&mut locations, length_size)?;
            if id == target {
                ensure!(
                    method == 0 && reference == 0 && extents == 1 && length >= 22,
                    "Unsupported AVIF gain-map storage"
                );
                let offset = base_offset
                    .checked_add(offset)
                    .context("Invalid AVIF gain-map offset")?;
                ensure!(
                    offset
                        .checked_add(length)
                        .is_some_and(|end| file.metadata().is_ok_and(|m| end <= m.len())),
                    "Truncated AVIF gain map"
                );
                let mut header = [0; 22];
                file.seek(SeekFrom::Start(offset))?;
                file.read_exact(&mut header)?;
                ensure!(
                    header[..5] == [0; 5]
                        && header[6..14] == base.bytes()
                        && header[14..22] == old.bytes(),
                    "Unrecognized AVIF gain-map header"
                );
                file.seek(SeekFrom::Start(offset + 14))?;
                file.write_all(&new.bytes())?;
                return Ok(());
            }
        }
    }
    bail!("The encoded AVIF gain-map item is missing")
}

fn box_named<'a>(mut data: &'a [u8], want: &[u8; 4]) -> Result<&'a [u8]> {
    loop {
        let (name, body) = next_box(&mut data)?;
        if &name == want {
            return Ok(body);
        }
    }
}

fn next_box<'a>(data: &mut &'a [u8]) -> Result<([u8; 4], &'a [u8])> {
    let mut header = *data;
    let size = usize::try_from(integer(&mut header, 4)?)?;
    let name = *header
        .first_chunk::<4>()
        .context("Missing AVIF metadata box")?;
    let body = data
        .get(8..size)
        .context("Invalid AVIF metadata box size")?;
    *data = &data[size..];
    Ok((name, body))
}

fn integer(data: &mut &[u8], width: usize) -> Result<u64> {
    ensure!(width <= 8, "Invalid AVIF integer width");
    let field = data.get(..width).context("Truncated AVIF item index")?;
    let value = field.iter().fold(0, |sum, &b| (sum << 8) | u64::from(b));
    *data = &data[width..];
    Ok(value)
}

impl GainStages {
    pub(crate) fn encoder(&self, tools: &Tools, job: &ImageJob, encoded: &str) -> Result<Command> {
        let tool = tools
            .avif_gain
            .as_ref()
            .context("Install avifgainmaputil for HDR gain maps")?;
        let mut command = Command::new(tool);
        let peak = self.headroom.context("Missing HDR endpoint")?;
        let quality = if job.lossless { 100 } else { job.quality };
        command.args([
            "combine",
            "./gain-base.png",
            "./gain-alternate.png",
            encoded,
            "--cicp-base",
            &self.base_tags,
            "--cicp-alternate",
            "9/16/9",
            "--ignore-profile",
            "--max-headroom",
            &format!("{peak:.6}"),
            "--qcolor",
            &quality.to_string(),
            "--qgain-map",
            "100",
            "--depth",
            &job.encoding.depth.bits().unwrap_or(12).to_string(),
            "--depth-gain-map",
            "12",
            "--yuv",
            job.encoding.chroma.code().unwrap_or("444"),
            "--qalpha",
            "100",
            "-j",
            "2",
            "-s",
            &job.format.effort_value(job.effort),
        ]);
        Ok(command)
    }
}

/// Give each endpoint its own work directory so its geometry uses exactly the
/// same source alias and planner as the ordinary image workflow.
pub(crate) fn endpoint(stage: &Path, name: &str, path: &Path) -> Result<PathBuf> {
    let sub = stage.join(name);
    fs::create_dir(&sub)?;
    let filename = path
        .file_name()
        .context("Missing gain-map endpoint filename")?;
    symlink(Path::new("..").join(filename), sub.join("input"))?;
    Ok(sub)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_ftyp_brands_signal_an_avif_map() {
        assert_eq!(
            carrier(b"\0\0\0\x18ftypavif\0\0\0\0mif1tmap"),
            GainCarrier::Avif
        );
        assert_eq!(
            carrier(b"\0\0\0\x14ftypavif\0\0\0\0mif1tmap"),
            GainCarrier::None
        );
        assert_eq!(
            carrier(b"\0\0\0\x18ftypheic\0\0\0\0mif1tmap"),
            GainCarrier::Heif
        );
    }
}
