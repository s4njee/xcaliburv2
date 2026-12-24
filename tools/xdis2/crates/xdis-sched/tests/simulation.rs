use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use xdis_core::{FailureClass, QueuePolicy, Schedule, TaskKind, TaskState};
use xdis_sched::{
    Action, Host, Job, JobStatus, Memory, Outcome, Queue, Retry, SourceState, State, Task, idle,
    plan, retry,
};

fn host(name: &str, slots: u16) -> Host {
    Host {
        name: name.into(),
        accepting: true,
        leaving: false,
        slots,
        running_slots: 0,
        memory: Memory {
            free_mib: Some(16000),
            floor_mib: 3500,
            recent_mib: 0,
        },
        tools: BTreeSet::from(["ffmpeg/base".into()]),
        sources: BTreeMap::new(),
        pieces: false,
        busy: Vec::new(),
        copy_rate: None,
    }
}

fn task(id: i64, kind: TaskKind) -> Task {
    Task {
        id,
        kind,
        state: TaskState::Planned,
        ready: true,
        cost: u16::from(kind == TaskKind::Encode),
        memory_mib: if kind == TaskKind::Encode { 1600 } else { 0 },
        frames: 0,
        estimate_ms: 5000,
        tools: BTreeSet::new(),
        on_host: None,
        lease_host: None,
        excluded_hosts: BTreeSet::new(),
        failed_on: None,
        piece: None,
        piece_taken: BTreeSet::new(),
    }
}

fn job(id: i64, tasks: i64) -> Job {
    Job {
        id,
        source_key: format!("source-{id}"),
        status: JobStatus::Open,
        schedule: Schedule::Chunks,
        file_host: None,
        tools: BTreeSet::from(["ffmpeg/base".into()]),
        pieces: false,
        source_bytes: 0,
        fps: BTreeMap::new(),
        tasks: (0..tasks)
            .map(|n| task(id * 100 + n, TaskKind::Encode))
            .collect(),
    }
}

fn queue(name: &str, weight: u32, jobs: Vec<Job>) -> Queue {
    Queue {
        name: name.into(),
        policy: QueuePolicy {
            weight,
            ..QueuePolicy::default()
        },
        paused: false,
        served_slot_ms: 0,
        jobs,
    }
}

fn assign(host: &str, job: i64, task: i64) -> Action {
    Action::Assign {
        host: host.into(),
        job,
        task,
    }
}

#[test]
fn priority_order_affinity_and_admission_share_the_same_pass() {
    let mut state = State {
        hosts: vec![host("freya", 3), host("apollo", 2)],
        queues: vec![
            queue("tv", 20, vec![job(1, 2)]),
            queue("docs", 1, vec![job(2, 2), job(3, 3)]),
        ],
        ..State::default()
    };
    state.queues[1].policy.priority = 1;
    state.queues[1].policy.hosts = Some(vec!["freya".into()]);
    state.hosts[0].memory.free_mib = Some(3500 + 3 * 1600);
    state.hosts[0].memory.recent_mib = 1600;
    for host in &mut state.hosts {
        for job in state.queues.iter().flat_map(|queue| &queue.jobs) {
            host.sources
                .insert(job.source_key.clone(), xdis_sched::SourceState::Indexed);
        }
    }
    assert_eq!(
        plan(&state),
        vec![
            assign("freya", 2, 200),
            assign("freya", 2, 201),
            assign("apollo", 1, 100),
            assign("apollo", 1, 101)
        ]
    );
    // One earlier chunk is now held by the agent. Lookahead gets a free slot without cancelling it.
    state.queues[1].jobs[0].tasks[0].state = TaskState::Running;
    state.hosts[0].running_slots = 1;
    assert_eq!(
        plan(&state)[..2],
        [assign("freya", 2, 201), assign("freya", 3, 300)]
    );
    state.queues[1].paused = true;
    assert!(
        plan(&state)
            .iter()
            .all(|action| matches!(action, Action::Assign { job: 1, .. }))
    );
}

