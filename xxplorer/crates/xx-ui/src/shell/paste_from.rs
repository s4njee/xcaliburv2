//! Paste from another computer (backlog-experimental.md LAB-12): ask that computer's xxplorer,
//! over ssh, what is copied there; mount it over SFTP; and copy those items here as an ordinary
//! copy job, with its card. Nothing is uploaded anywhere, and a cut there is a copy here: the
//! originals stay on the other computer.

use std::path::PathBuf;

use gpui::{App, AppContext, Context, Global, Window};
use xx_core::copied::{self, Copied};
use xx_sys::network::Server;

use super::Shell;
use super::network::ConnectDestination;

/// The computer last pasted from, offered first next time.
#[derive(Default)]
struct LastMachine(String);

impl Global for LastMachine {}

/// A paste waiting for its computer's SFTP mount.
pub(super) struct PendingPaste {
    copied: Copied,
    into: PathBuf,
}

/// The prompt's suggestion and the computers it lists.
pub(super) fn suggestion(cx: &App) -> (String, Vec<String>) {
    let known = xx_sys::copied::machines();
    let last = cx
        .try_global::<LastMachine>()
        .map(|m| m.0.clone())
        .filter(|m| !m.is_empty());
    let first = last.or_else(|| known.first().cloned()).unwrap_or_default();
    (first, known)
}

impl Shell {
    /// After the prompt: ask `machine`, then mount it and copy what it has copied.
    pub(super) fn paste_from(
        &mut self,
        machine: String,
        into: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let machine = machine.trim().to_owned();
        if machine.is_empty() || self.held_by_draft("Pasting from another computer", cx) {
            return;
        }
        cx.set_global(LastMachine(machine.clone()));
        self.status_notice(format!("Asking {machine} what is copied there…"), cx);
        let asked = machine.clone();
        let task = cx.background_spawn(async move { xx_sys::copied::ask(&asked) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |this, cx| match result {
                    Err(error) => this.status_notice(format!("{error:#}"), cx),
                    Ok(copied) if copied.paths.is_empty() => {
                        this.status_notice(format!("Nothing is copied on {machine}"), cx)
                    }
                    Ok(copied) => {
                        let address = format!("sftp://{}/", xx_sys::copied::destination(&machine));
                        let server = match Server::parse(&address) {
                            Ok(server) => server,
                            Err(error) => return this.status_notice(format!("{error:#}"), cx),
                        };
                        this.pending_paste = Some(PendingPaste { copied, into });
                        this.connect_server(
                            server,
                            None,
                            None,
                            ConnectDestination::PasteFrom,
                            window,
                            cx,
                        );
                    }
                });
            });
        })
        .detach();
    }

    /// The other computer is mounted at `mount`: copy the items from there.
    pub(super) fn finish_paste_from(&mut self, mount: PathBuf, cx: &mut Context<Self>) {
        let Some(PendingPaste { copied, into }) = self.pending_paste.take() else {
            return;
        };
        let paths: Vec<PathBuf> = (copied.paths.iter())
            .filter_map(|remote| copied::on_mount(&mount, remote))
            .collect();
        let cut = if copied.cut {
            " (cut there: the originals stay on it)"
        } else {
            ""
        };
        self.status_notice(
            format!("Copying {} from {}{cut}", copied.summary(), copied.machine),
            cx,
        );
        crate::operations::enqueue(paths, into, xx_ops::Transfer::Copy, cx);
    }
}
