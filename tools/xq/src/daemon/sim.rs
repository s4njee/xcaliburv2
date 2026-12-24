//! The scheduler's decisions on made-up queues, with a made-up clock and process table
//! (plan.md QI-1). Whatever comes in, in whatever order: no job starts twice, slots, limits and
//! cores are never exceeded, no job starts before what it waits for, and none waits for ever.

use proptest::prelude::*;
use x_time::jiff::{Timestamp, tz::TimeZone};

use super::*;
use crate::ledger::Retry;
use crate::when::Window;

#[derive(Debug, Clone)]
enum Step {
    Add(Box<Added>),
    /// One of the running jobs ends, well or not.
    End(prop::sample::Index, bool),
    Pass(i64),
    Slots(u8, u32),
    MaxTotal(u32),
    Pause(u8, bool),
    /// The daemon restarts: what ran is interrupted, or queued again.
    Crash,
}

#[derive(Debug, Clone)]
struct Added {
    group: u8,
    after: Option<(prop::sample::Index, bool)>,
    priority: i64,
    immediate: bool,
    cores: Option<u32>,
    retries: u32,
    delay: i64,
    in_ms: Option<i64>,
    window: bool,
    again: bool,
}

const WINDOW: &str = "01:00-07:00";
const CORES: u32 = 4;

fn step() -> impl Strategy<Value = Step> {
    let index = any::<prop::sample::Index>;
    let times = (0..3u32, 0..5000i64, prop::option::of(0..100_000i64));
    let more = (
        prop::option::weighted(0.3, 1..=CORES),
        prop::bool::weighted(0.1),
        any::<bool>(),
    );
    let after = prop::option::of((index(), any::<bool>()));
    let added = (
        0..3u8,
        after,
        -1..=1i64,
        prop::bool::weighted(0.1),
        times,
        more,
    )
        .prop_map(
            |(
                group,
                after,
                priority,
                immediate,
                (retries, delay, in_ms),
                (cores, window, again),
            )| {
                Step::Add(Box::new(Added {
                    group,
                    after,
                    priority,
                    immediate,
                    cores,
                    retries,
                    delay,
                    in_ms,
                    window,
                    again,
                }))
            },
        );
    prop_oneof![
        8 => added,
        8 => (index(), prop::bool::weighted(0.7)).prop_map(|(i, ok)| Step::End(i, ok)),
        3 => (1..20_000_000i64).prop_map(Step::Pass),
        1 => (0..3u8, 1..4u32).prop_map(|(g, n)| Step::Slots(g, n)),
        1 => (0..4u32).prop_map(Step::MaxTotal),
        1 => (0..3u8, any::<bool>()).prop_map(|(g, p)| Step::Pause(g, p)),
        1 => Just(Step::Crash),
    ]
}

struct World {
    _folder: tempfile::TempDir,
    inner: Inner,
    now: i64,
    /// The process table.
    running: Vec<i64>,
    added: Vec<i64>,
}

fn group(n: u8) -> String {
    format!("g{n}")
}

impl World {
    fn new() -> World {
        let folder = tempfile::tempdir().unwrap();
        let machine = config::MachineConfig {
            cores: Some(CORES),
            ..Default::default()
        };
        let mut ledger = Ledger::open(&folder.path().join("xq.db")).unwrap();
        for n in 0..3 {
            ledger.add_group(&group(n)).unwrap();
        }
        World {
            inner: Inner {
                ledger,
                running: HashMap::new(),
                hosts: Vec::new(),
                known: Default::default(),
                config: Arc::default(),
                config_stamp: None,
                machine: Machine::detect(&machine),
                watchers: HashMap::new(),
                fresh: HashMap::new(),
                conditions: Default::default(),
                retired_ms: 0,
                strain: Default::default(),
                share: Default::default(),
                max_total: 0,
                shutdown: false,
            },
            now: 1_800_000_000_000,
            _folder: folder,
            running: Vec::new(),
            added: Vec::new(),
        }
    }

    fn take(&mut self, step: Step) {
        let now = self.now;
        let ledger = &mut self.inner.ledger;
        match step {
            Step::Add(a) => {
                let after = a.after.filter(|_| !self.added.is_empty());
                let mut job = NewJob {
                    group: group(a.group),
                    argv: vec![b"x".to_vec()],
                    after: after.iter().map(|(i, _)| *i.get(&self.added)).collect(),
                    after_any: after.is_some_and(|(_, any)| any),
                    priority: a.priority,
                    immediate: a.immediate,
                    start_at_ms: a.in_ms.map(|ms| now + ms),
                    retry_interrupted: a.again,
                    retry: Retry {
                        retries: a.retries,
                        delay_ms: a.delay,
                        ..Default::default()
                    },
                    ..NewJob::default()
                };
                job.spec.limits.cores = a.cores;
                job.spec.window = a.window.then(|| WINDOW.into());
                self.added.push(ledger.add(&job, now).unwrap());
            }
            Step::End(which, ok) if !self.running.is_empty() => {
                let id = self.running.swap_remove(which.index(self.running.len()));
                self.end(id, ok);
            }
            Step::End(..) => {}
            Step::Pass(ms) => self.now += ms,
            Step::Slots(g, n) => ledger.set_slots(&group(g), n).unwrap(),
            Step::MaxTotal(n) => self.inner.max_total = n,
            Step::Pause(g, paused) => {
                ledger.set_paused(Some(&group(g)), paused).unwrap();
            }
            Step::Crash => {
                for id in std::mem::take(&mut self.running) {
                    if ledger.job(id).unwrap().unwrap().retry_interrupted {
                        ledger.requeue(id, false).unwrap();
                    } else {
                        let end = End::new(State::Interrupted);
                        ledger.finished(id, &end, now).unwrap();
                    }
                }
            }
        }
    }

