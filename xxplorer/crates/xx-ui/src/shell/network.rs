//! Connect to Server (share backlog N1–N4): the address form with Favourites and Recent
//! servers, the sign-in sheet, the share picker, and Disconnect (N8).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::scale::px;
use gpui::{
    App, ClickEvent, Context, Entity, Focusable, Global, KeyBinding, MouseButton, Role,
    SharedString, Subscription, WeakEntity, Window, deferred, div, prelude::*,
};
use mkit::button::{Button, Variant};
use mkit::checkbox::{ChangeRequested, Checkbox};
use mkit::dialog::{Dialog, OpenChanged};
use mkit::segmented_control::{Item, SegmentedControl, ValueChanged};
use mkit::text_field::{InputChanged, TextField};
use xx_core::problem::{Kind, Problem};
use xx_core::servers::RecentServers;
use xx_desktop::places::PlaceTarget;
use xx_sys::network::{
    Authentication, Credentials, MountResult, Protocol, Server, Share, ShareList, sftp,
};

use super::Shell;
use super::mutations::{AcceptFileOperation, CONTEXT as FORM_CONTEXT};
use crate::widgets::{icon, inset_bar, stop};

#[derive(Default)]
struct SftpMounts(HashMap<String, sftp::Mount>);
impl Global for SftpMounts {}

/// Key context of the Connect to Server form: Up and Down walk the Favourites.
const CONNECT_CONTEXT: &str = "ConnectServer";

gpui::actions!(xxplorer, [NextServer, PreviousServer]);

pub(super) fn key_bindings() -> [KeyBinding; 2] {
    [
        KeyBinding::new("down", NextServer, Some(CONNECT_CONTEXT)),
        KeyBinding::new("up", PreviousServer, Some(CONNECT_CONTEXT)),
    ]
}

enum Connection {
    Ready(PathBuf),
    Sftp(sftp::Mount),
    Authentication(Authentication),
    ReviewHost(sftp::HostKey),
    /// An SMB server without a share: what it offers, for the picker (share backlog N2).
    Shares(Vec<Share>),
}

/// The dialog Connect to Server shows now: the form, the sign-in sheet, the share picker or
/// the Disconnect question. One at a time.
pub(super) struct NetworkDialog {
    pub dialog: Entity<Dialog>,
    _dismissed: Subscription,
}

fn recent_file() -> PathBuf {
    xx_desktop::xdg::state_home().join("xxplorer/servers")
}

/// Put a server that just mounted at the top of Recent (N3), off the UI thread.
fn remember_recent(address: String, cx: &App) {
    cx.background_spawn(async move {
        let mut recent = RecentServers::load(recent_file());
        if recent.record(&address)
            && let Err(error) = recent.save()
        {
            tracing::warn!("saving recent servers: {error}");
        }
    })
    .detach();
}

/// Favourites: the network places in `user-places.xbel`, Dolphin's list too (N3). Each is
/// (title, address).
fn favourites(cx: &App) -> Vec<(String, String)> {
    crate::places::get(cx)
        .places
        .iter()
        .filter(|place| !place.hidden)
        .filter_map(|place| match &place.target {
            PlaceTarget::Other(address) if Server::parse(address).is_ok() => {
                Some((place.title.clone(), address.clone()))
            }
            _ => None,
        })
        .collect()
}

/// Names for folders opened from a typed NFS address (N7). GVfs mounts the export, which may
/// be a folder above the one typed (`nfs://nas/mnt/raid6/temp` mounts `/mnt/raid6`), so the
/// name comes from the address: the folder opened is "temp on nas".
#[derive(Default)]
struct ShareTitles(Vec<(PathBuf, String)>);
impl Global for ShareTitles {}

fn remember_title(path: &Path, server: &Server, cx: &mut App) {
    if server.protocol() != Protocol::Nfs || server.share().is_none() {
        return;
    }
    let titles = &mut cx.default_global::<ShareTitles>().0;
    titles.retain(|(root, _)| root != path);
    titles.push((path.to_path_buf(), server.title()));
}

/// The share holding `path` and its name for people (N7): "media on nas" for its root. The
/// deepest of a typed NFS folder, one of xxplorer's SFTP mounts and the GVfs share. Nothing here
/// touches the share.
pub(super) fn share_root(path: &Path, cx: &App) -> Option<(PathBuf, String)> {
    let mut best = xx_sys::mounts::gvfs_share_root(path);
    let mut consider = |root: &Path, title: String| {
        let deeper = best
            .as_ref()
            .is_none_or(|(found, _)| root.as_os_str().len() > found.as_os_str().len());
        if path.starts_with(root) && deeper {
            best = Some((root.to_path_buf(), title));
        }
    };
    if let Some(titles) = cx.try_global::<ShareTitles>() {
        for (root, title) in &titles.0 {
            consider(root, title.clone());
        }
    }
    if let Some(mounts) = cx.try_global::<SftpMounts>() {
        for (uri, mount) in &mounts.0 {
            if let Ok(server) = Server::parse(uri) {
                consider(mount.path(), server.title());
            }
        }
    }
    best
}

/// How long a share may keep a listing waiting before the bar and a notification say it isn't
/// responding (N9).
const SILENCE: Duration = Duration::from_secs(15);
/// How long free space on a share may take before the status bar leaves it out.
const FREE_DEADLINE: Duration = Duration::from_secs(5);

/// Servers already announced as not responding: one notification each until they answer.
#[derive(Default)]
struct Unresponsive(HashSet<String>);
impl Global for Unresponsive {}

/// Whether `path` is on a network volume in the mount table (fstab NFS or CIFS, GVfs).
pub(super) fn on_network_volume(path: &Path, cx: &App) -> bool {
    crate::volumes::containing(&crate::volumes::list(cx), path)
        .is_some_and(|v| v.kind == xx_sys::mounts::VolumeKind::Network)
}

/// The server holding `path`, by name, for "nas isn't responding".
fn server_name(path: &Path, cx: &App) -> String {
    // The GVfs mount's own name says which server, even before the volume list has it.
    let gvfs = xx_sys::mounts::gvfs_share_root(path)
        .and_then(|(root, _)| xx_sys::mounts::gvfs_address(&root.file_name()?.to_string_lossy()));
    let address = gvfs.or_else(|| share_for(path, cx).map(|(address, _)| address));
    if let Some(server) = address.and_then(|address| Server::parse(&address).ok()) {
        return server.host();
    }
    share_root(path, cx)
        .map(|(_, label)| label)
        .or_else(|| {
            crate::volumes::containing(&crate::volumes::list(cx), path).map(|v| v.label.clone())
        })
        .unwrap_or_else(|| "The server".into())
}

/// Bumped after resume or when the network comes back (N9): every pane checks its share.
#[derive(Default)]
struct ShareRecheck(u64);
impl Global for ShareRecheck {}

