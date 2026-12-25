//! Capture live workspace state on the foreground and serialize writes on one worker.

use std::collections::BTreeMap;
use std::mem;
use std::path::PathBuf;
use std::thread;

use async_channel::{Receiver, Sender};
use gpui::{App, BorrowAppContext, Global, WindowId};
use xx_core::session::{SessionStore, WindowState};

enum Write {
    Save(Vec<WindowState>),
    Flush(Sender<()>),
}

struct Session {
    live: BTreeMap<WindowId, WindowState>,
    active: Option<WindowId>,
    saved: Vec<WindowState>,
    tx: Sender<Write>,
    restoring: bool,
}

impl Global for Session {}

pub(crate) fn database_path() -> PathBuf {
    xx_desktop::xdg::state_home()
        .join("xxplorer")
        .join(SessionStore::FILE)
}

pub(crate) fn init(cx: &mut App) {
    if crate::beside_xxplorer() {
        return;
    }
    let path = database_path();
    let store = match SessionStore::open(&path) {
        Ok(store) => store,
        Err(err) => {
            tracing::warn!("opening saved workspace: {err}");
            return;
        }
    };
    let saved = match store.load() {
        Ok(windows) => windows,
        Err(err) => {
            tracing::warn!("reading saved workspace: {err}");
            return;
        }
    };
    let (tx, rx) = async_channel::unbounded();
    if let Err(err) = thread::Builder::new()
        .name("xxplorer-session".into())
        .spawn(move || save_loop(store, &rx))
    {
        tracing::warn!("starting session writer: {err}");
        return;
    }
    if let Some(last) = saved.last().and_then(|window| window.geometry) {
        cx.set_global(crate::LastWindowSize(gpui::size(
            gpui::px(last.width as f32),
            gpui::px(last.height as f32),
        )));
    }
    cx.set_global(Session {
        live: BTreeMap::new(),
        active: None,
        saved,
        tx,
        restoring: false,
    });
    cx.on_app_quit(|cx| {
        note_native(cx);
        let (done, wait) = async_channel::bounded(1);
        let pending = cx
            .try_global::<Session>()
            .is_some_and(|session| session.tx.try_send(Write::Flush(done)).is_ok());
        async move {
            if pending {
                let _ = wait.recv().await;
            }
        }
    })
    .detach();
}

/// Which Space each window is on (MAC-A12). macOS doesn't say when one moves.
fn note_native(cx: &mut App) {
    for window in cx.windows() {
        let state = window.update(cx, |_, window, _| window.native_window_state());
        let Ok(Some(native)) = state else {
            continue;
        };
        cx.update_global::<Session, _>(|session, _| {
            if let Some(live) = session.live.get_mut(&window.window_id()) {
                live.native = Some(native);
            }
        });
    }
    cx.global::<Session>().save();
}

fn save_loop(mut store: SessionStore, rx: &Receiver<Write>) {
    while let Ok(first) = rx.recv_blocking() {
        let mut snapshot = None;
        for message in std::iter::once(first).chain(std::iter::from_fn(|| rx.try_recv().ok())) {
            match message {
                Write::Save(windows) => snapshot = Some(windows),
                Write::Flush(done) => {
                    write_pending(&mut store, &mut snapshot);
                    let _ = done.try_send(());
                }
            }
        }
        write_pending(&mut store, &mut snapshot);
    }
}

fn write_pending(store: &mut SessionStore, snapshot: &mut Option<Vec<WindowState>>) {
    if let Some(windows) = snapshot.take()
        && let Err(err) = store.save(&windows)
    {
        tracing::warn!("saving workspace: {err}");
    }
}

pub(crate) fn restore(cx: &mut App) -> bool {
    if !cx.has_global::<Session>() {
        return false;
    }
    let saved = cx.update_global::<Session, _>(|session, _| {
        session.restoring = true;
        mem::take(&mut session.saved)
    });
    let mut opened = false;
    for window in saved {
        match crate::open_workspace(window, Vec::new(), cx) {
            Ok(_) => opened = true,
            Err(err) => tracing::warn!("restoring saved window: {err}"),
        }
    }
    cx.update_global::<Session, _>(|session, _| {
        session.restoring = false;
        session.save();
    });
    opened
}

pub(crate) fn update(id: WindowId, mut state: WindowState, cx: &mut App) {
    if cx.has_global::<Session>() {
        cx.update_global::<Session, _>(|session, _| {
            // Read only at the end ([`note_native`]); until then what was there last.
            if state.native.is_none() {
                state.native = session.live.get(&id).and_then(|s| s.native.clone());
            }
            if session.live.get(&id) != Some(&state) {
                session.live.insert(id, state);
                session.save();
            }
        });
    }
}

pub(crate) fn close(id: WindowId, cx: &mut App) {
    if cx.has_global::<Session>() {
        cx.update_global::<Session, _>(|session, _| {
            if session.live.remove(&id).is_some() {
                if session.active == Some(id) {
                    session.active = None;
                }
                // Preserve the final window on disk when its closure exits the app.
                session.save();
            }
        });
    }
}

pub(crate) fn activate(id: WindowId, cx: &mut App) {
    if cx.has_global::<Session>() {
        cx.update_global::<Session, _>(|session, _| {
            if session.active != Some(id) {
                session.active = Some(id);
                session.save();
            }
        });
    }
}

impl Session {
    fn save(&self) {
        if !self.restoring && !self.live.is_empty() {
            // The compositor normally focuses the last window opened during restore.
            let windows = self
                .live
                .iter()
                .filter(|(id, _)| Some(**id) != self.active)
                .map(|(_, state)| state)
                .chain(self.active.and_then(|id| self.live.get(&id)))
                .cloned()
                .collect();
            let _ = self.tx.try_send(Write::Save(windows));
        }
    }
}
