//! The times of SubRip text, to see that a new reading of a track misses nothing (G20.2).

/// The tolerance between two readings of one line: their files round times differently.
const NEAR_MS: i64 = 60;

fn milliseconds(stamp: &str) -> Option<i64> {
    let (clock, ms) = stamp.trim().split_once([',', '.'])?;
    let mut seconds = 0;
    for part in clock.split(':') {
        seconds = seconds * 60 + part.parse::<i64>().ok()?;
    }
    Some(seconds * 1000 + ms.get(..3)?.parse::<i64>().ok()?)
}

/// When each line starts.
pub fn starts(srt: &str) -> Vec<i64> {
    let mut found: Vec<_> = srt
        .lines()
        .filter_map(|line| milliseconds(line.split_once(" --> ")?.0))
        .collect();
    found.sort_unstable();
    found
}

/// Whether `new` has nearly as many lines as `old`, at the same times.
pub fn complete(old: &str, new: &str) -> Result<(), String> {
    let (old, new) = (starts(old), starts(new));
    let kept = old
        .iter()
        .filter(|&&at| {
            let after = new.partition_point(|&start| start < at - NEAR_MS);
            new.get(after).is_some_and(|&start| start <= at + NEAR_MS)
        })
        .count();
    // Two in a hundred may differ: a reader may leave out noise that the other one kept.
    if kept * 100 < old.len() * 98 || new.len() * 100 < old.len() * 98 {
        return Err(format!(
            "the new text has {} lines for {} published ones, {kept} of them at the same time",
            new.len(),
            old.len()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(starts: impl Iterator<Item = i64>) -> String {
        starts
            .map(|at| {
                format!(
                    "1\n{:02}:{:02}:{:02},{:03} --> 09:00:00,000\nx\n\n",
                    at / 3_600_000,
                    at / 60_000 % 60,
                    at / 1000 % 60,
                    at % 1000
                )
            })
            .collect()
    }

    #[test]
    fn a_reading_with_gaps_is_not_complete() {
        let old = text((0..200).map(|n| n * 40_000));
        assert_eq!(starts(&old)[199], 199 * 40_000);
        assert!(complete(&old, &text((0..200).map(|n| n * 40_000 + 10))).is_ok());
        assert!(complete(&old, &text((2..200).map(|n| n * 40_000))).is_ok());
        assert!(complete(&old, &text((9..200).map(|n| n * 40_000))).is_err());
        assert!(complete(&old, &text((0..200).map(|n| n * 40_000 + 500))).is_err());
        assert!(complete(&old, "").is_err());
    }
}
