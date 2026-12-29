//! File offers and jobs bound to a viewer's existing pinned session.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

use streetlight_client_core::{Client, FILE_WAITING_FOR_HOST, FileJob, file_interrupted};
use streetlight_proto::transfer::{Direction, Offer};
use xv_ctl::viewer::{Event, FileDirection, FileOffer, FilePhase, FileTransfer};

use crate::{Link, LinkState};

const MAX_QUEUED: usize = 32;
const OFFER_INTERVAL: Duration = Duration::from_secs(2);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

pub(crate) fn can_exchange(client: &Client, direction: Direction) -> bool {
    client.supports_file_transfer()
        && client
            .permissions()
            .is_some_and(|grant| direction.allowed(grant))
}

enum Work {
    Send(PathBuf),
    Receive(Offer, PathBuf),
}

struct Queued {
    row: FileTransfer,
    work: Work,
}

enum Update {
    Job(FileTransfer),
    Offer(u64, Option<Offer>),
    Refused(bool),
}

pub(crate) struct Transfers {
    next: u64,
    queue: VecDeque<Queued>,
    active: Option<(u64, Arc<AtomicBool>)>,
    offer: Option<Offer>,
    clear_offer: bool,
    checking_offer: bool,
    refusal: Option<u64>,
    refusing: bool,
    next_offer_check: Instant,
    results: mpsc::Receiver<Update>,
    sender: mpsc::Sender<Update>,
}

impl Default for Transfers {
    fn default() -> Self {
        let (sender, results) = mpsc::channel();
        Self {
            next: 0,
            queue: VecDeque::new(),
            active: None,
            offer: None,
            clear_offer: false,
            checking_offer: false,
            refusal: None,
            refusing: false,
            next_offer_check: Instant::now(),
            results,
            sender,
        }
    }
}

