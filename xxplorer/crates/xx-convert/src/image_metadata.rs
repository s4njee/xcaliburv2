//! Independent metadata policies for image conversion. Never carry arbitrary
//! camera/private packets through a selective export.
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{Cursor, Read},
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use exif::{In, Tag, Value, experimental::Writer as ExifWriter};
use quick_xml::{
    NsReader, Reader, Writer, XmlVersion,
    events::{BytesEnd, BytesStart, BytesText, Event},
    name::{Namespace, ResolveResult},
};
use serde::{Deserialize, Serialize};
use xx_ops::JobControl;

use crate::{
    ImageJob, Tools,
    process::{Deadline, supervise, supervise_io},
};

const MAX_PACKET: u64 = 8 * 1024 * 1024;
const EXIF_PREFIX: &[u8] = b"Exif\0\0";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageMetadata {
    pub exif: bool,
    pub gps: bool,
    pub xmp: bool,
    pub thumbnail: bool,
}

impl ImageMetadata {
    pub const ALL: Self = Self {
        exif: true,
        gps: true,
        xmp: true,
        thumbnail: true,
    };
    pub const SHARING: Self = Self {
        exif: true,
        xmp: true,
        gps: false,
        thumbnail: false,
    };
    pub(crate) fn any_exif(self) -> bool {
        self.exif || self.gps || self.thumbnail
    }
}

impl ImageJob {
    pub fn metadata(&self) -> ImageMetadata {
        self.metadata.unwrap_or_else(|| {
            if self.keep_metadata {
                ImageMetadata::ALL
            } else {
                ImageMetadata::default()
            }
        })
    }

    pub(crate) fn selective_metadata(&self) -> Option<ImageMetadata> {
        self.metadata
            .filter(|policy| policy.any_exif() || policy.xmp)
    }

    pub(crate) fn verbatim_metadata(&self) -> bool {
        self.metadata.is_none() && self.keep_metadata
    }
}

/// For a selective export, strip native header entries as well as the blobs.
/// Retaining the exif-ifd* display fields makes libvips synthesize stripped tags
/// again, even with a clean Exif packet.
pub(crate) fn apply(
    tools: &Tools,
    stage: &Path,
    source_and_target: (Option<&str>, &str),
    policy: ImageMetadata,
    tiff_output: Option<&str>,
    control: &JobControl,
    deadline: Instant,
) -> Result<()> {
    let (original, native) = source_and_target;
    let remaining = || deadline.saturating_duration_since(Instant::now());
    let edit = tools
        .vipsedit
        .as_ref()
        .context("Install vipsedit to keep selected metadata")?;
    let mut fields = read_native_blobs(tools, stage, native, control, deadline)?;
    if let Some(original) = original {
        let mut original = read_native_blobs(tools, stage, original, control, deadline)?;
        for key in ["exif-data", "xmp-data"] {
            fields.remove(key);
            if let Some(packet) = original.remove(key) {
                fields.insert(key, packet);
            }
        }
    }
    let mut output = Vec::new();
    output.extend_from_slice(
        br#"<?xml version="1.0"?>
<root xmlns="http://www.vips.ecs.soton.ac.uk/vips/8.0.0"><header/><meta>"#,
    );
    let mut field = |name: &str, data: &[u8]| {
        output.extend_from_slice(
            format!(
                "<field type=\"VipsBlob\" name=\"{name}\">{}</field>\n",
                STANDARD.encode(data)
            )
            .as_bytes(),
        );
    };
    if let Some(icc) = fields.get("icc-profile-data") {
        field("icc-profile-data", icc);
    }
    let mut geo = ExifCoordinates::default();
    if policy.any_exif() {
        // libvips can synthesize a partial TIFF-derived blob that omits the
        // real capture and GPS IFDs. Read those from the private input alias.
        let raw =
            tiff_exif(tools, stage, control, deadline)?.or_else(|| fields.remove("exif-data"));
        if let Some((exif, coordinates)) = select_exif(raw.as_deref(), policy, || {
            heif_thumbnail(tools, stage, control, deadline)
        })? {
            geo = coordinates;
            if let Some(name) = tiff_output {
                // The libvips TIFF saver writes ICC and XMP but drops private
                // EXIF/GPS IFDs. Use a separate lossless metadata carrier.
                ensure!(
                    tools.tiff_exif_available(),
                    "Install exiv2 to keep EXIF in TIFF"
                );
                write_exif_carrier(&carrier(stage, name), &exif)?;
            } else {
                field("exif-data", &exif);
            }
        }
    }
    if (policy.xmp || policy.gps)
        && let Some(raw) = fields.get("xmp-data")
        && let Some(xmp) = select_xmp(raw, policy, geo)?
    {
        field("xmp-data", &xmp);
    }
    output.extend_from_slice(b"</meta></root>\n");
    let clean = stage.join("metadata-output.xml");
    fs::write(&clean, output)?;
    let capture = supervise_io(
        Command::new(edit)
            .current_dir(stage)
            .args(["--setext", native])
            .env_remove("VIPS_BLOCK_UNTRUSTED"),
        control,
        Deadline::Wall(remaining().min(Duration::from_secs(10))),
        true,
        Some(File::open(&clean)?),
        None,
        |_| false,
    )?;
    fs::remove_file(clean)?;
    ensure!(
        capture.status.success(),
        "Could not set private image metadata. {}",
        capture.stderr
    );
    Ok(())
}

