//! Starts plans when their time has come (DMN-3).

use crate::conditions::{Computer, Sensors};
use crate::config::Config;
use crate::jobs::Jobs;
use crate::log::{Level, log};
use crate::notify::{AGAIN, Notice, Notifier};
use crate::store::{PlanState, Store};
use jiff::{Timestamp, Zoned};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use xb_plan::Ready;
use xb_plan::schedule::Run;

/// Between two looks at the clock, which goes on while the computer sleeps.
const TICK: Duration = Duration::from_secs(10);
/// A run that is later than this was missed.
const GRACE: Duration = Duration::from_secs(120);

/// What the scheduler says about a plan.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outlook {
    pub next: Option<Zoned>,
    pub waiting: Option<String>,
    /// Repositories whose last good backup is too old.
    pub overdue: Vec<String>,
}

pub type Outlooks = Arc<Mutex<BTreeMap<String, Outlook>>>;

pub trait Runner {
    /// Whether a scheduled run of the plan waits or runs.
    fn is_busy(&self, plan: &str) -> bool;
    /// The same for its drills.
    fn is_drilling(&self, plan: &str) -> bool;
    fn drill(&self, plan: &Ready, repository: &str);
    /// Whether this repository is on the other side of a network.
    fn is_remote(&self, repository: &str) -> bool;
    fn run(&self, plan: &Ready, repository: &str, full: bool);
    fn overdue(&self, notice: &Notice);
}

struct Daemon {
    config: Config,
    jobs: Jobs,
}

impl Runner for Daemon {
    fn is_busy(&self, plan: &str) -> bool {
        self.jobs.is_busy(plan, "backup")
    }

    fn is_drilling(&self, plan: &str) -> bool {
        self.jobs.is_busy(plan, "drill")
    }

    fn drill(&self, plan: &Ready, repository: &str) {
        if let Err(error) = self.jobs.drill(&self.config, plan, repository, true) {
            let name = &plan.plan.name;
            let message = format!(
                "cannot try a restore for the plan {name}: {}",
                error.message
            );
            log(Level::Error, message);
        }
    }

    fn is_remote(&self, repository: &str) -> bool {
        let repository = self.config.repository(repository);
        repository.is_ok_and(|it| it.url.contains("://"))
    }

    fn run(&self, plan: &Ready, repository: &str, full: bool) {
        if let Err(error) = self.jobs.run(&self.config, plan, repository, full, true) {
            let name = &plan.plan.name;
            let message = format!("cannot run the plan {name}: {}", error.message);
            log(Level::Error, message);
        }
    }

    fn overdue(&self, notice: &Notice) {
        self.jobs.overdue(notice);
    }
}

pub struct Scheduler {
    store: Arc<Store>,
    outlooks: Outlooks,
    /// Plans that were due in time, and wait for their conditions.
    waiting: BTreeSet<String>,
    broken: Vec<String>,
}

fn zoned(time: Timestamp, now: &Zoned) -> Zoned {
    time.to_zoned(now.time_zone().clone())
}

fn unmet(plan: &Ready, runner: &dyn Runner, sensors: &dyn Sensors) -> Option<&'static str> {
    let conditions = &plan.plan.conditions;
    if conditions.ac_power && sensors.on_battery() == Some(true) {
        return Some("the computer is on battery");
    }
    if conditions.unmetered
        && plan.repositories().any(|name| runner.is_remote(name))
        && sensors.metered() == Some(true)
    {
        return Some("the network is metered");
    }
    if plan
        .idle
        .is_some_and(|wanted| sensors.idle().is_some_and(|idle| idle < wanted))
    {
        return Some("somebody uses the computer");
    }
    None
}

impl Scheduler {
    pub fn new(store: Arc<Store>, outlooks: Outlooks) -> Self {
        Self {
            store,
            outlooks,
            waiting: BTreeSet::new(),
            broken: Vec::new(),
        }
    }

    /// Until the other end of `wake` is gone.
    pub fn run(mut self, config: Config, jobs: Jobs, notifier: &Notifier, wake: &Receiver<()>) {
        let mut last = x_time::now();
        let runner = Daemon {
            config: config.clone(),
            jobs,
        };
        loop {
            match config.plans() {
                Ok((plans, broken)) => {
                    let broken: Vec<_> = broken.into_iter().map(|it| it.message).collect();
                    if broken != self.broken {
                        for message in &broken {
                            log(Level::Error, message);
                        }
                        self.broken = broken;
                    }
                    let now = x_time::now();
                    self.tick(&plans, &now, &runner, &Computer);
                    notifier.digests(&last, &now, |start| self.store.since(start));
                    last = now;
                }
                Err(error) => log(Level::Error, error.message),
            }
            if wake.recv_timeout(TICK) == Err(RecvTimeoutError::Disconnected) {
                return;
            }
        }
    }

