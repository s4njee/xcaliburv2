//! The search of `xc grep` (USE-1). One thread decodes the archive and the others search what it
//! gives them. What they find is written in the order of the archive.

use super::GrepOptions;
use crate::diagnostics::Result;
use crate::listing::safe;
use regex::bytes::{Regex, RegexBuilder};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::mem;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use xc_core::{Error, Result as CoreResult};

/// How much one thread searches at a time. Smaller members share a batch, and larger ones are cut
/// at the end of a line.
const BATCH: usize = 1 << 20;
/// How many members share a batch at most, so that empty ones do not pile up.
const MEMBERS: usize = 1024;
/// A member with a zero this early is not text.
const PROBE: usize = 8 << 10;

pub(super) struct Search {
    /// For a line without its end.
    line: Regex,
    /// For many lines at once, to pass over those that cannot match.
    lines: Option<Regex>,
    names: bool,
    count: bool,
    number: bool,
    binary: bool,
}

/// A member, or a part of one.
struct Part {
    prefix: Arc<str>,
    /// Where it is in the bytes of its batch.
    end: usize,
    is_first: bool,
    is_last: bool,
    /// Set once a match was found, when one is enough.
    found: Arc<AtomicBool>,
}

#[derive(Default)]
struct Batch {
    bytes: Vec<u8>,
    parts: Vec<Part>,
}

/// What was found in a part.
#[derive(Default)]
struct Found {
    matches: u64,
    /// Counted only for line numbers.
    lines: u64,
    /// Matching lines with their number in the part.
    text: Vec<(u64, Vec<u8>)>,
}

type Answer = Vec<(Part, Found)>;

impl Search {
    pub(super) fn new(pattern: &str, options: &GrepOptions) -> Result<Self> {
        let build = |many: bool| {
            RegexBuilder::new(pattern)
                .case_insensitive(options.ignore_case)
                .multi_line(many)
                .build()
        };
        let line = build(false).map_err(|error| Error::invalid_request(error.to_string()))?;
        // These mean the ends of a line here, but would mean those of the batch there.
        let flags = pattern.replace("(?:", "").replace("(?i)", "");
        let ends = ["\\A", "\\z", "(?"].iter().any(|text| flags.contains(text));
        Ok(Self {
            line,
            lines: if ends { None } else { build(true).ok() },
            names: options.files_with_matches,
            count: options.count,
            number: options.line_number,
            binary: options.text,
        })
    }

    fn batch(&self, batch: Batch) -> Answer {
        let mut start = 0;
        (batch.parts.into_iter())
            .map(|part| {
                let bytes = &batch.bytes[start..part.end];
                start = part.end;
                let found = if self.names && part.found.load(Ordering::Relaxed) {
                    Found::default()
                } else {
                    self.part(bytes)
                };
                if found.matches > 0 {
                    part.found.store(true, Ordering::Relaxed);
                }
                (part, found)
            })
            .collect()
    }

    fn part(&self, bytes: &[u8]) -> Found {
        let mut found = Found::default();
        let mut many = self.lines.as_ref();
        let (mut at, mut counted) = (0, 0);
        while at < bytes.len() {
            if let Some(lines) = many {
                // A match within a line is one here too, so no line before this can have one.
                let Some(next) = lines.find_at(bytes, at) else {
                    break;
                };
                // One that runs over the end of a line can run on to the end of the part. To
                // look for it again from each line would take the square of the time.
                if memchr::memchr(b'\n', next.as_bytes()).is_some() {
                    many = None;
                }
                at = memchr::memrchr(b'\n', &bytes[at..next.start()]).map_or(at, |n| at + n + 1);
                if at == bytes.len() {
                    break;
                }
            }
            let end = memchr::memchr(b'\n', &bytes[at..]).map_or(bytes.len(), |n| at + n);
            let line = &bytes[at..end];
            if self.line.is_match(line) {
                found.matches += 1;
                if self.names {
                    return found;
                }
                if !self.count {
                    if self.number {
                        found.lines += count_lines(&bytes[counted..at]);
                        counted = at;
                    }
                    found.text.push((found.lines + 1, line.to_vec()));
                }
            }
            at = end + 1;
        }
        if self.number {
            found.lines += count_lines(&bytes[counted..]);
        }
        found
    }
}

fn count_lines(bytes: &[u8]) -> u64 {
    memchr::memchr_iter(b'\n', bytes).count() as u64
}