impl Transfers {
    pub fn send(&mut self, paths: Vec<PathBuf>, link: &Link) -> Result<(), &'static str> {
        if link.state() != LinkState::Up || !can_exchange(&link.client(), Direction::ToHost) {
            return Err("this session does not currently allow sending files");
        }
        if paths.is_empty() || self.queue.len() + paths.len() > MAX_QUEUED {
            return Err("choose up to 32 files at a time");
        }
        for path in paths {
            let name = path.file_name().map_or_else(
                || "Selected item".into(),
                |name| name.to_string_lossy().into_owned(),
            );
            self.enqueue(Work::Send(path), name, 0, FileDirection::Upload);
        }
        Ok(())
    }

    pub fn receive(
        &mut self,
        id: u64,
        directory: PathBuf,
        rename: Option<String>,
        link: &Link,
    ) -> Result<(), &'static str> {
        if link.state() != LinkState::Up || !can_exchange(&link.client(), Direction::ToViewer) {
            return Err("this session does not currently allow receiving files");
        }
        let offer = self
            .offer
            .as_ref()
            .filter(|offer| offer.id == id)
            .ok_or("this file offer is no longer available")?;
        if self.queue.len() >= MAX_QUEUED
            || self
                .queue
                .iter()
                .any(|q| matches!(&q.work, Work::Receive(o, _) if o.id == id))
        {
            return Err("the transfer is already queued or the queue is full");
        }
        let name = rename.unwrap_or_else(|| offer.manifest.name.clone());
        let mut parts = Path::new(&name).components();
        if name.contains(['/', '\\', ':'])
            || !matches!(parts.next(), Some(Component::Normal(_)))
            || parts.next().is_some()
        {
            return Err("choose a single file name");
        }
        let destination = directory.join(&name);
        let bytes = offer.manifest.validate().map_err(|_| "invalid offer")?;
        self.enqueue(
            Work::Receive(offer.clone(), destination),
            name,
            bytes,
            FileDirection::Download,
        );
        self.offer = None;
        self.clear_offer = true;
        Ok(())
    }

    pub fn refuse(&mut self, id: u64, link: &Link) -> Result<(), &'static str> {
        let client = link.client();
        if link.state() != LinkState::Up
            || !can_exchange(&client, Direction::ToViewer)
            || self.offer.as_ref().is_none_or(|offer| offer.id != id)
        {
            return Err("this file offer is no longer available");
        }
        self.refusal = Some(id);
        self.offer = None;
        self.clear_offer = true;
        Ok(())
    }

    fn enqueue(&mut self, work: Work, name: String, total: u64, direction: FileDirection) {
        self.next += 1;
        let row = FileTransfer {
            id: self.next,
            name,
            direction,
            phase: FilePhase::Queued,
            bytes: 0,
            total,
            elapsed_ms: 0,
            error: None,
        };
        let _ = self.sender.send(Update::Job(row.clone()));
        self.queue.push_back(Queued { row, work });
    }

    pub fn cancel(&mut self, id: u64) -> bool {
        if let Some((active, cancelled)) = &self.active
            && *active == id
        {
            cancelled.store(true, Ordering::Release);
            true
        } else if let Some(index) = self.queue.iter().position(|job| job.row.id == id) {
            let mut row = self.queue.remove(index).unwrap().row;
            row.phase = FilePhase::Cancelled;
            let _ = self.sender.send(Update::Job(row));
            true
        } else {
            false
        }
    }

    pub fn poll(&mut self, link: &Arc<Link>, now: Instant) -> Vec<Event> {
        let mut events = Vec::new();
        let answered = std::mem::take(&mut self.clear_offer);
        if answered {
            events.push(Event::FileOfferChanged { offer: None });
        }
        while let Ok(update) = self.results.try_recv() {
            match update {
                Update::Refused(success) => {
                    self.refusing = false;
                    if !success {
                        events.push(Event::Rejected {
                            reason: "Could not refuse the file offer.".into(),
                        });
                    }
                }
                Update::Job(transfer) => {
                    if transfer.phase.finished()
                        && self
                            .active
                            .as_ref()
                            .is_some_and(|(id, _)| *id == transfer.id)
                    {
                        self.active = None;
                    }
                    events.push(Event::FileProgress { transfer });
                }
                Update::Offer(generation, offer) => {
                    self.checking_offer = false;
                    if self.active.is_none()
                        && self.queue.is_empty()
                        && self.refusal.is_none()
                        && !self.refusing
                        && !answered
                        && generation == link.generation()
                        && self.offer != offer
                    {
                        self.offer = offer;
                        events.push(Event::FileOfferChanged {
                            offer: self.offer.as_ref().map(|offer| FileOffer {
                                id: offer.id,
                                name: offer.manifest.name.clone(),
                                bytes: offer.manifest.validate().unwrap_or(0),
                            }),
                        });
                    }
                }
            }
        }
        if link.state() != LinkState::Up {
            if self.offer.take().is_some() {
                events.push(Event::FileOfferChanged { offer: None });
            }
            return events;
        }
        if self.active.is_none()
            && !self.checking_offer
            && !self.refusing
            && let Some(id) = self.refusal.take()
        {
            let sender = self.sender.clone();
            let client = link.client();
            self.refusing = std::thread::Builder::new()
                .name("xv-file-refuse".into())
                .spawn(move || {
                    use streetlight_proto::transfer::{Action, Failure, Reply};
                    let reply = client.transfer_at(
                        client.session_epoch(),
                        Action::Cancel {
                            direction: Direction::ToViewer,
                            id,
                        },
                    );
                    let success = matches!(
                        reply,
                        Ok(Reply::Progress { .. } | Reply::Failed(Failure::Cancelled))
                    );
                    let _ = sender.send(Update::Refused(success));
                })
                .is_ok();
            if !self.refusing {
                events.push(Event::Rejected {
                    reason: "Could not start the file refusal.".into(),
                });
            }
        }
        if self.active.is_none()
            && !self.checking_offer
            && !self.refusing
            && let Some(job) = self.queue.pop_front()
        {
            let id = job.row.id;
            let link = link.clone();
            let cancelled = Arc::new(AtomicBool::new(false));
            let stop = cancelled.clone();
            let updates = self.sender.clone();
            let mut failed = job.row.clone();
            match std::thread::Builder::new()
                .name("xv-file-transfer".into())
                .spawn(move || run(job, &link, &stop, &updates))
            {
                Ok(_) => self.active = Some((id, cancelled)),
                Err(error) => {
                    failed.phase = FilePhase::Failed;
                    failed.error = Some(error.to_string());
                    events.push(Event::FileProgress { transfer: failed });
                }
            }
        }
        let client = link.client();
        // Streetlight admits a single file request at a time per connection.
        if !self.checking_offer
            && !self.refusing
            && self.active.is_none()
            && self.queue.is_empty()
            && now >= self.next_offer_check
            && can_exchange(&client, Direction::ToViewer)
        {
            let generation = link.generation();
            let updates = self.sender.clone();
            self.next_offer_check = now + OFFER_INTERVAL;
            self.checking_offer = std::thread::Builder::new()
                .name("xv-file-offers".into())
                .spawn(move || {
                    let offer = client
                        .offered_file_at(client.session_epoch())
                        .ok()
                        .flatten();
                    let _ = updates.send(Update::Offer(generation, offer));
                })
                .is_ok();
        }
        events
    }
}