#[test]
fn stage_and_index_share_sources_and_precede_queued_preparation() {
    use xdis_sched::SourceState::*;
    let mut open = job(1, 2);
    open.source_key = "same".into();
    let mut also_open = job(2, 2);
    also_open.source_key = open.source_key.clone();
    let mut queued = job(3, 2);
    queued.status = JobStatus::Queued;
    queued.tasks.push(task(399, TaskKind::Audio));
    let mut later = job(4, 2);
    later.status = JobStatus::Queued;
    let mut state = State {
        hosts: vec![host("freya", 2)],
        queues: vec![queue("docs", 1, vec![queued, open, also_open, later])],
        ..State::default()
    };
    assert_eq!(
        plan(&state),
        [
            Action::Stage {
                host: "freya".into(),
                job: 1,
                source_key: "same".into(),
                for_encode: true
            },
            Action::Stage {
                host: "freya".into(),
                job: 3,
                source_key: "source-3".into(),
                for_encode: true
            }
        ]
    );
    state.hosts[0].sources.insert("same".into(), Staged);
    assert_eq!(
        plan(&state),
        [
            Action::Index {
                host: "freya".into(),
                job: 1,
                source_key: "same".into()
            },
            Action::Stage {
                host: "freya".into(),
                job: 3,
                source_key: "source-3".into(),
                for_encode: true
            },
        ]
    );
    state.hosts[0].sources.insert("same".into(), Indexed);
    state.hosts[0].sources.insert("source-3".into(), Staged);
    assert_eq!(
        plan(&state),
        [
            assign("freya", 1, 100),
            assign("freya", 1, 101),
            assign("freya", 3, 399),
            Action::Index {
                host: "freya".into(),
                job: 3,
                source_key: "source-3".into()
            },
        ]
    );
}

#[test]
fn one_host_indexes_a_source_and_the_others_wait_for_it() {
    use xdis_sched::SourceState::*;
    let index = |host: &str, source: i64| Action::Index {
        host: host.into(),
        job: source,
        source_key: format!("source-{source}"),
    };
    let mut state = State {
        hosts: vec![host("freya", 2), host("apollo", 2), host("windows", 2)],
        queues: vec![queue("tv", 1, vec![job(1, 2), job(2, 2)])],
        ..State::default()
    };
    for host in &mut state.hosts {
        host.sources.insert("source-1".into(), Staged);
        host.sources.insert("source-2".into(), Staged);
    }
    // Each source is read once, and two sources are read side by side.
    assert_eq!(plan(&state), [index("freya", 1), index("apollo", 2)]);
    state.hosts[0].sources.insert("source-1".into(), Indexing);
    state.hosts[1].sources.insert("source-2".into(), Indexing);
    assert_eq!(plan(&state), []);
    // A host that went away may never finish.
    state.hosts[0].accepting = false;
    assert_eq!(plan(&state), [index("windows", 1)]);
    state.hosts[0].accepting = true;
    // Once it exists, every host may take it at the same time.
    state.hosts[0].sources.insert("source-1".into(), Indexed);
    state.hosts[0].slots = 0;
    state.hosts[1].sources.insert("source-2".into(), Staged);
    state.hosts[1].sources.insert("source-1".into(), Staged);
    assert_eq!(plan(&state), [index("apollo", 1), index("windows", 1)]);
    // Also while it reads another one, or its slots would stand idle until that is done.
    state.hosts[1].sources.insert("source-2".into(), Indexing);
    assert_eq!(plan(&state), [index("apollo", 1), index("windows", 1)]);
}

#[test]
fn later_open_episodes_fill_slots_that_earlier_ones_leave_idle() {
    // The first is being muxed, the second has one chunk left to hand out.
    let mut muxing = job(1, 1);
    muxing.tasks[0].kind = TaskKind::Mux;
    muxing.tasks[0].cost = 0;
    muxing.tasks[0].state = TaskState::Running;
    let mut state = State {
        hosts: vec![host("freya", 2), host("apollo", 2)],
        queues: vec![queue("house", 1, vec![muxing, job(2, 1), job(3, 9)])],
        ..State::default()
    };
    for host in &mut state.hosts {
        for source in 1..=3 {
            let key = format!("source-{source}");
            host.sources.insert(key, xdis_sched::SourceState::Indexed);
        }
    }
    let actions = plan(&state);
    assert_eq!(actions.len(), 4, "every slot is busy: {actions:?}");
    assert!(matches!(actions[0], Action::Assign { job: 2, .. }));
    let third = |a: &&Action| matches!(a, Action::Assign { job: 3, .. });
    assert_eq!(actions.iter().filter(third).count(), 3);
}

