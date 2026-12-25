//! A refused file operation tried again as administrator (PLAN-ADMIN), on a card. The helper,
//! the password and what may be changed are `xx_ops`'s; nothing here is offered until an
//! operation was refused and the owner has installed the helper.

use std::ffi::OsString;
use std::path::PathBuf;

use gpui::{App, Context};
use xx_ops::{AdminItem, AdminName, AdminRequest, JobControl, JobError, JobOutcome, Transfer};

use super::{Card, CardOperation, Message, Operations, Resolution, State, Work, running, view};

/// What was refused. The items are looked at when the user asks, not when it is offered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Again {
    Transfer {
        operation: Transfer,
        sources: Vec<PathBuf>,
        folder: PathBuf,
    },
    Rename {
        path: PathBuf,
        name: OsString,
    },
    Delete(Vec<PathBuf>),
    NewFolder {
        folder: PathBuf,
        name: OsString,
    },
    Permissions {
        path: PathBuf,
        mask: u32,
        mode: u32,
        inside: bool,
    },
    Owner {
        path: PathBuf,
        uid: Option<u32>,
        gid: Option<u32>,
        inside: bool,
    },
}

pub(crate) fn available() -> bool {
    #[cfg(test)]
    return true;
    #[cfg(not(test))]
    xx_ops::admin_available()
}

/// Whether `error` is a refusal that the administrator would not get.
pub(crate) fn refused(error: &anyhow::Error) -> bool {
    error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
        .any(xx_core::access::is_permission_error)
}

impl Again {
    /// What a failed card can try again: everything left on it was refused, and nothing waits
    /// for another answer.
    pub(super) fn of(operation: CardOperation, errors: &[JobError]) -> Option<Self> {
        let first = errors.first()?;
        let folder = first.destination.parent()?;
        if (errors.iter()).any(|e| e.conflict || e.unlock.is_some() || !refused(&e.error)) {
            return None;
        }
        match operation {
            CardOperation::Transfer(operation @ (Transfer::Copy | Transfer::Move)) => {
                // Under their own names: "Keep both" chose others, which the helper can't.
                let same = errors.iter().all(|e| {
                    e.destination.parent() == Some(folder)
                        && e.destination.file_name() == e.source.file_name()
                });
                same.then(|| Self::Transfer {
                    operation,
                    sources: errors.iter().map(|e| e.source.clone()).collect(),
                    folder: folder.to_owned(),
                })
            }
            CardOperation::Rename if errors.len() == 1 => Some(Self::Rename {
                path: first.source.clone(),
                name: first.destination.file_name()?.to_owned(),
            }),
            _ => None,
        }
    }

    fn place(&self) -> PathBuf {
        match self {
            Self::Transfer { folder, .. } | Self::NewFolder { folder, .. } => folder.clone(),
            Self::Rename { path, .. }
            | Self::Permissions { path, .. }
            | Self::Owner { path, .. } => path.clone(),
            Self::Delete(paths) => (paths.first().and_then(|path| path.parent()))
                .unwrap_or("/".as_ref())
                .to_owned(),
        }
    }

    fn request(&self) -> anyhow::Result<AdminRequest> {
        let items = |paths: &[PathBuf]| -> anyhow::Result<Vec<_>> {
            paths.iter().map(|path| AdminItem::of(path)).collect()
        };
        Ok(match self {
            Self::Transfer {
                operation,
                sources,
                folder,
            } => {
                let items = items(sources)?;
                let to = AdminItem::folder(folder)?;
                match operation {
                    Transfer::Move => AdminRequest::Move { items, to },
                    _ => AdminRequest::Copy { items, to },
                }
            }
            Self::Rename { path, name } => AdminRequest::Rename {
                item: AdminItem::of(path)?,
                name: AdminName::new(name),
            },
            Self::Delete(paths) => AdminRequest::Delete {
                items: items(paths)?,
            },
            Self::NewFolder { folder, name } => AdminRequest::NewFolder {
                within: AdminItem::folder(folder)?,
                name: AdminName::new(name),
            },
            Self::Permissions {
                path,
                mask,
                mode,
                inside,
            } => AdminRequest::Permissions {
                item: AdminItem::of(path)?,
                mask: *mask,
                mode: *mode,
                inside: *inside,
            },
            Self::Owner {
                path,
                uid,
                gid,
                inside,
            } => AdminRequest::Owner {
                item: AdminItem::of(path)?,
                uid: *uid,
                gid: *gid,
                inside: *inside,
            },
        })
    }

    fn finished(&self, count: usize) -> String {
        let items = match count {
            1 => "1 item".to_owned(),
            n => format!("{} items", xx_core::format_count(n as u64)),
        };
        match self {
            Self::Transfer { operation, .. } => {
                format!("{} {items} as administrator", operation.completed())
            }
            Self::Rename { .. } => format!("Renamed {items} as administrator"),
            Self::Delete(_) => format!("Deleted {items} as administrator"),
            Self::NewFolder { .. } => "Made the folder as administrator".into(),
            Self::Permissions { .. } | Self::Owner { .. } => {
                format!("Changed {items} as administrator")
            }
        }
    }
}

