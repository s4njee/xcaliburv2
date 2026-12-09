//! Desktop notifications (`org.freedesktop.Notifications`, polish backlog B5): job results while
//! no xxplorer window is focused, "safe to remove" after ejecting a drive, and "nas isn't
//! responding" with Disconnect and Keep trying (share backlog N9).

use std::collections::HashMap;

use futures_lite::{StreamExt, future};
use zbus::blocking::Connection;
use zbus::fdo::DBusProxy;
use zbus::message::Type;
use zbus::zvariant::Value;
use zbus::{MatchRule, Message, MessageStream};

pub const BUS: &str = "org.freedesktop.Notifications";
pub const PATH: &str = "/org/freedesktop/Notifications";
pub const IFACE: &str = "org.freedesktop.Notifications";

/// The app's desktop entry: Plasma groups notifications and shows the app icon by it.
pub const DESKTOP_ENTRY: &str = "dev.xxplorer.Xxplorer";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub summary: String,
    pub body: String,
    /// Icon theme name; the app icon when empty.
    pub icon: String,
    /// Buttons: (key, label). The key comes back from [`notify_and_wait`].
    pub actions: Vec<(String, String)>,
}

impl Notice {
    pub fn new(summary: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            summary: summary.into(),
            body: body.into(),
            icon: String::new(),
            actions: Vec::new(),
        }
    }

    pub fn action(mut self, key: impl Into<String>, label: impl Into<String>) -> Self {
        self.actions.push((key.into(), label.into()));
        self
    }

    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = icon.into();
        self
    }
}

/// Show `notice`; returns the server's notification id. The body is escaped when the server
/// reads markup, so file names with `<` or `&` show as typed.
pub fn notify(conn: &Connection, notice: &Notice) -> zbus::Result<u32> {
    future::block_on(notify_to(conn.inner(), BUS, notice))
}

async fn notify_to(conn: &zbus::Connection, server: &str, notice: &Notice) -> zbus::Result<u32> {
    let markup = conn
        .call_method(Some(server), PATH, Some(IFACE), "GetCapabilities", &())
        .await
        .ok()
        .and_then(|reply| reply.body().deserialize::<Vec<String>>().ok())
        .is_some_and(|caps| caps.iter().any(|c| c == "body-markup"));
    let body = if markup {
        escape(&notice.body)
    } else {
        notice.body.clone()
    };
    let icon = if notice.icon.is_empty() {
        DESKTOP_ENTRY
    } else {
        &notice.icon
    };
    let hints = HashMap::from([("desktop-entry", Value::from(DESKTOP_ENTRY))]);
    let actions: Vec<&str> = notice
        .actions
        .iter()
        .flat_map(|(key, label)| [key.as_str(), label.as_str()])
        .collect();
    let reply = conn
        .call_method(
            Some(server),
            PATH,
            Some(IFACE),
            "Notify",
            &(
                "xxplorer",
                0u32,
                icon,
                notice.summary.as_str(),
                body.as_str(),
                actions,
                hints,
                -1i32,
            ),
        )
        .await?;
    reply.body().deserialize()
}

/// How a notification ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// A button was pressed: its key.
    Action(String),
    /// Closed, expired or dismissed without one.
    Closed,
}

/// Show `notice` and wait (blocking: run it on a thread of its own) until a button is pressed
/// or the notification closes.
pub fn notify_and_wait(conn: &Connection, notice: &Notice) -> zbus::Result<Answer> {
    future::block_on(notify_and_wait_async(conn, notice))
}

/// Async form for batches of independent notifications. Bind replies to the actual server so
/// actions cannot be confused with another client's signals or a restarted server reusing an id.
pub async fn notify_and_wait_async(conn: &Connection, notice: &Notice) -> zbus::Result<Answer> {
    let conn = conn.inner();
    let bus = DBusProxy::new(conn).await?;
    let name = zbus::names::WellKnownName::try_from(BUS)?;
    let owner = match bus.get_name_owner(name.clone().into()).await {
        // Preserve normal Notify activation when the service is installed but not running.
        Err(zbus::fdo::Error::NameHasNoOwner(_)) => {
            bus.start_service_by_name(name.clone(), 0).await?;
            bus.get_name_owner(name.into()).await?
        }
        result => result?,
    };
    // Subscribe before Notify so the server can answer as soon as the button is visible.
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(owner.as_str())?
        .interface(IFACE)?
        .path(PATH)?
        .build();
    let mut messages = MessageStream::for_match_rule(rule, conn, Some(32)).await?;
    let mut owner_changes = bus
        .receive_name_owner_changed_with_args(&[(0, owner.as_str())])
        .await?;
    let id = notify_to(conn, owner.as_str(), notice).await?;
    future::race(
        async {
            while let Some(message) = messages.next().await {
                match answer_for(id, &message?) {
                    Some(Answer::Action(key)) if !notice.actions.iter().any(|(k, _)| *k == key) => {
                    }
                    Some(answer) => return Ok(answer),
                    None => {}
                }
            }
            Ok(Answer::Closed)
        },
        async {
            let _ = owner_changes.next().await;
            Ok(Answer::Closed)
        },
    )
    .await
}

/// What a signal says about notification `id`, if it is about it.
fn answer_for(id: u32, message: &Message) -> Option<Answer> {
    let header = message.header();
    match header.member()?.as_str() {
        "ActionInvoked" => {
            let (of, key): (u32, String) = message.body().deserialize().ok()?;
            (of == id).then_some(Answer::Action(key))
        }
        "NotificationClosed" => {
            let (of, _reason): (u32, u32) = message.body().deserialize().ok()?;
            (of == id).then_some(Answer::Closed)
        }
        _ => None,
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal(
        member: &str,
        body: &(impl zbus::export::serde::Serialize + zbus::zvariant::DynamicType),
    ) -> Message {
        Message::signal(PATH, IFACE, member)
            .unwrap()
            .build(body)
            .unwrap()
    }

    #[test]
    fn answers_are_read_from_their_signals() {
        let pressed = signal("ActionInvoked", &(7u32, "disconnect"));
        assert_eq!(
            answer_for(7, &pressed),
            Some(Answer::Action("disconnect".into()))
        );
        assert_eq!(answer_for(8, &pressed), None, "another notification's");
        let closed = signal("NotificationClosed", &(7u32, 1u32));
        assert_eq!(answer_for(7, &closed), Some(Answer::Closed));
        assert_eq!(answer_for(7, &signal("Other", &(7u32,))), None);
    }

    #[test]
    fn markup_is_escaped() {
        assert_eq!(super::escape("a<b> & c"), "a&lt;b&gt; &amp; c");
    }
}