#[test]
fn whole_file_placements_rotate_and_an_absent_pinned_host_stays_pinned() {
    use xdis_sched::SourceState::Indexed;
    let mut jobs = vec![job(1, 2), job(2, 1), job(3, 1)];
    for job in &mut jobs {
        job.schedule = Schedule::Files;
    }
    let mut state = State {
        hosts: vec![host("freya", 3), host("apollo", 3)],
        queues: vec![queue("docs", 1, jobs)],
        next_file_host: 1,
        cutter: None,
    };
    for host in &mut state.hosts {
        for job in &state.queues[0].jobs {
            host.sources.insert(job.source_key.clone(), Indexed);
        }
    }
    assert_eq!(
        plan(&state),
        [
            assign("apollo", 1, 100),
            assign("apollo", 1, 101),
            assign("freya", 2, 200),
            assign("apollo", 3, 300)
        ]
    );
    state.queues[0].jobs[0].file_host = Some("offline".into());
    assert_eq!(
        plan(&state),
        [assign("apollo", 2, 200), assign("freya", 3, 300)]
    );
}

fn nth(state: &mut State, task: usize) -> &mut Task {
    &mut state.queues[0].jobs[0].tasks[task]
}

fn send_piece(host: &str, job: i64, task: i64) -> Action {
    Action::SendPiece {
        host: host.into(),
        job,
        task,
    }
}

/// G27.2: apollo takes pieces, freya cuts them from its index. Apollo gets one piece at a time,
/// up to one waiting per slot; a chunk with a piece goes only to the piece's host, once the piece
/// is checked; and the cutter indexes a source that a piece host wants, though it has no slots.
#[test]
fn piece_hosts_get_a_piece_ahead_per_slot_and_only_their_chunks() {
    use xdis_sched::{Piece, SourceState::*};
    let mut piecemeal = job(1, 6);
    piecemeal.pieces = true;
    let mut apollo = host("apollo", 2);
    apollo.pieces = true;
    let mut state = State {
        hosts: vec![host("freya", 1), apollo],
        queues: vec![queue("tv", 1, vec![piecemeal])],
        cutter: Some("freya".into()),
        ..State::default()
    };
    state.hosts[0].sources.insert("source-1".into(), Indexed);
    assert_eq!(
        plan(&state),
        [assign("freya", 1, 100), send_piece("apollo", 1, 101)]
    );
    let piece = |ready| {
        Some(Piece {
            host: "apollo".into(),
            ready,
        })
    };
    nth(&mut state, 0).state = TaskState::Running;
    nth(&mut state, 1).piece = piece(false);
    state.hosts[0].running_slots = 1;
    // Freya is busy, and apollo's piece is on its way: nothing until it is checked.
    assert_eq!(plan(&state), []);
    nth(&mut state, 1).piece = piece(true);
    assert_eq!(
        plan(&state),
        [assign("apollo", 1, 101), send_piece("apollo", 1, 102)]
    );
    // Freya is free again: chunk 102 is apollo's, so freya takes 103.
    state.hosts[0].running_slots = 0;
    nth(&mut state, 1).state = TaskState::Running;
    nth(&mut state, 2).piece = piece(false);
    state.hosts[1].running_slots = 1;
    assert_eq!(plan(&state), [assign("freya", 1, 103)]);
    // Two pieces wait on apollo, one per slot: no third.
    nth(&mut state, 2).piece = piece(true);
    nth(&mut state, 3).state = TaskState::Running;
    nth(&mut state, 4).piece = piece(true);
    state.hosts[0].running_slots = 1;
    state.hosts[1].running_slots = 2;
    assert_eq!(plan(&state), []);

    // A piece that failed its check: the job's chunks go as whole sources, staged as before.
    state.queues[0].jobs[0].pieces = false;
    for task in &mut state.queues[0].jobs[0].tasks {
        task.piece = None;
    }
    assert!(matches!(&plan(&state)[..], [Action::Stage { host, .. }] if host == "apollo"));

    // A cutter with no slots still indexes the source a piece host wants.
    state.queues[0].jobs[0].pieces = true;
    state.hosts[0].slots = 0;
    state.hosts[0].running_slots = 0;
    state.hosts[0].sources.insert("source-1".into(), Staged);
    assert_eq!(
        plan(&state),
        [Action::Index {
            host: "freya".into(),
            job: 1,
            source_key: "source-1".into()
        }]
    );
}

