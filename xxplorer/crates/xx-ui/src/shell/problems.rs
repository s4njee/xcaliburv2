//! The message bar above a folder that can't be shown as asked (polish backlog B7): deleted or
//! moved away, permission denied, missing, on a drive that was unmounted, or on a network share
//! whose connection dropped. Each says what happened in mkit's `InlineAlert` and offers the one
//! action that helps (Go up, Mount, Reconnect or Retry). The words and the choice of action are
//! `xx_core::problem`'s; this module finds the context (which drive or share) and runs the
//! action.

use std::path::{Path, PathBuf};

use crate::scale::px;
use gpui::{
    AnyElement, AppContext, Context, Entity, IntoElement, ParentElement, Styled, Subscription,
    Task, Window, div,
};
use mkit::inline_alert::{ActionInvoked, DismissRequested, InlineAlert, Severity};
use xx_core::problem::{self, Kind, Problem, Remedy};
use xx_sys::mounts::{Volume, VolumeKind};

use super::Shell;

pub(super) struct FolderProblem {
    pub problem: Problem,
    /// For a refused folder, why (the permissions doctor); found off the UI thread.
    pub diagnosis: Option<xx_core::access::Diagnosis>,
    /// Built on the next render, where the window is at hand for the action.
    alert: Option<Entity<InlineAlert>>,
    _events: Vec<Subscription>,
    /// Trying a protected folder again until it opens; dropped with the bar.
    retry: Option<Task<()>>,
}

/// How often a folder macOS refused is tried again.
const RETRY_PROTECTED: std::time::Duration = std::time::Duration::from_secs(2);

impl FolderProblem {
    fn new(problem: Problem) -> Self {
        Self {
            problem,
            diagnosis: None,
            alert: None,
            _events: Vec::new(),
            retry: None,
        }
    }
}

/// The drive or share a folder is on, remembered while it is shown so that its disappearing
/// can be explained.
#[derive(Clone)]
pub(super) struct Home {
    volume: Volume,
}

impl Shell {
    pub(super) fn set_problem(&mut self, problem: Problem, cx: &mut Context<Self>) {
        self.problem = Some(FolderProblem::new(problem));
        cx.notify();
    }

    /// A bar about something outside the folder itself (the startup folder being gone).
    pub(crate) fn note_problem(&mut self, problem: Problem, cx: &mut Context<Self>) {
        self.set_problem(problem, cx);
    }

    pub(super) fn clear_problem(&mut self) {
        self.problem = None;
    }

    /// Whether the listing is replaced by the bar (the folder couldn't be read).
    pub(super) fn listing_blocked(&self) -> bool {
        self.problem
            .as_ref()
            .is_some_and(|p| !p.problem.shows_listing())
    }

    /// Remember the drive or share under the folder that just loaded.
    pub(super) fn note_volume(&mut self, cx: &mut Context<Self>) {
        let volumes = crate::volumes::list(cx);
        self.home_volume = crate::volumes::containing(&volumes, &self.location)
            .filter(|v| v.kind != VolumeKind::Root)
            .cloned()
            .map(|volume| Home { volume });
    }

    /// Listing the folder failed: explain why.
    pub(super) fn listing_failed(&mut self, error: &std::io::Error, cx: &mut Context<Self>) {
        // A restored tab or a path given at launch, on a share that isn't mounted: mount it
        // and list it again (N15). The problem shows meanwhile, and stays if that fails.
        if error.kind() == std::io::ErrorKind::NotFound
            && let Some((server, inside)) = super::network::unmounted_share(&self.location)
        {
            self.remount_first = Some((server, inside, false));
        }
        let volumes = crate::volumes::list(cx);
        let path = self.location.clone();
        let on = crate::volumes::containing(&volumes, &path)
            .filter(|v| v.kind != VolumeKind::Root)
            .cloned();
        // Windows opens a share by its name too, without a drive.
        let network = super::network::on_network_volume(&path, cx);
        let home = xx_desktop::xdg::home();
        let kind = match problem::classify_at(error, network, &path, &home) {
            Kind::Disconnected { .. } => Kind::Disconnected {
                server: match on {
                    Some(on) if cfg!(not(windows)) => on.label,
                    _ => super::network::server_name(&path, cx),
                },
            },
            Kind::Missing => match self.unmounted_volume(&path, &volumes) {
                Some(v) => Kind::Unmounted {
                    can_mount: v.block.is_some(),
                    volume: v.label,
                },
                None => Kind::Missing,
            },
            kind => kind,
        };
        let denied = kind == Kind::Denied;
        let protected = matches!(kind, Kind::Protected { .. });
        self.set_problem(Problem::new(kind, path.clone()), cx);
        if denied {
            self.diagnose_problem(path, cx);
        } else if protected {
            self.open_when_allowed(path, cx);
        }
    }

