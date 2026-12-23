//! Run one locally scheduled attempt in a peer's durable xq queue.

use std::io::BufReader;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use crate::ledger::{Delegation, Job, NewJob, State};
use crate::logs::{self, LogWriter};
use crate::proto::{self, DelegationAction, Request, Response};
use crate::queue::{Connection, Queue};
use crate::spec::Spec;

pub(crate) enum Event {
    Control(DelegationAction),
    End(Result<Box<Job>, String>),
}

enum Submission {
    Accepted(i64),
    Rejected(String),
}

impl Delegation {
    pub(crate) fn new(peer: String) -> Result<Self, String> {
        let mut key = [0; 16];
        getrandom::fill(&mut key).map_err(|error| format!("allocate delegation key: {error}"))?;
        Ok(Self {
            peer,
            key: key.iter().map(|byte| format!("{byte:02x}")).collect(),
        })
    }
}

pub(crate) fn job_for_peer(job: &Job) -> NewJob {
    NewJob {
        group: job.group.clone(),
        label: job.label.clone(),
        shell: job.shell,
        argv: job.argv.clone(),
        cwd: job.cwd.clone(),
        env: job
            .env
            .iter()
            .filter_map(|(name, value)| {
                Some((
                    name.strip_prefix(crate::remote::PASS.as_bytes())?.to_vec(),
                    value.clone(),
                ))
            })
            .collect(),
        priority: job.priority,
        immediate: job.immediate,
        timeout_ms: job.timeout_ms,
        // When it may start was settled here; and ids mean other jobs there.
        spec: Spec {
            after: Vec::new(),
            after_exit: Vec::new(),
            when: Vec::new(),
            window: None,
            window_stop: false,
            timer: None,
            batch: None,
            task: None,
            ..job.spec.clone()
        },
        ..NewJob::default()
    }
}

/// Wait until the peer confirms cancellation or that the job already ended.
pub(crate) fn cancel(remote: &Delegation) -> Option<Job> {
    let queue = Queue::Peer(remote.peer.clone());
    loop {
        if let Ok(job) = control(&queue, remote, DelegationAction::Cancel)
            && job.as_ref().is_none_or(|job| job.state.finished())
        {
            return job;
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

pub(crate) fn run(
    remote: &Delegation,
    job: NewJob,
    path: std::path::PathBuf,
    log_rules: logs::Rules,
    events: Receiver<Event>,
    notify: Sender<Event>,
) -> Result<Job, String> {
    let queue = Queue::Peer(remote.peer.clone());
    // Failure before this handshake cannot have submitted an attempt.
    let connection = queue.connect().map_err(|(message, _)| message)?;
    let id = match submit(connection, remote, job) {
        Ok(Submission::Accepted(id)) => id,
        Ok(Submission::Rejected(message)) => return Err(message),
        Err(error) => {
            cancel(remote);
            return Err(error);
        }
    };
    let result = (|| {
        let mut initial = DelegationAction::Run;
        while let Ok(Event::Control(action)) = events.try_recv() {
            if !matches!(initial, DelegationAction::Cancel) {
                initial = action;
            }
        }
        control(&queue, remote, initial)?;
        let mut cancelling = matches!(initial, DelegationAction::Cancel);

        let peer = remote.peer.clone();
        std::thread::Builder::new()
            .name(format!("xq-follow-{id}"))
            .spawn(move || {
                let _ = notify.send(Event::End(follow(peer, id, &path, &log_rules)));
            })
            .map_err(|error| format!("start remote log follower: {error}"))?;

        loop {
            match events.recv().map_err(|error| error.to_string())? {
                Event::Control(action) if !cancelling => {
                    control(&queue, remote, action)?;
                    cancelling = matches!(action, DelegationAction::Cancel);
                }
                Event::Control(_) => {}
                Event::End(result) => return result.map(|job| *job),
            }
        }
    })();
    if let Err(error) = &result
        && let Some(finished) = cancel(remote)
        && finished.state == State::Succeeded
    {
        // A missing reply can hide success. The log may end before the job did.
        eprintln!(
            "xq: job succeeded on {} after a queue error: {error}",
            remote.peer
        );
        return Ok(finished);
    }
    result
}

fn submit(mut stream: Connection, remote: &Delegation, job: NewJob) -> Result<Submission, String> {
    let request = Request::Delegate {
        key: remote.key.clone(),
        job: Box::new(job),
    };
    proto::send(&mut stream, &request).map_err(|error| error.to_string())?;
    match proto::receive(&mut stream).map_err(|error| error.to_string())? {
        Response::Submitted { ids } if ids.len() == 1 => Ok(Submission::Accepted(ids[0])),
        Response::Submitted { .. } => Ok(Submission::Rejected(
            "the remote queue cancelled the delegation".into(),
        )),
        Response::Error { message, .. } => Ok(Submission::Rejected(message)),
        _ => Err("unexpected submission reply from the peer queue".into()),
    }
}

fn control(
    queue: &Queue,
    remote: &Delegation,
    action: DelegationAction,
) -> Result<Option<Job>, String> {
    let request = Request::Delegation {
        key: remote.key.clone(),
        action,
    };
    match crate::ask(queue, &request).map_err(|(message, _)| message)? {
        Response::Jobs { mut jobs } => Ok(jobs.pop()),
        _ => Err("unexpected control reply from the peer queue".into()),
    }
}

fn follow(peer: String, id: i64, path: &Path, rules: &logs::Rules) -> Result<Box<Job>, String> {
    let mut stream = Queue::Peer(peer)
        .connect()
        .map_err(|(message, _)| message)?;
    proto::send(
        &mut stream,
        &Request::Log {
            reference: id.to_string(),
            follow: true,
            lines: None,
        },
    )
    .map_err(|error| error.to_string())?;
    let mut stream = BufReader::new(stream);
    let mut log = LogWriter::open(path, rules).map_err(|error| error.to_string())?;
    loop {
        match proto::receive_line(&mut stream).map_err(|error| error.to_string())? {
            Response::LogStart { .. } | Response::LogState { .. } => {}
            Response::LogData { bytes } => log.write(&bytes).map_err(|error| error.to_string())?,
            Response::LogEnd { job, .. } => return Ok(job),
            Response::Error { message, .. } => return Err(message),
            _ => return Err("unexpected log reply from the peer queue".into()),
        }
    }
}
