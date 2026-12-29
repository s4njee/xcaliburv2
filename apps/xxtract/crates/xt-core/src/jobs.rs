//! Non-blocking job controls shared by the GUI and scripted tests.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread;
use std::time::Duration;
use xc_core::{
    Result,
    error::{Error, ErrorKind, ErrorReport},
    job::{Engine, JobControl, JobHandle, JobId, JobResult, Request, Status},
    progress::Event,
    questions::{Answer, Question, QuestionId, Secret},
};

pub use crate::job_view::{JobView, LogLine, LogTag, ProgressCounts, warning_text};

pub enum JobUpdate {
    Event(Event),
    Answered(QuestionId),
    EventsDropped(u64),
    Finished(Box<JobResult>),
}

pub trait JobRunner {
    fn start(&mut self, request: Request) -> Result<JobId>;
    fn start_with_password(&mut self, _request: Request, _password: Secret) -> Result<JobId> {
        Err(Error::invalid_request(
            "this job runner cannot accept a password",
        ))
    }
    fn drain(&mut self, id: JobId) -> Vec<JobUpdate>;
    fn answer(&mut self, id: JobId, question: QuestionId, answer: Answer) -> Result<()>;
    fn cancel(&mut self, id: JobId) -> Result<()>;
}

struct Running {
    control: JobControl,
    updates: Receiver<JobUpdate>,
    answered: Vec<QuestionId>,
}

// XC's event stream sheds entry events when its receiver falls behind. Start
// reading it on a worker, independent of window presentation and UI polling.
// Bound both the relay backlog and how much one foreground poll can apply.
const RELAY_BACKLOG: usize = 4_096;
const UPDATE_BATCH: usize = 1_024;

fn relay_events(handle: JobHandle, send: SyncSender<JobUpdate>) {
    while let Some(event) = handle.events().recv() {
        if send.send(JobUpdate::Event(event)).is_err() {
            handle.cancel();
            return;
        }
    }
    let dropped = handle.events().dropped();
    if dropped != 0 && send.send(JobUpdate::EventsDropped(dropped)).is_err() {
        return;
    }
    let _ = send.send(JobUpdate::Finished(Box::new(handle.wait())));
}

#[derive(Default)]
pub struct XcRunner {
    engine: Engine,
    jobs: HashMap<JobId, Running>,
}

impl XcRunner {
    fn relay(&mut self, handle: JobHandle) -> Result<JobId> {
        let id = handle.id();
        let control = handle.control();
        let (send, updates) = mpsc::sync_channel(RELAY_BACKLOG);
        if let Err(error) = thread::Builder::new()
            .name(format!("xxtract-events-{}", id.0))
            .spawn(move || relay_events(handle, send))
        {
            control.cancel();
            return Err(error.into());
        }
        self.jobs.insert(
            id,
            Running {
                control,
                updates,
                answered: Vec::new(),
            },
        );
        Ok(id)
    }
}

impl JobRunner for XcRunner {
    fn start(&mut self, request: Request) -> Result<JobId> {
        self.relay(self.engine.start(request)?)
    }

    fn start_with_password(&mut self, request: Request, password: Secret) -> Result<JobId> {
        self.relay(
            self.engine
                .start_with_password(request, password, Default::default())?,
        )
    }

    fn drain(&mut self, id: JobId) -> Vec<JobUpdate> {
        let Some(job) = self.jobs.get_mut(&id) else {
            return Vec::new();
        };
        // Only a question already shown can be answered. Clear it before
        // consuming later events so they cannot overtake that answer.
        let mut updates: Vec<_> = job.answered.drain(..).map(JobUpdate::Answered).collect();
        for _ in 0..UPDATE_BATCH {
            match job.updates.try_recv() {
                Ok(update @ JobUpdate::Finished(_)) => {
                    updates.push(update);
                    self.jobs.remove(&id);
                    break;
                }
                Ok(update) => updates.push(update),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    job.control.cancel();
                    let error = Error::new(ErrorKind::Other, "the archive event relay stopped");
                    updates.push(JobUpdate::Finished(Box::new(JobResult {
                        status: Status::Failed,
                        outcome: None,
                        error: Some(ErrorReport::from(&error)),
                        entries: 0,
                        bytes_in: 0,
                        bytes_out: 0,
                        ratio: None,
                        duration: Duration::ZERO,
                        written: Vec::new(),
                        skipped: Vec::new(),
                        failed: Vec::new(),
                        warnings: Vec::new(),
                        limitations: Vec::new(),
                    })));
                    self.jobs.remove(&id);
                    break;
                }
            }
        }
        updates
    }

    fn answer(&mut self, id: JobId, question: QuestionId, answer: Answer) -> Result<()> {
        let job = self.jobs.get_mut(&id).ok_or_else(|| unknown_job(id))?;
        job.control.answer(question, answer)?;
        job.answered.push(question);
        Ok(())
    }

    fn cancel(&mut self, id: JobId) -> Result<()> {
        let job = self.jobs.get(&id).ok_or_else(|| unknown_job(id))?;
        job.control.cancel();
        Ok(())
    }
}

