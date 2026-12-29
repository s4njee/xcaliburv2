//! A dismissed transfer stays recoverable. Only its local visibility marker changes.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use gpui::{AppContext, Context};
use mkit::button::Button;

use super::{CardOperation, Operations, State, button};

#[derive(Default)]
pub(super) struct Dismissed {
    pub(super) hidden: BTreeSet<usize>,
    pub(super) saving: BTreeSet<usize>,
    pub(super) show: bool,
}

pub(super) fn marker(journal: &Path) -> PathBuf {
    journal.with_extension("jsonl.dismissed")
}

fn save(journal: &Path, hidden: bool) -> io::Result<()> {
    let marker = marker(journal);
    if hidden {
        match fs::File::create_new(&marker) {
            Ok(_) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && marker.is_file() => {
                Ok(())
            }
            Err(error) => Err(error),
        }
    } else {
        match fs::remove_file(marker) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

impl Dismissed {
    pub(super) fn toggle(&self, cx: &Context<Operations>) -> Option<Button> {
        (!self.hidden.is_empty()).then(|| {
            button(
                0,
                if self.show {
                    "Hide dismissed transfers"
                } else {
                    "Show dismissed transfers"
                },
                cx.listener(|this, _, _, cx| {
                    this.dismissed.show = !this.dismissed.show;
                    cx.notify();
                }),
            )
        })
    }
}

impl Operations {
    pub(super) fn dismissed_button(&self, id: usize, hidden: bool, cx: &Context<Self>) -> Button {
        button(
            11,
            if hidden { "Dismiss" } else { "Restore" },
            cx.listener(move |this, _, _, cx| this.set_dismissed(id, hidden, cx)),
        )
        .disabled(self.dismissed.saving.contains(&id))
    }

    fn set_dismissed(&mut self, id: usize, hidden: bool, cx: &mut Context<Self>) {
        let Some(card) = self.jobs.get(&id) else {
            return;
        };
        let Some(journal) = card.journal.clone() else {
            return;
        };
        if !matches!(card.operation, CardOperation::Transfer(_))
            || !matches!(card.state, State::Recoverable { .. })
            || !self.dismissed.saving.insert(id)
        {
            return;
        }
        let save = cx.background_spawn(async move { save(&journal, hidden) });
        cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |this, cx| {
                this.dismissed.saving.remove(&id);
                match result {
                    Ok(()) if hidden => {
                        this.dismissed.hidden.insert(id);
                        this.dismissed.show = false;
                    }
                    Ok(()) => {
                        this.dismissed.hidden.remove(&id);
                    }
                    Err(error) => {
                        if let Some(card) = this.jobs.get_mut(&id)
                            && let State::Recoverable { status, .. } = &mut card.state
                        {
                            *status = format!("Could not change transfer visibility · {error}");
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dismiss_and_restore_leave_the_journal_and_staged_file_intact() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let journal = temp.path().join("job-1234567890abcdef.windows-v1.jsonl");
        let staged = temp.path().join("staged");
        fs::write(&journal, b"pending transfer")?;
        fs::write(&staged, b"data for recovery")?;
        save(&journal, true)?;
        save(&journal, true)?;
        assert!(marker(&journal).is_file());
        save(&journal, false)?;
        save(&journal, false)?;
        assert!(!marker(&journal).exists());
        assert_eq!(fs::read(journal)?, b"pending transfer");
        assert_eq!(fs::read(staged)?, b"data for recovery");
        Ok(())
    }
}