fn read_native_blobs(
    tools: &Tools,
    stage: &Path,
    native: &str,
    control: &JobControl,
    deadline: Instant,
) -> Result<BTreeMap<&'static str, Vec<u8>>> {
    let header = tools
        .vipsheader
        .as_ref()
        .context("Install libvips metadata tools")?;
    let packet = stage.join("metadata-input.xml");
    let result = supervise_io(
        Command::new(header)
            .current_dir(stage)
            .args(["-f", "getext", native])
            .env_remove("VIPS_BLOCK_UNTRUSTED"),
        control,
        Deadline::Wall(
            deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_secs(10)),
        ),
        true,
        None,
        Some(File::create(&packet)?),
        |_| false,
    )?;
    ensure!(
        result.status.success(),
        "Could not read private image metadata. {}",
        result.stderr
    );
    let mut data = Vec::new();
    File::open(&packet)?
        .take(MAX_PACKET + 1)
        .read_to_end(&mut data)?;
    fs::remove_file(packet)?;
    ensure!(
        data.len() as u64 <= MAX_PACKET,
        "Image metadata exceeds the size limit"
    );
    native_blobs(&data)
}

fn carrier(stage: &Path, output: &str) -> std::path::PathBuf {
    stage.join(Path::new(output).with_extension("metadata.png"))
}

fn write_exif_carrier(path: &Path, packet: &[u8]) -> Result<()> {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |name: &[u8; 4], bytes: &[u8]| {
        png.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        let from = png.len();
        png.extend_from_slice(name);
        png.extend_from_slice(bytes);
        png.extend_from_slice(&crc32fast::hash(&png[from..]).to_be_bytes());
    };
    chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]);
    chunk(b"eXIf", packet.strip_prefix(EXIF_PREFIX).unwrap_or(packet));
    // zlib stream of filter byte zero and one black grayscale pixel.
    chunk(b"IDAT", &[120, 156, 99, 96, 0, 0, 0, 2, 0, 1]);
    chunk(b"IEND", &[]);
    fs::write(path, png)?;
    Ok(())
}