/// The pieces of a job that is held or in a paused queue stay on their host, but the open jobs
/// still get theirs there.
#[test]
fn a_held_jobs_pieces_do_not_keep_a_host_idle() {
    use xdis_sched::{Piece, SourceState::Indexed};
    let mut held = job(1, 2);
    held.status = JobStatus::Held;
    held.tasks[0].piece = Some(Piece {
        host: "apollo".into(),
        ready: true,
    });
    let mut open = job(2, 2);
    let mut apollo = host("apollo", 1);
    (held.pieces, open.pieces, apollo.pieces) = (true, true, true);
    let mut cutter = host("freya", 0);
    cutter.sources.insert("source-1".into(), Indexed);
    cutter.sources.insert("source-2".into(), Indexed);
    let mut state = State {
        hosts: vec![cutter, apollo],
        queues: vec![queue("docs", 1, vec![held]), queue("tv", 1, vec![open])],
        cutter: Some("freya".into()),
        ..State::default()
    };
    assert_eq!(plan(&state), [send_piece("apollo", 2, 200)]);
    // Apollo has that chunk of the source for another job: the next one goes first.
    let mut taken = state.clone();
    let first = &mut taken.queues[1].jobs[0].tasks[0];
    first.piece_taken.insert("apollo".into());
    assert_eq!(plan(&taken), [send_piece("apollo", 2, 201)]);
    let earlier = &mut state.queues[0];
    (earlier.paused, earlier.jobs[0].status) = (true, JobStatus::Open);
    assert_eq!(plan(&state), [send_piece("apollo", 2, 200)]);
    // Work ahead of its turn does not add to them.
    state.queues[1].jobs[0].status = JobStatus::Queued;
    assert_eq!(plan(&state), []);
}

/// G13.4: a host on its way out gets no chunk, finishes the mux of a job whose results it holds,
/// and does not keep a chunk whose piece waits there. Neither does a host without slots.
#[test]
fn a_leaving_host_finishes_its_muxes_and_takes_no_chunks() {
    use xdis_sched::{Piece, SourceState::Indexed};
    let mut collected = job(1, 0);
    let mut mux = task(100, TaskKind::Mux);
    mux.on_host = Some("apollo".into());
    collected.tasks.push(mux);
    let mut open = job(2, 1);
    open.tasks[0].piece = Some(Piece {
        host: "apollo".into(),
        ready: true,
    });
    let mut state = State {
        hosts: vec![host("apollo", 2), host("freya", 2)],
        queues: vec![queue("tv", 1, vec![collected, open])],
        ..State::default()
    };
    for host in &mut state.hosts {
        host.sources.insert("source-1".into(), Indexed);
        host.sources.insert("source-2".into(), Indexed);
    }
    assert_eq!(
        plan(&state),
        [assign("apollo", 1, 100), assign("apollo", 2, 200)]
    );
    state.hosts[0].leaving = true;
    assert_eq!(
        plan(&state),
        [assign("apollo", 1, 100), assign("freya", 2, 200)]
    );
    state.hosts[0].leaving = false;
    state.hosts[0].slots = 0;
    assert_eq!(plan(&state), [assign("freya", 2, 200)]);
}

