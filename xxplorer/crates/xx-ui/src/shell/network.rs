//! Connect to Server (share backlog N1–N4): the address form with Favourites and Recent
//! servers, the sign-in sheet, the share picker, and Disconnect (N8).

use std::collections::HashMap;
#[cfg(unix)]
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context as _;

use crate::scale::px;
use gpui::{
    App, ClickEvent, Context, Entity, Focusable, Global, KeyBinding, MouseButton, Role,
    SharedString, Subscription, WeakEntity, Window, deferred, div, prelude::*,
};
use mkit::button::{Button, Variant};
use mkit::checkbox::{ChangeRequested, Checkbox};
use mkit::dialog::{Dialog, OpenChanged};
use mkit::segmented_control::{Item, SegmentedControl, ValueChanged};
use mkit::select::{OptionItem, Select};
use mkit::text_field::{InputChanged, TextField};
use xx_core::problem::{Kind, Problem};
use xx_core::servers::{NfsVersion, RecentServers, ServerOptions};
use xx_desktop::places::PlaceTarget;
use xx_sys::network::{
    Authentication, Credentials, MountResult, Protocol, Server, Share, ShareList, Typed, sftp,
};

use super::mutations::{AcceptFileOperation, CONTEXT as FORM_CONTEXT};
use super::{PaneEvent, Shell};
use crate::widgets::{icon, stop};

#[derive(Default)]
pub(super) struct SftpMounts(pub(super) HashMap<String, sftp::Mount>);
impl Global for SftpMounts {}

/// How long quitting waits for the SFTP folders to be unmounted.
#[cfg(target_os = "macos")]
const LEAVE: Duration = Duration::from_secs(5);

/// The folder SFTP folders are mounted in.
#[cfg(target_os = "macos")]
fn sftp_folder() -> PathBuf {
    std::env::temp_dir().join("xxplorer/sftp")
}

/// Unmount the SFTP folders when xxplorer quits, and at launch those a crash left behind.
/// xxplorer serves them itself (MAC-N5), so without it every program that looks at one hangs
/// until a timeout.
#[cfg(target_os = "macos")]
pub(crate) fn init(cx: &mut App) {
    cx.background_executor()
        .spawn(async { sftp::sweep(&sftp_folder()) })
        .detach();
    cx.on_app_quit(|cx| {
        let mounts = std::mem::take(&mut cx.default_global::<SftpMounts>().0);
        // Here and not in the future below, for which GPUI waits only a fifth of a second.
        leave(mounts.into_values().map(|mount| move || drop(mount)), LEAVE);
        async {}
    })
    .detach();
}

/// Run every one of `work` at once, and wait for them, but no longer than `limit`.
#[cfg(target_os = "macos")]
fn leave<F: FnOnce() + Send + 'static>(work: impl Iterator<Item = F>, limit: Duration) {
    let (done, wait) = std::sync::mpsc::channel::<()>();
    for one in work {
        let done = done.clone();
        std::thread::spawn(move || {
            one();
            drop(done);
        });
    }
    drop(done);
    // Nothing is ever sent: this ends when the last one is done.
    let _ = wait.recv_timeout(limit);
}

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
    #[cfg(target_os = "macos")]
    SystemPicker,
    Ready(PathBuf),
    /// A folder xxplorer mounted, and for SFTP how to find out whether xs can copy there.
    Sftp(sftp::Mount, Option<xx_sys::network::xs::Probe>),
    Authentication(Authentication),
    ReviewHost(sftp::HostKey),
    /// An SMB server without a share: what it offers, for the picker (share backlog N2).
    Shares(Vec<Share>),
}

/// The destination travels with the attempt, including sign-in or SSH host verification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ConnectDestination {
    CurrentPane,
    RightPane,
    /// Paste from another computer (LAB-12): copy what it has copied, once it is mounted.
    #[cfg_attr(windows, allow(dead_code, reason = "not on Windows yet"))]
    PasteFrom,
}

impl ConnectDestination {
    fn parse(self, address: &str) -> anyhow::Result<Typed> {
        let address = address.trim();
        if self == Self::CurrentPane {
            return Server::parse_typed(address);
        }
        const HELP: &str = "Enter an address such as sftp://user@server/folder or \
             xs://server/folder";
        anyhow::ensure!(!address.is_empty(), "{HELP}");
        // The folder itself is SFTP's, so that it can be changed; copies use xs.
        let link = xx_sys::network::sftp_for_xs(address).transpose()?;
        let address = link.as_deref().unwrap_or(address);
        let typed = if address.contains("://") {
            Server::parse_typed(address)
        } else {
            Server::parse_typed(&format!("sftp://{address}"))
        }
        .map_err(|_| anyhow::anyhow!("{HELP}"))?;
        anyhow::ensure!(typed.server.protocol() == Protocol::Sftp, "{HELP}");
        Ok(typed)
    }

    /// A host typed alone, as each address to try in order: xs (Linux), SFTP, and SMB for the
    /// current pane, which takes any share. None for anything more than a host, and for Connect
    /// via SFTP, whose folder can be changed: xs only copies there.
    fn host_choices(self, address: &str) -> Option<Vec<Server>> {
        let address = address.trim();
        if self == Self::RightPane || !xx_sys::network::host_only(address) {
            return None;
        }
        let mut schemes = Vec::new();
        if cfg!(target_os = "linux") {
            schemes.push("xs");
        }
        schemes.push("sftp");
        if self == Self::CurrentPane {
            schemes.push("smb");
        }
        (schemes.into_iter())
            .map(|scheme| Server::parse(&format!("{scheme}://{address}")).ok())
            .collect()
    }

    fn shows(self, address: &str) -> bool {
        self == Self::CurrentPane || address.starts_with("sftp://") || address.starts_with("xs://")
    }
}

/// The dialog Connect to Server shows now: the form, the sign-in sheet, the share picker or
/// the Disconnect question. One at a time.
pub(super) struct NetworkDialog {
    pub dialog: Entity<Dialog>,
    _dismissed: Subscription,
}

fn recent_file() -> PathBuf {
    xx_core::servers::default_file()
}

/// Options chosen in Connect to Server for this run, by address (N16, N17): for an address
/// that isn't a favourite, and for a favourite's until its bookmark has them.
#[derive(Default)]
struct OptionsThisRun(Vec<(String, ServerOptions)>);
impl Global for OptionsThisRun {}

/// The options for `address`: chosen this run, else kept with a favourite on the same share.
fn options_chosen(address: &str, cx: &App) -> ServerOptions {
    let run = cx
        .try_global::<OptionsThisRun>()
        .map(|run| run.0.as_slice())
        .unwrap_or_default();
    let places = crate::places::get(cx);
    let places = places.server_options.as_slice();
    // Exactly this address first, then one on the same share (a share picked from a server).
    let exact =
        |list: &[(String, ServerOptions)]| list.iter().rev().find(|(a, _)| a == address).cloned();
    let near = |list: &[(String, ServerOptions)]| {
        (list.iter().rev())
            .find(|(a, _)| xx_core::servers::same_share(address, a))
            .cloned()
    };
    exact(run)
        .or_else(|| exact(places))
        .or_else(|| near(run))
        .or_else(|| near(places))
        .map(|(_, options)| options)
        .unwrap_or_default()
}

/// N16: the options to mount `server` with through the kernel client, when it should be: the
/// client chosen for it, the mount helper installed, and an SMB share or an NFS export named.
fn kernel_choice(server: &Server, cx: &App) -> Option<ServerOptions> {
    if !matches!(server.protocol(), Protocol::Smb | Protocol::Nfs) || server.share().is_none() {
        return None;
    }
    let options = options_chosen(server.uri(), cx);
    (options.kernel && kernel_client_installed()).then_some(options)
}

/// The NFS version menu's "let the client choose".
const AUTOMATIC: &str = "auto";

fn nfs_version_label(version: NfsVersion) -> &'static str {
    match version {
        NfsVersion::V3 => "3",
        NfsVersion::V4 => "4.0",
        NfsVersion::V4_1 => "4.1",
        NfsVersion::V4_2 => "4.2",
    }
}

fn kernel_client_installed() -> bool {
    #[cfg(target_os = "linux")]
    return xx_sys::kernel_mount::available();
    #[cfg(not(target_os = "linux"))]
    false
}

/// Put a server that just mounted at the top of Recent (N3), off the UI thread.
fn remember_recent(address: String, cx: &App) {
    cx.background_spawn(async move {
        let mut recent = RecentServers::load(recent_file());
        if recent.record_address(&address)
            && let Err(error) = recent.save()
        {
            tracing::warn!("saving recent servers: {error}");
        }
    })
    .detach();
}

/// What a connection is to: one server, or a host typed alone, tried as each of its addresses
/// in turn ([`pick_host`]).
enum Choices {
    One(Server),
    Host(Vec<Server>),
}

/// How long a host typed alone has to answer on its SSH port before SMB is tried.
const SSH_ANSWERS: Duration = Duration::from_secs(2);

