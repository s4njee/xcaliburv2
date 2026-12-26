//! How small data gets, and how fast, judged from samples of it.

use super::blocks::shape;
use super::{Encoder, Filter};
use crate::error::Result;
use std::io::{self, Write};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// How one filter and level did on a sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Throughput {
    /// The filter.
    pub filter: Filter,
    /// Its level, or `None` for its default.
    pub level: Option<u32>,
    /// Bytes in for each byte out.
    pub ratio: f64,
    /// Bytes in per second, on as many threads as an archive would use.
    pub bytes_per_sec: f64,
}

#[doc(hidden)]
/// What an archive will be like, as far as samples of its contents tell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Estimate {
    /// The most likely size in bytes.
    pub size: u64,
    /// The size is probably at least this.
    pub at_least: u64,
    /// The size is probably at most this.
    pub at_most: u64,
    /// How long writing it takes.
    pub time: Duration,
}

/// Measure each of `candidates` on `sample`, which should be like the data to compress: a few pieces
/// of some MiB from all over it. A candidate that is too slow to finish the sample in its part of
/// `budget` is judged by what it did in that time, and by one piece of up to 4 MiB on each thread at
/// the least. Uses the threads and memory that [`resources`](crate::resources) allows.
///
/// # Example
///
/// ```
/// use std::time::Duration;
/// use xc_core::codec::{Filter, calibrate};
///
/// let sample = "a line that repeats\n".repeat(10_000);
/// let candidates = [(Filter::Zstd, Some(3)), (Filter::Gzip, Some(6))];
/// let results = calibrate(sample.as_bytes(), &candidates, Duration::from_millis(200))?;
/// let best = results.iter().max_by(|a, b| a.ratio.total_cmp(&b.ratio)).unwrap();
/// println!("{:?}: {:.1} times smaller, {:.0} bytes a second", best.filter, best.ratio, best.bytes_per_sec);
/// assert!(best.ratio > 10.0);
/// # Ok::<(), xc_core::Error>(())
/// ```
pub fn calibrate(
    sample: &[u8],
    candidates: &[(Filter, Option<u32>)],
    budget: Duration,
) -> Result<Vec<Throughput>> {
    let started = Instant::now();
    let mut results = Vec::with_capacity(candidates.len());
    for (index, &(filter, level)) in candidates.iter().enumerate() {
        filter.check_level(level)?;
        filter.check_available()?;
        let left = budget.saturating_sub(started.elapsed()) / (candidates.len() - index) as u32;
        let piece = window(filter, level).min(4 << 20);
        let threads = shape(filter, level).1;
        let pieces: Vec<&[u8]> = sample.chunks(piece).collect();
        let deadline = Instant::now() + left;
        let mut seen = Measured::default();
        // Pieces from all over the sample first, in case there is no time for every one.
        let order = spread(pieces.len());
        for round in order.chunks(threads) {
            let round: Vec<&[u8]> = round.iter().map(|&index| pieces[index]).collect();
            seen.add(compress(filter, level, &round)?);
            if Instant::now() >= deadline {
                break;
            }
        }
        results.push(Throughput {
            filter,
            level,
            ratio: seen.input as f64 / seen.output.max(1) as f64,
            bytes_per_sec: seen.rate() * threads as f64,
        });
    }
    Ok(results)
}

/// Whether compressing `data`, the start of a file, is likely a waste of time: it begins as a
/// compressed format does, or its bytes look random.
///
/// # Example
///
/// ```
/// use xc_core::codec::looks_incompressible;
///
/// assert!(looks_incompressible(b"\xff\xd8\xff\xe0 and the rest of a photo"));
/// assert!(!looks_incompressible("plain text ".repeat(500).as_bytes()));
/// ```
pub fn looks_incompressible(data: &[u8]) -> bool {
    const STARTS: [&[u8]; 17] = [
        b"\xff\xd8\xff",
        b"\x89PNG\r\n\x1a\n",
        b"GIF8",
        b"PK\x03\x04",
        b"\x1f\x8b\x08",
        b"BZh",
        b"BZ3v1",
        b"\x04\x22\x4d\x18",
        b"\xfd7zXZ\0",
        b"\x28\xb5\x2f\xfd",
        b"7z\xbc\xaf\x27\x1c",
        b"Rar!\x1a\x07",
        b"\x1a\x45\xdf\xa3",
        b"OggS",
        b"fLaC",
        b"ID3",
        b"wOF2",
    ];
    if STARTS.iter().any(|start| data.starts_with(start))
        || data.get(4..8) == Some(b"ftyp")
        || data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP")
    {
        return true;
    }
    let data = &data[..data.len().min(256 << 10)];
    // Fewer bytes than this look less random than they are.
    if data.len() < 4096 {
        return false;
    }
    let mut counts = [0u32; 256];
    for &byte in data {
        counts[usize::from(byte)] += 1;
    }
    let total = data.len() as f64;
    let entropy: f64 = counts
        .iter()
        .filter(|&&count| count != 0)
        .map(|&count| f64::from(count) / total)
        .map(|share| -share * share.log2())
        .sum();
    entropy > 7.9
}