impl Drop for Transfers {
    fn drop(&mut self) {
        if let Some((_, cancelled)) = &self.active {
            cancelled.store(true, Ordering::Release);
        }
    }
}

fn run(item: Queued, link: &Link, cancelled: &AtomicBool, updates: &mpsc::Sender<Update>) {
    let row = RefCell::new(item.row);
    let last_update = Cell::new(None);
    let started = Instant::now();
    let update = |phase, bytes, total| {
        let mut row = row.borrow_mut();
        if phase == row.phase
            && last_update
                .get()
                .is_some_and(|last: Instant| last.elapsed() < PROGRESS_INTERVAL)
        {
            return;
        }
        last_update.set(Some(Instant::now()));
        row.phase = phase;
        row.bytes = bytes;
        row.total = total;
        row.elapsed_ms = started.elapsed().as_millis() as u64;
        let _ = updates.send(Update::Job(row.clone()));
    };
    let job = match item.work {
        Work::Send(path) => FileJob::send(&path),
        Work::Receive(offer, destination) => match std::fs::symlink_metadata(&destination) {
            Ok(_) => Err(anyhow::anyhow!(
                "A file already exists there. Choose another name."
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(FileJob::receive_to(offer, &destination))
            }
            Err(error) => Err(error.into()),
        },
    };
    let result = job.and_then(|job| {
        let direction = match row.borrow().direction {
            FileDirection::Upload => Direction::ToHost,
            FileDirection::Download => Direction::ToViewer,
        };
        let mut generation = link.generation();
        let mut client = link.client();
        loop {
            if cancelled.load(Ordering::Acquire) {
                job.cancel(Some((&client, client.session_epoch())));
                anyhow::bail!("transfer cancelled");
            }
            anyhow::ensure!(
                can_exchange(&client, direction),
                "the host did not grant this file transfer"
            );
            let result = job.run(&client, client.session_epoch(), &|phase, bytes, total| {
                let phase = if phase == FILE_WAITING_FOR_HOST {
                    FilePhase::Waiting
                } else {
                    FilePhase::Moving
                };
                update(phase, bytes, total);
                !cancelled.load(Ordering::Acquire)
            });
            if !result.as_ref().is_err_and(file_interrupted) {
                return result;
            }
            let bytes = row.borrow().bytes;
            update(FilePhase::Reconnecting, bytes, job.total());
            let deadline = Instant::now() + Duration::from_secs(110);
            while link.generation() == generation || link.state() != LinkState::Up {
                if cancelled.load(Ordering::Acquire)
                    || matches!(link.state(), LinkState::Down(_))
                    || Instant::now() >= deadline
                {
                    job.cancel(None);
                    return result;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            generation = link.generation();
            client = link.client();
        }
    });
    let mut row = row.into_inner();
    match result {
        Ok(()) => {
            row.phase = FilePhase::Complete;
            row.bytes = row.total;
        }
        Err(_) if cancelled.load(Ordering::Acquire) => row.phase = FilePhase::Cancelled,
        Err(error) => {
            row.phase = FilePhase::Failed;
            row.error = Some(error.to_string());
        }
    }
    row.elapsed_ms = started.elapsed().as_millis() as u64;
    let _ = updates.send(Update::Job(row));
}