#[test]
fn retry_reconciles_disconnects_and_respects_attempts_and_capabilities() {
    use FailureClass::*;
    use xdis_sched::SourceState::Indexed;
    assert_eq!(retry(Outcome::LostSession, 5), Retry::ReconcileLease);
    assert_eq!(retry(Outcome::AdmissionRefused, 5), Retry::WaitForCapacity);
    assert_eq!(retry(Outcome::Failed(Capability), 0), Retry::ExcludeHost);
    assert_eq!(
        retry(Outcome::Failed(Transient), 3),
        Retry::After(Duration::from_secs(20))
    );
    assert_eq!(retry(Outcome::Failed(Transient), 5), Retry::Fail);
    assert_eq!(
        retry(Outcome::Failed(Deterministic), 1),
        Retry::After(Duration::ZERO)
    );
    assert_eq!(retry(Outcome::Failed(Deterministic), 2), Retry::Fail);
    let mut job = job(1, 1);
    job.tasks[0].failed_on = Some("freya".into());
    let mut state = State {
        hosts: vec![host("freya", 3), host("apollo", 3)],
        queues: vec![queue("docs", 1, vec![job])],
        ..State::default()
    };
    for host in &mut state.hosts {
        host.sources.insert("source-1".into(), Indexed);
    }
    assert_eq!(plan(&state), [assign("apollo", 1, 100)]);
    state.queues[0].jobs[0].tasks[0]
        .excluded_hosts
        .insert("apollo".into());
    assert_eq!(plan(&state), [assign("freya", 1, 100)]);
    let job = &mut state.queues[0].jobs[0];
    job.status = JobStatus::Stopped;
    job.tasks[0].state = TaskState::Leased;
    job.tasks[0].lease_host = Some("freya".into());
    assert_eq!(
        plan(&state),
        [Action::Cancel {
            host: "freya".into(),
            job: 1,
            task: 100
        }]
    );
}

/// One queue with one job of 100-frame chunks. Freya encodes one in 10 seconds, apollo in 100.
fn uneven(chunks: i64) -> State {
    let mut job = job(1, chunks);
    for task in &mut job.tasks {
        task.frames = 100;
    }
    job.fps = BTreeMap::from([("freya".into(), 10.0), ("apollo".into(), 1.0)]);
    job.source_bytes = 1000;
    State {
        hosts: vec![host("apollo", 1), host("freya", 1)],
        queues: vec![queue("tv", 1, vec![job])],
        ..State::default()
    }
}

/// G25.2: a slow host leaves the last chunks to a fast one that is done with them sooner.
#[test]
fn the_last_chunks_do_not_go_to_a_slow_host() {
    let mut state = uneven(6);
    for host in &mut state.hosts {
        host.sources.insert("source-1".into(), SourceState::Indexed);
        host.sources.insert("source-2".into(), SourceState::Indexed);
    }
    let freya = |state: &mut State, left: f64| {
        state.hosts[1].running_slots = 1;
        state.hosts[1].busy = vec![left];
    };
    freya(&mut state, 5.0);
    // Freya would take 5 + 6 x 10 seconds for all, and apollo 100 for one.
    assert_eq!(plan(&state), []);
    assert_eq!(
        idle(&state, &state.hosts[0]).as_deref(),
        Some("the other machines finish what is left sooner")
    );
    freya(&mut state, 50.0);
    assert_eq!(plan(&state), [assign("apollo", 1, 100)]);
    freya(&mut state, 5.0);
    // With more to do, apollo helps.
    let mut longer = state.clone();
    longer.queues[0].jobs = uneven(9).queues.remove(0).jobs;
    assert_eq!(plan(&longer), [assign("apollo", 1, 100)]);
    // So it does while another episode waits for its turn.
    let mut more = state.clone();
    let mut next = job(2, 1);
    next.status = JobStatus::Queued;
    more.queues[0].jobs.push(next);
    assert_eq!(plan(&more), [assign("apollo", 1, 100)]);
    // Nobody waits for a host that may not take the chunk, or whose speed is not known.
    let mut alone = state.clone();
    alone.hosts[1].accepting = false;
    assert_eq!(plan(&alone), [assign("apollo", 1, 100)]);
    state.queues[0].jobs[0].fps.remove("freya");
    assert_eq!(plan(&state), [assign("apollo", 1, 100)]);
}

