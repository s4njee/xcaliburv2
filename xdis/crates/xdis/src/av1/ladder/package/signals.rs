//! Codec signals for capability selection. Some FFmpeg builds leave HEVC's
//! codec string blank for concat + stream copy.
use super::*;

fn hevc_codec(tag: &str, config: &[u8]) -> Result<String> {
    // ISO/IEC 14496-15 E.3: hvcC starts with the profile, compatibility
    // flags, six constraint bytes, and level.
    ensure!(
        matches!(tag, "hvc1" | "hev1") && config.len() >= 13 && config[0] == 1,
        "missing HEVC decoder configuration"
    );
    let space = ["", "A", "B", "C"][usize::from(config[1] >> 6)];
    let profile = config[1] & 31;
    let tier = if config[1] & 32 == 0 { 'L' } else { 'H' };
    let level = config[12];
    ensure!(profile > 0 && level > 0, "invalid HEVC profile or level");
    let compatibility = u32::from_be_bytes(config[2..6].try_into().unwrap()).reverse_bits();
    let mut out = format!("{tag}.{space}{profile}.{compatibility:X}.{tier}{level}");
    let constraints = &config[6..12];
    if let Some(last) = constraints.iter().rposition(|&b| b != 0) {
        for b in &constraints[..=last] {
            out.push_str(&format!(".{b:X}"));
        }
    }
    Ok(out)
}

fn hevc_init_codec(ffprobe: &Path, path: &Path, cancel: &CancelToken) -> Result<String> {
    #[derive(Deserialize)]
    struct Data {
        streams: Vec<Track>,
    }
    #[derive(Deserialize)]
    struct Track {
        codec_tag_string: String,
        extradata: String,
    }
    let info = process::run(
        Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_data",
                "-show_entries",
                "stream=codec_tag_string,extradata",
                "-of",
                "json",
            ])
            .arg(path),
        cancel,
    )?;
    let data: Data = serde_json::from_slice(&info.stdout)?;
    let track = data
        .streams
        .first()
        .context("missing HEVC initialization track")?;
    // The first hexdump line from ffprobe shows 16 bytes and an ASCII column.
    let first = track
        .extradata
        .trim_start()
        .strip_prefix("00000000:")
        .and_then(|s| s.trim_start().split_once("  "))
        .context("invalid hvcC hexdump")?
        .0;
    let hex = first.split_whitespace().collect::<String>();
    let mut header = [0u8; 13];
    ensure!(
        hex.is_ascii() && hex.len() >= 2 * header.len(),
        "short hvcC hexdump"
    );
    for (i, byte) in header.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)?;
    }
    hevc_codec(&track.codec_tag_string, &header)
}

pub(super) fn write(
    ffprobe: &Path,
    root: &Path,
    spec: &Spec,
    audio: bool,
    cancel: &CancelToken,
) -> Result<Vec<String>> {
    let file = root.join(MPD);
    let text = fs::read_to_string(&file)?;
    let n = spec.renditions.len();
    let mut codecs = vec![String::new(); n + usize::from(audio)];
    let mut mpd = String::new();
    for line in text.lines() {
        if let Some(id) = line.trim_start().strip_prefix("<Representation id=\"") {
            let index: usize = id
                .split_once('"')
                .context("invalid DASH representation ID")?
                .0
                .parse()?;
            let signal = codecs.get_mut(index).context("unexpected DASH representation")?;
            ensure!(signal.is_empty(), "duplicate DASH representation {index}");
            let (head, suffix) = line
                .split_once("codecs=\"")
                .context("missing DASH codecs attribute")?;
            let (emitted, tail) = suffix.split_once('"').context("invalid DASH codecs attribute")?;
            let expected = spec.renditions.get(index).map(|r| r.codec);
            *signal = match expected {
                Some(Codec::Hevc) => {
                    hevc_init_codec(ffprobe, &root.join(format!("init-{index}.mp4")), cancel)?
                }
                Some(Codec::Av1) if emitted.starts_with("av01.") => emitted.to_owned(),
                Some(Codec::H264) if emitted.starts_with("avc1.") => emitted.to_owned(),
                None if emitted.starts_with("mp4a.") => emitted.to_owned(),
                _ => bail!("missing or incorrect codec signal for DASH representation {index}"),
            };
            mpd.push_str(&format!("{head}codecs=\"{signal}\"{tail}\n"));
        } else {
            mpd.push_str(line);
            mpd.push('\n');
        }
    }
    ensure!(
        codecs.iter().all(|c| !c.is_empty()),
        "DASH is missing rendition codec signals"
    );
    fs::write(file, mpd)?;
    Ok(codecs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hevc_codec_string_from_decoder_configuration() {
        let config = [1, 1, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 30];
        assert_eq!(hevc_codec("hvc1", &config).unwrap(), "hvc1.1.6.L30.90");
        assert!(hevc_codec("hvc1", &config[..12]).is_err());
    }
}