fn tiff_exif(
    tools: &Tools,
    stage: &Path,
    control: &JobControl,
    deadline: Instant,
) -> Result<Option<Vec<u8>>> {
    let mut magic = [0; 4];
    File::open(stage.join("input"))?.read_exact(&mut magic)?;
    if !matches!(&magic, b"II*\0" | b"MM\0*" | b"II+\0" | b"MM\0+") {
        return Ok(None);
    }
    let tool = tools
        .exiv2
        .as_ref()
        .context("Install exiv2 to keep EXIF from TIFF")?;
    let result = supervise(
        Command::new(tool)
            .current_dir(stage)
            .args(["-f", "-ee", "ex", "./input"]),
        control,
        Deadline::Wall(
            deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_secs(10)),
        ),
        true,
        |_| false,
    )?;
    ensure!(
        result.status.success(),
        "Could not read TIFF EXIF. {}",
        result.stderr
    );
    let path = stage.join("input.exv");
    let data = fs::read(&path)?;
    fs::remove_file(path)?;
    let packet = data
        .strip_prefix(b"\xff\x01Exiv2\xff\xe1")
        .context("Invalid TIFF EXIF carrier")?;
    let len = packet
        .first_chunk::<2>()
        .context("Truncated TIFF EXIF carrier")?;
    let len = usize::from(u16::from_be_bytes(*len));
    let payload = packet.get(2..len).context("Truncated TIFF EXIF payload")?;
    ensure!(
        payload.starts_with(EXIF_PREFIX),
        "Invalid TIFF EXIF payload"
    );
    Ok(Some(payload.to_vec()))
}

/// vips's heif loader falls back to the primary image when there is no
/// thumbnail. Verify the native item first so "keep" never invents a preview.
fn heif_thumbnail(
    tools: &Tools,
    stage: &Path,
    control: &JobControl,
    deadline: Instant,
) -> Result<Option<Vec<u8>>> {
    let mut magic = [0; 8];
    File::open(stage.join("input"))?.read_exact(&mut magic)?;
    if &magic[4..] != b"ftyp" {
        return Ok(None);
    }
    let info = tools
        .heif_info
        .as_ref()
        .context("Install heif-info to keep a native HEIF thumbnail")?;
    let remaining = || {
        deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_secs(10))
    };
    let mut primary = false;
    let mut has_thumbnail = false;
    let result = supervise(
        Command::new(info)
            .current_dir(stage)
            .arg("./input")
            .env("LC_ALL", "C"),
        control,
        Deadline::Wall(remaining()),
        true,
        |line| {
            let line = line.trim();
            if line.starts_with("image:") {
                primary = line.ends_with(", primary");
            }
            has_thumbnail |= primary && line.starts_with("thumbnail:");
            false
        },
    )?;
    ensure!(
        result.status.success(),
        "Could not inspect native HEIF thumbnails. {}",
        result.stderr
    );
    if !has_thumbnail {
        return Ok(None);
    }
    let name = "embedded-heif-thumbnail.jpg";
    let out = format!("./{name}[keep=none,Q=90,background=255]");
    let result = supervise(
        crate::image_geometry::vips_command(tools, stage)?.args([
            "heifload",
            "./input",
            &out,
            "--thumbnail",
            "--fail-on=truncated",
        ]),
        control,
        Deadline::Wall(remaining()),
        true,
        |_| false,
    )?;
    ensure!(
        result.status.success(),
        "Could not read the native HEIF thumbnail. {}",
        result.stderr
    );
    let path = stage.join(name);
    let mut jpeg = Vec::new();
    File::open(&path)?
        .take(MAX_PACKET + 1)
        .read_to_end(&mut jpeg)?;
    fs::remove_file(path)?;
    ensure!(
        jpeg.len() as u64 <= MAX_PACKET,
        "Native HEIF thumbnail exceeds the size limit"
    );
    strip_thumbnail(&jpeg).map(Some)
}