    /// While macOS refuses the folder, try it again now and then: it opens by itself once the
    /// user turns access on in System Settings (MAC-P2). Stops when the bar goes.
    fn open_when_allowed(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(RETRY_PROTECTED).await;
                let still = this.update(cx, |this, _| {
                    this.problem.as_ref().is_some_and(|current| {
                        matches!(current.problem.kind, Kind::Protected { .. })
                            && current.problem.path == path
                    })
                });
                if !still.unwrap_or(false) {
                    return;
                }
                let folder = path.clone();
                let allowed = cx
                    .background_spawn(async move { std::fs::read_dir(&folder).is_ok() })
                    .await;
                if allowed {
                    let _ = this.update(cx, |this, cx| {
                        if this.location == path {
                            this.load(path.clone(), Vec::new(), cx);
                        }
                    });
                    return;
                }
            }
        });
        if let Some(current) = self.problem.as_mut() {
            current.retry = Some(task);
        }
    }

    /// Find out why the folder was refused, then let the bar say so (and offer Why?).
    fn diagnose_problem(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let task = cx.background_spawn({
            let path = path.clone();
            async move { xx_core::access::diagnose(&path, xx_core::access::Need::List) }
        });
        cx.spawn(async move |this, cx| {
            let diagnosis = task.await;
            this.update(cx, |this, cx| {
                if let Some(current) = this.problem.as_mut()
                    && current.problem.kind == Kind::Denied
                    && current.problem.path == path
                {
                    current.diagnosis = Some(diagnosis);
                    // Rebuilt with the finding on the next render.
                    current.alert = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The folder on screen went away (the watcher saw it deleted or moved). If its drive was
    /// unmounted, say so; otherwise show the nearest existing parent with a note.
    pub(super) fn location_gone(&mut self, cx: &mut Context<Self>) {
        let volumes = crate::volumes::list(cx);
        let gone = self.location.clone();
        if let Some(v) = self.unmounted_volume(&gone, &volumes) {
            self.show_unmounted(v, cx);
            return;
        }
        let up = problem::nearest_existing(&gone);
        self.navigate(up, cx);
        self.set_problem(Problem::new(Kind::Moved, gone), cx);
    }

    /// The mount table changed: if the folder's drive or share is no longer mounted, the
    /// listing is stale.
    pub(super) fn volumes_changed(&mut self, cx: &mut Context<Self>) {
        let Some(home) = self.home_volume.clone() else {
            return;
        };
        let volumes = crate::volumes::list(cx);
        let mounted = volumes
            .iter()
            .any(|v| v.mount_point.is_some() && v.mount_point == home.volume.mount_point);
        if mounted || self.listing_blocked() {
            return;
        }
        self.home_volume = None;
        if home.volume.kind == VolumeKind::Network {
            self.listing.clear();
            self.set_problem(
                Problem::new(
                    Kind::Disconnected {
                        server: home.volume.label,
                    },
                    self.location.clone(),
                ),
                cx,
            );
        } else {
            let now = volumes
                .iter()
                .find(|v| v.id == home.volume.id || same_drive(v, &home.volume))
                .cloned();
            self.show_unmounted(
                now.unwrap_or(Volume {
                    block: None,
                    ..home.volume
                }),
                cx,
            );
        }
    }

    fn show_unmounted(&mut self, v: Volume, cx: &mut Context<Self>) {
        self.listing.clear();
        self.home_volume = Some(Home { volume: v.clone() });
        self.set_problem(
            Problem::new(
                Kind::Unmounted {
                    can_mount: v.block.is_some() && v.mount_point.is_none(),
                    volume: v.label,
                },
                self.location.clone(),
            ),
            cx,
        );
    }

    /// An attached but unmounted drive that `path` would be on: the one remembered for this
    /// folder, or one whose automount folder (`/run/media/$USER/LABEL`, `/Volumes/LABEL`) the path is inside.
    fn unmounted_volume(&self, path: &Path, volumes: &[Volume]) -> Option<Volume> {
        if let Some(home) = &self.home_volume
            && home.volume.kind != VolumeKind::Network
            && home
                .volume
                .mount_point
                .as_ref()
                .is_some_and(|m| path.starts_with(m))
            && !volumes
                .iter()
                .any(|v| v.mount_point == home.volume.mount_point)
        {
            let now = volumes
                .iter()
                .find(|v| v.id == home.volume.id || same_drive(v, &home.volume))
                .cloned();
            return Some(now.unwrap_or(Volume {
                block: None,
                ..home.volume.clone()
            }));
        }
        let media = media_folder()?;
        let label = path.strip_prefix(&media).ok()?.components().next()?;
        volumes
            .iter()
            .find(|v| {
                v.mount_point.is_none() && v.block.is_some() && *v.label == *label.as_os_str()
            })
            .cloned()
    }

    /// Build the bar's mkit alert for a new problem (render has the window its action needs).
    pub(super) fn prepare_problem_alert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current) = self.problem.as_mut() else {
            return;
        };
        if current.alert.is_some() {
            return;
        }
        let problem = current.problem.clone();
        let diagnosis = current.diagnosis.clone();
        let ic = match &problem.kind {
            Kind::Moved | Kind::Missing | Kind::StartupGone => "folder",
            Kind::Denied | Kind::TrashHidden | Kind::Protected { .. } => "lock",
            Kind::Unmounted { .. } => "drive",
            Kind::Disconnected { .. } | Kind::NotResponding { .. } => "globe",
            Kind::Failed(_) => "close",
        };
        let p = crate::theme::palette(cx);
        let colour = match problem.severity() {
            problem::Severity::Info => p.text,
            problem::Severity::Warning => p.warning,
            problem::Severity::Error => p.danger,
        };
        let remedy = problem.remedy();
        // A refused folder: the doctor's finding, and Why? instead of Go up (the dialog has
        // Go up, and the fix when there is one).
        let explained = diagnosis.is_some();
        let message = match &diagnosis {
            // The finding is about the folder itself: it says it all.
            Some(d)
                if matches!(
                    d.reason,
                    xx_core::access::Reason::Mode {
                        on_the_way: false,
                        ..
                    } | xx_core::access::Reason::Windows { .. }
                ) =>
            {
                d.headline()
            }
            Some(d) => format!("{} {}", problem.message(), d.headline()),
            None => problem.message(),
        };
        let alert = cx.new(|_| {
            let alert = InlineAlert::new(
                match problem.severity() {
                    problem::Severity::Info => Severity::Info,
                    problem::Severity::Warning => Severity::Warning,
                    problem::Severity::Error => Severity::Error,
                },
                message,
            )
            .id("folder-problem")
            // GPUI's svg takes only its own colour; match the alert's severity colour.
            .icon(move || {
                gpui::svg()
                    .path(format!("icons/{ic}.svg"))
                    .size(px(16.))
                    .flex_none()
                    .text_color(colour)
            })
            .dismissible(problem.shows_listing());
            match remedy {
                _ if explained => alert.action("Why?"),
                Some(remedy) => alert.action(remedy.label()),
                None => alert,
            }
        });
        let acted = cx.subscribe_in(
            &alert,
            window,
            move |this, _, _: &ActionInvoked, window, cx| {
                if let Some(diagnosis) = diagnosis.clone() {
                    this.open_doctor(diagnosis, window, cx);
                } else if let Some(remedy) = remedy {
                    this.run_remedy(remedy, window, cx);
                }
            },
        );
        let dismissed = cx.subscribe_in(
            &alert,
            window,
            |this, _, _: &DismissRequested, window, cx| {
                this.problem = None;
                // The button that had focus is gone; keep the keyboard on the files.
                window.focus(&this.list_focus, cx);
                cx.notify();
            },
        );
        current.alert = Some(alert);
        current._events = vec![acted, dismissed];
    }

    /// The doctor's dialog for the refused folder: Go up beside Close, and after a fix, the
    /// folder again.
    fn open_doctor(
        &mut self,
        diagnosis: xx_core::access::Diagnosis,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shell = cx.weak_entity();
        let up = shell.clone();
        let go_up: crate::doctor::Extra = (
            Remedy::GoUp.label().into(),
            std::rc::Rc::new(move |window, cx| {
                let _ = up.update(cx, |this, cx| this.run_remedy(Remedy::GoUp, window, cx));
            }),
        );
        let reload = std::rc::Rc::new(move |window: &mut Window, cx: &mut gpui::App| {
            let _ = shell.update(cx, |this, cx| {
                window.focus(&this.list_focus, cx);
                this.load(this.location.clone(), Vec::new(), cx);
            });
        });
        crate::doctor::open(diagnosis, vec![go_up], reload, window, cx);
    }

    pub(super) fn render_problem(&self) -> Option<AnyElement> {
        let alert = self.problem.as_ref()?.alert.clone()?;
        Some(
            div()
                .flex_none()
                .px(px(12.))
                .pt(px(8.))
                .child(alert)
                .into_any_element(),
        )
    }

    fn run_remedy(&mut self, remedy: Remedy, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current) = self.problem.as_ref() else {
            return;
        };
        let path = current.problem.path.clone();
        // The bar and its focused button go away; keep the keyboard on the files.
        window.focus(&self.list_focus, cx);
        match remedy {
            Remedy::Retry => self.load(self.location.clone(), Vec::new(), cx),
            Remedy::GoUp => {
                let up = path
                    .parent()
                    .map(problem::nearest_existing)
                    .unwrap_or_else(|| PathBuf::from("/"));
                self.navigate(up, cx);
            }
            Remedy::Reconnect => {
                // Shares Connect to Server doesn't know (fstab NFS/CIFS) can only be retried.
                if !self.reconnect(window, cx) {
                    self.load(self.location.clone(), Vec::new(), cx);
                }
            }
            Remedy::Mount => self.mount_and_return(path, window, cx),
            Remedy::Disconnect => self.disconnect_current(window, cx),
            Remedy::AllowFullDiskAccess | Remedy::AllowFolderAccess => {
                if let Some(page) = remedy.settings_page() {
                    cx.open_url(page);
                }
            }
        }
    }

    /// Mount the drive the folder is on, then open the same folder inside it.
    fn mount_and_return(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let volumes = crate::volumes::list(cx);
        let Some(v) = self.unmounted_volume(&path, &volumes) else {
            self.load(path, Vec::new(), cx);
            return;
        };
        let inside = self
            .home_volume
            .as_ref()
            .and_then(|h| h.volume.mount_point.as_ref())
            .or(v.mount_point.as_ref())
            .and_then(|m| path.strip_prefix(m).ok())
            .map(Path::to_path_buf)
            .or_else(|| {
                path.strip_prefix(media_folder()?)
                    .ok()?
                    .components()
                    .skip(1)
                    .map(|c| c.as_os_str())
                    .collect::<PathBuf>()
                    .into()
            })
            .unwrap_or_default();
        let closed = v.locked || xx_sys::drives::unreadable(&v).is_some();
        let (Some(block), false) = (v.block.clone(), closed) else {
            // Locked drives ask for their passphrase and open at the top.
            self.open_volume(v, window, cx);
            return;
        };
        self.status_notice(format!("Mounting {}…", v.label), cx);
        let label = v.label.clone();
        let task = cx.background_spawn(async move { xx_sys::drives::mount(&block) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(at) => {
                    this.notice = None;
                    let target = at.join(&inside);
                    this.navigate(if target.is_dir() { target } else { at }, cx);
                }
                Err(e) => this.status_notice(format!("Couldn't mount {label}: {e}"), cx),
            })
            .ok();
        })
        .detach();
    }
}

