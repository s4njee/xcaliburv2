//! Notifications on Windows (WIN-S10), which follow Do not disturb and the person's settings.
//! They need the installed app, whose shortcut has its identity: without it none are shown.

use std::cell::RefCell;

use xx_winapi::toasts::Toasts;

use crate::notifications::{DESKTOP_ENTRY, Notice};

/// A click on a notice: its id, and the button's key, or None for the notice itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub id: String,
    pub action: Option<String>,
}

thread_local! {
    static TOASTS: RefCell<Option<Toasts>> = const { RefCell::new(None) };
}

/// Start listening for clicks. On the main thread, once; None where notices can't be shown.
pub fn install() -> Option<async_channel::Receiver<Reply>> {
    let (tx, rx) = async_channel::unbounded();
    let toasts = Toasts::new(DESKTOP_ENTRY, move |id, action| {
        let _ = tx.try_send(Reply {
            id: id.to_owned(),
            action: action.map(str::to_owned),
        });
    })
    .inspect_err(|error| tracing::debug!("no notifications: {error}"))
    .ok()?;
    TOASTS.set(Some(toasts));
    Some(rx)
}

/// Show `notice` as `id`, replacing an earlier notice with the same id. On the thread of
/// [`install`]; anywhere else it does nothing.
pub fn post(id: &str, notice: &Notice) {
    TOASTS.with_borrow(|toasts| {
        let Some(toasts) = toasts else { return };
        if let Err(error) = toasts.show(id, &notice.summary, &notice.body, &notice.actions) {
            tracing::debug!("notice {id} not shown: {error}");
        }
    });
}
