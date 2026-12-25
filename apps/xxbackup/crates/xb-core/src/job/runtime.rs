use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak, mpsc};
use std::thread;
use std::time::Duration;
use xc_core::cancel::{self, CancelToken};

/// Start a validated operation on its own thread. The operation supplies the
/// work, so the job protocol can also be exercised without a repository.
pub fn start(
    request: Request,
    work: impl FnOnce(Request, &mut JobContext) -> Result<()> + Send + 'static,
) -> Result<JobHandle> {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    request.validate()?;
    let id = JobId(NEXT_ID.fetch_add(1, Ordering::Relaxed));
    let control = Arc::new(Control::default());
    let events = Arc::new(Stream::default());
    let mut job = JobContext {
        sender: Sender(events.clone()),
        control: Arc::downgrade(&control),
        token: control.token.clone(),
        next_question: 1,
        result: JobResult::empty(),
    };
    let thread = thread::Builder::new()
        .name(format!("xb-job-{}", id.0))
        .spawn(move || {
            let outcome = cancel::scope(&job.token.clone(), || {
                job.check_cancelled()?;
                work(request, &mut job)?;
                // Publication is irrevocable. A late cancel must not hide a committed snapshot.
                if job.result.snapshot.is_none() {
                    job.check_cancelled()?;
                }
                Ok(())
            });
            match outcome {
                Ok(()) => job.sender.send(Event::Finished(job.result.summary)),
                Err(error) => job.result.fail(error),
            }
            job.result
        })?;
    Ok(JobHandle {
        id,
        events: Receiver(events),
        control: JobControl(control),
        thread,
    })
}

impl JobResult {
    fn empty() -> Self {
        Self {
            status: Status::Succeeded,
            summary: Summary {
                entries: 0,
                input: 0,
                output: 0,
            },
            failed_entries: 0,
            warnings: Vec::new(),
            snapshot: None,
            error: None,
        }
    }

    fn fail(&mut self, error: Error) {
        self.status = if error.is_cancelled() {
            Status::Cancelled
        } else {
            Status::Failed
        };
        self.error = Some(ErrorReport::from(&error));
    }
}

/// The worker side. One caller owns the cumulative counters and serializes questions.
pub struct JobContext {
    sender: Sender,
    control: Weak<Control>,
    token: CancelToken,
    next_question: u64,
    result: JobResult,
}

impl JobContext {
    /// Call between bounded units of work. Nested xc operations share this token.
    pub fn check_cancelled(&self) -> Result<()> {
        if self.token.is_cancelled() {
            return Err(cancelled());
        }
        Ok(())
    }

    pub fn mark_partial(&mut self) {
        self.result.status = Status::Partial;
    }

    /// Report progress. Only the runtime may publish questions and completion.
    pub fn emit(&mut self, event: Event) -> Result<()> {
        // What a job leaves behind is worth knowing even when it is cancelled.
        if !matches!(event, Event::SnapshotCommitted { .. } | Event::Warning(_)) {
            self.check_cancelled()?;
        }
        let summary = &mut self.result.summary;
        match &event {
            Event::Question(_) | Event::Finished(_) => {
                return Err(Error::invalid_request("reserved job event"));
            }
            Event::Bytes { input, output } => {
                summary.input = *input;
                summary.output = *output;
            }
            Event::EntryFinished {
                outcome,
                entries_done,
                ..
            } => {
                summary.entries = *entries_done;
                if *outcome == EntryOutcome::Failed {
                    self.result.failed_entries += 1;
                    self.result.status = Status::Partial;
                }
            }
            Event::Warning(warning) => self.result.warnings.push(warning.clone()),
            Event::SnapshotCommitted { snapshot } => self.result.snapshot = Some(snapshot.clone()),
            _ => {}
        }
        self.sender.send(event);
        Ok(())
    }

    /// Wait only for an explicit decision. Dropping the last control or
    /// cancelling disconnects the pending reply and immediately wakes us.
    pub fn ask(&mut self, kind: QuestionKind) -> Result<Answer> {
        let id = QuestionId(self.next_question);
        self.next_question += 1;
        let question = Question { id, kind };
        let (reply, answer) = mpsc::channel();
        {
            let control = self.control.upgrade().ok_or_else(cancelled)?;
            let mut pending = control.pending.lock().unwrap();
            self.check_cancelled()?;
            *pending = Some((question.clone(), reply));
            self.sender.send(Event::Question(question));
        }
        let answer = answer.recv().map_err(|_| cancelled())?;
        self.check_cancelled()?;
        if matches!(
            answer,
            Answer::Conflict {
                resolution: Resolution::Cancel,
                ..
            }
        ) {
            self.token.cancel();
            return Err(cancelled());
        }
        Ok(answer)
    }
}