/// A host typed alone (`mbp.local`, `nas`): if its SSH port answers, xs, then SFTP; else SMB
/// when the destination takes it. xs signs in without asking, so any trouble there (no xs on
/// the host, a password, an unknown key) falls to SFTP, which asks. Answers the server used.
fn pick_host(
    choices: Vec<Server>,
    credentials: Option<Credentials>,
) -> anyhow::Result<(Server, Connection)> {
    let find = |protocol| choices.iter().find(|s| s.protocol() == protocol).cloned();
    let sftp = find(Protocol::Sftp).context("No SFTP address for this host")?;
    if !sftp::answers(&sftp, &xx_desktop::xdg::home(), SSH_ANSWERS) {
        let last = find(Protocol::Smb).unwrap_or(sftp);
        let connection = open(&last, credentials, None, None)?;
        return Ok((last, connection));
    }
    if let Some(xs) = find(Protocol::Xs) {
        match open(&xs, None, None, None) {
            Ok(connection) => return Ok((xs, connection)),
            Err(error) => tracing::info!("{}: {error:#}; trying SFTP", xs.uri()),
        }
    }
    let connection = open(&sftp, credentials, None, None)?;
    Ok((sftp, connection))
}

/// Copies onto and off an SFTP folder go through xs if the server turns out to have it; the
/// server bar says which.
fn copy_through_xs(probe: xx_sys::network::xs::Probe, cx: &mut App) {
    // On a thread of its own: it waits on the server.
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || tx.send_blocking(probe.run()));
    cx.spawn(async move |cx| {
        if rx.recv().await == Ok(true) {
            cx.update(|cx| cx.refresh_windows());
        }
    })
    .detach();
}