/// The folder that drives are mounted in.
fn media_folder() -> Option<PathBuf> {
    crate::volumes::media_folder()
}

/// Whether two volume entries are the same block device. The Mac gives a name like `disk4s1`
/// to the next drive once this one is gone.
fn same_drive(a: &Volume, b: &Volume) -> bool {
    a.block.is_some() && a.block == b.block && (cfg!(target_os = "linux") || a.label == b.label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::volumes::Volumes;

    fn volume(kind: VolumeKind, label: &str, at: Option<&Path>, block: Option<&str>) -> Volume {
        Volume {
            id: block
                .map(str::to_owned)
                .or_else(|| at.map(|p| p.display().to_string()))
                .unwrap_or_default(),
            label: label.into(),
            kind,
            mount_point: at.map(Path::to_path_buf),
            fs_type: String::new(),
            source: String::new(),
            usage: None,
            block: block.map(str::to_owned),
            removable: true,
            can_unmount: true,
            can_eject: false,
            locked: false,
            drive: None,
            image: false,
            media: xx_sys::mounts::Media::Disk,
            read_only: false,
            uuid: None,
            pool: None,
        }
    }

    fn shell_on<'a>(
        dir: &Path,
        volumes: Vec<Volume>,
        cx: &'a mut gpui::TestAppContext,
    ) -> (Entity<Shell>, &'a mut gpui::VisualTestContext) {
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
            cx.set_global(Volumes {
                list: volumes,
                ..Default::default()
            });
        });
        let path = dir.to_path_buf();
        cx.add_window_view(|_, cx| Shell::new(path, cx))
    }

    fn kind(shell: &Entity<Shell>, cx: &mut gpui::VisualTestContext) -> Option<Kind> {
        shell.read_with(cx, |s, _| {
            s.problem.as_ref().map(|p| p.problem.kind.clone())
        })
    }

    /// By its name, as Windows opens it: no drive is listed for it (WIN-N03).
    #[cfg(windows)]
    #[gpui::test]
    fn a_dropped_share_without_a_letter_offers_reconnect(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (shell, visual) = shell_on(dir.path(), Vec::new(), cx);
        shell.update(visual, |s, cx| {
            s.location = r"\\nas\media\Films".into();
            // ERROR_NETNAME_DELETED
            s.listing_failed(&std::io::Error::from_raw_os_error(64), cx);
            let problem = &s.problem.as_ref().unwrap().problem;
            assert_eq!(problem.message(), "The connection to nas was lost.");
            assert_eq!(problem.remedy(), Some(Remedy::Reconnect));
            let found = super::super::network::share_for(&s.location, cx);
            assert_eq!(found.unwrap().0, r"\\nas\media");
        });
    }

    #[cfg(unix)]
    #[gpui::test]
    fn a_dropped_share_offers_reconnect(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let share = volume(VolumeKind::Network, "me@mars", Some(dir.path()), None);
        let (shell, visual) = shell_on(dir.path(), vec![share], cx);
        shell.update(visual, |s, cx| {
            s.listing_failed(&std::io::Error::from(rustix::io::Errno::NOTCONN), cx)
        });
        assert_eq!(
            kind(&shell, visual),
            Some(Kind::Disconnected {
                server: "me@mars".into()
            })
        );
        // The bar is built on render, with Reconnect.
        visual.update(|window, cx| {
            shell.update(cx, |s, cx| s.prepare_problem_alert(window, cx));
            let s = shell.read(cx);
            assert!(s.problem.as_ref().unwrap().alert.is_some());
            assert!(s.listing_blocked());
            assert_eq!(
                s.problem.as_ref().unwrap().problem.remedy(),
                Some(Remedy::Reconnect)
            );
        });
    }

    /// A folder of the user's own with no read bit: the bar says why and offers Why?, whose
    /// dialog has the chmod fix.
    #[cfg(unix)]
    #[gpui::test]
    fn a_refused_folder_is_explained(cx: &mut gpui::TestAppContext) {
        use std::os::unix::fs::PermissionsExt;
        if rustix::process::getuid().is_root() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o300)).unwrap();
        let (shell, visual) = shell_on(dir.path(), Vec::new(), cx);
        shell.update(visual, |s, cx| {
            s.location = locked.clone();
            s.listing_failed(&std::io::Error::from_raw_os_error(13), cx)
        });
        visual.run_until_parked();
        let diagnosis = shell.read_with(visual, |s, _| {
            s.problem.as_ref().and_then(|p| p.diagnosis.clone())
        });
        let diagnosis = diagnosis.expect("diagnosed");
        assert_eq!(
            diagnosis.headline(),
            "Its permissions don't let you see inside “locked”."
        );
        assert!(matches!(
            diagnosis.fix,
            Some(xx_core::access::Fix::Chmod {
                from: 0o300,
                to: 0o700,
                ..
            })
        ));
        visual.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.prepare_problem_alert(window, cx);
                assert!(s.problem.as_ref().unwrap().alert.is_some());
                s.open_doctor(diagnosis.clone(), window, cx);
            });
            assert!(crate::doctor::dialog(window, cx).is_some());
        });
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[gpui::test]
    fn a_share_leaving_the_mount_table_is_explained(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let share = volume(VolumeKind::Network, "media on nas", Some(dir.path()), None);
        let (shell, visual) = shell_on(dir.path(), vec![share], cx);
        shell.update(visual, |s, cx| s.note_volume(cx));
        visual.update(|_, cx| cx.set_global(Volumes::default()));
        shell.update(visual, |s, cx| s.volumes_changed(cx));
        assert_eq!(
            kind(&shell, visual),
            Some(Kind::Disconnected {
                server: "media on nas".into()
            })
        );
    }

    #[gpui::test]
    fn an_unmounted_drive_offers_mount_while_attached(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let block = "/org/freedesktop/UDisks2/block_devices/sdz1";
        let mounted = volume(VolumeKind::Local, "STICK", Some(dir.path()), Some(block));
        let (shell, visual) = shell_on(dir.path(), vec![mounted], cx);
        shell.update(visual, |s, cx| s.note_volume(cx));
        // Unmounted elsewhere (Plasma's device notifier): still attached, no mount point.
        let attached = volume(VolumeKind::Local, "STICK", None, Some(block));
        visual.update(|_, cx| {
            cx.set_global(Volumes {
                list: vec![attached],
                ..Default::default()
            })
        });
        shell.update(visual, |s, cx| s.volumes_changed(cx));
        assert_eq!(
            kind(&shell, visual),
            Some(Kind::Unmounted {
                volume: "STICK".into(),
                can_mount: true
            })
        );
        // Unplugged: nothing to mount, so Go up.
        visual.update(|_, cx| cx.set_global(Volumes::default()));
        shell.update(visual, |s, cx| {
            s.problem = None;
            s.home_volume = Some(Home {
                volume: volume(VolumeKind::Local, "STICK", Some(dir.path()), Some(block)),
            });
            s.volumes_changed(cx)
        });
        assert_eq!(
            kind(&shell, visual),
            Some(Kind::Unmounted {
                volume: "STICK".into(),
                can_mount: false
            })
        );
    }
}
