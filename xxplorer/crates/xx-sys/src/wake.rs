//! Moments when network shares may have dropped (share backlog N9): the machine resumed from
//! sleep (logind's `PrepareForSleep(false)`) or the network came back (NetworkManager's
//! `StateChanged` to connected). Shells then check their shares and reload in place.

use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type;
use zbus::{MatchRule, Message};

const LOGIND: &str = "org.freedesktop.login1.Manager";
const NETWORK_MANAGER: &str = "org.freedesktop.NetworkManager";
/// `NM_STATE_CONNECTED_GLOBAL`.
const CONNECTED: u32 = 70;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    Resumed,
    Online,
}

/// Watch the system bus; `on_wake` runs on listener threads. Errors if the system bus or the
/// match rules aren't available; a missing logind or NetworkManager just never signals.
pub fn watch(on_wake: impl Fn(Wake) + Send + Sync + 'static) -> zbus::Result<()> {
    watch_on(&Connection::system()?, on_wake)
}

pub fn watch_on(
    conn: &Connection,
    on_wake: impl Fn(Wake) + Send + Sync + 'static,
) -> zbus::Result<()> {
    let on_wake = std::sync::Arc::new(on_wake);
    for (interface, member) in [
        (LOGIND, "PrepareForSleep"),
        (NETWORK_MANAGER, "StateChanged"),
    ] {
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .interface(interface)?
            .member(member)?
            .build();
        let messages = MessageIterator::for_match_rule(rule, conn, Some(16))?;
        let on_wake = on_wake.clone();
        std::thread::Builder::new()
            .name(format!("xxplorer-wake-{member}"))
            .spawn(move || {
                for message in messages.flatten() {
                    if let Some(wake) = wake_for(&message) {
                        on_wake(wake);
                    }
                }
            })?;
    }
    Ok(())
}

/// What a signal means for shares, if anything.
pub fn wake_for(message: &Message) -> Option<Wake> {
    let header = message.header();
    let interface = header.interface()?.as_str();
    match (interface, header.member()?.as_str()) {
        (LOGIND, "PrepareForSleep") => {
            let going_to_sleep: bool = message.body().deserialize().ok()?;
            (!going_to_sleep).then_some(Wake::Resumed)
        }
        (NETWORK_MANAGER, "StateChanged") => {
            let state: u32 = message.body().deserialize().ok()?;
            (state == CONNECTED).then_some(Wake::Online)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal<B>(interface: &str, member: &str, body: &B) -> Message
    where
        B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType,
    {
        Message::signal("/org/example", interface, member)
            .unwrap()
            .build(body)
            .unwrap()
    }

    #[test]
    fn resume_and_reconnection_wake_shares() {
        let resumed = signal(LOGIND, "PrepareForSleep", &false);
        assert_eq!(wake_for(&resumed), Some(Wake::Resumed));
        let sleeping = signal(LOGIND, "PrepareForSleep", &true);
        assert_eq!(wake_for(&sleeping), None);
        let online = signal(NETWORK_MANAGER, "StateChanged", &CONNECTED);
        assert_eq!(wake_for(&online), Some(Wake::Online));
        let connecting = signal(NETWORK_MANAGER, "StateChanged", &40u32);
        assert_eq!(wake_for(&connecting), None);
        assert_eq!(
            wake_for(&signal("org.example", "StateChanged", &CONNECTED)),
            None
        );
    }
}
