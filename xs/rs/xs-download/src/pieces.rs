//! Which stream fetches which part of the file. The pieces always cover the file exactly once.
//! When a stream runs out of work it takes the back of another stream's piece, so one slow
//! connection doesn't hold up the whole file.
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::progress::{Progress, Stream};

/// Neither half of a split piece is smaller than this.
pub(crate) const MIN_PIECE: u64 = 1 << 20;
/// How long a stream must have been receiving before it can be called slow.
const MEASURE: Duration = Duration::from_secs(1);
/// What a new request may cost, in seconds. A small remainder moves only to save more than this.
const REQUEST_COST: f64 = 0.25;
/// How often a stream with nothing to take looks again.
const LOOK_AGAIN: Duration = Duration::from_millis(100);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// One stretch of the file, fetched by one stream at a time. Its start never moves; its end
/// moves back when another stream takes what is left.
pub(crate) struct Piece {
    pub id: usize,
    pub first: u64,
    pub stream: Arc<Stream>,
    span: Mutex<Span>,
}

struct Span {
    len: u64,
    /// Bytes from the start that belong to this piece's stream for good.
    claimed: u64,
    /// The stream has checked its saved prefix, so `claimed` counts it.
    ready: bool,
    over: bool,
    /// When the current response began, and the bytes it has brought.
    response: Option<(Instant, u64)>,
    /// Bytes a second over the last response that ended.
    speed: Option<f64>,
}

impl Span {
    fn left(&self) -> u64 {
        self.len - self.claimed
    }
}

impl Piece {
    fn new(id: usize, first: u64, len: u64, stream: Arc<Stream>) -> Self {
        let span = Span { len, claimed: 0, ready: false, over: false, response: None, speed: None };
        Self { id, first, stream, span: Mutex::new(span) }
    }

    pub fn len(&self) -> u64 {
        lock(&self.span).len
    }

    /// The stream holds `pos` bytes: a checked prefix, or what is left after giving some back.
    pub fn hold(&self, pos: u64) {
        let mut span = lock(&self.span);
        span.claimed = pos;
        span.ready = true;
    }

    /// A response has begun.
    pub fn receiving(&self) {
        lock(&self.span).response = Some((Instant::now(), 0));
    }

    /// `n` bytes have arrived at `pos`. Returns how many of them are still this piece's: once
    /// claimed they can't be given to another stream.
    pub fn claim(&self, pos: u64, n: usize) -> usize {
        let mut span = lock(&self.span);
        let n = (span.len - pos).min(n as u64);
        span.claimed = pos + n;
        if let Some((_, got)) = &mut span.response {
            *got += n;
        }
        n as usize
    }

    /// The response has ended. Returns the piece's length, which nobody takes all the rest of
    /// until the next response.
    pub fn stopped(&self) -> u64 {
        let mut span = lock(&self.span);
        if let Some((since, got)) = span.response.take() {
            span.speed = rate(since.elapsed(), got).or(span.speed);
        }
        span.len
    }
}

fn rate(time: Duration, bytes: u64) -> Option<f64> {
    (bytes > 0).then(|| bytes as f64 / time.as_secs_f64().max(1e-6))
}

/// A piece in a stream's hands. Unless it is [`finished`](Self::finish) the download has failed,
/// also when its thread panics, and nobody waits for it.
pub(crate) struct Taken<'a> {
    pieces: &'a Pieces<'a>,
    piece: Arc<Piece>,
    finished: bool,
}

impl std::ops::Deref for Taken<'_> {
    type Target = Piece;
    fn deref(&self) -> &Piece {
        &self.piece
    }
}

impl Taken<'_> {
    /// The piece is complete. Returns the speed it came at, if it needed the network.
    pub fn finish(mut self) -> Option<f64> {
        self.finished = true;
        lock(&self.piece.span).speed
    }
}

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.pieces.state);
        lock(&self.piece.span).over = true;
        state.running -= 1;
        state.failed |= !self.finished;
        self.pieces.changed.notify_all();
    }
}

pub(crate) enum Next<'a> {
    Take(Taken<'a>),
    /// Nothing to take now, but a running piece may turn out slow: ask again.
    Wait,
    End,
}

type Save<'a> = dyn Fn(&[(u64, u64)]) -> io::Result<()> + Sync + 'a;