impl Drop for XcRunner {
    fn drop(&mut self) {
        for job in self.jobs.values() {
            job.control.cancel();
        }
    }
}

fn unknown_job(id: JobId) -> Error {
    Error::invalid_request(format!("job {} is not active", id.0))
}

type AcceptsAnswer = fn(&Answer) -> bool;

/// One step of a test script. Sensitive answers are accepted as values and never retained.
pub enum FakeStep {
    Event(Event),
    /// End the current drain so a test can observe the in-progress view.
    Yield,
    Question {
        question: Question,
        accepts: AcceptsAnswer,
    },
}

pub struct FakeScript {
    pub steps: Vec<FakeStep>,
    pub result: JobResult,
    pub cancelled: JobResult,
}

struct FakeJob {
    steps: VecDeque<FakeStep>,
    result: JobResult,
    cancelled: JobResult,
    awaiting: Option<(QuestionId, AcceptsAnswer)>,
    answered: Option<QuestionId>,
}

#[derive(Default)]
pub struct FakeRunner {
    next_id: u64,
    scripts: VecDeque<FakeScript>,
    jobs: HashMap<JobId, FakeJob>,
    pub requests: Vec<Request>,
}

impl FakeRunner {
    pub fn enqueue(&mut self, script: FakeScript) {
        self.scripts.push_back(script);
    }
}

impl JobRunner for FakeRunner {
    fn start(&mut self, request: Request) -> Result<JobId> {
        let script = self
            .scripts
            .pop_front()
            .ok_or_else(|| Error::invalid_request("no test script queued"))?;
        self.next_id += 1;
        let id = JobId(self.next_id);
        self.requests.push(request);
        self.jobs.insert(
            id,
            FakeJob {
                steps: script.steps.into(),
                result: script.result,
                cancelled: script.cancelled,
                awaiting: None,
                answered: None,
            },
        );
        Ok(id)
    }

    fn drain(&mut self, id: JobId) -> Vec<JobUpdate> {
        let Some(job) = self.jobs.get_mut(&id) else {
            return Vec::new();
        };
        let mut updates = Vec::new();
        if let Some(answered) = job.answered.take() {
            updates.push(JobUpdate::Answered(answered));
        }
        while job.awaiting.is_none() {
            match job.steps.pop_front() {
                Some(FakeStep::Event(event)) => updates.push(JobUpdate::Event(event)),
                Some(FakeStep::Yield) => break,
                Some(FakeStep::Question { question, accepts }) => {
                    job.awaiting = Some((question.id, accepts));
                    updates.push(JobUpdate::Event(Event::Question(question)));
                }
                None => {
                    let job = self.jobs.remove(&id).expect("draining an active fake job");
                    updates.push(JobUpdate::Finished(Box::new(job.result)));
                    break;
                }
            }
        }
        updates
    }

    fn answer(&mut self, id: JobId, question: QuestionId, answer: Answer) -> Result<()> {
        let job = self.jobs.get_mut(&id).ok_or_else(|| unknown_job(id))?;
        match job.awaiting {
            Some((waiting, accepts)) if waiting == question && accepts(&answer) => {
                job.awaiting = None;
                job.answered = Some(question);
                Ok(())
            }
            _ => Err(Error::invalid_request(
                "answer does not match the pending test question",
            )),
        }
    }

    fn cancel(&mut self, id: JobId) -> Result<()> {
        let job = self.jobs.get_mut(&id).ok_or_else(|| unknown_job(id))?;
        job.steps.clear();
        job.awaiting = None;
        job.result = job.cancelled.clone();
        Ok(())
    }
}
