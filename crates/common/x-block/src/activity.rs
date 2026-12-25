//! Requests, throughput, busy time and waits from `/proc/diskstats`.
use crate::Number;
use std::{collections::HashMap, fs, io, path::Path, time::Duration};

/// What one device has done since it appeared: a line of `/proc/diskstats`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    pub number: Number,
    pub name: String,
    pub reads: u64,
    pub read_bytes: u64,
    pub writes: u64,
    pub written_bytes: u64,
    /// Milliseconds with at least one request under way.
    pub busy_ms: u64,
    /// Milliseconds the requests took, added up.
    pub read_ms: u64,
    pub write_ms: u64,
    /// Milliseconds times the requests under way.
    pub queued_ms: u64,
}

/// Every device's counters: drives, partitions and what is built on them. The same byte is in
/// several lines, so add up only the drives of a [`crate::Map`].
pub fn counters(root: &Path) -> io::Result<Vec<Counters>> {
    Ok(parse(&fs::read_to_string(root.join("proc/diskstats"))?))
}

fn parse(text: &str) -> Vec<Counters> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            let number = (fields.next()?.parse().ok()?, fields.next()?.parse().ok()?);
            let name = fields.next()?.to_owned();
            let f: Vec<u64> = fields.map_while(|f| f.parse().ok()).collect();
            // reads, merged, sectors, ms; the same for writes; under way, busy ms, queued ms.
            let &[
                reads,
                _,
                read,
                read_ms,
                writes,
                _,
                written,
                write_ms,
                _,
                busy_ms,
                queued_ms,
            ] = f.first_chunk::<11>()?;
            Some(Counters {
                number,
                name,
                reads,
                read_bytes: read.saturating_mul(512),
                writes,
                written_bytes: written.saturating_mul(512),
                busy_ms,
                read_ms,
                write_ms,
                queued_ms,
            })
        })
        .collect()
}

/// What a device did between two readings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rates {
    /// Bytes a second.
    pub read: f64,
    pub written: f64,
    /// Requests a second.
    pub reads: f64,
    pub writes: f64,
    /// Percent of the time with a request under way. 100 is the limit of a hard drive, but not of
    /// an SSD, which serves many at once: look at `wait_ms` too.
    pub busy: f64,
    /// How long a request took on average, waiting included. None without requests.
    pub wait_ms: Option<f64>,
    /// Requests under way on average.
    pub queue: f64,
}

/// Turns counters into rates.
#[derive(Default)]
pub struct Meter {
    last: HashMap<(Number, String), (Duration, Counters)>,
}

impl Meter {
    /// The rates since the last call, in the order of `now`. None for a device that was not there
    /// then, or whose counters started again: another drive can have taken its name.
    pub fn sample(&mut self, at: Duration, now: &[Counters]) -> Vec<Option<Rates>> {
        let mut last = HashMap::with_capacity(now.len());
        let rates = now
            .iter()
            .map(|counters| {
                let key = (counters.number, counters.name.clone());
                let before = self.last.remove(&key);
                last.insert(key, (at, counters.clone()));
                let (then, before) = before?;
                rates(at.checked_sub(then)?, &before, counters)
            })
            .collect();
        self.last = last;
        rates
    }
}

fn rates(took: Duration, before: &Counters, now: &Counters) -> Option<Rates> {
    let seconds = took.as_secs_f64();
    if seconds <= 0.0 {
        return None;
    }
    let reads = now.reads.checked_sub(before.reads)?;
    let writes = now.writes.checked_sub(before.writes)?;
    let read = now.read_bytes.checked_sub(before.read_bytes)?;
    let written = now.written_bytes.checked_sub(before.written_bytes)?;
    let spent = ms(before.read_ms, now.read_ms)? + ms(before.write_ms, now.write_ms)?;
    Some(Rates {
        read: read as f64 / seconds,
        written: written as f64 / seconds,
        reads: reads as f64 / seconds,
        writes: writes as f64 / seconds,
        busy: (ms(before.busy_ms, now.busy_ms)? as f64 / (seconds * 10.0)).min(100.0),
        wait_ms: (reads + writes > 0).then(|| spent as f64 / (reads + writes) as f64),
        queue: ms(before.queued_ms, now.queued_ms)? as f64 / (seconds * 1000.0),
    })
}