pub(crate) fn finish_tiff(
    tools: &Tools,
    stage: &Path,
    output: &str,
    control: &JobControl,
    deadline: Instant,
) -> Result<()> {
    let path = carrier(stage, output);
    if !path.try_exists()? {
        return Ok(());
    }
    let tool = tools
        .exiv2
        .as_ref()
        .context("Install exiv2 to keep EXIF in TIFF")?;
    let result = supervise(
        Command::new(tool)
            .current_dir(stage)
            .args(["-ie", "-S", ".metadata.png", "in", output]),
        control,
        Deadline::Wall(
            deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_secs(10)),
        ),
        true,
        |_| false,
    )?;
    ensure!(
        result.status.success(),
        "Could not write TIFF EXIF. {}",
        result.stderr
    );
    fs::remove_file(path)?;
    Ok(())
}

fn native_blobs(data: &[u8]) -> Result<BTreeMap<&'static str, Vec<u8>>> {
    let mut reader = Reader::from_reader(data);
    let mut fields = BTreeMap::new();
    loop {
        match reader.read_event()? {
            Event::Start(element) if element.name().as_ref() == "field" => {
                let Some(name) = element.try_get_attribute("name")? else {
                    continue;
                };
                let name = match name.value.as_ref() {
                    "icc-profile-data" => "icc-profile-data",
                    "exif-data" => "exif-data",
                    "xmp-data" => "xmp-data",
                    _ => continue,
                };
                let span = reader.read_to_end(element.to_end().name())?;
                let payload: Vec<_> = data[span.start as usize..span.end as usize]
                    .iter()
                    .copied()
                    .filter(|b| !b.is_ascii_whitespace())
                    .collect();
                ensure!(
                    fields.insert(name, STANDARD.decode(payload)?).is_none(),
                    "Duplicate image metadata field"
                );
            }
            Event::Eof => return Ok(fields),
            _ => {}
        }
    }
}

fn capture_field(tag: Tag) -> bool {
    matches!(
        tag,
        Tag::Make
            | Tag::Model
            | Tag::Software
            | Tag::DateTime
            | Tag::DateTimeOriginal
            | Tag::DateTimeDigitized
            | Tag::OffsetTime
            | Tag::OffsetTimeOriginal
            | Tag::OffsetTimeDigitized
            | Tag::SubSecTime
            | Tag::SubSecTimeOriginal
            | Tag::SubSecTimeDigitized
            | Tag::LensMake
            | Tag::LensModel
            | Tag::LensSpecification
            | Tag::ExposureTime
            | Tag::FNumber
            | Tag::PhotographicSensitivity
            | Tag::ApertureValue
            | Tag::ShutterSpeedValue
            | Tag::ExposureBiasValue
            | Tag::ExposureProgram
            | Tag::ExposureMode
            | Tag::Flash
            | Tag::FocalLength
            | Tag::FocalLengthIn35mmFilm
            | Tag::MeteringMode
            | Tag::WhiteBalance
    )
}

fn thumb_field(tag: Tag) -> bool {
    matches!(
        tag,
        Tag::ImageLength
            | Tag::ImageWidth
            | Tag::Orientation
            | Tag::XResolution
            | Tag::YResolution
            | Tag::ResolutionUnit
    )
}

#[derive(Clone, Copy, Default)]
struct ExifCoordinates {
    latitude: bool,
    longitude: bool,
    altitude: bool,
}