fn cancelled() -> Error {
    Error::new(ErrorKind::Cancelled, "job cancelled")
}

#[derive(Default)]
struct Control {
    token: CancelToken,
    pending: Mutex<Option<(Question, mpsc::Sender<Answer>)>>,
}

/// A cloneable control for a UI or cancellation thread.
#[derive(Clone)]
pub struct JobControl(Arc<Control>);

impl JobControl {
    pub fn cancel(&self) {
        let mut pending = self.0.pending.lock().unwrap();
        self.0.token.cancel();
        pending.take();
    }

    /// Invalid, stale and duplicate answers never consume a pending question.
    pub fn answer(&self, id: QuestionId, answer: Answer) -> Result<()> {
        let mut pending = self.0.pending.lock().unwrap();
        let Some((question, _)) = pending.as_ref() else {
            return Err(Error::invalid_request("no pending question"));
        };
        if question.id != id || !answer.fits(&question.kind) {
            return Err(Error::invalid_request(
                "answer does not match the pending question",
            ));
        }
        let (_, reply) = pending.take().unwrap();
        reply.send(answer).map_err(|_| cancelled())
    }
}

pub struct JobHandle {
    id: JobId,
    events: Receiver,
    control: JobControl,
    thread: thread::JoinHandle<JobResult>,
}

impl JobHandle {
    pub fn id(&self) -> JobId {
        self.id
    }
    pub fn control(&self) -> JobControl {
        self.control.clone()
    }
    pub fn events(&self) -> &Receiver {
        &self.events
    }
    pub fn is_finished(&self) -> bool {
        self.thread.is_finished()
    }
    pub fn cancel(&self) {
        self.control.cancel()
    }
    pub fn answer(&self, id: QuestionId, answer: Answer) -> Result<()> {
        self.control.answer(id, answer)
    }

    /// A caller entering wait cannot answer further questions. Any other
    /// control can still answer. A noninteractive job continues normally.
    pub fn wait(self) -> JobResult {
        drop(self.control);
        self.thread.join().unwrap_or_else(|_| {
            let mut result = JobResult::empty();
            result.fail(Error::new(ErrorKind::Other, "job worker panicked"));
            result
        })
    }
}

#[derive(Default)]
struct Queue {
    events: VecDeque<Event>,
    dropped: u64,
    closed: bool,
}

#[derive(Default)]
struct Stream {
    queue: Mutex<Queue>,
    ready: Condvar,
}

struct Sender(Arc<Stream>);

impl Sender {
    // Never wait for reader capacity. Like xc, keep milestones and diagnostics
    // even when disposable progress has filled the queue.
    fn send(&self, event: Event) {
        let mut queue = self.0.queue.lock().unwrap();
        let full = queue.events.len() >= QUEUE_CAPACITY;
        match (&event, queue.events.back_mut()) {
            (Event::Bytes { .. }, Some(last @ Event::Bytes { .. }))
            | (Event::Dedup { .. }, Some(last @ Event::Dedup { .. })) => *last = event,
            _ if full
                && matches!(
                    event,
                    Event::Bytes { .. }
                        | Event::Dedup { .. }
                        | Event::Scan { .. }
                        | Event::EntryStarted { .. }
                        | Event::EntryFinished { .. }
                ) =>
            {
                queue.dropped += 1;
                return;
            }
            _ => queue.events.push_back(event),
        }
        drop(queue);
        self.0.ready.notify_one();
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        self.0.queue.lock().unwrap().closed = true;
        self.0.ready.notify_all();
    }
}

/// FIFO event stream. Closing the worker, including on panic, wakes readers.
pub struct Receiver(Arc<Stream>);

impl Receiver {
    pub fn try_recv(&self) -> Option<Event> {
        self.0.queue.lock().unwrap().events.pop_front()
    }

    /// Wait for an event. None means the stream has ended and is drained.
    pub fn recv(&self) -> Option<Event> {
        let queue = self.0.queue.lock().unwrap();
        self.0
            .ready
            .wait_while(queue, |q| !q.closed && q.events.is_empty())
            .unwrap()
            .events
            .pop_front()
    }

    /// None on timeout or end of stream.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<Event> {
        let queue = self.0.queue.lock().unwrap();
        self.0
            .ready
            .wait_timeout_while(queue, timeout, |q| !q.closed && q.events.is_empty())
            .unwrap()
            .0
            .events
            .pop_front()
    }

    /// Progress events discarded at capacity, excluding coalesced counters.
    pub fn dropped(&self) -> u64 {
        self.0.queue.lock().unwrap().dropped
    }
}