/// How long after a wake to let the network settle before checking shares.
const SETTLE: Duration = Duration::from_secs(3);
/// How long a share may take to list its folder before it counts as dropped.
const PROBE_DEADLINE: Duration = Duration::from_secs(5);

pub(super) fn watch_wakes(cx: &mut App) {
    let (tx, rx) = async_channel::unbounded();
    if let Err(error) = xx_sys::wake::watch(move |wake| {
        let _ = tx.send_blocking(wake);
    }) {
        tracing::info!("not watching for resume or network changes: {error}");
        return;
    }
    cx.spawn(async move |cx| {
        while rx.recv().await.is_ok() {
            cx.background_executor().timer(SETTLE).await;
            // A resume often brings a network change with it: check once.
            while rx.try_recv().is_ok() {}
            cx.update(|cx| {
                let next = cx.default_global::<ShareRecheck>().0 + 1;
                cx.set_global(ShareRecheck(next));
            });
        }
    })
    .detach();
}

pub(super) fn can_disconnect(path: &Path, cx: &App) -> bool {
    cx.try_global::<SftpMounts>()
        .is_some_and(|mounts| mounts.0.values().any(|mount| mount.path() == path))
}

/// The server address and mount point of the share holding `path`, for Reconnect (B7):
/// xxplorer's own SFTP mounts, then gvfs shares.
pub(super) fn share_for(path: &Path, cx: &App) -> Option<(String, PathBuf)> {
    if let Some(found) = cx.try_global::<SftpMounts>().and_then(|mounts| {
        mounts
            .0
            .iter()
            .find(|(_, mount)| path.starts_with(mount.path()))
            .map(|(uri, mount)| (uri.clone(), mount.path().to_path_buf()))
    }) {
        return Some(found);
    }
    let volumes = crate::volumes::list(cx);
    let share = crate::volumes::containing(&volumes, path)?
        .mount_point
        .clone()?;
    let name = share.file_name()?.to_string_lossy().into_owned();
    xx_sys::mounts::gvfs_address(&name).map(|address| (address, share))
}

/// A volume is going away: every tab in every window inside it moves out first (N8).
pub(super) struct Leaving {
    pub mount: PathBuf,
    pub to: PathBuf,
}
impl Global for Leaving {}

/// Send every tab inside `mount` to the nearest local folder outside it.
pub(super) fn leave_volume(mount: &Path, cx: &mut App) {
    let volumes = crate::volumes::list(cx);
    let to = outside(mount, &volumes);
    cx.set_global(Leaving {
        mount: mount.to_owned(),
        to,
    });
}

/// The nearest folder above `mount` that is on a local volume: `/mnt` for `/mnt/nas`. Shares
/// under the runtime folder (GVfs and xxplorer's SFTP mounts) go Home, as there is nothing to
/// browse above them.
fn outside(mount: &Path, volumes: &[xx_sys::mounts::Volume]) -> PathBuf {
    let home = xx_desktop::xdg::home();
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    if runtime.as_ref().is_some_and(|run| mount.starts_with(run)) {
        return home;
    }
    mount
        .ancestors()
        .skip(1)
        .find(|folder| {
            crate::volumes::containing(volumes, folder)
                .is_none_or(|v| v.kind != xx_sys::mounts::VolumeKind::Network)
        })
        .map_or(home, Path::to_path_buf)
}

impl Shell {
    pub(super) fn observe_leaving(cx: &mut Context<Self>) {
        cx.observe_global::<Leaving>(|this, cx| {
            let leaving = cx.global::<Leaving>();
            if this.location.starts_with(&leaving.mount) {
                let to = leaving.to.clone();
                this.navigate(to, cx);
            }
        })
        .detach();
    }

