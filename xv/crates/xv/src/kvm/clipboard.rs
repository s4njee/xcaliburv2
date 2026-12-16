//! Transfer the active desktop's clipboard off the input thread.

use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use streetlight_proto::control::{ClipboardAction, ClipboardContent, ClipboardReply};
use xv_viewer::core::Client;

pub(super) struct Clipboard {
    tx: Option<mpsc::Sender<bool>>,
    worker: Option<JoinHandle<()>>,
}

impl Clipboard {
    pub fn start(client: Arc<Client>, epoch: u64) -> Option<Self> {
        let grant = client.permissions()?;
        if !client.supports_text_clipboard()
            || !(grant.clipboard_read || grant.clipboard_write)
            || !xv_clipboard::available()
        {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("xv-kvm-clipboard".into())
            .spawn(move || sync(client, epoch, rx))
            .ok()?;
        Some(Self {
            tx: Some(tx),
            worker: Some(worker),
        })
    }

    pub fn handoff(&self, remote: bool) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(remote);
        }
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn sync(client: Arc<Client>, epoch: u64, events: mpsc::Receiver<bool>) {
    let rich = client.supports_rich_clipboard();
    let read_remote = || -> Option<ClipboardContent> {
        if rich {
            match client.clipboard_content_at(epoch, ClipboardAction::ReadRich { known: None }) {
                Ok(ClipboardReply::Content(content)) => content,
                _ => None,
            }
        } else {
            client
                .clipboard_at(epoch, ClipboardAction::Read)
                .ok()
                .flatten()
                .map(ClipboardContent::Text)
        }
    };
    let digest =
        |content: &Option<ClipboardContent>| content.as_ref().map(ClipboardContent::digest);
    let mut baseline = None;
    while let Ok(remote) = events.recv() {
        let Some(grant) = client.permissions() else {
            continue;
        };
        if remote {
            let local = xv_clipboard::read(rich).ok().flatten();
            let copied = grant.clipboard_write
                && local.as_ref().is_some_and(|content| {
                    if rich {
                        client
                            .clipboard_content_at(
                                epoch,
                                ClipboardAction::WriteRich(content.clone()),
                            )
                            .is_ok()
                    } else if let ClipboardContent::Text(text) = content {
                        client
                            .clipboard_at(epoch, ClipboardAction::Write(text.clone()))
                            .is_ok()
                    } else {
                        false
                    }
                });
            let previous = if copied {
                digest(&local)
            } else if grant.clipboard_read {
                digest(&read_remote())
            } else {
                None
            };
            baseline = Some((digest(&local), previous));
        } else if grant.clipboard_read
            && let Some((local, previous)) = baseline.take()
        {
            // Give the target app a chance to handle the last delivered copy key before the
            // clipboard query, which runs on its own QUIC stream.
            std::thread::sleep(Duration::from_millis(40));
            let remote = read_remote();
            if digest(&remote) != previous
                && let Some(content) = remote
            {
                let _ = xv_clipboard::write(&content, || {
                    xv_clipboard::read(rich).is_ok_and(|current| digest(&current) == local)
                });
            }
        }
    }
}
