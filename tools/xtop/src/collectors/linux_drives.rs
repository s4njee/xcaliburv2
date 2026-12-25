//! Every drive's activity, and while somebody looks into one, who uses it.
use super::linux_users::{Active, Ask, Watcher};
use crate::{
    drives::{Drive, Order, Users},
    history::Series,
    model::{Process, ProcessId, safe_text},
};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};
use x_block::{Counters, Map, Meter, Number};

const ROOT: &str = "/";
/// How long a process counts as one that reads or writes after it last did.
const RECENT: Duration = Duration::from_secs(10);

/// Name, kernel's name, bytes read and written since it appeared.
pub(super) type Totals = (String, String, u64, u64);

pub(super) struct Drives {
    mapper: Mapper,
    meter: Meter,
    last: Option<Duration>,
    histories: HashMap<Number, Series>,
    order: Option<Order>,
    watcher: Option<Watcher>,
    active: HashMap<ProcessId, (Duration, Active)>,
}

impl Default for Drives {
    fn default() -> Self {
        Self {
            mapper: Mapper::start(),
            meter: Meter::default(),
            last: None,
            histories: HashMap::new(),
            order: None,
            watcher: None,
            active: HashMap::new(),
        }
    }
}

impl Drives {
    pub fn look_into(&mut self, order: Option<Order>) {
        if order.is_none() {
            // Its thread ends with it: nobody reads open files with the view closed.
            self.watcher = None;
            self.active.clear();
        }
        self.order = order;
    }

    pub fn sample(&mut self, now: Duration, gap: Duration) -> (Vec<Totals>, Vec<Drive>) {
        let counters = x_block::counters(Path::new(ROOT)).unwrap_or_default();
        // Asleep, or stopped: a rate over that time would mislead.
        if self.last.is_some_and(|last| now.saturating_sub(last) > gap) {
            self.meter = Meter::default();
        }
        self.last = Some(now);
        let rates = self.meter.sample(now, &counters);
        let totals = totals(&counters);
        let known = self.mapper.latest();
        let Some(map) = known.map else {
            return (totals, Vec::new());
        };
        let mut drives = Vec::new();
        let mut histories = HashMap::new();
        for (at, about) in map.drives() {
            let node = &map.nodes()[at];
            let Some(number) = node.number else { continue };
            let Some(index) = counters.iter().position(|c| c.number == number) else {
                continue;
            };
            let rates = rates[index].as_ref();
            let mut history = self.histories.remove(&number).unwrap_or_default();
            history.push(now, rates.map(|rates| rates.busy.round() as u64));
            let text = |text: &str| safe_text(text);
            drives.push(Drive {
                id: text(&about.id),
                name: text(&counters[index].name),
                model: text(&about.model),
                bus: about.bus.name().into(),
                rotates: about.rotates,
                size: node.size,
                pool: map.group(at).map(|pool| text(&map.nodes()[pool].name)),
                holds: map.holds(at).iter().map(|name| text(name)).collect(),
                busy: rates.map(|rates| rates.busy),
                read: rates.map(|rates| rates.read),
                write: rates.map(|rates| rates.written),
                requests: rates.map(|rates| rates.reads + rates.writes),
                wait_ms: rates.and_then(|rates| rates.wait_ms),
                queue: rates.map(|rates| rates.queue),
                temperature_c: known.temperatures.get(&counters[index].name).copied(),
                history: history.bins(now),
            });
            histories.insert(number, history);
        }
        self.histories = histories;
        // A drive that was plugged in since the map was made.
        if totals
            .iter()
            .any(|(_, name, ..)| map.device(name).is_none())
        {
            self.mapper.look_again();
        }
        (totals, drives)
    }

