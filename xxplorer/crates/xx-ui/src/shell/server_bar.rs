//! The server bar (N14, `design/ConnectToServer.dc.html` ⑤): at a share's root, who it's
//! connected as ("Connected to nas as bob · SMB 3.1.1"), with Connect As… and Disconnect.
//!
//! Connect As… opens the sign-in sheet with an empty name. The share is unmounted only when
//! the sheet's Connect is pressed, so Cancel keeps it; then it mounts again as the new user.

use std::path::PathBuf;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Styled, Window, div,
};
use mkit::button::{Button, Size, Variant};
use xx_sys::network::{Authentication, Credentials, Protocol, Server};
use xx_sys::share_info::{Backend, ShareInfo};

use super::Shell;
use super::network::{ConnectDestination, SftpMounts, leave_volumes};
use crate::scale::px;

pub(super) struct ServerBar {
    /// The server's name as the bar shows it.
    host: String,
    info: ShareInfo,
}

impl ServerBar {
    /// "as bob · SMB 3.1.1", or "· NFS 4.2" for a share that has no user.
    fn rest(&self) -> String {
        match &self.info.user {
            Some(user) => format!("as {user} · {}", self.info.protocol_text()),
            None => format!("· {}", self.info.protocol_text()),
        }
    }

    /// Signing in as someone else makes sense where there's a name and password, and where
    /// xxplorer can mount the share again: not a kernel mount from fstab, not NFS, not xs
    /// (keys, not passwords).
    fn can_connect_as(&self) -> bool {
        matches!(self.info.protocol, "SMB" | "SFTP" | "AFP" | "WebDAV")
            && matches!(
                self.info.backend,
                Backend::Gvfs | Backend::Xxplorer | Backend::Mac
            )
            && self.info.address.is_some()
    }
}

impl Shell {
    /// After a folder loads: the bar when it is a share's root. Only the mount table and the
    /// folder's name are read, so it never waits on the server.
    pub(super) fn note_server(&mut self, cx: &mut Context<Self>) {
        self.server_bar = None;
        if !self.on_share {
            return;
        }
        let own = super::network::own_mounts(cx);
        let Some(info) = xx_sys::share_info::lookup(&self.location, &|at| {
            own.iter()
                .find(|(mount, _)| mount == at)
                .map(|(_, address)| address.clone())
        }) else {
            return;
        };
        let host = info
            .address
            .as_deref()
            .and_then(|address| url::Url::parse(address).ok())
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_else(|| xx_core::folder_tree::display_name(&self.location));
        self.server_bar = Some(ServerBar { host, info });
    }