    /// Ctrl+E (Finder's ⌘E): eject, unmount or disconnect what holds the current folder.
    pub(super) fn disconnect_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let volumes = crate::volumes::list(cx);
        let gvfs_root =
            std::env::var_os("XDG_RUNTIME_DIR").map(|run| PathBuf::from(run).join("gvfs"));
        let volume = crate::volumes::containing(&volumes, &self.location)
            .filter(|v| self.removal_label(v, cx).is_some())
            .cloned()
            .or_else(|| xx_sys::mounts::gvfs_share_at(gvfs_root.as_deref()?, &self.location));
        match volume {
            Some(volume) => self.remove_volume(volume, window, cx),
            None => self.status_notice(
                "This folder isn't on a drive or share that can be disconnected".into(),
                cx,
            ),
        }
    }

    /// Show one of Connect to Server's dialogs, focusing `focus` (or the dialog) once it's up.
    pub(super) fn show_network_dialog(
        &mut self,
        dialog: Entity<Dialog>,
        focus: Option<Entity<TextField>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dismissed = cx.subscribe_in(
            &dialog,
            window,
            |shell, _, event: &OpenChanged, window, cx| {
                if !event.0 {
                    shell.dismiss_network_dialog(window, cx);
                }
            },
        );
        self.network_dialog = Some(NetworkDialog {
            dialog: dialog.clone(),
            _dismissed: dismissed,
        });
        // Text fields have no focus handle before their first frame.
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let focus = focus.map_or_else(
                    || dialog.read(cx).focus_handle(cx),
                    |field| field.read(cx).focus_handle(cx),
                );
                window.focus(&focus, cx);
            })
        });
        cx.notify();
    }

    pub(super) fn dismiss_network_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.network_dialog = None;
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    /// Connect to Server (Ctrl+Shift+K): the address, Recent and Favourites (N3).
    pub(super) fn prompt_connect(
        &mut self,
        address: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shell = cx.weak_entity();
        let form = cx.new(|cx| ConnectForm::new(shell, address, cx));
        let field = form.read(cx).address.clone();
        let accept = form.clone();
        let click = form.clone();
        let close = cx.weak_entity();
        let dialog = cx.new(move |cx| {
            let mut dialog = Dialog::with_content("Connect to Server", move || {
                let accept = accept.clone();
                let click = click.clone();
                let close = close.clone();
                div()
                    .id("connect-form")
                    .key_context(FORM_CONTEXT)
                    .on_action(move |_: &AcceptFileOperation, window, cx| {
                        accept.update(cx, |form, cx| form.connect(window, cx));
                    })
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(click.clone())
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("Cancel")
                                    .id(0)
                                    .variant(Variant::Outline)
                                    .on_activate(move |window, cx| {
                                        let _ = close.update(cx, |shell, cx| {
                                            shell.dismiss_network_dialog(window, cx)
                                        });
                                    }),
                            )
                            .child(Button::new("Connect").id(1).on_activate(move |window, cx| {
                                click.update(cx, |form, cx| form.connect(window, cx));
                            })),
                    )
            });
            dialog.set_open(true, cx);
            dialog
        });
        self.show_network_dialog(dialog, Some(field), window, cx);
    }

    /// The sign-in sheet (N4, `design/ConnectToServer.dc.html` ③). `attempted` is what the
    /// last try used: after a refusal the name stays and the sheet says it was refused.
    pub(super) fn prompt_server_auth(
        &mut self,
        server: Server,
        auth: Authentication,
        attempted: Option<&Credentials>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let attempted = attempted.filter(|_| auth.failed);
        let pick = |tried: Option<&str>, proposed: &str, address: Option<String>| {
            tried
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .or_else(|| (!proposed.is_empty()).then(|| proposed.to_owned()))
                .or(address)
                .unwrap_or_default()
        };
        let name = pick(
            attempted.map(|c| c.username.as_str()),
            &auth.username,
            server.user(),
        );
        let domain = pick(
            attempted.map(|c| c.domain.as_str()),
            &auth.domain,
            server.domain(),
        );
        let host = server.url().host_str().unwrap_or_default().to_owned();
        let sheet = cx.new(|cx| SignIn::new(server.clone(), &auth, name, domain, cx));
        let focus = sheet.read(cx).first_field(cx);
        let accept = sheet.clone();
        let click = sheet.clone();
        let connect = cx.weak_entity();
        let close = cx.weak_entity();
        let dialog = cx.new(move |cx| {
            let mut dialog = Dialog::with_content(format!("Sign in to “{host}”"), move || {
                let sign_in = {
                    let connect = connect.clone();
                    move |sheet: &Entity<SignIn>, window: &mut Window, cx: &mut App| {
                        let (server, credentials) = {
                            let sheet = sheet.read(cx);
                            (sheet.server.clone(), sheet.credentials(cx))
                        };
                        let _ = connect.update(cx, |shell, cx| {
                            shell.dismiss_network_dialog(window, cx);
                            shell.connect_server(server, Some(credentials), None, window, cx);
                        });
                    }
                };
                let on_key = sign_in.clone();
                let accept = accept.clone();
                let click = click.clone();
                let close = close.clone();
                div()
                    .id("sign-in-form")
                    .key_context(FORM_CONTEXT)
                    .on_action(move |_: &AcceptFileOperation, window, cx| {
                        on_key(&accept, window, cx)
                    })
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(click.clone())
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("Cancel")
                                    .id(0)
                                    .variant(Variant::Outline)
                                    .on_activate(move |window, cx| {
                                        let _ = close.update(cx, |shell, cx| {
                                            shell.dismiss_network_dialog(window, cx)
                                        });
                                    }),
                            )
                            .child(
                                Button::new("Connect")
                                    .id(1)
                                    .on_activate(move |window, cx| sign_in(&click, window, cx)),
                            ),
                    )
            });
            dialog.set_open(true, cx);
            dialog
        });
        self.show_network_dialog(dialog, Some(focus), window, cx);
    }

    /// Drop a dead connection to the share holding the current folder and connect again,
    /// returning to the same folder inside it.
    pub(super) fn reconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((address, mount)) = share_for(&self.location, cx) else {
            return false;
        };
        let Ok(server) = Server::parse(&address) else {
            return false;
        };
        if let Some(dead) = cx.default_global::<SftpMounts>().0.remove(&address) {
            cx.background_spawn(async move { dead.disconnect() })
                .detach();
        }
        let inside = self
            .location
            .strip_prefix(&mount)
            .map(Path::to_path_buf)
            .unwrap_or_default();
        self.reconnect_to = Some(inside);
        self.connect_server(server, None, None, window, cx);
        true
    }

    /// Connect to `address` as if typed into Connect to Server (a link from another app, N10).
    pub(crate) fn connect_to(
        &mut self,
        address: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.connect_address(address, window, cx);
    }

    pub(super) fn connect_address(
        &mut self,
        address: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = match Server::parse_typed(address) {
            Ok(typed) => typed,
            Err(error) => return self.status_notice(format!("{error:#}"), cx),
        };
        let server = typed.server;
        // A password typed into the address signs in once; it is not kept anywhere.
        let credentials = typed.password.map(|password| Credentials {
            password,
            ..Credentials::default()
        });
        self.connect_server(server, credentials, None, window, cx);
    }

    pub(super) fn connect_server(
        &mut self,
        server: Server,
        credentials: Option<Credentials>,
        accepted: Option<sftp::HostKey>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.network_connecting {
            self.status_notice("A server connection is already pending".into(), cx);
            return;
        }
        let existing = cx
            .try_global::<SftpMounts>()
            .and_then(|mounts| mounts.0.get(server.uri()))
            .map(|mount| mount.path().to_path_buf());
        self.network_connecting = true;
        self.status_notice(format!("Connecting to {}…", server.label()), cx);
        let remote = server.clone();
        // The picker mounts the chosen shares with the credentials that listed them, and a
        // refused sign-in keeps the name that was tried.
        let kept = credentials.clone();
        let task = cx.background_spawn(async move {
            let mounted = match (existing, remote.protocol()) {
                (Some(path), _) => Connection::Ready(path),
                (None, Protocol::Smb) if remote.share().is_none() => {
                    match xx_sys::network::list_smb_shares(&remote, credentials)? {
                        ShareList::Listed(shares) => Connection::Shares(shares),
                        ShareList::Authentication(auth) => Connection::Authentication(auth),
                    }
                }
                (None, Protocol::Smb) => match xx_sys::network::mount_smb(&remote, credentials)? {
                    MountResult::Mounted(path) => Connection::Ready(path),
                    MountResult::Authentication(auth) => Connection::Authentication(auth),
                },
                (None, Protocol::Nfs) if remote.share().is_none() => {
                    Connection::Shares(xx_sys::network::list_nfs_exports(&remote)?)
                }
                (None, Protocol::Nfs) => Connection::Ready(xx_sys::network::mount_nfs(&remote)?),
                (None, Protocol::Sftp) => {
                    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
                        .map(PathBuf::from)
                        .filter(|path| path.is_absolute())
                        .ok_or_else(|| {
                            anyhow::anyhow!("XDG_RUNTIME_DIR is required for SFTP mounts")
                        })?;
                    let directories = sftp::Directories {
                        home: xx_desktop::xdg::home(),
                        data: xx_desktop::xdg::config_home().join("xxplorer/ssh"),
                        runtime: runtime.join("xxplorer/sftp"),
                    };
                    match sftp::connect(&remote, directories, credentials, accepted)? {
                        sftp::Outcome::Mounted(mount) => Connection::Sftp(mount),
                        sftp::Outcome::Authentication(auth) => Connection::Authentication(auth),
                        sftp::Outcome::ReviewHost(key) => Connection::ReviewHost(key),
                    }
                }
            };
            Ok::<_, anyhow::Error>(mounted)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                let result = result.map(|connection| match connection {
                    Connection::Sftp(mount) => {
                        let path = mount.path().to_path_buf();
                        let mounts = &mut cx.default_global::<SftpMounts>().0;
                        let path = match mounts.entry(server.uri().to_owned()) {
                            std::collections::hash_map::Entry::Occupied(existing) => {
                                let path = existing.get().path().to_path_buf();
                                cx.background_spawn(async move { mount.disconnect() })
                                    .detach();
                                path
                            }
                            std::collections::hash_map::Entry::Vacant(slot) => {
                                slot.insert(mount);
                                path
                            }
                        };
                        Connection::Ready(path)
                    }
                    result => result,
                });
                let _ = this.update(cx, |this, cx| {
                    this.network_connecting = false;
                    match result {
                        Ok(Connection::Ready(path)) => {
                            remember_recent(server.uri().to_owned(), cx);
                            remember_title(&path, &server, cx);
                            this.notice = None;
                            // Reconnect returns to the folder it was in.
                            let path = match this.reconnect_to.take() {
                                Some(inside) => path.join(inside),
                                None => path,
                            };
                            this.navigate(path, cx);
                        }
                        Ok(Connection::Authentication(auth)) => {
                            this.notice = None;
                            this.prompt_server_auth(server, auth, kept.as_ref(), window, cx);
                        }
                        Ok(Connection::ReviewHost(key)) => {
                            this.notice = None;
                            this.prompt_server_trust(server, key, window, cx);
                        }
                        Ok(Connection::Shares(shares)) => {
                            this.notice = None;
                            this.prompt_choose_shares(server, shares, kept, window, cx);
                        }
                        Ok(Connection::Sftp(_)) => unreachable!(),
                        Err(error) => {
                            this.reconnect_to = None;
                            this.status_notice(format!("{error:#}"), cx)
                        }
                    }
                });
            });
        })
        .detach();
    }

    pub(super) fn observe_rechecks(cx: &mut Context<Self>) {
        cx.observe_global::<ShareRecheck>(|this, cx| this.recheck_share(cx))
            .detach();
    }

    /// After resume or a network change: if this pane's share no longer answers, mount it
    /// again without asking (GVfs finds a remembered password, or the share takes guests),
    /// then reload the folder in place. A share that wants a sign-in gets the bar's
    /// Reconnect from the reload.
    fn recheck_share(&mut self, cx: &mut Context<Self>) {
        if !self.on_share {
            return;
        }
        let location = self.location.clone();
        let generation = self.generation;
        let address = share_for(&location, cx).map(|(address, _)| address);
        let task = cx.background_spawn(async move {
            let answers = xx_core::worker::within(PROBE_DEADLINE, move || {
                std::fs::read_dir(&location).and_then(|mut d| d.next().transpose())
            })
            .is_some_and(|listed| listed.is_ok());
            if answers {
                return;
            }
            let Some(server) = address.and_then(|address| Server::parse(&address).ok()) else {
                return;
            };
            let remounted = match server.protocol() {
                Protocol::Smb => xx_sys::network::mount_smb(&server, None).map(drop),
                Protocol::Nfs => xx_sys::network::mount_nfs(&server).map(drop),
                // xxplorer's own SFTP mounts: the bar offers Reconnect.
                Protocol::Sftp => Ok(()),
            };
            if let Err(error) = remounted {
                tracing::info!("{} not remounted: {error:#}", server.label());
            }
        });
        cx.spawn(async move |this, cx| {
            task.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation {
                    let keep = this.selected_paths();
                    this.load(this.location.clone(), keep, cx);
                }
            });
        })
        .detach();
    }

    /// Free space for the status bar. On a share it is asked on a thread of its own and left
    /// out if the server doesn't answer in time (N9).
    pub(super) fn refresh_free(&mut self, cx: &mut Context<Self>) {
        if !self.on_share {
            self.free = xx_core::fs::free_space(&self.location).ok();
            return;
        }
        let path = self.location.clone();
        let generation = self.generation;
        let task = cx.background_spawn(async move {
            xx_core::worker::within(FREE_DEADLINE, move || xx_core::fs::free_space(&path).ok())
                .flatten()
        });
        cx.spawn(async move |this, cx| {
            let free = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.free = free;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A share's listing has started: if it is still waiting after [`SILENCE`], the bar says
    /// the server isn't responding, and one notification per server offers Disconnect.
    pub(super) fn watch_for_silence(&mut self, generation: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SILENCE).await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation || !this.listing.loading {
                    return;
                }
                let server = server_name(&this.location, cx);
                let problem = Problem::new(
                    Kind::NotResponding {
                        server: server.clone(),
                    },
                    this.location.clone(),
                );
                this.set_problem(problem, cx);
                this.notify_unresponsive(server, cx);
            });
        })
        .detach();
    }

    /// The listing finished: a server that wasn't responding is again.
    pub(super) fn server_answered(&mut self, cx: &mut Context<Self>) {
        if self
            .problem
            .as_ref()
            .is_some_and(|p| matches!(p.problem.kind, Kind::NotResponding { .. }))
        {
            self.clear_problem();
        }
        if self.on_share {
            let server = server_name(&self.location, cx);
            if cx.has_global::<Unresponsive>() {
                cx.global_mut::<Unresponsive>().0.remove(&server);
            }
        }
    }

    fn notify_unresponsive(&mut self, server: String, cx: &mut Context<Self>) {
        if !cx.default_global::<Unresponsive>().0.insert(server.clone()) {
            return;
        }
        let path = self.location.clone();
        let notice = xx_sys::notifications::Notice::new(
            format!("{server} isn't responding"),
            "Folders on it wait until it answers. Disconnect to stop waiting.",
        )
        .icon("network-server")
        .action("disconnect", "Disconnect")
        .action("keep", "Keep trying");
        let (tx, rx) = async_channel::bounded(1);
        // The answer may take minutes: a thread of its own, not the shared pool.
        let started = std::thread::Builder::new()
            .name("xxplorer-share-notice".into())
            .spawn(move || {
                let answer = xx_sys::session_bus()
                    .and_then(|bus| xx_sys::notifications::notify_and_wait(&bus, &notice).ok());
                let _ = tx.send_blocking(answer);
            });
        if started.is_err() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let answer = rx.recv().await.ok().flatten();
            if answer == Some(xx_sys::notifications::Answer::Action("disconnect".into())) {
                let _ = this.update(cx, |this, cx| this.disconnect_share_at(&path, cx));
            }
        })
        .detach();
    }

    /// Disconnect the share holding `path` without asking (the notification's Disconnect):
    /// tabs inside it move out first.
    pub(super) fn disconnect_share_at(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Some((root, label)) = share_root(path, cx)
            && can_disconnect(&root, cx)
        {
            leave_volume(&root, cx);
            self.disconnect_server(&root, &label, cx);
            return;
        }
        let volumes = crate::volumes::list(cx);
        let gvfs_root =
            std::env::var_os("XDG_RUNTIME_DIR").map(|run| PathBuf::from(run).join("gvfs"));
        let volume = crate::volumes::containing(&volumes, path)
            .filter(|v| xx_sys::mounts::is_gvfs_share(v))
            .cloned()
            .or_else(|| xx_sys::mounts::gvfs_share_at(gvfs_root.as_deref()?, path));
        if let Some(volume) = volume {
            let server = server_name(path, cx);
            if cx.has_global::<Unresponsive>() {
                cx.global_mut::<Unresponsive>().0.remove(&server);
            }
            self.remove_volume_now(volume, cx);
        }
    }

    pub(super) fn disconnect_server(
        &mut self,
        path: &Path,
        label: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let mounts = &mut cx.default_global::<SftpMounts>().0;
        let address = mounts
            .iter()
            .find_map(|(address, mount)| (mount.path() == path).then(|| address.clone()));
        let Some(mount) = address.and_then(|address| mounts.remove(&address)) else {
            return false;
        };
        let label = label.to_owned();
        let task = cx.background_spawn(async move { mount.disconnect() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let notice = match result {
                    Ok(()) => format!("Disconnected from {label}"),
                    Err(error) => format!("Couldn't disconnect from {label} · {error}"),
                };
                this.status_notice(notice, cx);
            });
        })
        .detach();
        true
    }
}