/// G25.1: a source is copied only where a chunk of it will be done before the others did them all.
#[test]
fn a_source_goes_only_where_it_helps() {
    let stage = |host: &str| Action::Stage {
        host: host.into(),
        job: 1,
        source_key: "source-1".into(),
        for_encode: true,
    };
    let mut state = uneven(6);
    for host in &mut state.hosts {
        host.copy_rate = Some(100.0);
    }
    // Freya has it all done after 10 + 60 seconds, and apollo one after 110.
    assert_eq!(plan(&state), [stage("freya")]);
    // An earlier episode keeps freya busy for longer.
    let mut season = state.clone();
    let mut second = uneven(20).queues.remove(0).jobs.remove(0);
    second.id = 9;
    second.source_key = "source-9".into();
    season.queues[0].jobs.insert(0, second);
    for host in &mut season.hosts {
        host.sources.insert("source-9".into(), SourceState::Staged);
    }
    assert!(plan(&season).contains(&stage("apollo")));
    // A fast link does not help a slow machine, nor a fast machine a slow link.
    state.queues[0].jobs = uneven(20).queues.remove(0).jobs;
    assert_eq!(plan(&state), [stage("apollo"), stage("freya")]);
    state.hosts[0].copy_rate = Some(2.0);
    assert_eq!(plan(&state), [stage("freya")]);
    // Without a measured speed everyone gets it.
    state.hosts[0].copy_rate = None;
    assert_eq!(plan(&state), [stage("apollo"), stage("freya")]);
}

struct Rng(u64);
impl Rng {
    fn below(&mut self, max: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1);
        (self.0 >> 32) % max
    }
}

#[derive(Clone, Copy)]
struct Flight {
    queue: usize,
    job: i64,
    task: i64,
    host: usize,
    end: u64,
    memory: u64,
}

fn find_task(state: &mut State, flight: Flight) -> &mut Task {
    state.queues[flight.queue]
        .jobs
        .iter_mut()
        .find(|job| job.id == flight.job)
        .unwrap()
        .tasks
        .iter_mut()
        .find(|task| task.id == flight.task)
        .unwrap()
}

