//! Reading what the piece commands print (backlog.md G27): keyframe times, and the hashes of
//! decoded frames.

use std::io::{self, BufRead, BufReader, Read};

/// Keyframe times from `commands::keyframes`' `pts_time,flags` lines.
pub fn keyframe_times(lines: &str) -> Vec<f64> {
    lines
        .lines()
        .filter_map(|l| {
            let (pts, flags) = l.trim().split_once(',')?;
            flags.starts_with('K').then(|| pts.parse().ok())?
        })
        .collect()
}

/// The bytes of one frame of a Y4M stream, from its header's `W`, `H` and `C`.
fn frame_size(header: &str) -> io::Result<usize> {
    let bad = |why: String| io::Error::new(io::ErrorKind::InvalidData, why);
    let mut width = None;
    let mut height = None;
    let mut colour = "420";
    for field in header.split_whitespace().skip(1) {
        match field.split_at(1) {
            ("W", v) => width = v.parse::<usize>().ok(),
            ("H", v) => height = v.parse::<usize>().ok(),
            ("C", v) => colour = v,
            _ => {}
        }
    }
    let (Some(w), Some(h)) = (width, height) else {
        return Err(bad(format!("a Y4M header with no size: {header:?}")));
    };
    let (chroma, depth) = match colour.strip_prefix("mono") {
        Some(depth) => ((0, 1), depth),
        None => {
            let (sub, rest) = colour.split_at(colour.len().min(3));
            let chroma = match sub {
                "420" => (w.div_ceil(2), h.div_ceil(2)),
                "422" => (w.div_ceil(2), h),
                "444" => (w, h),
                _ => return Err(bad(format!("Y4M colour space {colour:?}"))),
            };
            // `420jpeg`, `420mpeg2` and `420paldv` are 8-bit, `420p10` is 10.
            (chroma, rest.strip_prefix('p').unwrap_or(""))
        }
    };
    let bytes = match depth {
        "" | "8" => 1,
        d if d.parse::<u32>().is_ok_and(|d| d <= 16) => 2,
        _ => return Err(bad(format!("Y4M colour space {colour:?}"))),
    };
    Ok((w * h + 2 * chroma.0 * chroma.1) * bytes)
}

/// [`xdis_core::hash_hex`] of each frame of a Y4M stream, read to its end even when it is not
/// one, so that the writer is never left blocked.
pub fn hash_y4m(out: impl Read) -> io::Result<Vec<String>> {
    let mut r = BufReader::new(out);
    let result = hash_frames(&mut r);
    io::copy(&mut r, &mut io::sink())?;
    result
}

fn hash_frames(r: &mut impl BufRead) -> io::Result<Vec<String>> {
    let mut line = Vec::new();
    r.read_until(b'\n', &mut line)?;
    let header = String::from_utf8_lossy(&line).into_owned();
    if !header.starts_with("YUV4MPEG2 ") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("not Y4M: {:?}", header.trim()),
        ));
    }
    let mut frame = vec![0; frame_size(header.trim_end())?];
    let mut hashes = Vec::new();
    loop {
        line.clear();
        if r.read_until(b'\n', &mut line)? == 0 {
            return Ok(hashes);
        }
        if !line.starts_with(b"FRAME") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Y4M frame {} has no FRAME header", hashes.len()),
            ));
        }
        r.read_exact(&mut frame)?;
        hashes.push(xdis_core::hash_hex(&frame));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyframes_are_the_packets_flagged_k() {
        let out = "0.000000,K__\n0.041708,___\nN/A,___\n2.002000,K_\n2.043000,__D\n";
        assert_eq!(keyframe_times(out), [0.0, 2.002]);
    }

    #[test]
    fn frame_sizes_follow_the_colour_space() {
        let size = |c: &str| frame_size(&format!("YUV4MPEG2 W1920 H1080 F24000:1001 Ip {c}"));
        assert_eq!(size("C420jpeg").unwrap(), 1920 * 1080 * 3 / 2);
        assert_eq!(size("C420p10 XYSCSS=420P10").unwrap(), 1920 * 1080 * 3);
        assert_eq!(size("C422p10").unwrap(), 1920 * 1080 * 4);
        assert_eq!(size("C444").unwrap(), 1920 * 1080 * 3);
        assert_eq!(size("Cmono").unwrap(), 1920 * 1080);
        assert_eq!(size("").unwrap(), 1920 * 1080 * 3 / 2);
        assert!(size("C411").is_err());
        assert_eq!(frame_size("YUV4MPEG2 W3 H3 C420").unwrap(), 9 + 2 * 4);
    }

    #[test]
    fn each_frame_is_hashed_and_the_rest_is_drained() {
        let mut y4m = b"YUV4MPEG2 W2 H2 F25:1 Ip C420\n".to_vec();
        for frame in [[1u8; 6], [2; 6], [1; 6]] {
            y4m.extend_from_slice(b"FRAME\n");
            y4m.extend_from_slice(&frame);
        }
        let h = hash_y4m(&y4m[..]).unwrap();
        assert_eq!(h.len(), 3);
        assert_eq!(h[0], xdis_core::hash_hex(&[1; 6]));
        assert_eq!(h[0], h[2]);
        assert_ne!(h[0], h[1]);
        // A short last frame is an error, not a frame.
        assert!(hash_y4m(&y4m[..y4m.len() - 1]).is_err());
        assert!(hash_y4m(&b"{\"frames\": 3}"[..]).is_err());
    }
}
