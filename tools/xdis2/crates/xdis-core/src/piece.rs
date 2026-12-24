//! A chunk sent as a piece of its source (backlog.md G27): the video stream copied from a
//! keyframe before the chunk to a keyframe after it. The chunk is still the same frames of the
//! source. The coordinator, which decodes the whole file, hashes four of them; a host with only
//! the piece finds them before it encodes a frame.

use serde::{Deserialize, Serialize};

use crate::{Chunk, Decision, Rate};

/// What a host needs to find a chunk in its piece, and to know it found the right frames.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprint {
    pub chunk: u32,
    pub count: u64,
    /// Where the chunk's first frame should be in the piece, from the packet timestamps. The
    /// decoder may give a few frames more or fewer before it, so it is searched for.
    pub expected: u64,
    /// The hashes of the chunk's first two decoded frames ([`crate::hash_hex`] of the Y4M
    /// payload), then of its last two.
    pub head: [String; 2],
    pub tail: [String; 2],
}

/// Why a job's chunks are sent as whole sources and not as pieces.
pub fn refused(d: &Decision) -> Option<&'static str> {
    if d.qtgmc {
        // The filter reads a few frames each way; that the margin covers them is not shown yet.
        Some("QTGMC reads frames outside a piece's margin (G27.4)")
    } else if d.script.is_some() {
        Some("the profile's script may read frames outside a piece's margin")
    } else if d.assume_rate {
        // BestSource misreads these timestamps, so a frame's time is not where it is.
        Some("the source's timestamps are misread, so its frames cannot be placed by time")
    } else {
        None
    }
}

/// The video to copy: from the keyframe at `from` seconds, to just before the one at `to`, or
/// to the end of the file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cut {
    pub from: f64,
    pub to: Option<f64>,
    pub expected: u64,
}

/// Seconds a keyframe is looked for each side of a chunk. A GOP longer than half this makes the
/// piece larger, not wrong: the cut falls back to the file's start or end.
pub const LOOK: f64 = 60.0;

/// A chunk's first frame and the frame after its last, in seconds of the source's stream.
pub fn chunk_times(chunk: &Chunk, rate: Rate, start: f64) -> (f64, f64) {
    let at = |frame: u64| start + frame as f64 * rate.den as f64 / rate.num as f64;
    (at(chunk.start), at(chunk.start + chunk.count))
}

/// Where to cut, from the keyframes found near the chunk (in any order). One GOP before the
/// chunk's first frame, so that an open GOP's leading frames decode, and to the second keyframe
/// after its last.
pub fn plan_cut(keyframes: &[f64], first: f64, after: f64, rate: Rate) -> Cut {
    let half = rate.den as f64 / rate.num as f64 / 2.0;
    let mut k: Vec<f64> = keyframes.to_vec();
    k.sort_by(f64::total_cmp);
    k.dedup();
    let before: Vec<f64> = k.iter().copied().filter(|&t| t <= first + half).collect();
    let from = match before.len() {
        n if n >= 2 => before[n - 2],
        _ => 0.0,
    };
    let to = k.iter().copied().filter(|&t| t >= after - half).nth(1);
    let expected = ((first - from) * rate.num as f64 / rate.den as f64).round();
    Cut {
        from,
        to,
        expected: expected.max(0.0) as u64,
    }
}

/// The chunk's first frame in the piece: where the head hashes are, with the tail checked by
/// the caller. `hashes[i]` is the hash of the piece's frame `window + i`.
pub fn locate(fp: &Fingerprint, window: u64, hashes: &[String]) -> Result<u64, String> {
    let found: Vec<u64> = hashes
        .windows(2)
        .enumerate()
        .filter(|(_, w)| w[0] == fp.head[0] && w[1] == fp.head[1])
        .map(|(i, _)| window + i as u64)
        .collect();
    let end = window + hashes.len() as u64;
    match found[..] {
        [at] => Ok(at),
        [] => Err(format!(
            "chunk {}: its first frames are not in frames {window} to {end} of the piece \
             (expected at {})",
            fp.chunk, fp.expected
        )),
        _ => Err(format!(
            "chunk {}: its first two frames repeat at {found:?} of the piece, so its place is \
             not certain",
            fp.chunk
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fp() -> Fingerprint {
        Fingerprint {
            chunk: 3,
            count: 100,
            expected: 30,
            head: ["a".into(), "b".into()],
            tail: ["y".into(), "z".into()],
        }
    }

    fn hashes(s: &str) -> Vec<String> {
        s.chars().map(|c| c.to_string()).collect()
    }

    const FILM: Rate = Rate {
        num: 24000,
        den: 1001,
    };

    #[test]
    fn a_cut_starts_a_gop_early_and_ends_two_keyframes_late() {
        let chunk = Chunk {
            index: 3,
            start: 7194,
            count: 2398,
        };
        let (first, after) = chunk_times(&chunk, FILM, 0.0);
        assert!((first - 300.0503).abs() < 1e-3, "{first}");
        // Keyframes every ~1.0 s, from a probe that saw them out of order.
        let k = [
            301.3, 297.297, 299.299, 300.0503, 398.4, 399.399, 400.4, 401.4,
        ];
        let cut = plan_cut(&k, first, after, FILM);
        // A keyframe on the chunk's first frame counts as "at or before" it.
        assert_eq!(cut.from, 299.299);
        // The chunk ends at 400.07 s: the first keyframe after it is 400.4, the second 401.4.
        assert_eq!(cut.to, Some(401.4));
        assert_eq!(cut.expected, 18);
    }

    #[test]
    fn a_cut_near_the_ends_of_the_file_takes_them() {
        let chunk = Chunk {
            index: 0,
            start: 0,
            count: 240,
        };
        let (first, after) = chunk_times(&chunk, FILM, 0.0);
        let cut = plan_cut(&[0.0, 2.0, 9.0], first, after, FILM);
        assert_eq!((cut.from, cut.to, cut.expected), (0.0, None, 0));
    }

    #[test]
    fn the_chunk_is_found_once_or_not_at_all() {
        assert_eq!(locate(&fp(), 20, &hashes("xxabxx")), Ok(22));
        let missing = locate(&fp(), 20, &hashes("xxaxbx")).unwrap_err();
        assert!(missing.contains("not in frames 20 to 26"), "{missing}");
        let twice = locate(&fp(), 20, &hashes("abxab")).unwrap_err();
        assert!(twice.contains("repeat at [20, 23]"), "{twice}");
    }

    #[test]
    fn pieces_are_refused_where_frames_cannot_be_placed() {
        let mut d = crate::decide::decide(
            &crate::decide::tests::interlaced(),
            156_048,
            &crate::Settings::default(),
        )
        .unwrap();
        assert!(refused(&d).unwrap().contains("QTGMC"));
        d.qtgmc = false;
        assert_eq!(refused(&d), None);
        d.assume_rate = true;
        assert!(refused(&d).unwrap().contains("timestamps"));
    }
}