pub(crate) struct Pieces<'a> {
    progress: &'a Progress,
    min: u64,
    /// Records the layout, as each piece's start and length, before a new piece is begun.
    save: &'a Save<'a>,
    state: Mutex<State>,
    changed: Condvar,
}

/// What a stream takes of another's unfinished piece.
enum Cut {
    Half,
    Rest,
}

struct State {
    all: Vec<Arc<Piece>>,
    waiting: VecDeque<Arc<Piece>>,
    running: usize,
    failed: bool,
}

impl<'a> Pieces<'a> {
    /// `layout` covers the file; the pieces for which `complete` says so are taken first, as they
    /// need only a check.
    pub fn new(
        progress: &'a Progress,
        layout: &[(u64, u64)],
        min: u64,
        complete: impl Fn(usize, u64, u64) -> bool,
        save: &'a Save<'a>,
    ) -> Self {
        let streams = progress.lay_out(layout.iter().copied());
        let all: Vec<_> = layout
            .iter()
            .zip(streams)
            .enumerate()
            .map(|(id, (&(first, len), stream))| Arc::new(Piece::new(id, first, len, stream)))
            .collect();
        let (mut waiting, rest): (VecDeque<_>, VecDeque<_>) = all.iter().cloned().partition(|p| complete(p.id, p.first, p.len()));
        waiting.extend(rest);
        let state = Mutex::new(State { all, waiting, running: 0, failed: false });
        Self { progress, min: min.max(MIN_PIECE), save, state, changed: Condvar::new() }
    }