#[test]
fn simulated_fleets_settle_with_no_double_assignments_or_oversubscription() {
    use xdis_sched::SourceState::*;
    for seed in 0..2048 {
        let mut random = Rng(seed);
        let mut state = State {
            hosts: vec![
                host("freya", 1 + random.below(3) as u16),
                host("apollo", 1 + random.below(3) as u16),
                host("windows", 1 + random.below(3) as u16),
            ],
            queues: vec![
                queue(
                    "docs",
                    3,
                    vec![
                        job(1, 1 + random.below(5) as i64),
                        job(2, 1 + random.below(5) as i64),
                    ],
                ),
                queue(
                    "tv",
                    1,
                    vec![
                        job(3, 1 + random.below(5) as i64),
                        job(4, 1 + random.below(5) as i64),
                    ],
                ),
            ],
            ..State::default()
        };
        let mut running = BTreeMap::<i64, Flight>::new();
        let mut attempts = BTreeMap::<i64, u32>::new();
        let mut cooldown = BTreeMap::<i64, u64>::new();
        let mut starts = Vec::<(usize, u64, u64)>::new();
        for tick in 0..250 {
            starts.retain(|(_, at, _)| tick - at < 6);
            for (index, host) in state.hosts.iter_mut().enumerate() {
                host.memory.free_mib = Some(6200 + random.below(8000));
                host.memory.recent_mib = starts
                    .iter()
                    .filter(|(h, _, _)| *h == index)
                    .map(|(_, _, memory)| memory)
                    .sum();
            }
            running.retain(|id, flight| {
                let queue = &mut state.queues[flight.queue];
                queue.served_slot_ms += 1000;
                if flight.end > tick {
                    return true;
                }
                state.hosts[flight.host].running_slots -= 1;
                let task = find_task(&mut state, *flight);
                if random.below(3) == 0 {
                    let attempt = attempts.entry(*id).or_default();
                    *attempt += 1;
                    match retry(Outcome::Failed(FailureClass::Transient), *attempt) {
                        Retry::After(delay) => {
                            task.state = TaskState::Planned;
                            cooldown.insert(*id, tick + delay.as_secs());
                        }
                        Retry::Fail => task.state = TaskState::Failed,
                        other => panic!("unexpected retry {other:?}"),
                    }
                } else {
                    task.state = TaskState::Verified;
                }
                false
            });
            for queue in &mut state.queues {
                for job in &mut queue.jobs {
                    for task in &mut job.tasks {
                        task.ready = cooldown.get(&task.id).is_none_or(|at| *at <= tick);
                    }
                    if job
                        .tasks
                        .iter()
                        .all(|task| matches!(task.state, TaskState::Verified | TaskState::Failed))
                    {
                        job.status = JobStatus::Held;
                    }
                }
            }
            if state
                .queues
                .iter()
                .flat_map(|queue| &queue.jobs)
                .all(|job| job.status == JobStatus::Held)
            {
                break;
            }
            let mut staging = BTreeMap::new();
            for action in plan(&state) {
                match action {
                    Action::Assign { host, job, task } => {
                        let hi = state.hosts.iter().position(|h| h.name == host).unwrap();
                        let qi = state
                            .queues
                            .iter()
                            .position(|q| q.jobs.iter().any(|j| j.id == job))
                            .unwrap();
                        let memory = 1600;
                        let flight = Flight {
                            queue: qi,
                            job,
                            task,
                            host: hi,
                            end: tick + 1 + random.below(7),
                            memory,
                        };
                        for earlier in state.queues[qi]
                            .jobs
                            .iter()
                            .take_while(|entry| entry.id != job)
                        {
                            let can_run = earlier.status == JobStatus::Open
                                && state.hosts[hi].sources.get(&earlier.source_key)
                                    == Some(&Indexed)
                                && earlier
                                    .tasks
                                    .iter()
                                    .any(|task| task.ready && task.state == TaskState::Planned);
                            assert!(
                                !can_run,
                                "seed {seed}: job {job} passed runnable job {}",
                                earlier.id
                            );
                        }
                        let host = &mut state.hosts[hi];
                        assert!(host.memory.allows(flight.memory));
                        assert_eq!(host.sources.get(&format!("source-{job}")), Some(&Indexed));
                        assert!(host.running_slots < host.slots);
                        host.running_slots += 1;
                        host.memory.recent_mib += flight.memory;
                        let row = find_task(&mut state, flight);
                        assert_eq!(row.state, TaskState::Planned);
                        assert!(row.ready);
                        row.state = TaskState::Running;
                        assert!(running.insert(task, flight).is_none());
                        starts.push((hi, tick, flight.memory));
                    }
                    Action::Stage {
                        host, source_key, ..
                    } => {
                        let files = staging.entry(host.clone()).or_insert(0);
                        *files += 1;
                        assert!(*files <= xdis_sched::STAGE_BATCH);
                        let host = state.hosts.iter_mut().find(|h| h.name == host).unwrap();
                        assert!(host.sources.insert(source_key, Staged).is_none());
                    }
                    Action::Index {
                        host, source_key, ..
                    } => {
                        let host = state.hosts.iter_mut().find(|h| h.name == host).unwrap();
                        assert_eq!(host.sources.insert(source_key, Indexed), Some(Staged));
                    }
                    Action::Cancel { .. } => panic!("no job was stopped"),
                    Action::SendPiece { .. } => panic!("no host takes pieces"),
                }
            }
        }
        assert!(running.is_empty(), "seed {seed}");
        assert!(
            state
                .queues
                .iter()
                .flat_map(|q| &q.jobs)
                .flat_map(|j| &j.tasks)
                .all(|t| matches!(t.state, TaskState::Verified | TaskState::Failed)),
            "seed {seed}"
        );
    }
}