fn select_exif(
    raw: Option<&[u8]>,
    policy: ImageMetadata,
    alternate_thumbnail: impl FnOnce() -> Result<Option<Vec<u8>>>,
) -> Result<Option<(Vec<u8>, ExifCoordinates)>> {
    let raw = raw.map(|raw| raw.strip_prefix(EXIF_PREFIX).unwrap_or(raw));
    let decoded = raw
        .map(|raw| {
            exif::Reader::new()
                .read_raw(raw.to_vec())
                .context("Malformed source EXIF")
        })
        .transpose()?;
    let lookup = |tag| {
        decoded
            .as_ref()?
            .get_field(tag, In::THUMBNAIL)?
            .value
            .get_uint(0)
    };
    let thumbnail = if policy.thumbnail {
        match (
            lookup(Tag::JPEGInterchangeFormat),
            lookup(Tag::JPEGInterchangeFormatLength),
        ) {
            (Some(start), Some(len)) => {
                let start = start as usize;
                let end = start
                    .checked_add(len as usize)
                    .context("Invalid EXIF thumbnail range")?;
                let jpeg = raw
                    .and_then(|raw| raw.get(start..end))
                    .context("Truncated EXIF thumbnail")?;
                Some(strip_thumbnail(jpeg)?)
            }
            _ => alternate_thumbnail()?,
        }
    } else {
        None
    };
    let mut writer = ExifWriter::new();
    let mut geo = ExifCoordinates::default();
    let orientation = exif::Field {
        tag: Tag::Orientation,
        ifd_num: In::PRIMARY,
        value: Value::Short(vec![1]),
    };
    let compression = exif::Field {
        tag: Tag::Compression,
        ifd_num: In::THUMBNAIL,
        value: Value::Short(vec![6]),
    };
    let mut seen = HashSet::new();
    for field in decoded.iter().flat_map(exif::Exif::fields) {
        let allowed = match field.ifd_num {
            In::PRIMARY => {
                (policy.exif && capture_field(field.tag))
                    || (policy.gps && field.tag.0 == exif::Context::Gps)
            }
            In::THUMBNAIL => thumbnail.is_some() && thumb_field(field.tag),
            _ => false,
        };
        if allowed
            && !matches!(field.value, Value::Unknown(..))
            && seen.insert((field.ifd_num, field.tag))
        {
            writer.push_field(field);
            match field.tag {
                Tag::GPSLatitude => geo.latitude = true,
                Tag::GPSLongitude => geo.longitude = true,
                Tag::GPSAltitude => geo.altitude = true,
                _ => {}
            }
        }
    }
    if let Some(jpeg) = &thumbnail {
        // A thumbnail-only packet still requires a nonempty primary IFD.
        writer.push_field(&orientation);
        writer.push_field(&compression);
        writer.set_jpeg(jpeg, In::THUMBNAIL);
    }
    if seen.is_empty() && thumbnail.is_none() {
        return Ok(None);
    }
    let mut out = Cursor::new(Vec::new());
    writer.write(
        &mut out,
        decoded.as_ref().is_none_or(exif::Exif::little_endian),
    )?;
    let mut packet = EXIF_PREFIX.to_vec();
    packet.extend(out.into_inner());
    Ok(Some((packet, geo)))
}

// Preserve the embedded JPEG's compressed pixels but omit ancillary APP/COM
// segments throughout, including between progressive scans. Those can contain
// their own GPS or other metadata unrelated to the outer packet.
fn strip_thumbnail(data: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        data.starts_with(&[0xff, 0xd8]),
        "Embedded thumbnail is not a JPEG"
    );
    let mut out = vec![0xff, 0xd8];
    let mut at = 2;
    let mut scan = false;
    while at < data.len() {
        if scan {
            let start = at;
            loop {
                let next = data[at..]
                    .iter()
                    .position(|&b| b == 0xff)
                    .context("Embedded JPEG thumbnail has no end marker")?
                    + at;
                at = next + 1;
                while data.get(at) == Some(&0xff) {
                    at += 1;
                }
                let marker = *data.get(at).context("Truncated JPEG thumbnail marker")?;
                if marker == 0 || (0xd0..=0xd7).contains(&marker) {
                    at += 1;
                } else {
                    at = next;
                    break;
                }
            }
            out.extend_from_slice(&data[start..at]);
        }
        ensure!(data.get(at) == Some(&0xff), "Invalid JPEG thumbnail marker");
        while data.get(at) == Some(&0xff) {
            at += 1;
        }
        let marker = *data.get(at).context("Truncated JPEG thumbnail marker")?;
        at += 1;
        if marker == 0xd9 {
            out.extend([0xff, 0xd9]);
            return Ok(out);
        }
        ensure!(
            (0xc0..=0xfe).contains(&marker) && !(0xd0..=0xd8).contains(&marker),
            "Invalid JPEG thumbnail segment"
        );
        let len = data
            .get(at..at + 2)
            .context("Truncated JPEG thumbnail segment")?;
        let len = u16::from_be_bytes([len[0], len[1]]) as usize;
        ensure!(len >= 2, "Invalid JPEG thumbnail segment length");
        let segment = data
            .get(at..at + len)
            .context("Truncated JPEG thumbnail data")?;
        if marker == 0xee
            && let [
                b'A',
                b'd',
                b'o',
                b'b',
                b'e',
                _,
                _,
                _,
                _,
                _,
                _,
                transform @ 0..=2,
            ] = &segment[2..]
        {
            // Preserve Adobe's colour transform without private APP14 fields.
            out.extend(b"\xff\xee\0\x0eAdobe\0d\0\0\0\0");
            out.push(*transform);
        } else if !matches!(marker, 0xe0..=0xef | 0xfe) {
            out.extend([0xff, marker]);
            out.extend_from_slice(segment);
        }
        at += len;
        scan = marker == 0xda;
    }
    bail!("Embedded JPEG thumbnail has no end marker")
}

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const DC: &str = "http://purl.org/dc/elements/1.1/";
const XMP: &str = "http://ns.adobe.com/xap/1.0/";
const XMP_EXIF: &str = "http://ns.adobe.com/exif/1.0/";