/// How much of the data to compress at a time for a fair sample: enough for the matches that the
/// codec finds in the whole. More of it makes a slow codec's estimate slow as well.
fn window(filter: Filter, level: Option<u32>) -> usize {
    match filter {
        Filter::None | Filter::Gzip => 1 << 20,
        Filter::Bzip2 => shape(filter, level).0,
        Filter::Lz4 => 4 << 20,
        Filter::Zstd if level.unwrap_or(3) <= 5 => 4 << 20,
        Filter::Zstd | Filter::Xz => 8 << 20,
        Filter::Bzip3 => shape(filter, level).0.min(8 << 20),
    }
}

/// What compressing some pieces gave.
#[derive(Default)]
struct Measured {
    input: u64,
    output: u64,
    /// The time that all threads took together.
    time: Duration,
    /// For each piece, its size and what became of it.
    pieces: Vec<(usize, u64)>,
}

impl Measured {
    fn add(&mut self, other: Self) {
        self.input += other.input;
        self.output += other.output;
        self.time += other.time;
        self.pieces.extend(other.pieces);
    }

    /// Bytes per second on one thread.
    fn rate(&self) -> f64 {
        self.input as f64 / self.time.as_secs_f64().max(1e-9)
    }

    /// The part of its size that the data keeps, and how far off that may well be.
    fn kept(&self) -> (f64, f64) {
        let sizes = self.pieces.iter().map(|&(size, _)| size as f64);
        let outputs = self.pieces.iter().map(|&(_, output)| output as f64);
        ratio(outputs.zip(sizes).collect())
    }

    /// The output as a part of that of `other` for the same pieces, and how far off that may be.
    fn compared_to(&self, other: &Self) -> (f64, f64) {
        let outputs = self.pieces.iter().map(|&(_, output)| output as f64);
        let others = other.pieces.iter().map(|&(_, output)| output as f64);
        ratio(outputs.zip(others).collect())
    }
}

/// The sum of the first numbers as a part of that of the second ones, and its standard error.
fn ratio(pairs: Vec<(f64, f64)>) -> (f64, f64) {
    let (first, second) = pairs
        .iter()
        .fold((0.0, 0.0), |sum, pair| (sum.0 + pair.0, sum.1 + pair.1));
    let ratio = first / f64::max(second, 1.0);
    let count = pairs.len() as f64;
    if count < 2.0 {
        return (ratio, ratio / 4.0);
    }
    let mean = f64::max(second, 1.0) / count;
    let squares: f64 = pairs
        .iter()
        .map(|pair| ((pair.0 - ratio * pair.1) / mean).powi(2))
        .sum();
    (ratio, (squares / (count - 1.0) / count).sqrt())
}

struct Count(u64);

impl Write for Count {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0 += data.len() as u64;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Compress every piece by itself, each on a thread of its own.
fn compress(filter: Filter, level: Option<u32>, pieces: &[&[u8]]) -> Result<Measured> {
    let token = crate::cancel::current();
    let one = |piece: &[u8]| -> Result<Measured> {
        let started = Instant::now();
        let mut encoder: Encoder<Count> = filter.encoder_on(Count(0), level, Some(1))?;
        for part in piece.chunks(1 << 20) {
            crate::check_interrupt()?;
            encoder.write_all(part)?;
        }
        let output = encoder.finish()?.0;
        Ok(Measured {
            input: piece.len() as u64,
            output,
            time: started.elapsed(),
            pieces: vec![(piece.len(), output)],
        })
    };
    let results = Mutex::new(Vec::with_capacity(pieces.len()));
    let next = AtomicUsize::new(0);
    let work = || {
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(piece) = pieces.get(index) else {
                return;
            };
            let result = one(piece);
            results
                .lock()
                .expect("no panic holds it")
                .push((index, result));
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..pieces.len() {
            scope.spawn(|| match &token {
                Some(token) => crate::cancel::scope(token, work),
                None => work(),
            });
        }
        work();
    });
    let mut all = Measured::default();
    let mut results = results.into_inner().expect("no panic holds it");
    results.sort_by_key(|&(index, _)| index);
    for (_, result) in results {
        all.add(result?);
    }
    Ok(all)
}