/// Takes members from the thread that decodes them, and writes what the others found.
pub(super) struct Queue<'a> {
    search: &'a Search,
    out: &'a mut dyn Write,
    batch: Batch,
    work: SyncSender<(Batch, SyncSender<Answer>)>,
    /// The answers to come, in the order of the batches.
    waiting: VecDeque<Receiver<Answer>>,
    most_waiting: usize,
    /// Of the member that the last written part belongs to.
    lines: u64,
    matches: u64,
    any: bool,
}

/// Give `feed` a queue for members, and search them on as many threads as there are processors.
/// Returns whether anything matched.
pub(super) fn in_parallel(
    search: &Search,
    out: &mut dyn Write,
    feed: impl FnOnce(&mut Queue<'_>) -> Result<()>,
) -> Result<bool> {
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let (work, jobs) = mpsc::sync_channel::<(Batch, SyncSender<Answer>)>(threads * 2);
    let jobs = Mutex::new(jobs);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let job = jobs.lock().unwrap_or_else(PoisonError::into_inner).recv();
                    let Ok((batch, answer)) = job else { break };
                    // Nobody waits for it after an error.
                    let _ = answer.send(search.batch(batch));
                }
            });
        }
        let mut queue = Queue {
            search,
            out,
            batch: Batch::default(),
            work,
            waiting: VecDeque::new(),
            most_waiting: threads * 2,
            lines: 0,
            matches: 0,
            any: false,
        };
        let fed = feed(&mut queue);
        // What was found before an error is shown before the error.
        queue.finish()?;
        fed?;
        Ok(queue.any)
    })
}