/// Connect to `remote` by its own protocol, off the UI thread. `existing` is its mount, if
/// xxplorer has one already.
fn open(
    remote: &Server,
    credentials: Option<Credentials>,
    accepted: Option<sftp::HostKey>,
    existing: Option<PathBuf>,
) -> anyhow::Result<Connection> {
    Ok(match (existing, remote.protocol()) {
        (Some(path), _) => Connection::Ready(path),
        (None, Protocol::Smb | Protocol::Afp) if remote.share().is_none() => {
            match xx_sys::network::list_smb_shares(remote, credentials)? {
                #[cfg(target_os = "macos")]
                ShareList::SystemPicker => Connection::SystemPicker,
                ShareList::Listed(shares) => Connection::Shares(shares),
                ShareList::Authentication(auth) => Connection::Authentication(auth),
            }
        }
        (None, Protocol::Smb) => match xx_sys::network::mount_smb(remote, credentials)? {
            MountResult::Mounted(path) => Connection::Ready(path),
            MountResult::Authentication(auth) => Connection::Authentication(auth),
        },
        (None, Protocol::Nfs) if remote.share().is_none() => {
            Connection::Shares(xx_sys::network::list_nfs_exports(remote)?)
        }
        (None, Protocol::Nfs) => Connection::Ready(xx_sys::network::mount_nfs(remote)?),
        #[cfg(target_os = "linux")]
        (None, Protocol::Xs) => {
            let runtime = std::env::var_os("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .ok_or_else(|| anyhow::anyhow!("XDG_RUNTIME_DIR is required for xs mounts"))?;
            let mount = xx_sys::network::xs::connect(
                remote,
                &runtime.join("xxplorer/ssh"),
                &runtime.join("xxplorer/xs"),
            )?;
            Connection::Sftp(mount, None)
        }
        #[cfg(not(target_os = "linux"))]
        (None, Protocol::Xs) => anyhow::bail!("xs browsing needs FUSE"),
        // AFP volumes and WebDAV folders, through NetFS (MAC-N6).
        #[cfg(target_os = "macos")]
        (None, Protocol::Afp | Protocol::WebDav) => {
            match xx_sys::network::mount_netfs(remote, credentials)? {
                MountResult::Mounted(path) => Connection::Ready(path),
                MountResult::Authentication(auth) => Connection::Authentication(auth),
            }
        }
        #[cfg(not(target_os = "macos"))]
        (None, Protocol::Afp | Protocol::WebDav) => {
            anyhow::bail!("Only a Mac connects to WebDAV and AFP")
        }
        (None, Protocol::Sftp) => {
            #[cfg(target_os = "macos")]
            let runtime = sftp_folder();
            #[cfg(windows)]
            let runtime = xx_desktop::xdg::cache_home().join("xxplorer/sftp");
            #[cfg(target_os = "linux")]
            let runtime = std::env::var_os("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .ok_or_else(|| anyhow::anyhow!("XDG_RUNTIME_DIR is required for SFTP mounts"))?
                .join("xxplorer/sftp");
            let directories = sftp::Directories {
                home: xx_desktop::xdg::home(),
                data: xx_desktop::xdg::config_home().join("xxplorer/ssh"),
                runtime,
            };
            match sftp::connect(remote, directories, credentials, accepted)? {
                sftp::Outcome::Mounted(mount, probe) => Connection::Sftp(mount, Some(probe)),
                sftp::Outcome::Authentication(auth) => Connection::Authentication(auth),
                sftp::Outcome::ReviewHost(key) => Connection::ReviewHost(key),
            }
        }
    })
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
#[cfg(unix)]
struct Unresponsive(HashSet<String>);
#[cfg(unix)]
impl Global for Unresponsive {}

/// Whether `path` is on a network volume in the mount table (fstab NFS or CIFS, GVfs), or on a
/// share that Windows opens by its name.
pub(crate) fn on_network_volume(path: &Path, cx: &App) -> bool {
    #[cfg(windows)]
    if xx_sys::mounts::is_remote(path) {
        return true;
    }
    crate::volumes::containing(&crate::volumes::list(cx), path)
        .is_some_and(|v| v.kind == xx_sys::mounts::VolumeKind::Network)
}

/// Where the share holding `path` is mounted: xxplorer's own, GVfs, or a network volume in the
/// mount table. Read from what is known already; it never touches the share.
fn share_mount(path: &Path, cx: &App) -> Option<PathBuf> {
    share_root(path, cx).map(|(root, _)| root).or_else(|| {
        crate::volumes::containing(&crate::volumes::list(cx), path)
            .filter(|v| v.kind == xx_sys::mounts::VolumeKind::Network)
            .and_then(|v| v.mount_point.clone())
    })
}

/// The server holding `path`, by name, for "nas isn't responding".
pub(super) fn server_name(path: &Path, cx: &App) -> String {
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

/// Connect to Server's line under the address field.
#[cfg(target_os = "linux")]
const FORM_HINT: &str = "smb://server/share, nfs://server/export, sftp://server/folder, \
     xs://host/folder, \\\\server\\share, or a server name";
#[cfg(not(target_os = "linux"))]
const FORM_HINT: &str = "smb://server/share, nfs://server/export, sftp://server/folder, \
     \\\\server\\share, or a server name";

/// The folder an xs copy last changed. The copy writes on the far side, not through the mount,
/// so no watcher sees it: panes showing that folder list it again.
#[derive(Default)]
struct RemoteChanged(PathBuf);
impl Global for RemoteChanged {}

/// An xs copy onto `folder` (on an xs or SFTP mount) ended: panes showing it list it again.
pub(crate) fn remote_folder_changed(folder: PathBuf, cx: &mut App) {
    cx.set_global(RemoteChanged(folder));
}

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

/// Servers chosen to connect at login (MAC-N7, N15): the list in xxplorer's settings folder.
fn login_list() -> xx_sys::login_servers::LoginServers {
    xx_sys::login_servers::LoginServers::in_folder(&xx_desktop::xdg::config_home().join("xxplorer"))
}

/// Keep the login agent pointing at this app (it may have moved) while any server is chosen.
#[cfg(target_os = "macos")]
fn update_login_agent(wanted: bool) -> std::io::Result<()> {
    let agents = xx_desktop::xdg::home().join("Library/LaunchAgents");
    let program = std::env::current_exe()?;
    xx_sys::login_servers::update_agent(&agents, &program, wanted).map(drop)
}

/// Keep the autostart entry pointing at this app (it may have moved) while any server is chosen
/// (N15).
#[cfg(target_os = "linux")]
fn update_login_agent(wanted: bool) -> std::io::Result<()> {
    let autostart = xx_desktop::xdg::config_home().join("autostart");
    let program = std::env::current_exe()?;
    xx_sys::login_servers::update_autostart(&autostart, &program, wanted).map(drop)
}

/// Nothing connects at login on Windows yet ([`can_connect_at_login`]).
#[cfg(windows)]
fn update_login_agent(_: bool) -> std::io::Result<()> {
    Ok(())
}

fn can_connect_at_login(server: &Server) -> bool {
    cfg!(unix) && xx_sys::login_servers::can_connect_at_login(server)
}

/// What failed at the last login, for the first window to say once.
struct LoginFailures(Option<String>);
impl Global for LoginFailures {}

pub(super) fn login_servers_at_start(cx: &mut App) {
    let task = cx.background_spawn(async move {
        if !login_list().list().is_empty()
            && let Err(error) = update_login_agent(true)
        {
            tracing::warn!("the login agent wasn't updated: {error}");
        }
        let folder = xx_desktop::xdg::config_home().join("xxplorer");
        let failed = xx_sys::login_servers::take_failures(&folder);
        (!failed.is_empty()).then(|| format!("Didn't connect at login: {}", failed.join(" · ")))
    });
    cx.spawn(async move |cx| {
        if let Some(text) = task.await {
            cx.update(|cx| cx.set_global(LoginFailures(Some(text))));
            // A window already open says it now.
            cx.update(|cx| cx.refresh_windows());
        }
    })
    .detach();
}

/// Say what failed at the last login, once, in the first window that asks.
pub(super) fn tell_login_failures(cx: &mut Context<Shell>) {
    let Some(text) = cx
        .try_global::<LoginFailures>()
        .and_then(|failures| failures.0.clone())
    else {
        return;
    };
    cx.set_global(LoginFailures(None));
    cx.spawn(async move |this, cx| {
        let _ = this.update(cx, |this, cx| this.status_notice(text, cx));
    })
    .detach();
}

/// The server a sidebar entry stands for, when it can connect at login: a saved server, or a
/// mounted share by its mount source (on Linux, by what the mount table or GVfs says, N12).
pub(super) fn login_server(item: &super::sidebar::SidebarItem) -> Option<Server> {
    use super::sidebar::SidebarItem;
    let address = match item {
        SidebarItem::Place(place) => match &place.target {
            xx_desktop::places::PlaceTarget::Other(address) => Some(address.clone()),
            _ => None,
        },
        #[cfg(target_os = "macos")]
        SidebarItem::Volume(volume) => {
            xx_sys::mounts::share_address(&volume.fs_type, &volume.source)
        }
        #[cfg(target_os = "linux")]
        SidebarItem::Volume(volume) => volume
            .mount_point
            .as_deref()
            .and_then(|root| xx_sys::share_info::lookup(root, &|_| None))
            // As the user it was opened as, whose password the keyring has (N15).
            .and_then(|info| as_user(&info.address?, info.user.as_deref())),
        _ => None,
    }?;
    Server::parse(&address).ok().filter(can_connect_at_login)
}

pub(super) fn connects_at_login(server: &Server) -> bool {
    login_list().contains(server)
}

impl Shell {
    /// Connect at Login, ticked or not, from a sidebar entry's menu.
    pub(super) fn toggle_login_server(&mut self, server: Server, cx: &mut Context<Self>) {
        let on = !connects_at_login(&server);
        let label = server.label();
        let list = login_list();
        let result = list
            .set(&server, on)
            .and_then(|()| update_login_agent(!list.list().is_empty()));
        match result {
            Ok(()) if on => self.status_confirm(format!("{label} will connect at login"), cx),
            Ok(()) => self.status_confirm(format!("{label} won't connect at login"), cx),
            Err(error) => {
                self.status_notice(format!("Couldn't change Connect at Login · {error}"), cx)
            }
        }
    }
}

/// `vnc://host`: Connect to Server opens it in the Mac's Screen Sharing, as Finder's does
/// (MAC-N6). Linux has no such app to hand it to, so there it is an address like any other.
fn screen_sharing(address: &str) -> bool {
    cfg!(target_os = "macos")
        && address
            .trim()
            .get(..6)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("vnc://"))
}

impl Shell {
    /// Open `address` (`vnc://host`) in Screen Sharing, off the UI thread.
    pub(super) fn share_screen(&mut self, address: String, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        {
            let task =
                cx.background_spawn(async move { xx_sys::network::open_screen_sharing(&address) });
            self.report_screen_sharing(task, cx);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = address;
            self.status_notice("Screen sharing opens from a Mac".into(), cx);
        }
    }

    /// Share the screen of `name`, a Mac nearby: Bonjour says where, then Screen Sharing opens.
    #[cfg(target_os = "macos")]
    pub(super) fn share_screen_of(&mut self, name: String, cx: &mut Context<Self>) {
        self.status_notice(format!("Opening {name}’s screen…"), cx);
        let task = cx.background_spawn(async move {
            let address = xx_sys::nearby::screen_address(&name)?;
            xx_sys::network::open_screen_sharing(&address)
        });
        self.report_screen_sharing(task, cx);
    }

    #[cfg(target_os = "macos")]
    fn report_screen_sharing(
        &mut self,
        task: gpui::Task<anyhow::Result<()>>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            if let Err(error) = task.await {
                let _ = this.update(cx, |this, cx| this.status_notice(format!("{error:#}"), cx));
            }
        })
        .detach();
    }
}

/// A path under a GVfs share that isn't mounted (a bookmark, a recent file or a restored tab
/// from when it was): the share's address and the path inside it (N15). Only the share's own
/// folder is looked at, which GVfs answers from its mount table without asking the server.
#[cfg(target_os = "linux")]
pub(crate) fn unmounted_share(path: &Path) -> Option<(Server, PathBuf)> {
    let (root, _) = xx_sys::mounts::gvfs_share_root(path)?;
    if std::fs::symlink_metadata(&root).is_ok() {
        return None;
    }
    let name = root.file_name()?.to_string_lossy();
    // As the same user, so the password remembered for them is found.
    let user = name
        .split_once(':')
        .map_or("", |(_, fields)| fields)
        .split(',')
        .find_map(|field| field.strip_prefix("user="));
    let address = as_user(&xx_sys::mounts::gvfs_address(&name)?, user)?;
    let server = Server::parse(&address).ok()?;
    let inside = path.strip_prefix(&root).ok()?.to_path_buf();
    Some((server, inside))
}

/// `address` with `user` in it, when it has none of its own.
#[cfg(target_os = "linux")]
fn as_user(address: &str, user: Option<&str>) -> Option<String> {
    let mut url = url::Url::parse(address).ok()?;
    if let Some(user) = user.filter(|u| !u.is_empty())
        && url.username().is_empty()
    {
        url.set_username(user).ok()?;
    }
    Some(url.to_string())
}

/// A Mac mounts shares where it is told (MAC-N7 reconnects them at login), and Windows signs in
/// to them by itself.
#[cfg(not(target_os = "linux"))]
pub(crate) fn unmounted_share(_: &Path) -> Option<(Server, PathBuf)> {
    None
}

/// The computers nearby that share files, for the sidebar's Network: from Bonjour on a Mac
/// (MAC-N2), from Avahi and WS-Discovery on Linux (N13).
#[derive(Default)]
pub(super) struct Nearby(pub Vec<xx_sys::nearby::Computer>);
impl Global for Nearby {}

/// Keep [`Nearby`] current for as long as the app runs.
pub(super) fn watch_nearby(cx: &mut App) {
    let (tx, rx) = async_channel::unbounded();
    if let Err(error) = xx_sys::nearby::watch(move |computers| {
        let _ = tx.send_blocking(computers);
    }) {
        tracing::info!("not looking for computers nearby: {error}");
        return;
    }
    cx.spawn(async move |cx| {
        while let Ok(mut computers) = rx.recv().await {
            // A burst of replies (a network coming up) draws once.
            while let Ok(newer) = rx.try_recv() {
                computers = newer;
            }
            cx.update(|cx| {
                cx.set_global(Nearby(computers));
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

/// xxplorer's own SFTP and xs mounts: where each is, and its address (N12).
pub(crate) fn own_mounts(cx: &App) -> Vec<(PathBuf, String)> {
    cx.try_global::<SftpMounts>()
        .map(|mounts| {
            mounts
                .0
                .iter()
                .map(|(uri, mount)| (mount.path().to_path_buf(), uri.clone()))
                .collect()
        })
        .unwrap_or_default()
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
    // Windows knows which share a path is on, with or without a drive letter (WIN-N03).
    #[cfg(windows)]
    if let Some(found) = xx_sys::network::share_at(path) {
        return Some(found);
    }
    let volumes = crate::volumes::list(cx);
    let share = crate::volumes::containing(&volumes, path)?
        .mount_point
        .clone()?;
    // A Mac share says where it came from in the mount table (MAC-N3).
    #[cfg(target_os = "macos")]
    {
        let volume = crate::volumes::containing(&volumes, path)?;
        xx_sys::mounts::share_address(&volume.fs_type, &volume.source)
            .map(|address| (address, share))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let name = share.file_name()?.to_string_lossy().into_owned();
        xx_sys::mounts::gvfs_address(&name).map(|address| (address, share))
    }
}

/// A volume is going away: every tab in every window inside it moves out first (N8).
pub(super) struct Leaving {
    /// The mount points that go, each with where its tabs move to.
    pub moves: Vec<(PathBuf, PathBuf)>,
}
impl Global for Leaving {}

/// Send every tab inside `mounts` to the nearest local folder outside.
pub(super) fn leave_volumes(mounts: Vec<PathBuf>, cx: &mut App) {
    if mounts.is_empty() {
        return;
    }
    // Thumbnail helpers reading from them would keep them busy (N18).
    for mount in &mounts {
        crate::thumbnails::share_dropped(mount, cx);
    }
    let volumes = crate::volumes::list(cx);
    let moves = mounts
        .into_iter()
        .map(|mount| {
            let to = outside(&mount, &volumes);
            (mount, to)
        })
        .collect();
    cx.set_global(Leaving { moves });
}

/// The nearest folder above `mount` that is on a local volume: `/mnt` for `/mnt/nas`. Shares
/// under the runtime folder (GVfs and xxplorer's SFTP mounts) go Home, as there is nothing to
/// browse above them; so do the Mac's drives, as Finder hides /Volumes.
fn outside(mount: &Path, volumes: &[xx_sys::mounts::Volume]) -> PathBuf {
    let home = xx_desktop::xdg::home();
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let volumes_folder = cfg!(target_os = "macos") && mount.starts_with("/Volumes");
    if volumes_folder || runtime.as_ref().is_some_and(|run| mount.starts_with(run)) {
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
    /// Connection dialogs must cover the window so they fit even over a narrow split pane.
    pub(crate) fn connection_dialog(&self) -> Option<Entity<Dialog>> {
        self.network_dialog
            .as_ref()
            .map(|network| network.dialog.clone())
            .or_else(|| {
                self.file_prompt
                    .as_ref()
                    .filter(|prompt| prompt.window_wide)
                    .map(|prompt| prompt.dialog.clone())
            })
    }

    pub(super) fn observe_leaving(cx: &mut Context<Self>) {
        cx.observe_global::<Leaving>(|this, cx| {
            let to = (cx.global::<Leaving>().moves.iter())
                .find(|(mount, _)| this.location.starts_with(mount))
                .map(|(_, to)| to.clone());
            if let Some(to) = to {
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
        self.sign_in_replaces = None;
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
        self.prompt_connect_to(address, ConnectDestination::CurrentPane, window, cx);
    }

    /// Connect via SFTP: the same form for SFTP only, and the folder opens in the right pane.
    pub(super) fn prompt_sftp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt_connect_to(String::new(), ConnectDestination::RightPane, window, cx);
    }

    fn prompt_connect_to(
        &mut self,
        address: String,
        destination: ConnectDestination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shell = cx.weak_entity();
        let form = cx.new(|cx| ConnectForm::new(shell, address, destination, cx));
        let field = form.read(cx).address.clone();
        let accept = form.clone();
        let click = form.clone();
        let close = cx.weak_entity();
        let dialog = cx.new(move |cx| {
            let title = match destination {
                ConnectDestination::CurrentPane => "Connect to Server",
                ConnectDestination::RightPane | ConnectDestination::PasteFrom => "Connect via SFTP",
            };
            let mut dialog = Dialog::with_content(title, move || {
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
        destination: ConnectDestination,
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
                            // Connect As… (N14): the share it replaces goes first.
                            let replaces = shell.sign_in_replaces.take();
                            shell.dismiss_network_dialog(window, cx);
                            match replaces {
                                Some(root) => {
                                    shell.connect_replacing(root, server, credentials, window, cx)
                                }
                                None => shell.connect_server(
                                    server,
                                    Some(credentials),
                                    None,
                                    destination,
                                    window,
                                    cx,
                                ),
                            }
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

    /// Mount `server`'s share and then go to `inside` it, or open the file there (N15): what a
    /// saved path under an unmounted share does. The share's remembered password or guest
    /// access is tried first; the sign-in sheet asks otherwise.
    pub(super) fn remount_then(
        &mut self,
        server: Server,
        inside: PathBuf,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        tracing::info!("mounting {} for a saved path in it", server.uri());
        self.status_notice(format!("Connecting to {}…", server.label()), cx);
        self.reconnect_to = Some(inside);
        self.open_after_remount = open;
        self.connect_server(
            server,
            None,
            None,
            ConnectDestination::CurrentPane,
            window,
            cx,
        );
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
        // The same folder, not the one behind its drive letter.
        #[cfg(windows)]
        let inside = {
            let _ = (mount, inside);
            self.location.clone()
        };
        self.reconnect_to = Some(inside);
        self.connect_server(
            server,
            None,
            None,
            ConnectDestination::CurrentPane,
            window,
            cx,
        );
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
        if screen_sharing(address) {
            return self.share_screen(address.trim().to_owned(), cx);
        }
        let destination = ConnectDestination::CurrentPane;
        if let Some(choices) = destination.host_choices(address) {
            return self.connect_host(choices, destination, window, cx);
        }
        let typed = match destination.parse(address) {
            Ok(typed) => typed,
            Err(error) => return self.status_notice(format!("{error:#}"), cx),
        };
        self.connect_typed(typed, destination, window, cx);
    }

    fn connect_typed(
        &mut self,
        typed: Typed,
        destination: ConnectDestination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server = typed.server;
        // A password typed into the address signs in once; it is not kept anywhere.
        let credentials = typed.password.map(|password| Credentials {
            password,
            ..Credentials::default()
        });
        self.connect_server(server, credentials, None, destination, window, cx);
    }

    pub(super) fn connect_server(
        &mut self,
        server: Server,
        credentials: Option<Credentials>,
        accepted: Option<sftp::HostKey>,
        destination: ConnectDestination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let choices = Choices::One(server);
        self.connect_choices(choices, credentials, accepted, destination, window, cx);
    }

    /// Connect to a host typed alone: xs, then SFTP, then SMB where the destination takes it
    /// ([`pick_host`]).
    fn connect_host(
        &mut self,
        choices: Vec<Server>,
        destination: ConnectDestination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A host already mounted by one of its addresses opens that mount.
        let mounted = cx
            .try_global::<SftpMounts>()
            .and_then(|mounts| (choices.iter()).find(|server| mounts.0.contains_key(server.uri())));
        let choices = match mounted {
            Some(server) => Choices::One(server.clone()),
            None => Choices::Host(choices),
        };
        self.connect_choices(choices, None, None, destination, window, cx);
    }

    fn connect_choices(
        &mut self,
        choices: Choices,
        credentials: Option<Credentials>,
        accepted: Option<sftp::HostKey>,
        destination: ConnectDestination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(attempt) = self.start_connecting(cx) else {
            return;
        };
        // Named in the notice, and blamed if every address fails.
        let first = match &choices {
            Choices::One(server) => server.clone(),
            Choices::Host(choices) => choices.first().cloned().expect("a host has addresses"),
        };
        let existing = match &choices {
            Choices::One(server) => cx
                .try_global::<SftpMounts>()
                .and_then(|mounts| mounts.0.get(server.uri()))
                .map(|mount| mount.path().to_path_buf()),
            Choices::Host(_) => None,
        };
        let kernel = match &choices {
            Choices::One(server) if existing.is_none() => kernel_choice(server, cx),
            _ => None,
        };
        self.status_notice(format!("Connecting to {}…", first.label()), cx);
        // The picker mounts the chosen shares with the credentials that listed them, and a
        // refused sign-in keeps the name that was tried.
        let kept = credentials.clone();
        let task = cx.background_spawn(async move {
            let (server, mounted) = match choices {
                #[cfg(target_os = "linux")]
                Choices::One(remote) if let Some(options) = kernel => {
                    use xx_sys::kernel_mount;
                    let mounted = match kernel_mount::mount(&remote, credentials, &options)? {
                        MountResult::Mounted(path) => Connection::Ready(path),
                        MountResult::Authentication(auth) => Connection::Authentication(auth),
                    };
                    (remote, mounted)
                }
                Choices::One(remote) => {
                    let _ = &kernel;
                    let mounted = open(&remote, credentials, accepted, existing)?;
                    (remote, mounted)
                }
                Choices::Host(choices) => pick_host(choices, credentials)?,
            };
            Ok::<_, anyhow::Error>((server, mounted))
        });
        cx.spawn_in(window, async move |this, cx| {
            let (server, result) = match task.await {
                Ok((server, connection)) => (server, Ok(connection)),
                Err(error) => (first, Err(error)),
            };
            let _ = cx.update(|window, cx| {
                let result = result.map(|connection| match connection {
                    Connection::Sftp(mount, probe) => {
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
                                if let Some(probe) = probe {
                                    copy_through_xs(probe, cx);
                                }
                                path
                            }
                        };
                        Connection::Ready(path)
                    }
                    result => result,
                });
                let _ = this.update(cx, |this, cx| {
                    // Given up on: a share that mounted after all stays in the sidebar.
                    if !this.finish_connecting(attempt) {
                        return;
                    }
                    match result {
                        Ok(Connection::Ready(path)) => {
                            remember_recent(server.uri().to_owned(), cx);
                            remember_title(&path, &server, cx);
                            this.notice = None;
                            match destination {
                                ConnectDestination::CurrentPane => {
                                    // Reconnect returns to the folder it was in; a saved
                                    // file under the share opens (N15).
                                    let path = match this.reconnect_to.take() {
                                        Some(inside) => path.join(inside),
                                        None => path,
                                    };
                                    let open = std::mem::take(&mut this.open_after_remount);
                                    match path.parent() {
                                        // A file: shown in its folder, and opened if asked.
                                        Some(folder) if path.is_file() => {
                                            this.navigate_and_select(
                                                folder.to_path_buf(),
                                                vec![path.clone()],
                                                cx,
                                            );
                                            if open {
                                                super::open_file(&path, cx);
                                            }
                                        }
                                        // Mounted for the folder already shown (a restored
                                        // tab): list it again.
                                        _ if path == this.location => {
                                            let keep = this.selected_paths();
                                            this.load(path, keep, cx);
                                        }
                                        _ => this.navigate(path, cx),
                                    }
                                }
                                ConnectDestination::RightPane => {
                                    cx.emit(PaneEvent::OpenSftpRight(path))
                                }
                                ConnectDestination::PasteFrom => this.finish_paste_from(path, cx),
                            }
                        }
                        Ok(Connection::Authentication(auth)) => {
                            this.notice = None;
                            this.prompt_server_auth(server, auth, kept.as_ref(), destination, window, cx);
                        }
                        Ok(Connection::ReviewHost(key)) => {
                            this.notice = None;
                            this.prompt_server_trust(server, key, kept, destination, window, cx);
                        }
                        Ok(Connection::Shares(shares)) => {
                            this.notice = None;
                            this.prompt_choose_shares(server, shares, kept, window, cx);
                        }
                        #[cfg(target_os = "macos")]
                        Ok(Connection::SystemPicker) => this.status_notice(
                            "Choose a share in the macOS connection dialog. Mounted shares appear in the sidebar.".into(), cx
                        ),
                        Ok(Connection::Sftp(..)) => unreachable!(),
                        Err(error) => {
                            this.reconnect_to = None;
                            this.open_after_remount = false;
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
    /// Watch for xs copies onto the folder this pane shows ([`remote_folder_changed`]).
    pub(super) fn observe_remote_changes(cx: &mut Context<Self>) {
        cx.observe_global::<RemoteChanged>(|this, cx| {
            let ours = cx
                .try_global::<RemoteChanged>()
                .is_some_and(|changed| changed.0 == this.location);
            if ours {
                let keep = this.selected_paths();
                this.load(this.location.clone(), keep, cx);
            }
        })
        .detach();
    }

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
                Protocol::Smb | Protocol::Nfs | Protocol::Afp | Protocol::WebDav => {
                    xx_sys::network::remount(&server)
                }
                // xxplorer's own SFTP and xs mounts: the bar offers Reconnect.
                Protocol::Sftp | Protocol::Xs => Ok(()),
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
        self.protected = !self.on_share
            && xx_core::access::refused_by_system(&self.location, xx_core::access::Need::Create)
                .is_some();
        // For `scripts/e2e/du-links.sh`, in debug builds: `XXPLORER_PRETEND_FREE=AVAIL,TOTAL`
        // (bytes) stands in for every folder's free space, so low space can be shown.
        #[cfg(debug_assertions)]
        if let Some(free) = std::env::var("XXPLORER_PRETEND_FREE").ok().and_then(|v| {
            let (a, t) = v.split_once(',')?;
            Some((a.parse().ok()?, t.parse().ok()?))
        }) {
            self.free = Some(free);
            return;
        }
        // A Mac takes a moment to say what it could free.
        if !self.on_share && cfg!(target_os = "linux") {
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
                // Thumbnails stop reading from it (N18).
                if let Some(root) = share_mount(&this.location, cx) {
                    crate::thumbnails::share_dropped(&root, cx);
                }
                #[cfg(unix)]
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
            #[cfg(unix)]
            if cx.has_global::<Unresponsive>() {
                let server = server_name(&self.location, cx);
                cx.global_mut::<Unresponsive>().0.remove(&server);
            }
            if let Some(root) = share_mount(&self.location, cx) {
                crate::thumbnails::share_back(&root, cx);
            }
        }
    }

    #[cfg(unix)]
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
    #[cfg(unix)]
    pub(super) fn disconnect_share_at(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Some((root, label)) = share_root(path, cx)
            && can_disconnect(&root, cx)
        {
            leave_volumes(vec![root.clone()], cx);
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
            #[cfg(unix)]
            if cx.has_global::<Unresponsive>() {
                let server = server_name(path, cx);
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
    destination: ConnectDestination,
    address: Entity<TextField>,
    /// Connect via SFTP asks for these apart from the server; see [`SshFields`].
    ssh: Option<SshFields>,
    recent: RecentServers,
    recent_open: bool,
    highlight: Option<usize>,
    /// Why the address can't be used or kept, under the field.
    message: Option<String>,
    /// The Options disclosure (N17): open, and its choices for the address connected to.
    options_open: bool,
    read_only: Entity<Checkbox>,
    at_login: Entity<Checkbox>,
    /// The kernel client (N16), offered once its mount helper is installed, and its choices.
    kernel_installed: bool,
    kernel: Entity<Checkbox>,
    encrypt: Entity<Checkbox>,
    nfs_version: Entity<Select>,
    /// The address whose options the choices show.
    options_of: Option<String>,
    _typing: Subscription,
    _kernel: Subscription,
}

/// Connect via SFTP's Username and Password. Both may stay empty: the name then comes from the
/// SSH settings or this account, and an SSH key signs in. The password signs in once and is
/// kept nowhere.
struct SshFields {
    user: Entity<TextField>,
    password: Entity<TextField>,
}

impl SshFields {
    fn new(cx: &mut Context<ConnectForm>) -> Self {
        let field = |label, placeholder: String, secure, cx: &mut Context<ConnectForm>| {
            cx.new(|cx| {
                TextField::new(cx)
                    .with_label(label)
                    .with_placeholder(placeholder)
                    .secure(secure)
            })
        };
        let account = std::env::var("USER").unwrap_or_default();
        Self {
            user: field("Username", account, false, cx),
            password: field(
                "Password",
                "Leave empty to use your SSH key".to_owned(),
                true,
                cx,
            ),
        }
    }

    fn with_user(&self, typed: Typed, cx: &App) -> anyhow::Result<Typed> {
        let user = self.user.read(cx).text().trim().to_owned();
        if user.is_empty() {
            return Ok(typed);
        }
        let mut url = typed.server.url().clone();
        url.set_username(&user)
            .map_err(|()| anyhow::anyhow!("This address can't take a username"))?;
        Ok(Typed {
            server: Server::parse(url.as_str())?,
            password: typed.password,
        })
    }

    fn password(&self, cx: &App) -> Option<String> {
        let password = self.password.read(cx).text().to_owned();
        (!password.is_empty()).then_some(password)
    }

    fn render(&self, p: crate::theme::Palette) -> impl IntoElement {
        let row = |label: &'static str, field: &Entity<TextField>| {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .w(px(88.))
                        .flex_none()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(field.clone()))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(row("Username", &self.user))
            .child(row("Password", &self.password))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .whitespace_normal()
                    .child(
                        "The password isn't saved. With a key, copies use xs if the server has \
                         it, else SFTP.",
                    ),
            )
    }
}

/// `alice:secret@server/folder` as its name, password and `server/folder`; None without a name,
/// or before anything follows the `@`. A name in an `sftp://` address is percent-encoded.
fn split_user(address: &str) -> Option<(String, Option<String>, String)> {
    let (scheme, rest) = match address.trim_start().split_once("://") {
        Some((scheme, rest)) => (Some(scheme), rest),
        None => (None, address.trim_start()),
    };
    let end = rest.find('/').unwrap_or(rest.len());
    let (login, host) = rest[..end].rsplit_once('@')?;
    if login.is_empty() || host.is_empty() {
        return None;
    }
    let text = |raw: &str| match scheme {
        Some(_) => (percent_encoding::percent_decode_str(raw).decode_utf8_lossy()).into_owned(),
        None => raw.to_owned(),
    };
    let (user, password) = match login.split_once(':') {
        Some((user, password)) => (user, Some(text(password))),
        None => (login, None),
    };
    let scheme = scheme.map(|s| format!("{s}://")).unwrap_or_default();
    Some((
        text(user),
        password,
        format!("{scheme}{host}{}", &rest[end..]),
    ))
}

impl ConnectForm {
    fn new(
        shell: WeakEntity<Shell>,
        initial: String,
        destination: ConnectDestination,
        cx: &mut Context<Self>,
    ) -> Self {
        let address = cx.new(|cx| {
            let field = TextField::new(cx)
                .with_label("Server address")
                .with_trailing_inset(32.);
            if destination == ConnectDestination::RightPane {
                field.with_placeholder("server, server:port or server/folder")
            } else {
                field
            }
        });
        let ssh = (destination == ConnectDestination::RightPane).then(|| SshFields::new(cx));
        address.update(cx, |field, cx| {
            field.set_value(initial, cx);
            field.select_all();
        });
        let typing = cx.subscribe(&address, |form, _, _: &InputChanged, cx| {
            form.highlight = None;
            form.message = None;
            form.split_user(cx);
            cx.notify();
        });
        let kernel =
            cx.new(|_| Checkbox::new("Use the kernel client (faster, needs admin)", false));
        // Its own choices show while it's ticked.
        let kernel_changed = cx.observe(&kernel, |_, _, cx| cx.notify());
        let versions = std::iter::once(OptionItem::new(AUTOMATIC, "Automatic"))
            .chain(
                NfsVersion::ALL
                    .into_iter()
                    .map(|v| OptionItem::new(v.key(), nfs_version_label(v))),
            )
            .collect();
        Self {
            shell,
            destination,
            address,
            ssh,
            recent: RecentServers::load(recent_file()),
            recent_open: false,
            highlight: None,
            message: None,
            options_open: false,
            read_only: cx.new(|_| Checkbox::new("Read only", false)),
            at_login: cx.new(|_| Checkbox::new("Connect at login", false)),
            kernel_installed: kernel_client_installed(),
            kernel,
            encrypt: cx.new(|_| Checkbox::new("Require encryption", false)),
            nfs_version: cx
                .new(|_| Select::new("NFS version", versions, Some(AUTOMATIC.to_owned()))),
            options_of: None,
            _typing: typing,
            _kernel: kernel_changed,
        }
    }

    /// The options as ticked, on top of `base` (what a favourite keeps that isn't shown).
    fn chosen(&self, base: ServerOptions, cx: &App) -> ServerOptions {
        let kernel = self.kernel_installed && self.kernel.read(cx).is_checked();
        let version = self
            .nfs_version
            .read(cx)
            .value()
            .and_then(NfsVersion::from_key);
        ServerOptions {
            read_only: self.read_only.read(cx).is_checked(),
            kernel: kernel || (!self.kernel_installed && base.kernel),
            smb_encrypt: self.encrypt.read(cx).is_checked(),
            nfs_version: version,
            ..base
        }
    }

    /// The address Connect would use: the highlighted favourite, else the typed one.
    fn target(&self, cx: &App) -> Option<String> {
        match self.highlight {
            Some(i) => self.shown_favourites(cx).get(i).map(|(_, a)| a.clone()),
            None => Some(self.query(cx)).filter(|address| !address.is_empty()),
        }
    }

    /// Show the options kept for the favourite about to be connected to; an address that isn't
    /// one keeps what was ticked for it (N17).
    fn load_options(&mut self, cx: &mut Context<Self>) {
        let target = self.target(cx);
        if target == self.options_of {
            return;
        }
        let favourite = target
            .as_ref()
            .filter(|address| favourites(cx).iter().any(|(_, a)| a == *address));
        let kept = |address: &String| {
            cx.try_global::<OptionsThisRun>()
                .and_then(|run| run.0.iter().rev().find(|(a, _)| a == address))
                .map(|(_, options)| options.clone())
        };
        // A typed address keeps what was ticked for it this run; anything else starts afresh.
        let options = match (&target, favourite) {
            (Some(address), _) if kept(address).is_some() => kept(address).unwrap_or_default(),
            (_, Some(address)) => crate::places::get(cx).options_for(address),
            _ => ServerOptions::default(),
        };
        let at_login = favourite
            .is_some_and(|a| Server::parse(a).is_ok_and(|server| connects_at_login(&server)));
        self.options_of = target;
        self.read_only.update(cx, |checkbox, cx| {
            checkbox.set_checked(options.read_only, cx)
        });
        self.at_login
            .update(cx, |checkbox, cx| checkbox.set_checked(at_login, cx));
        self.kernel
            .update(cx, |checkbox, cx| checkbox.set_checked(options.kernel, cx));
        self.encrypt.update(cx, |checkbox, cx| {
            checkbox.set_checked(options.smb_encrypt, cx)
        });
        let version = options.nfs_version.map_or(AUTOMATIC, NfsVersion::key);
        self.nfs_version.update(cx, |select, cx| {
            select.set_value(Some(version.to_owned()), cx)
        });
    }

    /// Whether the address about to be connected to is one, for the choices that only it has.
    fn target_is(&self, protocol: Protocol, cx: &App) -> bool {
        match self.target(cx).map(|a| Server::parse(&a)) {
            Some(Ok(server)) => server.protocol() == protocol,
            // Nothing typed yet, or not an address: show every choice.
            _ => true,
        }
    }

    /// Apply the Options to `server` as Connect goes ahead: Read only at once for this run,
    /// and in the favourite's bookmark if it is one; Connect at Login in its list.
    fn apply_options(&self, typed: &str, server: &Server, cx: &mut App) {
        let at_login = self.at_login.read(cx).is_checked();
        let favourite = favourites(cx).iter().any(|(_, a)| a == typed);
        let stored = if favourite {
            crate::places::get(cx).options_for(typed)
        } else {
            ServerOptions::default()
        };
        let options = self.chosen(stored.clone(), cx);
        crate::places::read_only_this_run(server.uri(), options.read_only, cx);
        let run = &mut cx.default_global::<OptionsThisRun>().0;
        run.retain(|(a, _)| a != typed && a != server.uri());
        run.push((typed.to_owned(), options.clone()));
        if typed != server.uri() {
            run.push((server.uri().to_owned(), options.clone()));
        }
        if favourite && options != stored {
            let target = PlaceTarget::Other(typed.to_owned());
            crate::places::change(
                move |file| xx_desktop::places::set_server_options(file, &target, &options),
                cx,
            )
            .detach_and_log_err(cx);
        }
        if self.destination == ConnectDestination::CurrentPane
            && can_connect_at_login(server)
            && connects_at_login(server) != at_login
        {
            let list = login_list();
            if let Err(error) = list
                .set(server, at_login)
                .and_then(|()| update_login_agent(!list.list().is_empty()))
            {
                tracing::warn!("Connect at Login for {}: {error}", server.uri());
            }
        }
    }

    /// The typed address, with the name from its own field.
    fn typed(&self, cx: &App) -> anyhow::Result<Typed> {
        let typed = self.destination.parse(&self.query(cx))?;
        match &self.ssh {
            Some(ssh) => ssh.with_user(typed, cx),
            None => Ok(typed),
        }
    }

    /// `alice@server` in Connect via SFTP's server field: the name goes to its own field, and a
    /// password (`alice:secret@server`) to its own.
    fn split_user(&mut self, cx: &mut Context<Self>) {
        let Some(ssh) = &self.ssh else {
            return;
        };
        let Some((user, password, rest)) = split_user(self.address.read(cx).text()) else {
            return;
        };
        ssh.user.update(cx, |field, cx| field.set_value(user, cx));
        if let Some(password) = password {
            (ssh.password).update(cx, |field, cx| field.set_value(password, cx));
        }
        (self.address).update(cx, |field, cx| field.set_value(rest, cx));
    }

    fn query(&self, cx: &App) -> String {
        self.address.read(cx).text().trim().to_owned()
    }

    fn shown_favourites(&self, cx: &App) -> Vec<(String, String)> {
        let query = self.query(cx);
        favourites(cx)
            .into_iter()
            .filter(|(title, address)| {
                self.destination.shows(address) && xx_core::servers::matches(&query, title, address)
            })
            .collect()
    }

    fn shown_recent(&self, cx: &App) -> Vec<String> {
        let query = self.query(cx);
        self.recent
            .addresses()
            .into_iter()
            .filter(|address| {
                self.destination.shows(address) && xx_core::servers::matches(&query, "", address)
            })
            .map(str::to_owned)
            .collect()
    }

    fn step(&mut self, step: isize, cx: &mut Context<Self>) {
        let count = self.shown_favourites(cx).len();
        self.highlight = xx_core::servers::step_highlight(self.highlight, count, step);
        cx.notify();
    }

    /// Connect to the highlighted favourite, else the typed address.
    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(address) = self.target(cx) else {
            return;
        };
        let destination = self.destination;
        if destination == ConnectDestination::CurrentPane && screen_sharing(&address) {
            let _ = self.shell.update(cx, |shell, cx| {
                shell.dismiss_network_dialog(window, cx);
                shell.share_screen(address.trim().to_owned(), cx);
            });
            return;
        }
        if let Some(choices) = destination.host_choices(&address) {
            let _ = self.shell.update(cx, |shell, cx| {
                shell.dismiss_network_dialog(window, cx);
                shell.connect_host(choices, destination, window, cx);
            });
            return;
        }
        // A favourite has its own name.
        let typed = match self.highlight {
            Some(_) => destination.parse(&address),
            None => self.typed(cx),
        };
        let mut typed = match typed {
            Ok(typed) => typed,
            Err(error) => {
                self.message = Some(format!("{error:#}"));
                cx.notify();
                return;
            }
        };
        if let Some(password) = self.ssh.as_ref().and_then(|ssh| ssh.password(cx)) {
            typed.password = Some(password);
        }
        self.apply_options(&address, &typed.server, cx);
        let _ = self.shell.update(cx, |shell, cx| {
            shell.dismiss_network_dialog(window, cx);
            shell.connect_typed(typed, destination, window, cx);
        });
    }

    /// + : keep the typed address as a favourite (a network place Dolphin shows too).
    fn add_favourite(&mut self, cx: &mut Context<Self>) {
        let server = match self.typed(cx) {
            Ok(typed) => typed.server,
            Err(error) => {
                self.message = Some(format!("{error:#}"));
                cx.notify();
                return;
            }
        };
        let title = server.title();
        let url = server.url().clone();
        // Its options go with it (N16, N17).
        let options = self.chosen(ServerOptions::default(), cx);
        let task = crate::places::change(
            move |file| {
                let added = xx_desktop::places::add_server_to_file(file, &title, &url)?;
                if added && !options.is_default() {
                    let target = PlaceTarget::Other(url.to_string());
                    xx_desktop::places::set_server_options(file, &target, &options)?;
                }
                Ok(added)
            },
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

    /// Fill in the address of a computer nearby. Connecting is still Connect's: the person sees
    /// where it goes first, and the host's key is checked as for any address.
    fn pick_nearby(
        &mut self,
        computer: &xx_sys::nearby::Computer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(remote) = computer.remote.clone() else {
            return;
        };
        let focus = self.address.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        let name = computer.name.clone();
        let before = self.query(cx);
        let found =
            cx.background_spawn(async move { xx_sys::nearby::remote_address(&name, &remote) });
        cx.spawn(async move |form, cx| {
            let found = found.await;
            let _ = form.update(cx, |form, cx| {
                // Something else was typed or picked meanwhile.
                if form.query(cx) != before {
                    return;
                }
                form.highlight = None;
                match found {
                    Ok(address) => {
                        (form.address).update(cx, |field, cx| field.set_value(address, cx));
                        form.message = None;
                    }
                    Err(error) => form.message = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Connect via SFTP: the computers on this network that announce xs or SFTP.
    fn nearby(&self, p: crate::theme::Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let computers: Vec<_> = cx
            .try_global::<Nearby>()
            .into_iter()
            .flat_map(|nearby| nearby.0.iter().filter(|c| c.remote.is_some()).cloned())
            .collect();
        let empty = computers.is_empty();
        let rows = computers.into_iter().enumerate().map(|(i, computer)| {
            let xs = computer.remote.as_ref().is_some_and(|remote| remote.xs);
            let offers = if xs { "xs" } else { "SFTP" };
            let name = computer.name.clone();
            div()
                .id(("nearby-server", i))
                .role(Role::Button)
                .aria_label(SharedString::from(format!("{name}, {offers}")))
                .h(px(32.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .cursor_pointer()
                .rounded(px(p.row_radius))
                .hover(|s| s.bg(p.hover))
                .on_click(cx.listener(move |form, _: &ClickEvent, window, cx| {
                    form.pick_nearby(&computer, window, cx)
                }))
                .child(icon("server", 16., p.text_muted))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(name),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(p.text_muted)
                        .child(offers),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child("On this network"),
            )
            .child(
                div()
                    .id("nearby-servers")
                    .max_h(px(32. * 4. + 2. * 3. + 10.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .p(px(4.))
                    .border_1()
                    .border_color(p.input_border)
                    .rounded(p.corner(6.))
                    .when(empty, |list| {
                        list.child(
                            div()
                                .h(px(32.))
                                .flex()
                                .items_center()
                                .px(px(8.))
                                .text_color(p.text_muted)
                                .child("No computer here announces xs or SFTP"),
                        )
                    })
                    .children(rows),
            )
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
                .rounded(p.corner(4.))
                .cursor_pointer()
                .hover(|s| s.bg(p.hover))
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
            .rounded(p.corner(6.))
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
                            .rounded(p.corner(4.))
                            .cursor_pointer()
                            .text_color(p.text_muted)
                            .hover(|s| s.bg(p.hover))
                            .on_click(
                                cx.listener(|form, _: &ClickEvent, _, cx| form.clear_recent(cx)),
                            )
                            .child("Clear Recent"),
                    )
            })
    }
}

impl ConnectForm {
    /// Options (N17, `design/ConnectToServer.dc.html`): a disclosure, closed at first, with the
    /// choices for the server connected to. The kernel client's (N16) join them with it.
    fn options(&self, p: crate::theme::Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.options_open;
        let at_login = self.destination == ConnectDestination::CurrentPane;
        let kernel = self.kernel_installed && self.kernel.read(cx).is_checked();
        let favourite = (self.options_of.as_ref())
            .is_some_and(|address| favourites(cx).iter().any(|(_, a)| a == address));
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .id("connect-options")
                    .debug_selector(|| "connect-options".into())
                    .role(Role::Button)
                    .aria_label(if open { "Hide options" } else { "Show options" })
                    .self_start()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(4.))
                    .h(px(28.))
                    .rounded(p.corner(4.))
                    .text_color(p.text_muted)
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .on_mouse_down(MouseButton::Left, stop)
                    .on_click(cx.listener(|form, _: &ClickEvent, _, cx| {
                        form.options_open = !form.options_open;
                        cx.notify();
                    }))
                    .child(icon(
                        if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        14.,
                        p.text_muted,
                    ))
                    .child("Options"),
            )
            .when(open, |section| {
                section.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .pl(px(24.))
                        .child(self.read_only.clone())
                        .when(self.kernel_installed, |d| d.child(self.kernel.clone()))
                        .when(kernel && self.target_is(Protocol::Smb, cx), |d| {
                            d.child(self.encrypt.clone())
                        })
                        .when(kernel && self.target_is(Protocol::Nfs, cx), |d| {
                            d.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(12.))
                                    .child("NFS version")
                                    .child(div().w(px(160.)).child(self.nfs_version.clone())),
                            )
                        })
                        .when(at_login, |d| d.child(self.at_login.clone()))
                        .child(div().text_size(px(12.)).text_color(p.text_muted).child(
                            if favourite {
                                "Read only: xxplorer changes nothing on the share. Kept \
                                     with the favourite."
                            } else {
                                "Read only: xxplorer changes nothing on the share. Kept \
                                     while xxplorer runs; press + to keep it with a favourite."
                            },
                        )),
                )
            })
    }
}

impl Render for ConnectForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.load_options(cx);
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
                .rounded(p.corner(4.))
                .cursor_pointer()
                .hover(|s| s.bg(p.hover))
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
                    .cursor_pointer()
                    .when(selected, |row| row.bg(p.selected).shadow(p.bar()))
                    .rounded(px(p.row_radius))
                    .when(!selected, |row| row.hover(|s| s.bg(p.hover)))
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
                                    .rounded(p.corner(6.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(p.hover))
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
                            if self.destination == ConnectDestination::RightPane {
                                "A server's name, a host in your SSH settings, or an sftp:// or \
                                 xs:// link. Once connected, it replaces the right pane."
                            } else {
                                FORM_HINT
                            },
                        ),
                    }),
            )
            .children(self.ssh.as_ref().map(|ssh| ssh.render(p)))
            // Nothing looks for them on Windows yet.
            .when(self.ssh.is_some() && !cfg!(windows), |form| {
                form.child(self.nearby(p, cx))
            })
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
                            .rounded(p.corner(6.))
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
            .child(self.options(p, cx))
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
    /// SFTP tried the keys and none was taken (Connect As… hasn't tried yet, and has no name).
    no_key: bool,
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
            no_key: server.protocol() == Protocol::Sftp
                && !auth.failed
                && !auth.username.is_empty(),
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
                    .when(self.no_key, |sheet| {
                        sheet.child(
                            div()
                                .id("sign-in-no-key")
                                .role(Role::Alert)
                                .mt(px(-8.))
                                .pl(px(100.))
                                .text_size(px(12.))
                                .text_color(p.text_muted)
                                .whitespace_normal()
                                .child(
                                    "The server didn't accept an SSH key for this name. Type \
                                     its password.",
                                ),
                        )
                    })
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
                    .rounded(p.corner(6.))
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
    /// One connection at a time: the attempt's number, or `None` (said) while one is pending.
    fn start_connecting(&mut self, cx: &mut Context<Self>) -> Option<u64> {
        if self.network_connecting {
            self.status_notice("A server connection is already pending".into(), cx);
            return None;
        }
        self.network_connecting = true;
        self.network_attempt += 1;
        Some(self.network_attempt)
    }

    /// Whether `attempt`'s answer still matters: not if Cancel gave up on it.
    fn finish_connecting(&mut self, attempt: u64) -> bool {
        if attempt != self.network_attempt {
            return false;
        }
        self.network_connecting = false;
        true
    }

    /// The status bar's Cancel while a server is slow to answer: stop waiting for it. The
    /// system's mount can't be called back, so a late success is mounted all the same and
    /// shows in the sidebar; a late failure says nothing.
    pub(super) fn cancel_connecting(&mut self, cx: &mut Context<Self>) {
        if !self.network_connecting {
            return;
        }
        self.network_attempt += 1;
        self.network_connecting = false;
        self.status_notice("Stopped waiting for the server".into(), cx);
    }

    fn connect_shares(
        &mut self,
        server: Server,
        names: Vec<Vec<u8>>,
        credentials: Option<Credentials>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(attempt) = self.start_connecting(cx) else {
            return;
        };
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
                    #[cfg(target_os = "macos")]
                    Protocol::Afp => xx_sys::network::mount_netfs(&share, credentials.clone()),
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
                if !this.finish_connecting(attempt) {
                    return;
                }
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
                    this.prompt_server_auth(
                        share,
                        auth,
                        kept.as_ref(),
                        ConnectDestination::CurrentPane,
                        window,
                        cx,
                    );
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

    #[cfg(target_os = "macos")]
    #[test]
    fn quitting_waits_for_every_folder_but_not_forever() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Instant;
        static LEFT: AtomicUsize = AtomicUsize::new(0);
        let slow = |time: u64| {
            move || {
                std::thread::sleep(Duration::from_millis(time));
                LEFT.fetch_add(1, Ordering::SeqCst);
            }
        };
        leave([10, 200, 100].map(slow).into_iter(), LEAVE);
        assert_eq!(LEFT.load(Ordering::SeqCst), 3);
        let started = Instant::now();
        leave([60_000].map(slow).into_iter(), Duration::from_millis(50));
        leave([].map(slow).into_iter(), LEAVE);
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn right_pane_addresses_default_to_sftp_and_refuse_other_protocols() {
        let right = ConnectDestination::RightPane;
        let typed = right.parse("  alice@my-ssh-alias:2222/project  ").unwrap();
        assert_eq!(typed.server.uri(), "sftp://alice@my-ssh-alias:2222/project");
        let typed = right.parse("sftp://alice:secret@host/project").unwrap();
        assert_eq!(typed.server.uri(), "sftp://alice@host/project");
        assert_eq!(typed.password.as_deref(), Some("secret"));
        let typed = right.parse("xs://alice@host:2222/project").unwrap();
        assert_eq!(typed.server.uri(), "sftp://alice@host:2222/project");
        assert!(right.shows("xs://host/project"));
        assert!(right.parse("smb://host/share").is_err());
        assert!(right.parse("").is_err());
        assert!(right.shows("sftp://host/project"));
        assert!(!right.shows("smb://host/share"));
        assert_eq!(
            ConnectDestination::CurrentPane
                .parse("host")
                .unwrap()
                .server
                .protocol(),
            Protocol::Smb
        );
    }

    #[test]
    fn a_pasted_login_goes_to_its_own_fields() {
        let split = |address| split_user(address);
        let some = |user: &str, password: Option<&str>, rest: &str| {
            Some((
                user.to_owned(),
                password.map(str::to_owned),
                rest.to_owned(),
            ))
        };
        assert_eq!(split("alice@nas"), some("alice", None, "nas"));
        assert_eq!(
            split("alice@nas:2222/a@b"),
            some("alice", None, "nas:2222/a@b")
        );
        assert_eq!(
            split("sftp://al%40home:s%3At@[::1]/x"),
            some("al@home", Some("s:t"), "sftp://[::1]/x")
        );
        for address in ["nas", "nas/a@b", "alice@", "@nas", ""] {
            assert_eq!(split(address), None, "{address}");
        }
    }

    #[gpui::test]
    fn sftp_takes_the_name_and_password_apart(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (shell, cx) = shell_on(dir.path(), cx);
        let form = shell.update(cx, |_, cx| {
            let shell = cx.weak_entity();
            cx.new(|cx| ConnectForm::new(shell, String::new(), ConnectDestination::RightPane, cx))
        });
        let set = |field: Entity<TextField>, text: &str, cx: &mut gpui::VisualTestContext| {
            field.update(cx, |field, cx| field.set_value(text.to_owned(), cx));
            cx.run_until_parked();
        };
        let (address, user, password) = form.read_with(cx, |form, _| {
            let ssh = form.ssh.as_ref().unwrap();
            (form.address.clone(), ssh.user.clone(), ssh.password.clone())
        });
        set(address.clone(), "nas/music", cx);
        form.read_with(cx, |form, cx| {
            assert_eq!(form.typed(cx).unwrap().server.uri(), "sftp://nas/music");
            assert!(form.ssh.as_ref().unwrap().password(cx).is_none(), "a key");
        });
        set(user.clone(), "alice", cx);
        set(password.clone(), "secret", cx);
        form.read_with(cx, |form, cx| {
            let typed = form.typed(cx).unwrap();
            assert_eq!(typed.server.uri(), "sftp://alice@nas/music");
            assert_eq!(
                form.ssh.as_ref().unwrap().password(cx).as_deref(),
                Some("secret")
            );
        });
    }

    #[test]
    fn a_host_alone_tries_xs_then_sftp_then_smb() {
        let uris = |destination: ConnectDestination, address| {
            (destination.host_choices(address).unwrap().iter())
                .map(|server| server.uri().to_owned())
                .collect::<Vec<_>>()
        };
        let xs = cfg!(target_os = "linux");
        let mut want = vec![
            "xs://alice@mbp.local",
            "sftp://alice@mbp.local",
            "smb://alice@mbp.local",
        ];
        if !xs {
            want.remove(0);
        }
        assert_eq!(
            uris(ConnectDestination::CurrentPane, " alice@mbp.local "),
            want
        );
        want.pop();
        assert!(
            (ConnectDestination::RightPane.host_choices("alice@mbp.local")).is_none(),
            "SFTP, which can change files, and xs for copies"
        );
        assert_eq!(uris(ConnectDestination::PasteFrom, "alice@mbp.local"), want);
        for address in [
            "smb://nas",
            "nas/share",
            "mbp.local:2222",
            "sftp://mbp.local",
            "",
        ] {
            assert!(
                ConnectDestination::CurrentPane
                    .host_choices(address)
                    .is_none(),
                "{address}"
            );
        }
    }

    fn shell_on<'a>(
        dir: &Path,
        cx: &'a mut gpui::TestAppContext,
    ) -> (Entity<Shell>, &'a mut gpui::VisualTestContext) {
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
            cx.set_global(Volumes::default());
        });
        let path = dir.to_path_buf();
        cx.add_window_view(|_, cx| Shell::new(path, cx))
    }

    /// An xs copy writes on the far side, where no watcher sees it: the pane showing the
    /// folder it copied onto lists it again, and other panes are left alone.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn a_pane_lists_its_folder_again_after_an_xs_copy_onto_it(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("one"), b"").unwrap();
        let (shell, visual) = shell_on(dir.path(), cx);
        visual.run_until_parked();
        let count = |visual: &mut gpui::VisualTestContext| {
            shell.read_with(visual, |s, _| s.listing.entries().len())
        };
        assert_eq!(count(visual), 1);
        // Arrives behind the pane's back, as an xs push does.
        std::fs::write(dir.path().join("two"), b"").unwrap();
        visual.update(|_, cx| remote_folder_changed(dir.path().join("elsewhere"), cx));
        visual.run_until_parked();
        assert_eq!(
            count(visual),
            1,
            "another folder's copy leaves this pane alone"
        );
        visual.update(|_, cx| remote_folder_changed(dir.path().to_path_buf(), cx));
        visual.run_until_parked();
        assert_eq!(count(visual), 2);
    }

    /// N7: a share's root is named for people in the title and the path bar; a typed NFS
    /// address deeper than its export names the folder it opened.
    #[gpui::test]
    fn a_slow_server_can_be_given_up_on(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (shell, visual) = shell_on(dir.path(), cx);
        let first = shell.update(visual, |s, cx| {
            let attempt = s.start_connecting(cx).expect("nothing pending");
            s.status_notice("Connecting to nas…".into(), cx);
            attempt
        });
        shell.update(visual, |s, cx| {
            assert_eq!(s.start_connecting(cx), None, "one at a time");
            s.status_notice("Connecting to nas…".into(), cx);
        });
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let cancel = visual
            .debug_bounds("notice-cancel-connect")
            .expect("Cancel beside the notice");
        visual.simulate_click(cancel.center(), gpui::Modifiers::none());
        visual.run_until_parked();
        shell.update(visual, |s, cx| {
            assert_eq!(s.notice.as_deref(), Some("Stopped waiting for the server"));
            assert!(!s.finish_connecting(first), "the late answer is ignored");
            let second = s.start_connecting(cx).expect("free to connect again");
            assert!(s.finish_connecting(second));
        });
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("notice-cancel-connect").is_none());
    }

    #[cfg(unix)]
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

    /// N15: a path under a GVfs share folder that isn't there names the share to mount and
    /// the path inside it; once the folder is there (mounted), nothing is to be done.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_saved_path_on_an_unmounted_share_names_its_share() {
        let runtime = tempfile::tempdir().unwrap();
        let share = runtime
            .path()
            .join("gvfs/smb-share:port=4455,server=nas,share=media,user=bob");
        let file = share.join("Films/2026/holiday.mkv");
        let (server, inside) = unmounted_share(&file).expect("not mounted");
        assert_eq!(server.uri(), "smb://bob@nas:4455/media");
        assert_eq!(inside, Path::new("Films/2026/holiday.mkv"));
        let (_, at_root) = unmounted_share(&share).unwrap();
        assert_eq!(at_root, Path::new(""));
        std::fs::create_dir_all(&share).unwrap();
        assert_eq!(
            unmounted_share(&file).map(|(s, _)| s.uri().to_owned()),
            None
        );
        // Not a share at all.
        assert!(unmounted_share(&runtime.path().join("gvfs/plain/x")).is_none());
        assert!(unmounted_share(Path::new("/home/me/missing")).is_none());
    }

    /// MAC-N2, N13: the computers found nearby are rows under Network, with an icon for their
    /// kind, and they follow the list as it changes.
    #[gpui::test]
    fn nearby_computers_are_listed_under_network(cx: &mut gpui::TestAppContext) {
        use xx_sys::nearby::{Computer, Kind};
        let dir = tempfile::tempdir().unwrap();
        let (shell, visual) = shell_on(dir.path(), cx);
        let rows = |visual: &mut gpui::VisualTestContext| {
            shell.update(visual, |s, cx| {
                let p = crate::theme::palette(cx);
                s.nearby_rows(p, cx).len()
            })
        };
        assert_eq!(rows(visual), 0, "none found yet");
        let computer = |name: &str, kind| Computer {
            name: name.into(),
            kind,
            address: Some(xx_sys::nearby::address(name, xx_sys::nearby::Service::Smb)),
            screen: false,
            remote: None,
        };
        visual.update(|_, cx| {
            cx.set_global(Nearby(vec![
                computer("FREYA", Kind::Server),
                computer("Sam’s MacBook Pro", Kind::Laptop),
            ]));
            cx.refresh_windows();
        });
        visual.run_until_parked();
        assert_eq!(rows(visual), 2);
        visual.update(|_, cx| cx.set_global(Nearby(vec![computer("FREYA", Kind::Server)])));
        assert_eq!(rows(visual), 1, "one went away");
    }

    /// Connect via SFTP lists computers that announce xs or SFTP. A click fills in the address
    /// and connects to nothing; one that offers nothing else isn't under Network.
    #[cfg(unix)]
    #[gpui::test]
    fn a_computer_nearby_fills_in_its_address(cx: &mut gpui::TestAppContext) {
        use xx_sys::nearby::{Computer, Kind, Remote, Service};
        let dir = tempfile::tempdir().unwrap();
        let (shell, cx) = shell_on(dir.path(), cx);
        let computer = Computer {
            name: "freya".into(),
            kind: Kind::Server,
            address: None,
            screen: false,
            remote: Some(Remote {
                xs: true,
                through: Service::Xs,
                address: Some("xs://freya.local:2222".into()),
            }),
        };
        cx.update(|_, cx| cx.set_global(Nearby(vec![computer.clone()])));
        let form = shell.update(cx, |shell, cx| {
            let p = crate::theme::palette(cx);
            assert!(shell.nearby_rows(p, cx).is_empty());
            let shell = cx.weak_entity();
            cx.new(|cx| ConnectForm::new(shell, String::new(), ConnectDestination::RightPane, cx))
        });
        cx.update(|window, cx| {
            form.update(cx, |form, cx| form.pick_nearby(&computer, window, cx));
        });
        cx.run_until_parked();
        form.read_with(cx, |form, cx| {
            assert_eq!(form.query(cx), "xs://freya.local:2222");
            assert_eq!(
                form.typed(cx).unwrap().server.uri(),
                "sftp://freya.local:2222"
            );
        });
        shell.read_with(cx, |shell, _| assert!(!shell.network_connecting));
    }
}