/// The numbers below `count`, so that any first few of them are spread evenly.
fn spread(count: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..count).collect();
    order.sort_by(|&a, &b| place(a).total_cmp(&place(b)));
    order
}

/// Where in the whole, from 0 to 1, to take the sample with this number.
fn place(number: usize) -> f64 {
    (number as f64 + 0.5) * 0.618_033_988_749_894_9 % 1.0
}

/// The quick compression that is done to far more of the data than `filter` could be in the time. How
/// the two compare hardly depends on the contents, while each alone depends on little else.
const QUICK: (Filter, Option<u32>) = (Filter::Zstd, Some(1));
const QUICK_PIECE: usize = 1 << 20;
const QUICK_PIECES: usize = 256;
/// The fewest windows that say something about a large archive, however slow the codec is.
const WINDOWS: usize = 16;

/// Do [`QUICK`] to pieces from all over the data, for `patience` or until there are enough.
fn quickly(
    total: u64,
    threads: usize,
    patience: Duration,
    mut read: impl FnMut(u64, usize) -> Result<Vec<u8>>,
) -> Result<Measured> {
    let started = Instant::now();
    let mut all = Measured::default();
    let from: Vec<u64> = (0..QUICK_PIECES)
        .map(|number| ((total - QUICK_PIECE as u64) as f64 * place(number)) as u64)
        .collect();
    for round in from.chunks(threads) {
        crate::check_interrupt()?;
        let round = round
            .iter()
            .map(|&offset| read(offset, QUICK_PIECE))
            .collect::<Result<Vec<_>>>()?;
        let round: Vec<&[u8]> = round.iter().map(Vec::as_slice).collect();
        all.add(compress(QUICK.0, QUICK.1, &round)?);
        if started.elapsed() >= patience {
            break;
        }
    }
    Ok(all)
}

#[doc(hidden)]
/// The level that compresses best among those that finish in time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Choice {
    /// The level, or `None` for a filter that has none.
    pub level: Option<u32>,
    /// About how large the result will be.
    pub size: u64,
    /// About how long it will take.
    pub time: Duration,
    /// Whether that is in time. If not, this is the fastest level.
    pub fits: bool,
}

/// The levels to choose from, faster ones first. Those between them differ little.
fn ladder(filter: Filter) -> Vec<Option<u32>> {
    let levels: &[u32] = match filter {
        Filter::Zstd => &[1, 3, 5, 7, 9, 12, 15, 17, 19],
        Filter::Gzip => &[1, 3, 6, 9],
        Filter::Bzip2 => &[1, 5, 9],
        Filter::Xz => &[0, 1, 2, 3, 4, 6, 9],
        Filter::Bzip3 => &[1, 4, 8, 16, 32],
        Filter::None | Filter::Lz4 => return vec![None],
    };
    levels.iter().copied().map(Some).collect()
}

/// How long `total` bytes take when one thread does `rate` bytes per second.
fn duration(filter: Filter, level: Option<u32>, total: u64, rate: f64) -> f64 {
    let (block, threads) = shape(filter, level);
    // Each thread takes a block at a time, so the last ones can leave most threads idle.
    let one_block = (block as f64).min(total as f64) / rate;
    let blocks = total.div_ceil((block * threads) as u64) as f64;
    (blocks * one_block).min(total as f64 / rate)
}

