use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use streetlight_client_core::Client;
use streetlight_proto::control::{ClipboardAction, ClipboardContent, ClipboardReply};
use xv_ctl::viewer::ClipboardKind;

/// Clipboard providers and QUIC requests can block. The window only updates which
/// session is allowed to exchange data.
pub(crate) struct Clipboard(Arc<(Mutex<State>, Condvar)>);

#[derive(Default)]
struct State {
    target: Option<Target>,
    revision: u64,
    stopped: bool,
    last_kind: Option<ClipboardKind>,
}

#[derive(Clone)]
struct Target {
    client: Arc<Client>,
    epoch: u64,
    read: bool,
    write: bool,
    rich: bool,
}

type Digest = [u8; 32];

#[derive(Default)]
struct Snapshot {
    // The outer option distinguishes an empty selection from one we haven't read yet.
    local: Option<Option<Digest>>,
    remote: Option<Option<Digest>>,
}

impl Clipboard {
    pub(crate) fn start() -> Option<Self> {
        let shared = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("xv-clipboard".into())
            .spawn(move || run(&worker))
            .ok()?;
        Some(Self(shared))
    }

    pub(crate) fn last_kind(&self) -> Option<ClipboardKind> {
        self.0.0.lock().unwrap().last_kind
    }

    pub(crate) fn update(&self, session: Option<(&Arc<Client>, u64)>) {
        let target = session.and_then(|(client, epoch)| {
            let access = client.permissions()?;
            (client.supports_text_clipboard()
                && access.view
                && (access.clipboard_read || access.clipboard_write))
                .then(|| Target {
                    client: client.clone(),
                    epoch,
                    read: access.clipboard_read,
                    write: access.clipboard_write,
                    rich: client.supports_rich_clipboard(),
                })
        });
        let (state, changed) = &*self.0;
        let mut state = state.lock().unwrap();
        let same = match (&state.target, &target) {
            (Some(a), Some(b)) => {
                Arc::ptr_eq(&a.client, &b.client)
                    && a.epoch == b.epoch
                    && a.read == b.read
                    && a.write == b.write
            }
            (None, None) => true,
            _ => false,
        };
        if !same {
            state.target = target;
            state.revision = state.revision.wrapping_add(1);
            changed.notify_one();
        }
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        let (state, changed) = &*self.0;
        let mut state = state.lock().unwrap();
        state.stopped = true;
        changed.notify_one();
    }
}

fn run((state, changed): &(Mutex<State>, Condvar)) {
    let mut revision = 0;
    let mut snapshot = Snapshot::default();
    let mut gate = state.lock().unwrap();
    loop {
        gate = changed
            .wait_while(gate, |state| state.target.is_none() && !state.stopped)
            .unwrap();
        if gate.stopped {
            return;
        }
        if gate.revision != revision {
            revision = gate.revision;
            snapshot = Snapshot::default();
        }
        let target = gate.target.as_ref().unwrap().clone();
        drop(gate);
        let active = || {
            let state = state.lock().unwrap();
            !state.stopped && state.revision == revision
        };
        let transferred = if active() {
            snapshot.sync(&target, active)
        } else {
            None
        };
        gate = state.lock().unwrap();
        if gate.revision == revision
            && let Some(kind) = transferred
        {
            gate.last_kind = Some(kind);
        }
        gate = changed
            .wait_timeout_while(gate, Duration::from_millis(300), |state| {
                !state.stopped && state.revision == revision
            })
            .unwrap()
            .0;
    }
}

impl Snapshot {
    fn sync(&mut self, target: &Target, active: impl Fn() -> bool) -> Option<ClipboardKind> {
        let Ok(local) = xv_clipboard::read(target.rich) else {
            return None;
        };
        let local_digest = local.as_ref().map(ClipboardContent::digest);
        let last_local = self.local.replace(local_digest);
        if target.write
            && last_local.is_some_and(|last| last != local_digest)
            && let Some(content) = local
        {
            let kind = content_kind(&content);
            if active() && target.write(content).is_ok() {
                self.remote = Some(local_digest);
                return Some(kind);
            }
            self.local = last_local;
            return None;
        }
        if target.read && active() {
            match target.read(self.remote.flatten()) {
                Ok(ClipboardReply::Content(content)) if active() => {
                    let digest = content.as_ref().map(ClipboardContent::digest);
                    if self.remote.is_some_and(|last| last != digest)
                        && digest != local_digest
                        && let Some(content) = content
                    {
                        // Recheck the local selection after the round trip, so a copy
                        // made in the meantime wins over this older remote response.
                        let current = xv_clipboard::read(target.rich);
                        if current.is_ok_and(|content| {
                            content.as_ref().map(ClipboardContent::digest) == local_digest
                        }) && xv_clipboard::write(&content, &active).is_ok()
                        {
                            self.local = Some(digest);
                            self.remote = Some(digest);
                            return Some(content_kind(&content));
                        }
                        return None;
                    }
                    self.remote = Some(digest);
                }
                Ok(ClipboardReply::Unchanged) => {}
                _ => {}
            }
        }
        None
    }
}

fn content_kind(content: &ClipboardContent) -> ClipboardKind {
    match content {
        ClipboardContent::Png(_) => ClipboardKind::Picture,
        ClipboardContent::Text(_) | ClipboardContent::Html { .. } => ClipboardKind::Text,
    }
}

impl Target {
    fn read(&self, known: Option<Digest>) -> anyhow::Result<ClipboardReply> {
        if self.rich {
            self.client
                .clipboard_content_at(self.epoch, ClipboardAction::ReadRich { known })
        } else {
            self.client
                .clipboard_at(self.epoch, ClipboardAction::Read)
                .map(|text| ClipboardReply::Content(text.map(ClipboardContent::Text)))
        }
    }

    fn write(&self, content: ClipboardContent) -> anyhow::Result<()> {
        if self.rich {
            self.client
                .clipboard_content_at(self.epoch, ClipboardAction::WriteRich(content))?;
        } else if let ClipboardContent::Text(text) = content {
            self.client
                .clipboard_at(self.epoch, ClipboardAction::Write(text))?;
        }
        Ok(())
    }
}