fn xmp_property(
    namespace: ResolveResult<'_>,
    local: &str,
    policy: ImageMetadata,
    geo: ExifCoordinates,
) -> Option<&'static str> {
    if namespace == ResolveResult::Bound(Namespace(XMP_EXIF)) && policy.gps {
        return match local {
            "GPSLatitude" if !geo.latitude => Some("exif:GPSLatitude"),
            "GPSLongitude" if !geo.longitude => Some("exif:GPSLongitude"),
            "GPSAltitude" if !geo.altitude => Some("exif:GPSAltitude"),
            "GPSAltitudeRef" if !geo.altitude => Some("exif:GPSAltitudeRef"),
            _ => None,
        };
    }
    if !policy.xmp {
        return None;
    }
    match (namespace, local) {
        (ResolveResult::Bound(Namespace(DC)), "subject") => Some("dc:subject"),
        (ResolveResult::Bound(Namespace(DC)), "title") => Some("dc:title"),
        (ResolveResult::Bound(Namespace(DC)), "description") => Some("dc:description"),
        (ResolveResult::Bound(Namespace(DC)), "creator") => Some("dc:creator"),
        (ResolveResult::Bound(Namespace(DC)), "rights") => Some("dc:rights"),
        (ResolveResult::Bound(Namespace(XMP)), "Rating") => Some("xmp:Rating"),
        (ResolveResult::Bound(Namespace(XMP)), "Label") => Some("xmp:Label"),
        _ => None,
    }
}