/// Ask for the administrator password and try `again`. The channel says once whether all of it
/// was done.
pub(crate) fn enqueue_admin(again: Again, cx: &mut App) -> async_channel::Receiver<bool> {
    let (done, result) = async_channel::bounded(1);
    if let Some(ui) = view(cx) {
        ui.update(cx, |ui, cx| ui.start_admin(again, done, cx));
    }
    result
}

impl Operations {
    fn start_admin(
        &mut self,
        again: Again,
        done: async_channel::Sender<bool>,
        cx: &mut Context<Self>,
    ) {
        let control = JobControl::default();
        let id = self.insert(Card {
            operation: CardOperation::Admin,
            destination: again.place(),
            sources: Vec::new(),
            journal: None,
            cleanup: super::After::default(),
            merged: 0,
            // Cancelled at the password: nothing is left to say.
            dialog: true,
            state: running(control.clone()),
        });
        self.spawn(id, Work::Admin(Box::new(again), done), control, cx);
    }

    /// Card `id`'s refused items, as administrator. Once they are done its own job ends, which
    /// also clears what it had begun; until then it stays, to be tried again.
    pub(super) fn card_as_admin(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(Card {
            operation,
            state: State::Recoverable { errors, .. },
            ..
        }) = self.jobs.get(&id)
        else {
            return;
        };
        let Some(again) = Again::of(*operation, errors) else {
            return;
        };
        let (done, result) = async_channel::bounded(1);
        self.start_admin(again, done, cx);
        cx.spawn(async move |this, cx| {
            if result.recv().await == Ok(true) {
                let _ = this.update(cx, |this, cx| {
                    if let Some(card) = this.jobs.get_mut(&id) {
                        card.dialog = true;
                        this.resume(id, Resolution::Discard, cx);
                    }
                });
            }
        })
        .detach();
    }
}

pub(super) fn run(
    again: &Again,
    done: &async_channel::Sender<bool>,
    control: &JobControl,
    tx: &async_channel::Sender<Message>,
) -> anyhow::Result<Option<JobOutcome>> {
    let say = |text: String| {
        let _ = tx.try_send(Message::Status(text, None));
    };
    say("Waiting for the administrator password…".into());
    let request = again.request()?;
    let report = xx_ops::run_as_admin(&request, control, || {
        say("Working as administrator…".into());
    })?;
    let Some(report) = report else {
        return Ok(None);
    };
    if let Some(first) = report.errors.first() {
        anyhow::bail!(
            "{} · {} failed: {first}",
            again.finished(report.done),
            report.errors.len()
        );
    }
    say(again.finished(report.done));
    let _ = done.try_send(true);
    Ok(Some(JobOutcome {
        completed: report.done,
        ..JobOutcome::default()
    }))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn error(source: &str, destination: &str, kind: std::io::ErrorKind) -> JobError {
        JobError {
            index: 0,
            source: source.into(),
            destination: destination.into(),
            conflict: false,
            conflict_details: None,
            unlock: None,
            error: anyhow::Error::from(std::io::Error::from(kind)).context("Copying"),
        }
    }

    #[test]
    fn only_refusals_are_offered_again() {
        use std::io::ErrorKind::{NotFound, PermissionDenied};
        let copy = CardOperation::Transfer(Transfer::Copy);
        let refused = || error("/a/x", "/etc/x", PermissionDenied);
        assert_eq!(
            Again::of(copy, &[refused()]),
            Some(Again::Transfer {
                operation: Transfer::Copy,
                sources: vec!["/a/x".into()],
                folder: "/etc".into()
            })
        );
        assert_eq!(
            Again::of(
                CardOperation::Rename,
                &[error("/etc/x", "/etc/y", PermissionDenied)]
            ),
            Some(Again::Rename {
                path: "/etc/x".into(),
                name: "y".into()
            })
        );
        let gone = error("/a/y", "/etc/y", NotFound);
        let taken = JobError {
            conflict: true,
            ..refused()
        };
        let renamed = error("/a/x", "/etc/x (2)", PermissionDenied);
        for errors in [
            vec![],
            vec![refused(), gone],
            vec![refused(), taken],
            vec![renamed],
        ] {
            assert_eq!(Again::of(copy, &errors), None, "{errors:?}");
        }
        for other in [
            CardOperation::Transfer(Transfer::Link),
            CardOperation::Convert,
        ] {
            assert_eq!(Again::of(other, &[refused()]), None);
        }
    }

    #[test]
    fn the_request_names_the_items_themselves() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(root.join("a"), b"1").unwrap();
        std::os::unix::fs::symlink("a", root.join("link")).unwrap();
        let AdminRequest::Delete { items } =
            Again::Delete(vec![root.join("link")]).request().unwrap()
        else {
            panic!("a deletion");
        };
        assert_eq!(items[0].path(), root.join("link"));
        assert!(Again::Delete(vec![root.join("gone")]).request().is_err());
        assert_eq!(
            Again::Delete(Vec::new()).finished(2),
            "Deleted 2 items as administrator"
        );
    }
}