    pub fn tick(
        &mut self,
        plans: &[Ready],
        now: &Zoned,
        runner: &dyn Runner,
        sensors: &dyn Sensors,
    ) {
        let outlooks: BTreeMap<_, _> = plans
            .iter()
            .map(|plan| {
                let name = plan.plan.name.clone();
                // First, or a run that starts now would hide that it is late.
                let overdue = self.overdue(plan, now, runner);
                let outlook = self.look(plan, now, runner, sensors);
                self.drill(plan, now, runner, sensors);
                (name, Outlook { overdue, ..outlook })
            })
            .collect();
        self.waiting.retain(|name| outlooks.contains_key(name));
        *self.outlooks.lock().unwrap() = outlooks;
    }

    fn state(&self, name: &str, now: &Zoned) -> PlanState {
        let known = self.store.get(name);
        // A clock that was wrong must not put off the next run for years.
        if let Some(state) = known.filter(|state| state.last <= now.timestamp()) {
            return state;
        }
        let now = now.timestamp();
        self.store.update(name, now, |state| state.last = now);
        self.store.get(name).expect("it was just put there")
    }

    /// Whether or not any job ran (DMN-8).
    fn overdue(&self, plan: &Ready, now: &Zoned, runner: &dyn Runner) -> Vec<String> {
        let name = &plan.plan.name;
        let state = self.state(name, now);
        let (Some(rpo), true) = (plan.rpo, plan.plan.enabled) else {
            return Vec::new();
        };
        let passed = |since: Timestamp, limit: Duration| {
            let time = since.duration_until(now.timestamp());
            !time.is_negative() && time.unsigned_abs() > limit
        };
        let mut late = Vec::new();
        for repository in plan.repositories() {
            let last = state.success.get(repository);
            if !passed(*last.unwrap_or(&state.seen), rpo) {
                continue;
            }
            late.push(repository.to_owned());
            let told = state.told.get(repository);
            if told.is_none_or(|told| passed(*told, AGAIN)) {
                self.store.update(name, now.timestamp(), |state| {
                    state.told.insert(repository.into(), now.timestamp());
                });
                let last = last.map(|last| zoned(*last, now));
                let rpo = plan.plan.rpo.as_deref().unwrap_or_default();
                runner.overdue(&Notice::overdue(name, repository, last.as_ref(), rpo));
            }
        }
        late
    }

    /// Try a restore from each destination whose turn has come. One that was
    /// missed is made up for, as soon as the conditions allow it.
    fn drill(&self, plan: &Ready, now: &Zoned, runner: &dyn Runner, sensors: &dyn Sensors) {
        let name = &plan.plan.name;
        let (Some(timing), true) = (&plan.drills, plan.plan.enabled) else {
            return;
        };
        if runner.is_busy(name) || runner.is_drilling(name) {
            return;
        }
        let state = self.state(name, now);
        for repository in plan.repositories() {
            // There has to be something to restore.
            if !state.success.contains_key(repository) {
                continue;
            }
            let last = state.drilled.get(repository);
            let last = last.filter(|last| **last <= now.timestamp());
            let last = zoned(*last.unwrap_or(&state.seen), now);
            if timing.next(&last).is_none_or(|run| run.start > *now)
                || unmet(plan, runner, sensors).is_some()
            {
                continue;
            }
            self.store.update(name, now.timestamp(), |state| {
                state.drilled.insert(repository.into(), now.timestamp());
            });
            runner.drill(plan, repository);
        }
    }