// XMP is not an opaque keep/strip blob. A whole packet can carry mirrored Exif
// GPS, named locations and base64 thumbnails. Re-emit only descriptive RDF and
// opted-in coordinates that aren't already present in the EXIF packet.
fn select_xmp(
    bytes: &[u8],
    policy: ImageMetadata,
    geo: ExifCoordinates,
) -> Result<Option<Vec<u8>>> {
    let bytes = bytes.trim_ascii_end();
    let mut input = NsReader::from_reader(bytes.strip_suffix(&[0]).unwrap_or(bytes));
    input.config_mut().expand_empty_elements = true;
    let mut writer = Writer::new(br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:exif="http://ns.adobe.com/exif/1.0/">"#.to_vec());
    let mut parents = Vec::new();
    let mut property_depth = None;
    let mut description_depth = None;
    let mut rdf_depth = None;
    let mut wrote = false;
    loop {
        match input.read_event()? {
            Event::Start(element) => {
                ensure!(parents.len() < 64, "Image XMP is nested too deeply");
                let (ns, local) = input.resolver().resolve_element(element.name());
                let depth = parents.len();
                let name = if ns == ResolveResult::Bound(Namespace(RDF))
                    && local.as_ref() == "RDF"
                    && rdf_depth.is_none()
                {
                    rdf_depth = Some(depth);
                    None
                } else if rdf_depth.is_some_and(|rdf| depth == rdf + 1)
                    && ns == ResolveResult::Bound(Namespace(RDF))
                    && local.as_ref() == "Description"
                {
                    description_depth = Some(depth);
                    for attr in element.attributes() {
                        let attr = attr?;
                        let (ns, local) = input.resolver().resolve_attribute(attr.key);
                        if let Some(name) = xmp_property(ns, local.as_ref(), policy, geo) {
                            writer.write_event(Event::Start(BytesStart::new(name)))?;
                            let value = attr.normalized_value(XmlVersion::Implicit1_0)?;
                            writer.write_event(Event::Text(BytesText::new(&value)))?;
                            writer.write_event(Event::End(BytesEnd::new(name)))?;
                            wrote = true;
                        }
                    }
                    None
                } else if description_depth.is_some_and(|description| depth == description + 1) {
                    let name = xmp_property(ns, local.as_ref(), policy, geo);
                    if name.is_some() {
                        property_depth = Some(depth);
                    }
                    name
                } else if ns == ResolveResult::Bound(Namespace(RDF)) {
                    match (property_depth, local.as_ref()) {
                        (Some(property), "Alt") if depth == property + 1 => Some("rdf:Alt"),
                        (Some(property), "Bag") if depth == property + 1 => Some("rdf:Bag"),
                        (Some(property), "Seq") if depth == property + 1 => Some("rdf:Seq"),
                        (Some(property), "li")
                            if depth == property + 2
                                && matches!(
                                    parents.last(),
                                    Some(Some("rdf:Alt" | "rdf:Bag" | "rdf:Seq"))
                                ) =>
                        {
                            Some("rdf:li")
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(name) = name {
                    let lang = element
                        .try_get_attribute("xml:lang")?
                        .map(|at| at.normalized_value(XmlVersion::Implicit1_0))
                        .transpose()?;
                    let mut start = BytesStart::new(name);
                    if let Some(lang) = &lang {
                        start.push_attribute(("xml:lang", lang.as_ref()));
                    }
                    writer.write_event(Event::Start(start))?;
                    wrote = true;
                }
                parents.push(name);
            }
            Event::End(_) => {
                let name = parents.pop().context("Invalid source XMP nesting")?;
                if let Some(name) = name {
                    writer.write_event(Event::End(BytesEnd::new(name)))?;
                }
                if property_depth == Some(parents.len()) {
                    property_depth = None;
                }
                if description_depth == Some(parents.len()) {
                    description_depth = None;
                }
                if rdf_depth == Some(parents.len()) {
                    rdf_depth = None;
                }
            }
            Event::Text(text) if parents.last().is_some_and(Option::is_some) => {
                writer.write_event(Event::Text(text))?;
            }
            Event::CData(text) if parents.last().is_some_and(Option::is_some) => {
                let value = text.xml10_content();
                writer.write_event(Event::Text(BytesText::new(&value)))?;
            }
            Event::GeneralRef(reference) if parents.last().is_some_and(Option::is_some) => {
                let value = reference.xml10_content();
                ensure!(
                    reference.resolve_char_ref()?.is_some()
                        || matches!(value.as_ref(), "amp" | "lt" | "gt" | "apos" | "quot"),
                    "Unknown entity in image XMP"
                );
                writer.write_event(Event::GeneralRef(reference))?;
            }
            Event::DocType(_) => bail!("Document type declarations are not supported in image XMP"),
            Event::Eof => {
                ensure!(parents.is_empty(), "Truncated source XMP");
                break;
            }
            _ => {}
        }
    }
    let mut output = writer.into_inner();
    output.extend_from_slice(b"</rdf:Description></rdf:RDF></x:xmpmeta>");
    Ok(wrote.then_some(output))
}