/// Connect to Server's form (N3, `design/ConnectToServer.dc.html` ① and ②): the address field
/// with its Recent servers menu, + to keep the address as a favourite, and the Favourites list.
/// Typing filters both lists; Up and Down highlight a favourite, and Enter connects to the
/// highlighted one, else to the typed address.
pub(super) struct ConnectForm {
    shell: WeakEntity<Shell>,
    address: Entity<TextField>,
    recent: RecentServers,
    recent_open: bool,
    highlight: Option<usize>,
    /// Why the address can't be used or kept, under the field.
    message: Option<String>,
    _typing: Subscription,
}

impl ConnectForm {
    fn new(shell: WeakEntity<Shell>, initial: String, cx: &mut Context<Self>) -> Self {
        let address = cx.new(|cx| {
            TextField::new(cx)
                .with_label("Server address")
                .with_trailing_inset(32.)
        });
        address.update(cx, |field, cx| {
            field.set_value(initial, cx);
            field.select_all();
        });
        let typing = cx.subscribe(&address, |form, _, _: &InputChanged, cx| {
            form.highlight = None;
            form.message = None;
            cx.notify();
        });
        Self {
            shell,
            address,
            recent: RecentServers::load(recent_file()),
            recent_open: false,
            highlight: None,
            message: None,
            _typing: typing,
        }
    }

