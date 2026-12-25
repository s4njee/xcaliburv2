use super::{Context, Launcher, Machine, PathBuf, State, session};
use std::collections::{HashMap, HashSet};
use std::time::Instant;
use xxv_core::transfers;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Origin {
    Session(usize),
    Command(u64),
    Local { incoming: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OfferOrigin {
    Session(usize),
    Local,
}

pub(super) struct Row {
    pub origin: Origin,
    pub peer: String,
    pub data: session::FileTransfer,
    pub bytes_per_second: u64,
    sampled: Instant,
}

#[derive(Default)]
pub(super) struct FileJobs {
    pub rows: Vec<Row>,
    pub local_offer: Option<(String, session::FileOffer)>,
    local_busy: bool,
    cleared_local: HashSet<(Origin, u64)>,
    next: u64,
    command_cancellations: HashMap<u64, async_channel::Sender<()>>,
}

impl FileJobs {
    pub fn running(&self) -> usize {
        self.rows
            .iter()
            .filter(|row| !row.data.phase.finished())
            .count()
    }

    pub fn update(&mut self, origin: Origin, peer: String, data: session::FileTransfer) {
        let now = Instant::now();
        if let Some(row) = self
            .rows
            .iter_mut()
            .find(|row| row.origin == origin && row.data.id == data.id)
        {
            let difference = data.bytes.saturating_sub(row.data.bytes);
            if difference > 0 && row.data.phase == session::FilePhase::Moving {
                let elapsed = now.duration_since(row.sampled).as_secs_f64();
                if elapsed > 0. {
                    row.bytes_per_second = (difference as f64 / elapsed) as u64;
                }
            } else {
                row.bytes_per_second = 0;
            }
            row.data = data;
            row.sampled = now;
        } else {
            self.rows.push(Row {
                origin,
                peer,
                data,
                bytes_per_second: 0,
                sampled: now,
            });
            if self.rows.len() > 200
                && let Some(index) = self.rows.iter().position(|row| row.data.phase.finished())
            {
                self.rows.remove(index);
            }
        }
    }

    pub fn clear_finished(&mut self) {
        self.cleared_local.extend(
            self.rows
                .iter()
                .filter(|row| {
                    matches!(row.origin, Origin::Local { .. }) && row.data.phase.finished()
                })
                .map(|row| (row.origin, row.data.id)),
        );
        self.rows.retain(|row| !row.data.phase.finished());
    }

    fn update_local(&mut self, peer: String, files: Vec<transfers::LocalFileTransfer>) {
        let mut present = HashSet::new();
        self.local_offer = None;
        for file in files {
            let Ok(id) = file.id.parse() else {
                continue;
            };
            let origin = Origin::Local {
                incoming: file.incoming,
            };
            present.insert((origin, id));
            if file.incoming && file.phase == session::FilePhase::Waiting {
                self.local_offer = Some((
                    peer.clone(),
                    session::FileOffer {
                        id,
                        name: file.name,
                        bytes: file.total,
                    },
                ));
            } else if !self.cleared_local.contains(&(origin, id)) {
                self.update(
                    origin,
                    peer.clone(),
                    session::FileTransfer {
                        id,
                        name: file.name,
                        direction: if file.incoming {
                            session::FileDirection::Download
                        } else {
                            session::FileDirection::Upload
                        },
                        phase: file.phase,
                        bytes: file.done,
                        total: file.total,
                        elapsed_ms: 0,
                        error: file.error,
                    },
                );
            }
        }
        self.cleared_local.retain(|key| present.contains(key));
        for row in &mut self.rows {
            if matches!(row.origin, Origin::Local { .. })
                && !row.data.phase.finished()
                && !present.contains(&(row.origin, row.data.id))
            {
                row.data.phase = session::FilePhase::Failed;
                row.data.error = Some("The transfer is no longer available.".into());
            }
        }
    }

    pub fn fail_unfinished(&mut self, origin: Origin, reason: &str) {
        for row in self
            .rows
            .iter_mut()
            .filter(|row| row.origin == origin && !row.data.phase.finished())
        {
            row.data.phase = session::FilePhase::Failed;
            row.data.error = Some(reason.into());
        }
    }
}

impl Launcher {
    pub(super) fn refresh_local_transfers(&mut self, cx: &mut Context<Self>) {
        let super::Sharing::On(server) = &self.sharing else {
            self.file_jobs.update_local(String::new(), Vec::new());
            return;
        };
        let peer = server
            .viewer
            .clone()
            .unwrap_or_else(|| "connected device".into());
        if self.file_jobs.local_busy {
            return;
        }
        self.file_jobs.local_busy = true;
        self.background(cx, transfers::local_status, move |this, result, cx| {
            this.file_jobs.local_busy = false;
            if let Ok(files) = result
                && matches!(this.sharing, super::Sharing::On(_))
            {
                this.file_jobs.update_local(peer, files);
                cx.notify();
            }
        });
    }

    fn local_file_action(
        &self,
        cx: &mut Context<Self>,
        action: impl FnOnce() -> std::io::Result<()> + Send + 'static,
    ) {
        self.background(cx, action, |this, result, cx| {
            this.notice = result.err().map(|error| {
                let message = error.to_string();
                if message.contains("DestinationExists") {
                    "A file with that name already exists. Choose where to save a copy.".into()
                } else {
                    message
                }
            });
            this.refresh_local_transfers(cx);
            cx.notify();
        });
    }

    pub(super) fn open_session_on(&self, machine: &Machine) -> Option<usize> {
        self.sessions.iter().rposition(|session| {
            session.machine.key() == machine.key() && !session.state.is_finished()
        })
    }

    pub(super) fn choose_files(
        &mut self,
        machine: Machine,
        session: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let selection = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(format!("Choose files to send to {}", machine.name).into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = selection.await {
                let _ = this.update(cx, |this, cx| this.send_files(machine, session, paths, cx));
            }
        })
        .detach();
    }

    pub(super) fn send_files(
        &mut self,
        machine: Machine,
        session: Option<usize>,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        if let Some(index) = session.or_else(|| self.open_session_on(&machine)) {
            if matches!(self.sessions[index].state, State::Open) {
                if paths.iter().any(|path| path.to_str().is_none()) {
                    self.notice =
                        Some("A selected path cannot be sent through the session pipe.".into());
                } else {
                    let command = session::Command::SendFiles { paths };
                    if !session::command_fits(&command) {
                        self.notice = Some("Choose fewer files or shorter paths.".into());
                    } else if self.send(index, command, cx) {
                        self.page = super::Page::Transfers;
                    }
                }
            } else {
                self.notice = Some("Wait for the session to open before sending files.".into());
            }
            cx.notify();
            return;
        }
        let command = match transfers::Send::start(machine.target(), paths) {
            Ok(command) => command,
            Err(error) => {
                self.notice = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        self.file_jobs.next += 1;
        let id = self.file_jobs.next;
        self.file_jobs
            .command_cancellations
            .insert(id, command.cancel);
        self.page = super::Page::Transfers;
        self.notice = None;
        let peer = machine.name;
        cx.spawn(async move |this, cx| {
            while let Ok(update) = command.updates.recv().await {
                if this
                    .update(cx, |this, cx| {
                        match update {
                            transfers::Update::Transfer(row) => {
                                this.file_jobs
                                    .update(Origin::Command(id), peer.clone(), row)
                            }
                            transfers::Update::End(result) => {
                                this.file_jobs.command_cancellations.remove(&id);
                                if let Err(error) = result {
                                    let reason = error.to_string();
                                    this.file_jobs.fail_unfinished(Origin::Command(id), &reason);
                                    if !this
                                        .file_jobs
                                        .rows
                                        .iter()
                                        .any(|row| row.origin == Origin::Command(id))
                                    {
                                        this.notice = Some(reason);
                                    }
                                }
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn cancel_transfer(&mut self, origin: Origin, id: u64, cx: &mut Context<Self>) {
        match origin {
            Origin::Session(index) => {
                self.send(index, session::Command::CancelTransfer { id }, cx);
            }
            Origin::Local { incoming } => {
                self.local_file_action(cx, move || transfers::cancel_local(id, incoming));
            }
            Origin::Command(index) => {
                if let Some(cancel) = self.file_jobs.command_cancellations.get(&index) {
                    let _ = cancel.try_send(());
                }
            }
        }
    }

    pub(super) fn receive_in_downloads(
        &mut self,
        origin: OfferOrigin,
        offer: &session::FileOffer,
        cx: &mut Context<Self>,
    ) {
        let directory =
            directories::UserDirs::new().and_then(|dirs| dirs.download_dir().map(PathBuf::from));
        if let Some(directory) = directory {
            self.receive_file(origin, offer.id, directory, None, cx);
        } else {
            self.choose_download(origin, offer, cx);
        }
    }

    pub(super) fn choose_download(
        &mut self,
        origin: OfferOrigin,
        offer: &session::FileOffer,
        cx: &mut Context<Self>,
    ) {
        let start = directories::UserDirs::new()
            .map(|dirs| dirs.download_dir().unwrap_or(dirs.home_dir()).to_owned())
            .unwrap_or_else(|| PathBuf::from("."));
        let path = cx.prompt_for_new_path(&start, Some(&offer.name));
        let id = offer.id;
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(path))) = path.await
                && let (Some(parent), Some(name)) = (
                    path.parent(),
                    path.file_name().and_then(|name| name.to_str()),
                )
            {
                let _ = this.update(cx, |this, cx| {
                    this.receive_file(origin, id, parent.to_owned(), Some(name.to_owned()), cx);
                });
            }
        })
        .detach();
    }

    pub(super) fn refuse_file(&mut self, origin: OfferOrigin, offer: u64, cx: &mut Context<Self>) {
        match origin {
            OfferOrigin::Session(index) => {
                self.send(index, session::Command::RefuseFile { offer }, cx);
            }
            OfferOrigin::Local => {
                self.local_file_action(cx, move || transfers::cancel_local(offer, true));
            }
        }
    }

    fn receive_file(
        &mut self,
        origin: OfferOrigin,
        offer: u64,
        directory: PathBuf,
        rename: Option<String>,
        cx: &mut Context<Self>,
    ) {
        match origin {
            OfferOrigin::Session(index) => {
                self.send(
                    index,
                    session::Command::ReceiveFile {
                        offer,
                        directory,
                        rename,
                    },
                    cx,
                );
            }
            OfferOrigin::Local => {
                self.local_file_action(cx, move || {
                    transfers::approve_local(offer, &directory, rename.as_deref())
                });
            }
        }
    }
}