    /// Who uses the drive that is looked into, as far as it is known yet.
    pub fn users(
        &mut self,
        now: Duration,
        processes: &[Process],
        me: Option<u32>,
    ) -> Option<Users> {
        let order = self.order.clone()?;
        for process in processes {
            let io = process.disk_mib.unwrap_or(0.0) * 1048576.0;
            if io > 0.0 {
                let active = Active {
                    id: process.id,
                    name: process.name.clone(),
                    io,
                };
                self.active.insert(process.id, (now, active));
            } else if let Some((_, active)) = self.active.get_mut(&process.id) {
                active.io = 0.0;
            }
        }
        self.active
            .retain(|_, (at, _)| now.saturating_sub(*at) < RECENT);
        let map = self.mapper.latest().map?;
        let others = |process: &&Process| me != Some(0) && process.uid != me;
        let ask = Ask {
            order: order.clone(),
            map,
            active: self.active.values().map(|(_, a)| a.clone()).collect(),
            hidden: processes.iter().filter(others).count(),
        };
        let watcher = self.watcher.get_or_insert_with(Watcher::start);
        watcher.ask(ask);
        watcher
            .latest()
            .filter(|users| users.target == order.target)
    }
}

/// Drives as they always were counted for the totals: each byte once, so no partitions and nothing
/// built on other drives.
fn totals(counters: &[Counters]) -> Vec<Totals> {
    counters
        .iter()
        .filter(|c| {
            Path::new("/sys/block")
                .join(&c.name)
                .join("device")
                .exists()
        })
        .map(|c| {
            let key = format!("{}:{}:{}", c.number.0, c.number.1, c.name);
            (key, c.name.clone(), c.read_bytes, c.written_bytes)
        })
        .collect()
}

#[derive(Clone, Default)]
struct Known {
    map: Option<Arc<Map>>,
    temperatures: HashMap<String, f64>,
}

/// Reads what lies on which drive, and temperatures, every ten seconds in a thread of its own, so
/// that a sample costs no more for it.
struct Mapper {
    known: Arc<Mutex<Known>>,
    kick: mpsc::SyncSender<()>,
}

impl Mapper {
    fn start() -> Self {
        let known = Arc::new(Mutex::new(Known::default()));
        let (kick, kicked) = mpsc::sync_channel(1);
        let shared = known.clone();
        // Without the thread the list of drives stays empty, and the totals still work.
        let _ = thread::Builder::new()
            .name("xtop-drives".into())
            .spawn(move || {
                crate::terminal::capture_worker_panics();
                let mut done = HashMap::new();
                loop {
                    if let Ok(map) = Map::read(Path::new(ROOT)) {
                        let mut known = Known {
                            map: Some(Arc::new(map)),
                            temperatures: lock(&shared).temperatures.clone(),
                        };
                        temperatures(&mut known, &mut done);
                        *lock(&shared) = known;
                    }
                    match kicked.recv_timeout(Duration::from_secs(10)) {
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        // udev is still at it when a drive has just come.
                        Ok(()) => thread::sleep(Duration::from_secs(1)),
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                }
            });
        Self { known, kick }
    }

    fn latest(&self) -> Known {
        lock(&self.known).clone()
    }

    fn look_again(&self) {
        let _ = self.kick.try_send(());
    }
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Ask a hard drive only if it did something since the last time: one that sleeps goes on sleeping.
fn temperatures(known: &mut Known, done: &mut HashMap<String, u64>) {
    let Some(map) = &known.map else { return };
    let counters = x_block::counters(Path::new(ROOT)).unwrap_or_default();
    known
        .temperatures
        .retain(|name, _| map.device(name).is_some());
    for (at, about) in map.drives() {
        let Some(name) = &map.nodes()[at].device else {
            continue;
        };
        let Some(now) = counters.iter().find(|c| c.name == *name) else {
            continue;
        };
        let requests = now.reads + now.writes;
        let before = done.insert(name.clone(), requests);
        if about.bus != x_block::Bus::Nvme && before.is_none_or(|before| before == requests) {
            continue;
        }
        if let Some(celsius) = x_block::temperature(Path::new(ROOT), name) {
            known.temperatures.insert(name.clone(), celsius);
        }
    }
}