    fn query(&self, cx: &App) -> String {
        self.address.read(cx).text().trim().to_owned()
    }

    fn shown_favourites(&self, cx: &App) -> Vec<(String, String)> {
        let query = self.query(cx);
        favourites(cx)
            .into_iter()
            .filter(|(title, address)| xx_core::servers::matches(&query, title, address))
            .collect()
    }

    fn shown_recent(&self, cx: &App) -> Vec<String> {
        let query = self.query(cx);
        self.recent
            .addresses()
            .iter()
            .filter(|address| xx_core::servers::matches(&query, "", address))
            .cloned()
            .collect()
    }

    fn step(&mut self, step: isize, cx: &mut Context<Self>) {
        let count = self.shown_favourites(cx).len();
        self.highlight = xx_core::servers::step_highlight(self.highlight, count, step);
        cx.notify();
    }

    /// Connect to the highlighted favourite, else the typed address.
    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let address = match self.highlight {
            Some(i) => self.shown_favourites(cx).get(i).map(|(_, a)| a.clone()),
            None => Some(self.query(cx)).filter(|address| !address.is_empty()),
        };
        let Some(address) = address else {
            return;
        };
        if let Err(error) = Server::parse_typed(&address) {
            self.message = Some(format!("{error:#}"));
            cx.notify();
            return;
        }
        let _ = self.shell.update(cx, |shell, cx| {
            shell.dismiss_network_dialog(window, cx);
            shell.connect_address(&address, window, cx);
        });
    }

    /// + : keep the typed address as a favourite (a network place Dolphin shows too).
    fn add_favourite(&mut self, cx: &mut Context<Self>) {
        let server = match Server::parse(&self.query(cx)) {
            Ok(server) => server,
            Err(error) => {
                self.message = Some(format!("{error:#}"));
                cx.notify();
                return;
            }
        };
        let title = server.title();
        let url = server.url().clone();
        let task = crate::places::change(
            move |file| xx_desktop::places::add_server_to_file(file, &title, &url),
            cx,
        );
        cx.spawn(async move |form, cx| {
            if let Err(error) = task.await {
                let _ = form.update(cx, |form, cx| {
                    form.message = Some(format!("Couldn't add the favourite · {error}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// − : forget the highlighted favourite.
    fn remove_favourite(&mut self, cx: &mut Context<Self>) {
        let Some((_, address)) = self
            .highlight
            .and_then(|i| self.shown_favourites(cx).get(i).cloned())
        else {
            return;
        };
        self.highlight = None;
        let target = PlaceTarget::Other(address);
        crate::places::change(
            move |file| xx_desktop::places::remove_place(file, &target),
            cx,
        )
        .detach_and_log_err(cx);
        cx.notify();
    }

    fn pick_recent(&mut self, address: String, window: &mut Window, cx: &mut Context<Self>) {
        self.recent_open = false;
        self.address
            .update(cx, |field, cx| field.set_value(address, cx));
        self.highlight = None;
        let focus = self.address.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn clear_recent(&mut self, cx: &mut Context<Self>) {
        self.recent.clear();
        self.recent_open = false;
        let recent = self.recent.clone();
        cx.background_spawn(async move {
            if let Err(error) = recent.save() {
                tracing::warn!("clearing recent servers: {error}");
            }
        })
        .detach();
        cx.notify();
    }

    fn recent_menu(&self, p: crate::theme::Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.shown_recent(cx);
        let empty = shown.is_empty();
        let rows = shown.into_iter().enumerate().map(|(i, address)| {
            let label = SharedString::from(address.clone());
            div()
                .id(("recent-server", i))
                .role(Role::MenuItem)
                .aria_label(label.clone())
                .h(px(32.))
                .flex()
                .items_center()
                .px(px(8.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|s| s.bg(p.muted))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .on_click(cx.listener(move |form, _: &ClickEvent, window, cx| {
                    form.pick_recent(address.clone(), window, cx)
                }))
                .child(label)
        });
        div()
            .id("recent-servers")
            .role(Role::Menu)
            .aria_label("Recent servers")
            .absolute()
            .top(px(40.))
            .right_0()
            .w(px(320.))
            .p(px(4.))
            .flex()
            .flex_col()
            .bg(p.surface)
            .border_1()
            .border_color(p.subtle_border)
            .rounded(px(6.))
            .shadow_md()
            .occlude()
            .on_mouse_down_out(cx.listener(|form, _, _, cx| {
                form.recent_open = false;
                cx.notify();
            }))
            .when(empty, |menu| {
                menu.child(
                    div()
                        .h(px(32.))
                        .flex()
                        .items_center()
                        .px(px(8.))
                        .text_color(p.text_muted)
                        .child("No recent servers"),
                )
            })
            .children(rows)
            .when(!self.recent.addresses().is_empty(), |menu| {
                menu.child(div().h(px(1.)).my(px(4.)).bg(p.subtle_border))
                    .child(
                        div()
                            .id("clear-recent-servers")
                            .role(Role::MenuItem)
                            .h(px(32.))
                            .flex()
                            .items_center()
                            .px(px(8.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .text_color(p.text_muted)
                            .hover(|s| s.bg(p.muted))
                            .on_click(
                                cx.listener(|form, _: &ClickEvent, _, cx| form.clear_recent(cx)),
                            )
                            .child("Clear Recent"),
                    )
            })
    }
}

impl Render for ConnectForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::palette(cx);
        let shown = self.shown_favourites(cx);
        if self.highlight.is_some_and(|i| i >= shown.len()) {
            self.highlight = None;
        }
        let highlight = self.highlight;
        let small_button = |id: &'static str, label: &'static str, glyph: &'static str| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .size(px(28.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|s| s.bg(p.muted))
                .on_mouse_down(MouseButton::Left, stop)
                .child(icon(glyph, 16., p.text_muted))
        };
        let rows: Vec<_> = shown
            .into_iter()
            .enumerate()
            .map(|(i, (title, address))| {
                let selected = highlight == Some(i);
                div()
                    .id(("favourite-server", i))
                    .role(Role::ListBoxOption)
                    .aria_label(SharedString::from(title.clone()))
                    .h(px(32.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(selected, |row| {
                        row.bg(p.selected).shadow(vec![inset_bar(p.selection)])
                    })
                    .when(!selected, |row| row.hover(|s| s.bg(p.muted)))
                    .on_click(cx.listener(move |form, event: &ClickEvent, window, cx| {
                        form.highlight = Some(i);
                        cx.notify();
                        if event.click_count() >= 2 {
                            form.connect(window, cx);
                        }
                    }))
                    .child(icon("globe", 16., p.text_muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(title),
                    )
                    .child(
                        div()
                            .max_w(px(220.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(12.))
                            .text_color(p.text_muted)
                            .child(address),
                    )
            })
            .collect();
        let empty = rows.is_empty();
        let filtered = !self.query(cx).is_empty();
        div()
            .key_context(CONNECT_CONTEXT)
            .on_action(cx.listener(|form, _: &NextServer, _, cx| form.step(1, cx)))
            .on_action(cx.listener(|form, _: &PreviousServer, _, cx| form.step(-1, cx)))
            .w(px(512.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child("Server address"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.address.clone())
                                    .child(
                                        div().absolute().top(px(4.)).right(px(4.)).child(
                                            crate::widgets::tip(
                                                "Recent servers",
                                                small_button(
                                                    "recent-servers-button",
                                                    "Recent servers",
                                                    "clock",
                                                )
                                                .on_click(cx.listener(
                                                    |form, _: &ClickEvent, _, cx| {
                                                        form.recent_open = !form.recent_open;
                                                        cx.notify();
                                                    },
                                                )),
                                            ),
                                        ),
                                    )
                                    .when(self.recent_open, |field| {
                                        field.child(
                                            deferred(self.recent_menu(p, cx)).with_priority(1),
                                        )
                                    }),
                            )
                            .child(crate::widgets::tip(
                                "Add to Favourites",
                                div()
                                    .id("add-favourite-server")
                                    .role(Role::Button)
                                    .aria_label("Add to Favourites")
                                    .size(px(36.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .border_1()
                                    .border_color(p.input_border)
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(p.muted))
                                    .on_mouse_down(MouseButton::Left, stop)
                                    .on_click(cx.listener(|form, _: &ClickEvent, _, cx| {
                                        form.add_favourite(cx)
                                    }))
                                    .child(icon("plus", 16., p.text)),
                            )),
                    )
                    .child(match &self.message {
                        Some(message) => div()
                            .text_size(px(12.))
                            .text_color(p.danger)
                            .whitespace_normal()
                            .child(message.clone()),
                        None => div().text_size(px(12.)).text_color(p.text_muted).child(
                            "smb://server/share, nfs://server/export, sftp://server/folder, \
                             \\\\server\\share, or a server name",
                        ),
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child("Favourites"),
                            )
                            .child(crate::widgets::tip(
                                "Remove from Favourites",
                                small_button(
                                    "remove-favourite-server",
                                    "Remove from Favourites",
                                    "minus",
                                )
                                .on_click(cx.listener(
                                    |form, _: &ClickEvent, _, cx| form.remove_favourite(cx),
                                )),
                            )),
                    )
                    .child(
                        div()
                            .id("favourite-servers")
                            .role(Role::ListBox)
                            .aria_label("Favourite servers")
                            .max_h(px(32. * 4. + 2. * 3. + 10.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .p(px(4.))
                            .border_1()
                            .border_color(p.input_border)
                            .rounded(px(6.))
                            .when(empty, |list| {
                                list.child(
                                    div()
                                        .h(px(32.))
                                        .flex()
                                        .items_center()
                                        .px(px(8.))
                                        .text_color(p.text_muted)
                                        .child(if filtered {
                                            "No favourite matches the address"
                                        } else {
                                            "No favourites yet. Type an address and press +."
                                        }),
                                )
                            })
                            .children(rows),
                    ),
            )
    }
}

/// The sign-in sheet (N4, `design/ConnectToServer.dc.html` ③): Guest or Registered user when
/// the server allows guests, Name, Domain (SMB only), Password, and "Remember this password"
/// when a Secret Service is there to keep it.
pub(super) struct SignIn {
    server: Server,
    mode: Option<Entity<SegmentedControl>>,
    name: Entity<TextField>,
    domain: Option<Entity<TextField>>,
    password: Entity<TextField>,
    remember: Option<Entity<Checkbox>>,
    refused: bool,
    _mode: Option<Subscription>,
}

impl SignIn {
    fn new(
        server: Server,
        auth: &Authentication,
        name: String,
        domain: String,
        cx: &mut Context<Self>,
    ) -> Self {
        let smb = server.protocol() == Protocol::Smb;
        let field = |label: &'static str, value: String, secure: bool, cx: &mut Context<Self>| {
            let field = cx.new(|cx| TextField::new(cx).with_label(label).secure(secure));
            field.update(cx, |field, cx| field.set_value(value, cx));
            field
        };
        let mode = (smb && auth.guest_supported).then(|| {
            cx.new(|_| {
                SegmentedControl::new(
                    "Connect as",
                    vec![
                        Item::new("guest", "Guest"),
                        Item::new("user", "Registered user"),
                    ],
                    Some("user".into()),
                )
            })
        });
        let watch = mode
            .as_ref()
            .map(|mode| cx.subscribe(mode, |_, _, _: &ValueChanged, cx| cx.notify()));
        let domain = smb.then(|| {
            let domain = if domain.is_empty() {
                "WORKGROUP".to_owned()
            } else {
                domain
            };
            field("Domain", domain, false, cx)
        });
        Self {
            mode,
            name: field("Name", name, false, cx),
            domain,
            password: field("Password", String::new(), true, cx),
            remember: auth
                .saving_supported
                .then(|| cx.new(|_| Checkbox::new("Remember this password", true))),
            refused: auth.failed,
            server,
            _mode: watch,
        }
    }

    fn guest(&self, cx: &App) -> bool {
        self.mode
            .as_ref()
            .is_some_and(|mode| mode.read(cx).value() == Some("guest"))
    }

    /// The field to type in first: the password once the name is known.
    fn first_field(&self, cx: &App) -> Entity<TextField> {
        if self.name.read(cx).text().is_empty() {
            self.name.clone()
        } else {
            self.password.clone()
        }
    }

    fn credentials(&self, cx: &App) -> Credentials {
        let guest = self.guest(cx);
        Credentials {
            username: self.name.read(cx).text().trim().to_owned(),
            domain: self
                .domain
                .as_ref()
                .map(|domain| domain.read(cx).text().trim().to_owned())
                .unwrap_or_default(),
            password: self.password.read(cx).text().to_owned(),
            guest,
            remember: !guest
                && self
                    .remember
                    .as_ref()
                    .is_some_and(|remember| remember.read(cx).is_checked()),
        }
    }
}

impl Render for SignIn {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::palette(cx);
        let guest = self.guest(cx);
        let row = |label: &'static str, field: Entity<TextField>| {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(div().w(px(88.)).flex_none().child(label))
                .child(div().flex_1().min_w_0().child(field))
        };
        div()
            .w(px(432.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(div().text_color(p.text_muted).child(self.server.label()))
            .children(self.mode.clone())
            .when(!guest, |sheet| {
                sheet
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .child(row("Name", self.name.clone()))
                            .children(self.domain.clone().map(|domain| row("Domain", domain)))
                            .child(row("Password", self.password.clone())),
                    )
                    .when(self.refused, |sheet| {
                        sheet.child(
                            div()
                                .id("sign-in-refused")
                                .role(Role::Alert)
                                .mt(px(-8.))
                                .pl(px(100.))
                                .text_size(px(12.))
                                .text_color(p.danger)
                                .child("The name or password is incorrect."),
                        )
                    })
                    .children(self.remember.clone())
            })
    }
}

/// The share picker's content (share backlog N2, `design/ConnectToServer.dc.html` ④): a
/// checkbox per share, administrative shares behind "Show hidden shares", and a field for a
/// share the server doesn't list.
pub(super) struct SharePicker {
    host: String,
    /// NFS: the choices are exported folders, by path.
    nfs: bool,
    shares: Vec<(Share, Entity<Checkbox>)>,
    show_hidden: Entity<Checkbox>,
    typed: Entity<TextField>,
    _hidden: Subscription,
}

impl SharePicker {
    fn new(host: String, shares: Vec<Share>, nfs: bool, cx: &mut Context<Self>) -> Self {
        let visible = shares.iter().filter(|share| !share.hidden).count();
        let shares: Vec<_> = shares
            .into_iter()
            .map(|share| {
                let label = String::from_utf8_lossy(&share.name).into_owned();
                // With one share there is nothing to choose: it starts ticked.
                let ticked = visible == 1 && !share.hidden;
                let checkbox = cx.new(|_| Checkbox::new(label, ticked));
                (share, checkbox)
            })
            .collect();
        let show_hidden = cx.new(|_| Checkbox::new("Show hidden shares", false));
        let hidden = cx.subscribe(&show_hidden, |_, _, _: &ChangeRequested, cx| cx.notify());
        let typed = cx.new(|cx| {
            TextField::new(cx).with_label(if nfs {
                "Type a folder's path"
            } else {
                "Type a share name"
            })
        });
        Self {
            host,
            nfs,
            shares,
            show_hidden,
            typed,
            _hidden: hidden,
        }
    }

    /// The ticked shares that are on show, then a typed name if there is one.
    fn chosen(&self, cx: &App) -> Vec<Vec<u8>> {
        let show_hidden = self.show_hidden.read(cx).is_checked();
        let mut names: Vec<Vec<u8>> = self
            .shares
            .iter()
            .filter(|(share, checkbox)| {
                (show_hidden || !share.hidden) && checkbox.read(cx).is_checked()
            })
            .map(|(share, _)| share.name.clone())
            .collect();
        let typed = self.typed.read(cx).text().trim().trim_matches('/');
        // An NFS path is absolute: "srv/media" means /srv/media.
        let typed = if self.nfs && !typed.is_empty() {
            format!("/{typed}")
        } else {
            typed.to_owned()
        };
        if !typed.is_empty() && !names.iter().any(|name| name == typed.as_bytes()) {
            names.push(typed.into_bytes());
        }
        names
    }
}

impl Render for SharePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::palette(cx);
        let show_hidden = self.show_hidden.read(cx).is_checked();
        let any_hidden = self.shares.iter().any(|(share, _)| share.hidden);
        let rows: Vec<_> = self
            .shares
            .iter()
            .filter(|(share, _)| show_hidden || !share.hidden)
            .map(|(_, checkbox)| {
                div()
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .child(checkbox.clone())
            })
            .collect();
        let empty = rows.is_empty();
        div()
            .w(px(440.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(div().text_color(p.text_muted).child(if self.nfs {
                format!(
                    "Tick the folders “{}” exports to connect to. The first one opens. \
                     xxplorer opens NFS shares read-only for now.",
                    self.host
                )
            } else {
                format!(
                    "Tick the shares on “{}” to connect to. The first one opens.",
                    self.host
                )
            }))
            .child(
                div()
                    .id("share-picker-list")
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .p(px(4.))
                    .border_1()
                    .border_color(p.border)
                    .rounded(px(6.))
                    .when(empty, |list| {
                        list.child(div().px(px(8.)).py(px(6.)).text_color(p.text_muted).child(
                            if self.nfs {
                                "The server lists no folders. Type a folder's path below."
                            } else {
                                "The server lists no shares. Type a share name below."
                            },
                        ))
                    })
                    .children(rows),
            )
            .when(any_hidden, |picker| picker.child(self.show_hidden.clone()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.text_muted)
                            .child(if self.nfs {
                                "Or type a folder's path"
                            } else {
                                "Or type a share name"
                            }),
                    )
                    .child(self.typed.clone()),
            )
    }
}

impl Shell {
    /// Ask which of `server`'s shares to connect to; Connect mounts each with `credentials`.
    fn prompt_choose_shares(
        &mut self,
        server: Server,
        shares: Vec<Share>,
        credentials: Option<Credentials>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host = server.url().host_str().unwrap_or_default().to_owned();
        let nfs = server.protocol() == Protocol::Nfs;
        let picker = cx.new(|cx| SharePicker::new(host.clone(), shares, nfs, cx));
        let title = if nfs {
            format!("Choose folders on “{host}”")
        } else {
            format!("Choose shares on “{host}”")
        };
        let connect = cx.weak_entity();
        let close = cx.weak_entity();
        let chosen = picker.clone();
        let dialog = cx.new(move |cx| {
            let mut dialog = Dialog::with_content(title, move || {
                let connect = connect.clone();
                let close = close.clone();
                let chosen = chosen.clone();
                let server = server.clone();
                let credentials = credentials.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(chosen.clone())
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("Cancel")
                                    .id(0)
                                    .variant(Variant::Outline)
                                    .on_activate(move |window, cx| {
                                        let _ = close.update(cx, |shell, cx| {
                                            shell.dismiss_network_dialog(window, cx)
                                        });
                                    }),
                            )
                            .child(Button::new("Connect").id(1).on_activate(move |window, cx| {
                                let names = chosen.read(cx).chosen(cx);
                                if names.is_empty() {
                                    return;
                                }
                                let server = server.clone();
                                let credentials = credentials.clone();
                                let _ = connect.update(cx, |shell, cx| {
                                    shell.dismiss_network_dialog(window, cx);
                                    shell.connect_shares(server, names, credentials, window, cx);
                                });
                            })),
                    )
            });
            dialog.set_open(true, cx);
            dialog
        });
        let _ = picker;
        self.show_network_dialog(dialog, None, window, cx);
    }

    /// Mount each chosen share in turn and open the first that mounts. Shares that fail are
    /// named in the status line; a share that wants its own sign-in gets the sheet.
    fn connect_shares(
        &mut self,
        server: Server,
        names: Vec<Vec<u8>>,
        credentials: Option<Credentials>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.network_connecting {
            self.status_notice("A server connection is already pending".into(), cx);
            return;
        }
        self.network_connecting = true;
        let count = names.len();
        self.status_notice(
            format!(
                "Connecting to {count} {} on {}…",
                if count == 1 { "share" } else { "shares" },
                server.url().host_str().unwrap_or_default()
            ),
            cx,
        );
        let root = server.clone();
        let kept = credentials.clone();
        let task = cx.background_spawn(async move {
            let mut opened = None;
            let mut failed = Vec::new();
            let mut sign_in = None;
            for name in names {
                let share = root.with_share(&name);
                let mounted = match share.protocol() {
                    Protocol::Nfs => xx_sys::network::mount_nfs(&share).map(MountResult::Mounted),
                    _ => xx_sys::network::mount_smb(&share, credentials.clone()),
                };
                match mounted {
                    Ok(MountResult::Mounted(path)) => {
                        opened.get_or_insert((path, share.uri().to_owned()));
                    }
                    Ok(MountResult::Authentication(auth)) => {
                        if sign_in.is_none() {
                            sign_in = Some((share, auth));
                        }
                    }
                    Err(error) => {
                        failed.push(format!("{} · {error:#}", String::from_utf8_lossy(&name)))
                    }
                }
            }
            (opened, failed, sign_in)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (opened, failed, sign_in) = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.network_connecting = false;
                this.notice = None;
                if let Some((path, address)) = opened {
                    if let Ok(server) = Server::parse(&address) {
                        remember_title(&path, &server, cx);
                    }
                    remember_recent(address, cx);
                    this.navigate(path, cx);
                }
                if !failed.is_empty() {
                    this.status_notice(failed.join(" · "), cx);
                }
                if let Some((share, auth)) = sign_in {
                    this.prompt_server_auth(share, auth, kept.as_ref(), window, cx);
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::volumes::Volumes;

    fn shell_on<'a>(
        dir: &Path,
        cx: &'a mut gpui::TestAppContext,
    ) -> (Entity<Shell>, &'a mut gpui::VisualTestContext) {
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::ShadcnDark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
            cx.set_global(Volumes { list: Vec::new() });
        });
        let path = dir.to_path_buf();
        cx.add_window_view(|_, cx| Shell::new(path, cx))
    }

    /// N7: a share's root is named for people in the title and the path bar; a typed NFS
    /// address deeper than its export names the folder it opened.
    #[gpui::test]
    fn shares_are_named_for_people(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let smb = dir.path().join("gvfs/smb-share:server=nas,share=media");
        let nfs = dir.path().join("gvfs/nfs:host=nas,prefix=%2Fmnt%2Fraid6");
        std::fs::create_dir_all(smb.join("Films")).unwrap();
        std::fs::create_dir_all(nfs.join("temp/deeper")).unwrap();
        let (shell, visual) = shell_on(&smb, cx);
        shell.read_with(visual, |s, _| {
            assert_eq!(s.tab_title(), "media on nas");
            assert_eq!(s.share_root.as_ref().map(|(root, _)| root), Some(&smb));
        });
        shell.update(visual, |s, cx| s.navigate(smb.join("Films"), cx));
        shell.read_with(visual, |s, _| {
            assert_eq!(s.tab_title(), "Films");
            assert_eq!(
                s.share_root.as_ref().map(|(_, label)| &label[..]),
                Some("media on nas")
            );
            // Copy path keeps the real path.
            assert_eq!(s.location, smb.join("Films"));
        });
        // nfs://nas/mnt/raid6/temp mounted the export /mnt/raid6: the folder is "temp on nas".
        shell.update(visual, |s, cx| {
            let server = Server::parse("nfs://nas/mnt/raid6/temp").unwrap();
            remember_title(&nfs.join("temp"), &server, cx);
            s.navigate(nfs.join("temp/deeper"), cx);
        });
        shell.read_with(visual, |s, _| {
            assert_eq!(
                s.share_root.clone(),
                Some((nfs.join("temp"), "temp on nas".to_owned()))
            );
        });
        shell.update(visual, |s, cx| s.navigate(nfs.clone(), cx));
        shell.read_with(visual, |s, _| assert_eq!(s.tab_title(), "raid6 on nas"));
        // A plain folder has no share.
        shell.update(visual, |s, cx| s.navigate(dir.path().to_path_buf(), cx));
        shell.read_with(visual, |s, _| assert_eq!(s.share_root, None));
    }
}