/// Choose the level of `filter` for `total` bytes, which `read` gives in part, so that compressing
/// them ends within `budget` from now. Measuring takes a small part of that.
pub(crate) fn fit(
    filter: Filter,
    total: u64,
    budget: Duration,
    read: impl Fn(u64, usize) -> Result<Vec<u8>>,
) -> Result<Choice> {
    // Measurements are off by some percent, and the end of an archive takes time as well.
    const MARGIN: f64 = 1.15;
    filter.check_available()?;
    let started = Instant::now();
    let mut last = f64::INFINITY;
    let levels = ladder(filter);
    // Every level is measured on the same parts, so that their sizes can be compared.
    let piece: u64 = match filter {
        Filter::Zstd | Filter::Xz | Filter::Bzip3 => 8 << 20,
        _ => 4 << 20,
    };
    let threads = shape(filter, levels[0]).1.max(4) as u64;
    let count = (total / piece).clamp(1, threads);
    let size = piece.min(total) as usize;
    let pieces = (0..count as usize)
        .map(|number| read(((total - size as u64) as f64 * place(number)) as u64, size))
        .collect::<Result<Vec<_>>>()?;
    let pieces: Vec<&[u8]> = pieces.iter().map(Vec::as_slice).collect();
    // How the samples compare with the whole, by a quick look at many more places.
    let typical = if total > count * piece {
        let patience = (budget / 20).min(Duration::from_secs(1));
        let mut same = Measured::default();
        for piece in &pieces {
            let parts: Vec<&[u8]> = piece.chunks(QUICK_PIECE).collect();
            same.add(compress(QUICK.0, QUICK.1, &parts)?);
        }
        let all = quickly(total, threads as usize, patience, &read)?;
        all.kept().0 / same.kept().0.max(1e-9)
    } else {
        1.0
    };
    let mut best: Option<Choice> = None;
    for level in levels {
        crate::check_interrupt()?;
        let left = budget.saturating_sub(started.elapsed()).as_secs_f64();
        if best.is_some() && piece as f64 / last * 2.0 > left / 5.0 {
            break;
        }
        let mut seen = Measured::default();
        for round in pieces.chunks(shape(filter, level).1) {
            seen.add(compress(filter, level, round)?);
        }
        last = seen.rate();
        let time = duration(filter, level, total, last);
        let left = budget.saturating_sub(started.elapsed()).as_secs_f64();
        let fits = time * MARGIN <= left;
        let choice = Choice {
            level,
            size: (total as f64 * seen.kept().0 * typical) as u64,
            time: Duration::from_secs_f64(time),
            fits,
        };
        let better = best.is_none_or(|old| fits && (!old.fits || choice.size < old.size));
        if better {
            best = Some(choice);
        }
        if !fits {
            break;
        }
    }
    Ok(best.expect("every filter has a level to try"))
}