#[test]
fn weighted_slot_time_converges_over_an_hour_of_contention() {
    let mut state = State {
        hosts: vec![host("freya", 2), host("apollo", 1), host("windows", 2)],
        queues: vec![
            queue("docs", 3, vec![job(1, 5)]),
            queue("tv", 1, vec![job(2, 5)]),
        ],
        ..State::default()
    };
    for host in &mut state.hosts {
        host.sources = BTreeMap::from([
            ("source-1".into(), xdis_sched::SourceState::Indexed),
            ("source-2".into(), xdis_sched::SourceState::Indexed),
        ]);
    }
    let mut running = Vec::<Flight>::new();
    let mut random = Rng(71);
    for tick in 0..3600 {
        running.retain(|flight| {
            state.queues[flight.queue].served_slot_ms += 1000;
            if flight.end > tick {
                return true;
            }
            state.hosts[flight.host].running_slots -= 1;
            find_task(&mut state, *flight).state = TaskState::Planned;
            false
        });
        for action in plan(&state) {
            let Action::Assign { host, job, task } = action else {
                panic!("unexpected preparation");
            };
            let idx = state.hosts.iter().position(|h| h.name == host).unwrap();
            let flight = Flight {
                host: idx,
                queue: (job - 1) as usize,
                job,
                task,
                memory: 1600,
                end: tick + 3 + random.below(18),
            };
            state.hosts[idx].running_slots += 1;
            find_task(&mut state, flight).state = TaskState::Running;
            running.push(flight);
        }
        assert_eq!(running.len(), 5);
    }
    let ratio = state.queues[0].served_slot_ms as f64 / state.queues[1].served_slot_ms as f64;
    assert!((2.7..=3.3).contains(&ratio), "slot time ratio was {ratio}");
}

#[test]
fn a_failed_index_does_not_hold_the_indexing_turn() {
    use xdis_sched::SourceState::*;
    let index = |host: &str, source: i64| Action::Index {
        host: host.into(),
        job: source,
        source_key: format!("source-{source}"),
    };
    // "rome" comes first in queue order, and its source failed to index on every host.
    let mut state = State {
        hosts: vec![host("freya", 2), host("apollo", 2)],
        queues: vec![
            queue("rome", 1, vec![job(1, 2)]),
            queue("tv", 1, vec![job(2, 2)]),
        ],
        ..State::default()
    };
    for host in &mut state.hosts {
        host.sources.insert("source-1".into(), IndexFailed);
        host.sources.insert("source-2".into(), Staged);
    }
    assert_eq!(plan(&state), [index("freya", 2)]);
    // Where it failed on one host only, another host still reads it.
    state.hosts[1].sources.insert("source-1".into(), Staged);
    assert_eq!(plan(&state), [index("apollo", 1), index("freya", 2)]);
}

#[test]
fn a_free_slot_has_a_reason() {
    let mut state = State {
        hosts: vec![host("freya", 2)],
        queues: vec![queue("tv", 1, vec![job(1, 1)])],
        ..State::default()
    };
    let why = |state: &State| idle(state, &state.hosts[0]);
    let source = |state: &mut State, now| {
        state.hosts[0].sources.insert("source-1".into(), now);
    };
    assert_eq!(why(&state).as_deref(), Some("waiting for the source"));
    source(&mut state, SourceState::Indexing);
    assert_eq!(why(&state).as_deref(), Some("indexing the source"));
    source(&mut state, SourceState::Indexed);
    assert_eq!(why(&state), None);
    state.hosts[0].memory.free_mib = Some(4096);
    assert_eq!(
        why(&state).as_deref(),
        Some("not enough memory: 4.0 GiB free, a chunk needs 1.6 GiB, and 3.4 GiB stays free")
    );
    state.hosts[0].tools.clear();
    assert_eq!(why(&state).as_deref(), Some("it has no ffmpeg/base"));
    state.queues[0].policy.hosts = Some(vec!["apollo".into()]);
    assert_eq!(
        why(&state).as_deref(),
        Some("the work left is for other machines")
    );
    state.queues[0].paused = true;
    assert_eq!(
        why(&state).as_deref(),
        Some("the queues with work are paused")
    );
    state.queues[0].jobs.clear();
    assert_eq!(why(&state).as_deref(), Some("no work left"));
    state.hosts[0].running_slots = 2;
    assert_eq!(why(&state), None);
}