    /// What copies onto and off an SFTP folder use: xs where the server has it, and SFTP
    /// otherwise and until that is known.
    /// Or, on an xs folder, that it takes nothing else.
    fn copies_with(&self, bar: &ServerBar) -> &'static str {
        if bar.info.protocol == "xs" {
            let remote = xx_sys::network::xs::remote_of(&self.location);
            return match remote {
                Some(remote) if remote.read_only => {
                    " · read-only, because its xs is too old to change files"
                }
                _ => "",
            };
        }
        if bar.info.protocol != "SFTP" || bar.info.backend != Backend::Xxplorer {
            return "";
        }
        match xx_sys::network::xs::remote_of(&self.location) {
            Some(_) => " · copies use xs",
            None => " · copies use SFTP",
        }
    }

    pub(super) fn render_server_bar(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let bar = self.server_bar.as_ref()?;
        let p = crate::theme::palette(cx);
        let view = cx.weak_entity();
        let disconnect_view = view.clone();
        Some(
            div()
                .id("server-bar")
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .mx(px(12.))
                .mt(px(8.))
                .px(px(12.))
                .py(px(6.))
                .rounded(px(6.))
                .bg(p.muted)
                .text_size(px(13.))
                .text_color(p.text)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .gap(px(4.))
                        .overflow_hidden()
                        .child("Connected to")
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .child(bar.host.clone()),
                        )
                        .child(div().truncate().child(format!(
                            "{}{}",
                            bar.rest(),
                            self.copies_with(bar)
                        ))),
                )
                .when(bar.can_connect_as(), |d| {
                    d.child(
                        Button::new("Connect As…")
                            .id(0)
                            .size(Size::Small)
                            .variant(Variant::Ghost)
                            .on_activate(move |window, cx| {
                                let _ = view.update(cx, |this, cx| this.connect_as(window, cx));
                            }),
                    )
                })
                .child(
                    Button::new("Disconnect")
                        .id(1)
                        .size(Size::Small)
                        .variant(Variant::Ghost)
                        .on_activate(move |window, cx| {
                            let _ = disconnect_view
                                .update(cx, |this, cx| this.disconnect_current(window, cx));
                        }),
                )
                .into_any_element(),
        )
    }

    /// Connect As…: the sign-in sheet for this share's server, with no name filled in.
    pub(super) fn connect_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bar) = self.server_bar.as_ref().filter(|bar| bar.can_connect_as()) else {
            return;
        };
        let Some(mut address) = bar
            .info
            .address
            .as_deref()
            .and_then(|a| url::Url::parse(a).ok())
        else {
            return;
        };
        let _ = address.set_username("");
        let _ = address.set_password(None);
        let Ok(server) = Server::parse(address.as_str()) else {
            return;
        };
        let smb = server.protocol() == Protocol::Smb;
        let auth = Authentication {
            username: String::new(),
            domain: String::new(),
            guest_supported: smb,
            failed: false,
            saving_supported: smb && cfg!(target_os = "linux"),
        };
        let root = self.location.clone();
        self.prompt_server_auth(
            server,
            auth,
            None,
            ConnectDestination::CurrentPane,
            window,
            cx,
        );
        // Set after the sheet is up: showing it dismisses any earlier one, which clears this.
        self.sign_in_replaces = Some(root);
    }

    /// The sheet's Connect after Connect As…: unmount `root`, then connect as the new user.
    /// GVfs would hand back the old mount if it were still there, so the unmount is waited for.
    pub(super) fn connect_replacing(
        &mut self,
        root: PathBuf,
        server: Server,
        credentials: Credentials,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let own = {
            let mounts = &mut cx.default_global::<SftpMounts>().0;
            let address = mounts
                .iter()
                .find_map(|(address, mount)| (mount.path() == root).then(|| address.clone()));
            address.and_then(|address| mounts.remove(&address))
        };
        let host = server.host();
        let gone = root.clone();
        let server = with_user(server, &credentials);
        let task = cx.background_spawn(async move {
            match own {
                Some(mount) => mount.disconnect().map_err(anyhow::Error::from),
                None => xx_sys::network::unmount_gvfs(&root),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(()) => {
                    // Other panes inside it move out; this one goes to the new mount.
                    leave_volumes(vec![gone], cx);
                    this.connect_server(
                        server,
                        Some(credentials),
                        None,
                        ConnectDestination::CurrentPane,
                        window,
                        cx,
                    )
                }
                Err(error) => {
                    this.status_notice(format!("Couldn't disconnect from {host} · {error:#}"), cx)
                }
            });
        })
        .detach();
    }
}

/// `server` with the name signed in as, so the new mount says who it's connected as (GVfs
/// keeps the user it was asked to mount with, not the one typed into its password prompt).
/// A guest's address has no name.
fn with_user(server: Server, credentials: &Credentials) -> Server {
    let name = credentials.username.trim();
    if credentials.guest || name.is_empty() {
        return server;
    }
    let mut url = server.url().clone();
    if url.set_username(name).is_err() {
        return server;
    }
    Server::parse(url.as_str()).unwrap_or(server)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(protocol: &'static str, user: Option<&str>, backend: Backend) -> ServerBar {
        ServerBar {
            host: "nas".into(),
            info: ShareInfo {
                address: Some("smb://nas/media".into()),
                protocol,
                version: (protocol == "SMB").then(|| "3.1.1".into()),
                user: user.map(str::to_owned),
                backend,
            },
        }
    }

    #[test]
    fn connect_as_mounts_with_the_name_signed_in_as() {
        let server = Server::parse("smb://127.0.0.1:4455/private").unwrap();
        let as_bob = Credentials {
            username: "bob".into(),
            password: "secret".into(),
            ..Credentials::default()
        };
        let mounted = with_user(server.clone(), &as_bob);
        assert_eq!(mounted.uri(), "smb://bob@127.0.0.1:4455/private");
        assert!(!mounted.uri().contains("secret"));
        let guest = Credentials {
            guest: true,
            ..Credentials::default()
        };
        assert_eq!(with_user(server.clone(), &guest).uri(), server.uri());
    }

    #[test]
    fn the_bar_says_who_and_how() {
        assert_eq!(
            bar("SMB", Some("bob"), Backend::Kernel).rest(),
            "as bob · SMB 3.1.1"
        );
        assert_eq!(bar("NFS", None, Backend::Kernel).rest(), "· NFS");
    }

    #[test]
    fn connect_as_only_where_xxplorer_can_mount_again() {
        assert!(bar("SMB", Some("bob"), Backend::Gvfs).can_connect_as());
        assert!(bar("SFTP", None, Backend::Xxplorer).can_connect_as());
        assert!(!bar("SMB", Some("bob"), Backend::Kernel).can_connect_as());
        assert!(!bar("NFS", None, Backend::Gvfs).can_connect_as());
        assert!(!bar("xs", None, Backend::Xxplorer).can_connect_as());
        let mut no_address = bar("SMB", None, Backend::Gvfs);
        no_address.info.address = None;
        assert!(!no_address.can_connect_as());
    }
}