    /// Work for a stream that has none. `speed` is what its last piece came at.
    pub fn next(&'a self, speed: Option<f64>) -> io::Result<Next<'a>> {
        let mut state = lock(&self.state);
        if state.failed {
            return Ok(Next::End);
        }
        if let Some(piece) = state.waiting.pop_front() {
            return Ok(Next::Take(self.take(&mut state, piece)));
        }
        if state.running == 0 {
            return Ok(Next::End);
        }
        let Some((victim, cut)) = self.pick(&state, speed) else {
            drop(self.changed.wait_timeout(state, LOOK_AGAIN).unwrap_or_else(|e| e.into_inner()));
            return Ok(Next::Wait);
        };
        let (first, len) = {
            let mut span = lock(&victim.span);
            // The victim has run on since it was picked. All of its rest moves only during a
            // response: once that has ended, it decides from the length it was told.
            let keep = match cut {
                Cut::Half => span.len - span.left() / 2,
                Cut::Rest if span.response.is_some() => span.claimed,
                Cut::Rest => span.len,
            };
            let len = span.len - keep;
            if len == 0 {
                return Ok(Next::Wait);
            }
            span.len = keep;
            victim.stream.shorten(keep);
            (victim.first + keep, len)
        };
        let id = state.all.len();
        let piece = Arc::new(Piece::new(id, first, len, self.progress.add_stream(first, len)));
        state.all.push(piece.clone());
        // Taken before saving, so that a failure to save fails the download.
        let taken = self.take(&mut state, piece);
        let layout: Vec<_> = state.all.iter().map(|p| (p.first, p.len())).collect();
        let saved = (self.save)(&layout);
        // `taken` locks the state when it is dropped.
        drop(state);
        saved?;
        Ok(Next::Take(taken))
    }

    fn take(&'a self, state: &mut State, piece: Arc<Piece>) -> Taken<'a> {
        state.running += 1;
        Taken { pieces: self, piece, finished: false }
    }

    fn pick(&self, state: &State, speed: Option<f64>) -> Option<(Arc<Piece>, Cut)> {
        // Bytes left, and seconds saved.
        let mut largest: Option<(u64, &Arc<Piece>)> = None;
        let mut slowest: Option<(f64, &Arc<Piece>)> = None;
        for piece in &state.all {
            let span = lock(&piece.span);
            if span.over || !span.ready || span.left() == 0 {
                continue;
            }
            let left = span.left();
            let measured = span.response.filter(|(since, _)| since.elapsed() >= MEASURE);
            let its_speed = measured.and_then(|(since, got)| rate(since.elapsed(), got));
            let half = left / 2;
            if half >= self.min {
                // A stream known to be slow leaves alone what its owner would finish sooner.
                let worth = match (speed, its_speed) {
                    (Some(mine), Some(its)) => half as f64 / mine <= left as f64 / its,
                    _ => true,
                };
                if worth && largest.is_none_or(|(most, ..)| left > most) {
                    largest = Some((left, piece));
                }
            } else if let (Some(mine), Some(its)) = (speed, its_speed) {
                // Too small to split: a stream at least twice as fast takes all of it.
                let (its_time, my_time) = (left as f64 / its, left as f64 / mine);
                let saves = its_time - my_time;
                if its_time > 2.0 * my_time && saves > REQUEST_COST && slowest.is_none_or(|(most, ..)| saves > most) {
                    slowest = Some((saves, piece));
                }
            }
        }
        let half = largest.map(|(_, piece)| (piece.clone(), Cut::Half));
        half.or_else(|| slowest.map(|(_, piece)| (piece.clone(), Cut::Rest)))
    }
}

/// The pieces a file starts with: `count` of them, of equal size to within a byte.
pub(crate) fn even(total: u64, count: u64) -> Vec<(u64, u64)> {
    (0..count)
        .scan(0, |first, id| {
            let len = total / count + u64::from(id < total % count);
            let piece = (*first, len);
            *first += len;
            Some(piece)
        })
        .collect()
}

/// Whether the pieces cover `total` bytes, each byte once.
pub(crate) fn covers(layout: &[(u64, u64)], total: u64) -> bool {
    let mut sorted = layout.to_vec();
    sorted.sort_unstable();
    let end = sorted.iter().try_fold(0u64, |at, &(first, len)| if first == at && len > 0 { at.checked_add(len) } else { None });
    end == Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    fn nowhere(_: &[(u64, u64)]) -> io::Result<()> {
        Ok(())
    }

    fn take<'a>(pieces: &'a Pieces<'a>, speed: Option<f64>) -> Taken<'a> {
        match pieces.next(speed).unwrap() {
            Next::Take(taken) => taken,
            Next::Wait => panic!("nothing to take now"),
            Next::End => panic!("nothing left to take"),
        }
    }

    /// Makes a piece look as if `got` bytes had come in over `seconds`.
    fn ran(piece: &Piece, seconds: u64, got: u64) {
        let mut span = lock(&piece.span);
        span.ready = true;
        span.claimed = got;
        span.response = Some((Instant::now() - Duration::from_secs(seconds), got));
    }

    #[test]
    fn a_free_stream_takes_the_back_half_of_the_largest_rest() {
        let progress = Progress::default();
        let saved = Mutex::new(Vec::new());
        let save = |layout: &[(u64, u64)]| {
            lock(&saved).push(layout.to_vec());
            Ok(())
        };
        let pieces = Pieces::new(&progress, &even(30 * MIB, 3), 1, |_, _, _| false, &save);
        let (one, two, three) = (take(&pieces, None), take(&pieces, None), take(&pieces, None));
        one.hold(10 * MIB);
        two.hold(6 * MIB);
        three.hold(2 * MIB);
        assert!(lock(&saved).is_empty(), "the first layout needs no record");
        one.finish();
        let four = take(&pieces, None);
        assert_eq!((four.id, four.first, four.len()), (3, 26 * MIB, 4 * MIB));
        assert_eq!(three.len(), 6 * MIB);
        let layout = lock(&saved).pop().unwrap();
        assert_eq!(layout, [(0, 10 * MIB), (10 * MIB, 10 * MIB), (20 * MIB, 6 * MIB), (26 * MIB, 4 * MIB)]);
        assert!(covers(&layout, 30 * MIB));
        let shown: Vec<_> = progress.snapshot().streams.iter().map(|s| (s.first, s.len.unwrap())).collect();
        assert_eq!(shown, layout);
        // Bytes past the new end are the other stream's.
        assert_eq!(three.claim(6 * MIB - 10, 100), 10);
        assert_eq!(three.claim(6 * MIB, 100), 0);
    }

    #[test]
    fn no_half_is_smaller_than_the_least_piece() {
        for (min, left, splits) in
            [(1, 2 * MIB, true), (1, 2 * MIB - 1, false), (3 * MIB, 5 * MIB, false), (3 * MIB, 6 * MIB, true)]
        {
            let progress = Progress::default();
            let pieces = Pieces::new(&progress, &[(0, 8 * MIB), (8 * MIB, 1)], min, |_, _, _| false, &nowhere);
            let (long, short) = (take(&pieces, None), take(&pieces, None));
            long.hold(8 * MIB - left);
            short.finish();
            match pieces.next(None).unwrap() {
                Next::Take(back) => assert!(splits && back.len() == left / 2),
                Next::Wait => assert!(!splits),
                Next::End => panic!("a piece is still running"),
            };
        }
    }

    #[test]
    fn a_small_rest_moves_only_from_a_much_slower_stream() {
        // 1 MiB left of a piece that came at `its` bytes a second; the free stream runs at 4 MiB/s.
        let mine = Some(4.0 * MIB as f64);
        for (its, moves) in [(MIB / 2, true), (3 * MIB, false)] {
            let progress = Progress::default();
            let got = 10 * its;
            let pieces = Pieces::new(&progress, &[(0, got + MIB), (got + MIB, 1)], 1, |_, _, _| false, &nowhere);
            let (slow, short) = (take(&pieces, None), take(&pieces, None));
            ran(&slow, 10, got);
            short.finish();
            assert!(matches!(pieces.next(None).unwrap(), Next::Wait), "an unmeasured stream took it");
            match pieces.next(mine).unwrap() {
                Next::Take(rest) => {
                    assert!(moves);
                    assert_eq!((rest.first, rest.len(), slow.len()), (got, MIB, got));
                }
                Next::Wait => assert!(!moves),
                Next::End => panic!("a piece is still running"),
            };
        }
    }

    #[test]
    fn a_slow_stream_leaves_a_fast_one_alone() {
        let progress = Progress::default();
        let pieces = Pieces::new(&progress, &[(0, 24 * MIB), (24 * MIB, 1)], 1, |_, _, _| false, &nowhere);
        let (fast, short) = (take(&pieces, None), take(&pieces, None));
        ran(&fast, 2, 20 * MIB);
        short.finish();
        assert!(matches!(pieces.next(Some(MIB as f64 / 10.0)).unwrap(), Next::Wait));
        assert!(matches!(pieces.next(Some(10.0 * MIB as f64)).unwrap(), Next::Take(_)));
    }

    #[test]
    fn nothing_is_taken_from_an_unchecked_piece_or_after_a_failure() {
        let progress = Progress::default();
        let pieces = Pieces::new(&progress, &even(20 * MIB, 2), 1, |_, _, _| false, &nowhere);
        let (one, two) = (take(&pieces, None), take(&pieces, None));
        one.finish();
        assert!(matches!(pieces.next(None).unwrap(), Next::Wait), "its saved prefix is still being checked");
        two.hold(0);
        drop(take(&pieces, None));
        assert!(matches!(pieces.next(None).unwrap(), Next::End), "the download has failed");
    }

    #[test]
    fn failing_to_record_the_layout_ends_the_download() {
        let progress = Progress::default();
        let full = |_: &[(u64, u64)]| Err(io::Error::from(io::ErrorKind::StorageFull));
        let pieces = Pieces::new(&progress, &even(20 * MIB, 2), 1, |_, _, _| false, &full);
        let (one, two) = (take(&pieces, None), take(&pieces, None));
        two.hold(0);
        one.finish();
        assert!(pieces.next(None).is_err());
        assert!(matches!(pieces.next(None).unwrap(), Next::End));
    }

    #[test]
    fn complete_pieces_come_first_and_the_end_comes_when_none_runs() {
        let progress = Progress::default();
        let pieces = Pieces::new(&progress, &even(30, 3), 1, |id, _, _| id == 2, &nowhere);
        let order: Vec<_> = (0..3).map(|_| take(&pieces, None)).map(|p| (p.id, p.finish()).0).collect();
        assert_eq!(order, [2, 0, 1]);
        assert!(matches!(pieces.next(None).unwrap(), Next::End));
    }

    #[test]
    fn a_layout_must_cover_every_byte_once() {
        assert!(covers(&even(10, 3), 10));
        assert!(covers(&[(6, 4), (0, 6)], 10));
        for bad in
            [&[(0, 6)][..], &[(0, 6), (5, 5)], &[(0, 6), (7, 3)], &[(0, 10), (10, 0)], &[(0, u64::MAX), (u64::MAX, 9)], &[]]
        {
            assert!(!covers(bad, 10), "{bad:?}");
        }
    }
}