impl Queue<'_> {
    pub(super) fn member(
        &mut self,
        archive: &Path,
        name: &Path,
        input: &mut dyn Read,
    ) -> CoreResult<()> {
        let prefix: Arc<str> = format!(
            "{}:{}",
            safe(&archive.to_string_lossy()),
            safe(&name.to_string_lossy())
        )
        .into();
        let found = Arc::new(AtomicBool::new(false));
        let part = |end, is_first, is_last| Part {
            prefix: prefix.clone(),
            end,
            is_first,
            is_last,
            found: found.clone(),
        };
        let (mut is_first, mut is_probed) = (true, self.search.binary);
        // Where this member begins in the batch, and the end of its last whole line.
        let (mut start, mut whole) = (self.batch.bytes.len(), None);
        loop {
            xc_core::check_interrupt()?;
            let before = self.batch.bytes.len();
            let room = if is_probed {
                BATCH.saturating_sub(before).max(BATCH / 4)
            } else {
                PROBE
            };
            let read = (&mut *input)
                .take(room as u64)
                .read_to_end(&mut self.batch.bytes);
            let new = &self.batch.bytes[before..];
            if !is_probed && memchr::memchr(0, new).is_some() {
                self.batch.bytes.truncate(start);
                return Ok(read.map(|_| ())?);
            }
            is_probed = true;
            whole = memchr::memrchr(b'\n', new).map_or(whole, |n| Some(before + n + 1));
            let len = self.batch.bytes.len();
            if !matches!(read, Ok(count) if count == room) {
                // The end, or damage: what came before it is searched all the same.
                if len > start || !is_first {
                    self.batch.parts.push(part(len, is_first, true));
                }
                read?;
                if len >= BATCH || self.batch.parts.len() >= MEMBERS {
                    self.send()?;
                }
                return Ok(());
            }
            if self.search.names && found.load(Ordering::Relaxed) {
                self.batch.bytes.truncate(start);
                return Ok(());
            }
            if len < BATCH {
                continue;
            }
            // A line that is longer than a batch makes the batch grow.
            let cut = whole.unwrap_or(start);
            if cut > 0 {
                let rest = self.batch.bytes.split_off(cut);
                if whole.take().is_some() {
                    self.batch.parts.push(part(cut, is_first, false));
                    is_first = false;
                }
                self.send()?;
                self.batch.bytes = rest;
                start = 0;
            }
        }
    }

    /// Give the batch to a thread, and write what is ready.
    fn send(&mut self) -> CoreResult<()> {
        let batch = mem::take(&mut self.batch);
        if !batch.parts.is_empty() {
            let (answer, found) = mpsc::sync_channel(1);
            self.work
                .send((batch, answer))
                .expect("the threads wait for work");
            self.waiting.push_back(found);
        }
        while let Some(next) = self.waiting.front() {
            let answer = if self.waiting.len() >= self.most_waiting {
                next.recv().expect("a search does not panic")
            } else {
                match next.try_recv() {
                    Ok(answer) => answer,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => panic!("a search does not panic"),
                }
            };
            self.waiting.pop_front();
            self.write(&answer)?;
        }
        Ok(())
    }

    /// Wait for everything that was sent, and write it.
    fn finish(&mut self) -> CoreResult<()> {
        self.send()?;
        while let Some(next) = self.waiting.pop_front() {
            self.write(&next.recv().expect("a search does not panic"))?;
        }
        Ok(self.out.flush()?)
    }

    fn write(&mut self, answer: &[(Part, Found)]) -> io::Result<()> {
        let mut out = Vec::new();
        for (part, found) in answer {
            if part.is_first {
                (self.lines, self.matches) = (0, 0);
            }
            let prefix = &part.prefix;
            if self.search.names && found.matches > 0 && self.matches == 0 {
                writeln!(out, "{prefix}")?;
            }
            for (number, line) in &found.text {
                write!(out, "{prefix}:")?;
                if self.search.number {
                    write!(out, "{}:", self.lines + number)?;
                }
                out.extend_from_slice(line);
                out.push(b'\n');
            }
            self.lines += found.lines;
            self.matches += found.matches;
            self.any |= found.matches > 0;
            if self.search.count && part.is_last && self.matches > 0 {
                writeln!(out, "{prefix}:{}", self.matches)?;
            }
        }
        self.out.write_all(&out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "one\n\ntwo words\nthree\r\nfour\n\nfive x\nsix\nx";

    /// Every line, tried by itself.
    fn slowly(search: &Search, text: &str) -> Vec<(u64, Vec<u8>)> {
        (text.split_terminator('\n').zip(1..))
            .filter(|(line, _)| search.line.is_match(line.as_bytes()))
            .map(|(line, number)| (number, line.as_bytes().to_vec()))
            .collect()
    }

    fn search(pattern: &str) -> Search {
        let options = GrepOptions {
            ignore_case: false,
            files_with_matches: false,
            count: false,
            line_number: true,
            text: false,
            member: Vec::new(),
            nested: false,
        };
        Search::new(pattern, &options).ok().expect("a good pattern")
    }

    #[test]
    fn many_lines_at_once_match_as_each_would() {
        for pattern in [
            "o", "^", "$", "^$", "x*", "^x$", "\\s", "\\W", "\\bx", "[^a]*", "e[^a]*x", "o\\n",
            "e$", "\\r$", "\\Ax", "x\\z", "(?-m)^t", "(?s).*", "(?i)FIVE", "absent", "", "[^f]our",
            "\\Bn\\b",
        ] {
            let search = search(pattern);
            let found = search.part(TEXT.as_bytes());
            assert_eq!(found.text, slowly(&search, TEXT), "{pattern:?}");
            assert_eq!(found.lines, 8);
        }
        assert!(search("\\Ax").lines.is_none() && search("x\\b").lines.is_some());
    }

    #[test]
    fn members_of_any_size_are_searched_whole_and_in_order() {
        // Around the size of a batch, with a line longer than one.
        let mut text = String::new();
        for line in 0..300_000 {
            text += &format!("line {line}\n");
        }
        text += &"y".repeat(3 * BATCH);
        text += "z\nlast";
        for pattern in ["99", "y", "^last$", "line 0$"] {
            let search = search(pattern);
            let mut out = Vec::new();
            in_parallel(&search, &mut out, |queue| {
                for name in ["a", "b", "c"] {
                    queue.member("t".as_ref(), "small".as_ref(), &mut &b"99 y\n"[..])?;
                    queue.member("t".as_ref(), "none".as_ref(), &mut &b""[..])?;
                    queue.member("t".as_ref(), "binary".as_ref(), &mut &b"99\0y\n"[..])?;
                    queue.member("t".as_ref(), name.as_ref(), &mut text.as_bytes())?;
                }
                Ok(())
            })
            .ok()
            .expect("nothing is damaged");
            let mut expected = Vec::new();
            for name in ["a", "b", "c"] {
                for (name, text) in [("small", "99 y\n"), (name, text.as_str())] {
                    for (number, line) in slowly(&search, text) {
                        write!(expected, "t:{name}:{number}:").unwrap();
                        expected.extend(line);
                        expected.push(b'\n');
                    }
                }
            }
            assert!(out == expected, "{pattern}");
        }
    }
}