/// The kernel prints milliseconds in 32 bits, which a busy drive fills in 49 days.
fn ms(before: u64, now: u64) -> Option<u64> {
    const WRAP: u64 = 1 << 32;
    now.checked_sub(before)
        .or_else(|| (before < WRAP && before > WRAP / 2).then(|| now + WRAP - before))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BEFORE: &str = "   8       0 sda 100 5 2048 400 50 9 4096 600 0 900 1000 0 0 0 0 7 8
   8       1 sda1 100 5 2048 400 50 9 4096 600 0 900 1000 0 0 0 0
 259       0 nvme0n1 1 2 3 4 5 6 7 8 0 10 11
   7       0 loop0 1 2";
    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn a_line_has_requests_bytes_and_times() {
        let all = parse(BEFORE);
        assert_eq!(all.len(), 3, "a short line is not a device");
        assert_eq!(
            all[0],
            Counters {
                number: (8, 0),
                name: "sda".into(),
                reads: 100,
                read_bytes: 1 << 20,
                writes: 50,
                written_bytes: 2 << 20,
                busy_ms: 900,
                read_ms: 400,
                write_ms: 600,
                queued_ms: 1000,
            }
        );
        assert_eq!(all[2].queued_ms, 11);
    }

    #[test]
    fn rates_come_with_the_second_reading() {
        let mut meter = Meter::default();
        let mut now = parse(BEFORE);
        assert!(meter.sample(SECOND, &now).iter().all(Option::is_none));
        now[0].reads += 10;
        now[0].writes += 30;
        now[0].written_bytes += 8 << 20;
        now[0].read_ms += 100;
        now[0].write_ms += 300;
        now[0].busy_ms += 1500;
        now[0].queued_ms += 4000;
        let rates = meter.sample(SECOND * 3, &now);
        let sda = rates[0].as_ref().unwrap();
        assert_eq!((sda.reads, sda.writes), (5.0, 15.0));
        assert_eq!((sda.read, sda.written), (0.0, f64::from(4 << 20)));
        assert_eq!((sda.busy, sda.queue), (75.0, 2.0));
        assert_eq!(sda.wait_ms, Some(10.0));
        let idle = rates[2].as_ref().unwrap();
        assert_eq!((idle.busy, idle.wait_ms), (0.0, None));
    }

    #[test]
    fn a_drive_that_comes_goes_or_is_replaced_has_no_rate() {
        let mut meter = Meter::default();
        let all = parse(BEFORE);
        meter.sample(SECOND, &all[..1]);
        assert_eq!(meter.sample(SECOND * 2, &all[1..])[0], None, "it just came");
        assert_eq!(meter.sample(SECOND * 3, &all[..1])[0], None, "it was gone");
        let mut other = all[..1].to_vec();
        other[0].reads = 3;
        assert_eq!(
            meter.sample(SECOND * 4, &other)[0],
            None,
            "another has its name"
        );
        assert!(meter.sample(SECOND * 5, &other)[0].is_some());
        assert_eq!(meter.sample(SECOND * 5, &other)[0], None, "no time passed");
    }

    #[test]
    fn a_full_millisecond_counter_starts_again() {
        let mut meter = Meter::default();
        let mut now = parse(BEFORE)[..1].to_vec();
        now[0].busy_ms = u64::from(u32::MAX) - 99;
        meter.sample(SECOND, &now);
        now[0].busy_ms = 400;
        assert_eq!(
            meter.sample(SECOND * 2, &now)[0].as_ref().unwrap().busy,
            50.0
        );
    }
}