    /// As the waiter thread does when a process ends.
    fn end(&mut self, id: i64, ok: bool) {
        let ledger = &mut self.inner.ledger;
        let job = ledger.job(id).unwrap().unwrap();
        if !ok && job.failures < job.retry.retries {
            let at = self.now + job.retry.delay(job.failures + 1);
            return ledger.retry(id, Some(1), None, at).unwrap();
        }
        let state = if ok { State::Succeeded } else { State::Failed };
        ledger.finished(id, &End::new(state), self.now).unwrap();
    }

    /// As the scheduler does, with each start checked.
    fn schedule(&mut self) -> Option<i64> {
        let (live, states) = loop {
            let live = self.inner.ledger.live().unwrap();
            let states = dep_states(&self.inner, &live).unwrap();
            let queued = live.iter().filter(|j| j.state == State::Queued);
            let blocked: Vec<i64> = queued
                .filter(|j| matches!(waits_for(j, &states, self.now), Wait::Blocked(_)))
                .map(|j| j.id)
                .collect();
            if blocked.is_empty() {
                break (live, states);
            }
            for id in blocked {
                let end = End::new(State::Blocked);
                self.inner.ledger.finished(id, &end, self.now).unwrap();
            }
        };
        let plan = plan(&self.inner, &live, &states, self.now).unwrap();
        assert!(plan.failed.is_empty());
        let groups = self.inner.ledger.groups().unwrap();
        for start in plan.starts {
            let id = start.job.id;
            assert!(!self.running.contains(&id), "{id} started twice");
            let job = self.inner.ledger.job(id).unwrap().unwrap();
            assert_eq!(job.state, State::Queued);
            assert!(job.start_at_ms.is_none_or(|at| at <= self.now), "too early");
            for dep in &job.after {
                let dep = self.inner.ledger.job(*dep).unwrap().unwrap();
                assert!(dep.state.finished(), "{id} before {}", dep.id);
                assert!(job.after_any || dep.state == State::Succeeded);
            }
            if job.spec.window.is_some() {
                let at = Timestamp::from_millisecond(self.now).unwrap();
                let at = at.to_zoned(TimeZone::system());
                assert!(Window::parse(WINDOW).unwrap().open(&at), "window closed");
            }
            let running: Vec<Job> = self.running.iter().map(|id| self.job(*id)).collect();
            if !job.immediate {
                let group = groups.iter().find(|g| g.name == job.group).unwrap();
                let busy = running.iter().filter(|j| j.group == job.group).count();
                assert!(!group.paused && busy < group.slots as usize, "no slot");
                let most = self.inner.max_total as usize;
                assert!(most == 0 || running.len() < most, "over the total");
            }
            let granted = running.iter().filter_map(|j| j.granted.as_ref());
            let taken: Vec<usize> = granted.flat_map(|g| g.cpus.clone()).collect();
            let theirs = &start.grant.cpus;
            assert!(!theirs.iter().any(|c| taken.contains(c)), "a core for two");
            // Where the system cannot pin, cores are only counted.
            let cores = |g: &Grant| g.needs.cores;
            let had: u32 = running
                .iter()
                .filter_map(|j| j.granted.as_ref())
                .map(cores)
                .sum();
            assert!(had + cores(&start.grant) <= CORES, "too many cores");
            assert_eq!(cores(&start.grant), job.spec.limits.cores.unwrap_or(0));

            self.inner
                .ledger
                .started(id, None, None, None, self.now)
                .unwrap();
            self.inner.ledger.set_granted(id, &start.grant).unwrap();
            self.running.push(id);
        }
        // Whatever still waits says why.
        for job in self.inner.ledger.live().unwrap() {
            let waits = job.state == State::Queued;
            assert_eq!(waits, plan.whys.contains_key(&job.id), "{}", job.id);
        }
        plan.next
    }

    fn job(&self, id: i64) -> Job {
        self.inner.ledger.job(id).unwrap().unwrap()
    }

    /// Lets everything run to its end.
    fn drain(&mut self) {
        self.inner.ledger.set_paused(None, false).unwrap();
        for _ in 0..self.added.len() * 5 + 5 {
            let next = self.schedule();
            if let Some(id) = self.running.pop() {
                self.end(id, true);
            } else if let Some(at) = next {
                assert!(at > self.now, "due, and not started");
                self.now = at;
            } else {
                break;
            }
        }
        let live = self.inner.ledger.live().unwrap();
        assert!(live.is_empty(), "these wait for ever: {live:#?}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 100, failure_persistence: None, ..ProptestConfig::default() })]
    #[test]
    fn whatever_happens_the_queue_keeps_its_rules(steps in prop::collection::vec(step(), 1..60)) {
        let mut world = World::new();
        for step in steps {
            world.take(step);
            world.schedule();
        }
        world.drain();
    }
}