/// Estimate the compressed size of `total` bytes, which `read` gives in part: from an offset, as
/// many as asked for. Takes about `patience`, or longer if the codec is slow.
pub(crate) fn estimate(
    filter: Filter,
    level: Option<u32>,
    total: u64,
    patience: Duration,
    mut read: impl FnMut(u64, usize) -> Result<Vec<u8>>,
) -> Result<Estimate> {
    filter.check_level(level)?;
    filter.check_available()?;
    let started = Instant::now();
    let window = window(filter, level);
    let (block, threads) = shape(filter, level);
    // A small archive is compressed whole, in the windows that it consists of.
    let whole = total <= (window * threads) as u64;
    let mut seen = Measured::default();
    let mut quick = Measured::default();
    let mut reading = Duration::ZERO;
    let mut number = 0;
    loop {
        let from = Instant::now();
        let mut round = Vec::new();
        for _ in 0..threads {
            crate::check_interrupt()?;
            let offset = if whole {
                number as u64 * window as u64
            } else {
                ((total - window as u64) as f64 * place(number)) as u64
            };
            if offset >= total {
                break;
            }
            round.push(read(offset, window.min((total - offset) as usize))?);
            number += 1;
        }
        reading += from.elapsed();
        let round: Vec<&[u8]> = round.iter().map(Vec::as_slice).collect();
        seen.add(compress(filter, level, &round)?);
        if whole {
            break;
        }
        for window in round {
            let pieces: Vec<&[u8]> = window.chunks(QUICK_PIECE).collect();
            let mut same = Measured::default();
            for pieces in pieces.chunks(threads) {
                same.add(compress(QUICK.0, QUICK.1, pieces)?);
            }
            quick.add(Measured {
                pieces: vec![(window.len(), same.output)],
                ..same
            });
        }
        if seen.input >= total / 2
            || seen.pieces.len() >= WINDOWS && started.elapsed() >= patience / 2
        {
            break;
        }
    }
    let (kept, off) = if whole {
        let kept = seen.kept().0;
        (kept, 0.02 * kept)
    } else {
        let all = quickly(total, threads, patience / 2, &mut read)?;
        let (quick_kept, quick_off) = all.kept();
        let (ratio, ratio_off) = seen.compared_to(&quick);
        let kept = quick_kept * ratio;
        let doubt = (quick_off / quick_kept.max(1e-9)).hypot(ratio_off / ratio.max(1e-9));
        // Samples don't show what the codec finds between them, so some doubt always remains.
        (kept, kept * (2.0 * doubt + 0.05))
    };
    let size = |kept: f64| (total as f64 * kept.max(0.0)) as u64;
    let one_block = (block as f64).min(total as f64) / seen.rate();
    let compressing = duration(filter, level, total, seen.rate());
    // One thread reads. When it is done, the last block is still to be compressed.
    let reading = total as f64 * reading.as_secs_f64() / seen.input.max(1) as f64;
    Ok(Estimate {
        size: size(kept),
        at_least: size(kept - off),
        at_most: size(kept + off),
        time: Duration::from_secs_f64(compressing.max(reading + one_block)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text whose words and share of numbers change slowly, like the files of a tree.
    fn text(size: usize) -> Vec<u8> {
        let mut data = Vec::with_capacity(size + 32);
        let mut state = 1u64;
        while data.len() < size {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let word = (state >> 40) % 3000 + (data.len() as u64 >> 22) * 50;
            data.extend_from_slice(format!("w{:x} ", word * word).as_bytes());
        }
        data.truncate(size);
        data
    }

    #[test]
    fn estimates_are_near_the_size() {
        let data = text(48 << 20);
        for (filter, level) in [
            (Filter::Zstd, None),
            (Filter::Gzip, None),
            (Filter::Bzip2, Some(1)),
        ] {
            let mut out = Vec::new();
            let write = |output: &mut dyn Write| Ok(output.write_all(&data)?);
            filter
                .encode_archive(&mut out, level, write, || {})
                .unwrap();
            for part in [data.len(), 3 << 20] {
                let read = |offset: u64, size: usize| Ok(data[offset as usize..][..size].to_vec());
                let patience = Duration::from_millis(1);
                let found = estimate(filter, level, part as u64, patience, read).unwrap();
                assert!(found.at_least <= found.size && found.size <= found.at_most);
                assert!(found.time > Duration::ZERO);
                if part == data.len() {
                    let off = found.size as f64 / out.len() as f64;
                    assert!((0.9..1.1).contains(&off), "{filter:?}: {off}");
                    let range = found.at_least..=found.at_most;
                    assert!(range.contains(&(out.len() as u64)), "{filter:?}: {found:?}");
                }
            }
        }
    }

    #[test]
    fn calibration_keeps_the_order_and_the_budget() {
        let data = text(16 << 20);
        let levels = [1, 3, 9].map(|level| (Filter::Zstd, Some(level)));
        let found = calibrate(&data, &levels, Duration::from_secs(60)).unwrap();
        let asked: Vec<_> = found.iter().map(|one| (one.filter, one.level)).collect();
        assert_eq!(asked, levels);
        assert!(found[0].ratio < found[2].ratio, "{found:?}");
        assert!(found.iter().all(|one| one.bytes_per_sec > 0.0));
        // Without any time there is still an answer for each.
        assert_eq!(calibrate(&data, &levels, Duration::ZERO).unwrap().len(), 3);
        assert!(calibrate(&data, &[(Filter::Gzip, Some(99))], Duration::ZERO).is_err());
    }

    /// Run by hand, on a quiet machine: `cargo test --release -p xc-core --lib -- --ignored six_levels`.
    #[test]
    #[ignore = "measures time"]
    fn six_levels_in_two_seconds() {
        let data = text(64 << 20);
        let levels = [1, 3, 5, 7, 9, 12].map(|level| (Filter::Zstd, Some(level)));
        let started = Instant::now();
        for one in calibrate(&data, &levels, Duration::from_secs(60)).unwrap() {
            println!("{one:?}");
        }
        println!("{:?}", started.elapsed());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_calibration_can_be_cancelled() {
        let token = crate::cancel::CancelToken::new();
        token.cancel();
        let data = text(4 << 20);
        let stopped = crate::cancel::scope(&token, || {
            calibrate(&data, &[(Filter::Xz, None)], Duration::from_secs(9))
        });
        assert!(stopped.is_err());
    }

    #[test]
    fn random_and_compressed_data_are_not_worth_it() {
        assert!(looks_incompressible(b"\x89PNG\r\n\x1a\n then more"));
        assert!(looks_incompressible(b"\0\0\0\x18ftypmp42"));
        let mut state = 1u64;
        let noise: Vec<u8> = std::iter::repeat_with(|| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (state >> 56) as u8
        })
        .take(65536)
        .collect();
        assert!(looks_incompressible(&noise));
        assert!(!looks_incompressible(&noise[..100]));
        assert!(!looks_incompressible(&text(65536)));
        assert!(!looks_incompressible(b""));
    }
}