    fn look(
        &mut self,
        plan: &Ready,
        now: &Zoned,
        runner: &dyn Runner,
        sensors: &dyn Sensors,
    ) -> Outlook {
        let name = &plan.plan.name;
        let state = self.state(name, now);
        let timing = plan.timing.as_ref().filter(|_| plan.plan.enabled);
        let Some(timing) = timing else {
            self.waiting.remove(name);
            return Outlook::default();
        };
        let next = |last: &Zoned| Outlook {
            next: timing.next(last).map(|run| run.start),
            waiting: None,
            overdue: Vec::new(),
        };
        let last = zoned(state.last, now);
        if runner.is_busy(name) {
            return next(&last);
        }
        // It was on its way when the daemon stopped or the computer went off.
        let resumed = !state.unfinished.is_empty() && timing.catch_up;
        let run = if resumed {
            Run {
                planned: last.clone(),
                start: last,
            }
        } else {
            let Some(run) = timing.next(&last) else {
                return Outlook::default();
            };
            run
        };
        if run.start > *now {
            self.waiting.remove(name);
            return Outlook {
                next: Some(run.start),
                waiting: None,
                overdue: Vec::new(),
            };
        }
        let late = run.start.duration_until(now).unsigned_abs();
        if !timing.catch_up && late > GRACE && !self.waiting.contains(name) {
            log(
                Level::Warning,
                format!("the plan {name} missed a run at {}", run.start.timestamp()),
            );
            self.store.update(name, now.timestamp(), |state| {
                state.last = now.timestamp();
                state.unfinished.clear();
            });
            return next(now);
        }
        self.waiting.insert(name.clone());
        let reason = if timing.is_open(now) {
            unmet(plan, runner, sensors)
        } else {
            Some("it is outside the times when it may start")
        };
        if let Some(reason) = reason {
            return Outlook {
                next: Some(run.start),
                waiting: Some(reason.into()),
                overdue: Vec::new(),
            };
        }
        self.waiting.remove(name);
        let repositories: BTreeSet<String> = plan
            .repositories()
            .filter(|name| !resumed || state.unfinished.contains(*name))
            .map(str::to_owned)
            .collect();
        let last = if resumed {
            run.planned.clone()
        } else {
            timing.after(&run, now)
        };
        self.store.update(name, now.timestamp(), |state| {
            state.last = last.timestamp();
            state.unfinished.clone_from(&repositories);
        });
        for repository in &repositories {
            let full = state
                .full
                .get(repository)
                .is_some_and(|last| timing.is_full(&zoned(*last, now), now));
            runner.run(plan, repository, full);
        }
        next(&last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use jiff::ToSpan;
    use std::cell::{Cell, RefCell};
    use xb_proto::{Destination, Job, Plan, Role, Schedule, State};

    fn home() -> Plan {
        Plan {
            name: "home".into(),
            sources: vec!["/home".into()],
            schedule: Some(Schedule {
                every: Some("1h".into()),
                ..Schedule::default()
            }),
            destinations: vec![Destination {
                repository: "nas".into(),
                role: Role::default(),
                enabled: true,
            }],
            ..Plan::default()
        }
    }

    /// A computer whose time and state the test sets.
    #[derive(Default)]
    struct Fake {
        battery: Cell<bool>,
        metered: Cell<bool>,
        idle: Cell<Duration>,
        busy: Cell<bool>,
        started: RefCell<Vec<(String, bool)>>,
        drills: RefCell<Vec<String>>,
        notices: RefCell<Vec<String>>,
    }

    impl Sensors for Fake {
        fn on_battery(&self) -> Option<bool> {
            Some(self.battery.get())
        }
        fn metered(&self) -> Option<bool> {
            Some(self.metered.get())
        }
        fn idle(&self) -> Option<Duration> {
            Some(self.idle.get())
        }
    }

    impl Runner for Fake {
        fn is_busy(&self, _: &str) -> bool {
            self.busy.get()
        }
        fn is_drilling(&self, _: &str) -> bool {
            false
        }
        fn drill(&self, _: &Ready, repository: &str) {
            self.drills.borrow_mut().push(repository.into());
        }
        fn is_remote(&self, repository: &str) -> bool {
            repository == "cloud"
        }
        fn run(&self, _: &Ready, repository: &str, full: bool) {
            self.started.borrow_mut().push((repository.into(), full));
        }
        fn overdue(&self, notice: &Notice) {
            self.notices.borrow_mut().push(notice.text.clone());
        }
    }

    struct World {
        dir: tempfile::TempDir,
        plan: Ready,
        fake: Fake,
        now: Zoned,
        scheduler: Scheduler,
    }

    fn plan(change: impl FnOnce(&mut Schedule)) -> Plan {
        let mut plan = home();
        change(plan.schedule.as_mut().unwrap());
        plan
    }

    fn scheduler(dir: &tempfile::TempDir, now: &Zoned) -> Scheduler {
        let store = Store::open(dir.path().into(), 30, now).unwrap();
        Scheduler::new(Arc::new(store), Outlooks::default())
    }

    impl World {
        fn new(plan: Plan) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let now: Zoned = "2026-12-23T12:00:00-05:00[America/New_York]"
                .parse()
                .unwrap();
            let mut world = Self {
                scheduler: scheduler(&dir, &now),
                dir,
                plan: Ready::new(plan).unwrap(),
                fake: Fake::default(),
                now,
            };
            world.tick();
            world
        }

        fn tick(&mut self) -> usize {
            let plans = std::slice::from_ref(&self.plan);
            self.scheduler
                .tick(plans, &self.now, &self.fake, &self.fake);
            self.fake.started.take().len()
        }

        /// Look every ten seconds for so long, and count the runs, which
        /// are over at once.
        fn pass(&mut self, minutes: i64) -> usize {
            (0..minutes * 6)
                .map(|_| {
                    self.now = self.now.checked_add(10.seconds()).unwrap();
                    let runs = self.tick();
                    if runs > 0 {
                        self.end(State::Succeeded, false);
                    }
                    runs
                })
                .sum()
        }

        /// The computer sleeps, or is off.
        fn sleep(&mut self, minutes: i64) {
            self.now = self.now.checked_add(minutes.minutes()).unwrap();
        }

        fn restart(&mut self) {
            self.scheduler = scheduler(&self.dir, &self.now);
        }

        fn end(&self, state: State, stopped: bool) {
            for repository in self.plan.repositories() {
                let job = Job {
                    id: 1,
                    kind: "backup".into(),
                    repository: repository.into(),
                    plan: Some("home".into()),
                    scheduled: true,
                    state,
                    started: self.now.timestamp().to_string(),
                    finished: None,
                    progress: Default::default(),
                    snapshot: None,
                    error: None,
                    warnings: 0,
                    failed: 0,
                    drill: None,
                };
                self.scheduler.store.backed_up(&job, false, stopped);
            }
        }

        fn waiting(&self) -> Option<String> {
            self.scheduler.outlooks.lock().unwrap()["home"]
                .waiting
                .clone()
        }
    }

    #[test]
    fn runs_stay_an_interval_apart() {
        let mut world = World::new(home());
        assert_eq!(world.pass(59), 0);
        assert_eq!(world.pass(2), 1);
        assert_eq!(world.pass(24 * 60), 24);
        world.fake.busy.set(true);
        assert_eq!(world.pass(120), 0, "the last run goes on");
        world.fake.busy.set(false);
        assert_eq!(world.pass(1), 1, "and the next comes after it");
    }

    #[test]
    fn missed_runs_are_made_up_for_once() {
        let mut world = World::new(home());
        world.sleep(10 * 60);
        assert_eq!(world.pass(1), 1);
        assert_eq!(world.pass(58), 0);
        world.sleep(3 * 24 * 60);
        world.restart();
        assert_eq!(world.pass(1), 1, "also after the daemon was off");

        let mut world = World::new(plan(|it| it.catch_up = false));
        world.sleep(10 * 60);
        assert_eq!(world.pass(59), 0);
        assert_eq!(world.pass(2), 1);
    }

    #[test]
    fn a_run_that_was_stopped_starts_again() {
        let mut world = World::new(home());
        world.sleep(60);
        assert_eq!(world.tick(), 1);
        world.end(State::Cancelled, true);
        world.restart();
        world.sleep(5);
        assert_eq!(world.tick(), 1);
        // The computer lost its power, so nothing was written down.
        world.restart();
        assert_eq!(world.tick(), 1);
        world.end(State::Cancelled, false);
        assert_eq!(world.tick(), 0, "a person cancelled it");
        assert_eq!(world.pass(54), 0);
        assert_eq!(world.pass(2), 1, "the interval stays where it was");
    }

    #[test]
    fn conditions_put_a_run_off() {
        let mut home = plan(|it| it.catch_up = false);
        home.conditions.ac_power = true;
        home.conditions.unmetered = true;
        home.conditions.idle = Some("10m".into());
        let mut world = World::new(home.clone());
        world.fake.battery.set(true);
        world.fake.metered.set(true);
        assert_eq!(world.pass(3 * 60), 0);
        assert_eq!(world.waiting().unwrap(), "the computer is on battery");
        world.fake.battery.set(false);
        assert_eq!(world.pass(1), 0);
        assert_eq!(world.waiting().unwrap(), "somebody uses the computer");
        world.fake.idle.set(Duration::from_secs(600));
        assert_eq!(world.pass(1), 1, "it was put off and not missed");
        assert_eq!(world.waiting(), None);

        home.destinations.push(Destination {
            repository: "cloud".into(),
            role: Role::Offsite,
            enabled: true,
        });
        world.plan = Ready::new(home).unwrap();
        assert_eq!(world.pass(61), 0);
        assert_eq!(world.waiting().unwrap(), "the network is metered");
        world.fake.metered.set(false);
        assert_eq!(world.pass(1), 2);
    }

    #[test]
    fn what_was_missed_waits_for_the_window() {
        let mut world = World::new(plan(|it| {
            it.every = Some("24h".into());
            it.windows = vec!["22:00-06:00".into()];
        }));
        world.sleep(48 * 60);
        assert_eq!(world.pass(9 * 60 + 59), 0);
        assert!(world.waiting().unwrap().contains("outside"));
        assert_eq!(world.pass(2), 1);
    }

    #[test]
    fn a_clock_that_was_wrong_and_a_plan_that_is_off() {
        let mut world = World::new(home());
        world.sleep(-365 * 24 * 60);
        assert_eq!(world.pass(61), 1);
        world.plan.plan.enabled = false;
        assert_eq!(world.pass(3 * 60), 0);
    }

    #[test]
    fn a_backup_that_is_too_old() {
        let mut home = home();
        home.rpo = Some("3h".into());
        let mut world = World::new(home);
        world.pass(5 * 60);
        assert_eq!(world.fake.notices.take().len(), 0);
        // The scheduler is off for longer than that.
        world.sleep(4 * 60);
        world.restart();
        world.tick();
        let notices = world.fake.notices.take();
        assert!(notices[0].contains("2026-12-23 17:"), "{notices:?}");
        world.end(State::Failed, false);
        world.pass(1);
        // Nothing runs, and people hear of it once a day.
        world.fake.battery.set(true);
        world.plan.plan.conditions.ac_power = true;
        world
            .scheduler
            .store
            .update("home", world.now.timestamp(), |state| {
                let old = world.now.checked_sub(30.hours()).unwrap().timestamp();
                state.success.insert("nas".into(), old);
                state.told.clear();
            });
        world.pass(47 * 60);
        assert_eq!(world.fake.notices.take().len(), 2);
        let outlook = world.scheduler.outlooks.lock().unwrap()["home"].clone();
        assert_eq!(outlook.overdue, ["nas"]);
        world.fake.battery.set(false);
        assert_eq!(world.pass(1), 1);
        world.pass(1);
        assert_eq!(world.fake.notices.take().len(), 0);
        let outlook = world.scheduler.outlooks.lock().unwrap()["home"].clone();
        assert_eq!(outlook.overdue, [""; 0]);
    }

    #[test]
    fn drills_have_their_own_times() {
        let mut home = home();
        home.conditions.ac_power = true;
        home.drill = Some(xb_proto::Drill {
            every: Some("7d".into()),
            ..xb_proto::Drill::default()
        });
        let mut world = World::new(home);
        let drills = |world: &World| world.fake.drills.take().len();
        world.sleep(8 * 24 * 60);
        world.fake.battery.set(true);
        world.tick();
        world.end(State::Failed, false);
        world.fake.battery.set(false);
        world.tick();
        assert_eq!(drills(&world), 0, "there is no backup yet");
        world.end(State::Succeeded, false);
        world.fake.battery.set(true);
        world.tick();
        assert_eq!(drills(&world), 0, "it is on battery");
        world.fake.battery.set(false);
        world.tick();
        assert_eq!(drills(&world), 1);
        world.pass(6 * 24 * 60);
        assert_eq!(drills(&world), 0);
        world.pass(24 * 60 + 1);
        assert_eq!(drills(&world), 1);

        // The daemon stopped in the middle of it.
        let mut job = Job {
            id: 1,
            kind: "drill".into(),
            repository: "nas".into(),
            plan: Some("home".into()),
            scheduled: true,
            state: State::Cancelled,
            started: world.now.timestamp().to_string(),
            finished: None,
            progress: Default::default(),
            snapshot: None,
            error: None,
            warnings: 0,
            failed: 0,
            drill: None,
        };
        world.scheduler.store.not_drilled(&job);
        world.restart();
        world.pass(1);
        assert_eq!(drills(&world), 1);
        job.plan = Some("gone".into());
        world.scheduler.store.not_drilled(&job);
        assert!(world.scheduler.store.get("gone").is_none());
    }

    #[test]
    fn one_run_a_day_reads_every_file() {
        let mut world = World::new(plan(|it| it.full_scan = Some("02:00".into())));
        world.pass(61);
        let mut full = Vec::new();
        for _ in 0..24 {
            world.sleep(60);
            let plans = [world.plan.clone()];
            world
                .scheduler
                .tick(&plans, &world.now, &world.fake, &world.fake);
            for (_, is_full) in world.fake.started.take() {
                if is_full {
                    full.push(world.now.hour());
                    world
                        .scheduler
                        .store
                        .update("home", world.now.timestamp(), |state| {
                            state.full.insert("nas".into(), world.now.timestamp());
                        });
                }
            }
            world.end(State::Succeeded, false);
        }
        assert_eq!(full, [2]);
    }
}
