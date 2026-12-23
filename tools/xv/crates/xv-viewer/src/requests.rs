//! What an xv viewer asks an xv server for beside the stream: a link to open (BL-307), and the
//! files in the server's shared folder (W3.2, BL-209).
//!
//! Streetlight has no message for these, so they travel as text in the session's chat, which xv
//! uses for nothing else: encrypted like the rest, limited to 2 KiB each, and only for a device
//! whose `chat` permission is on. Every one is checked again by the server that acts on it.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use streetlight_client_core::Client;
use streetlight_proto::control::{ChatAction, ChatAuthor, ChatReply};

/// The most a message may hold.
pub const MAX_BYTES: usize = streetlight_proto::control::MAX_CHAT_BYTES;
/// Streetlight takes five messages every three seconds.
const AGAIN: Duration = Duration::from_millis(400);
const PATIENCE: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message<T> {
    /// Which request this is, or answers.
    pub xv: u64,
    #[serde(flatten)]
    pub body: T,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    /// Open a web address in the server's browser.
    Open { url: String },
    /// What a folder holds, from the entry numbered `from`.
    List { path: String, from: usize },
    /// Offer this file or folder, for the viewer to receive.
    Get { path: String },
    /// The viewer will send something called `name` next: put it at `path`.
    Put {
        path: String,
        name: String,
        /// Take a new name when that one is taken, instead of refusing.
        number: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    /// Done. For a `Put`, where the file goes, in words.
    Done(String),
    Refused(String),
    Entries {
        entries: Vec<Entry>,
        /// Where the next page starts, if there is one.
        next: Option<usize>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub folder: bool,
    pub size: u64,
    /// Unix seconds.
    pub modified: u64,
}

/// Sends `request` in the stream `epoch` and waits for its answer. A refusal is an error.
pub fn ask(client: &Client, epoch: u64, request: Request) -> Result<Reply> {
    if !client.permissions().is_some_and(|p| p.view && p.chat) {
        bail!(
            "the server does not take requests from this device; on the server, run \
             `xv server allow DEVICE files` (or `open`)"
        );
    }
    let id = streetlight_proto::now_us();
    let text = serde_json::to_string(&Message {
        xv: id,
        body: request,
    })?;
    if text.len() > MAX_BYTES {
        bail!("that is too long to send");
    }
    let deadline = Instant::now() + PATIENCE;
    let mut last = loop {
        match client.chat_at(epoch, ChatAction::Post(text.clone()))? {
            ChatReply::Posted(at) => break at,
            ChatReply::RateLimited if Instant::now() < deadline => std::thread::sleep(AGAIN),
            _ => bail!("the server did not take the request"),
        }
    };
    while Instant::now() < deadline {
        let ChatReply::Page(page) = client.chat_at(epoch, ChatAction::Since(last))? else {
            bail!("the server stopped taking requests");
        };
        for message in page {
            last = message.id;
            if message.author == ChatAuthor::Host
                && let Ok(reply) = serde_json::from_str::<Message<Reply>>(&message.text)
                && reply.xv == id
            {
                return match reply.body {
                    Reply::Refused(why) => bail!("the server refused: {}", plain(&why)),
                    reply => Ok(reply),
                };
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None.context("the server did not answer; does it run this version of xv?")
}

/// Text from the other computer, safe to print.
pub fn plain(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_keep_their_shape() {
        let put = Message {
            xv: 7,
            body: Request::Put {
                path: "a/".into(),
                name: "b".into(),
                number: true,
            },
        };
        let text = serde_json::to_string(&put).unwrap();
        assert_eq!(
            text,
            r#"{"xv":7,"put":{"path":"a/","name":"b","number":true}}"#
        );
        assert_eq!(
            serde_json::from_str::<Message<Request>>(&text).unwrap(),
            put
        );
        let reply: Message<Reply> = serde_json::from_str(
            r#"{"xv":7,"entries":{"entries":[{"name":"x","size":1,"modified":2}],"next":null}}"#,
        )
        .unwrap();
        assert!(matches!(reply.body, Reply::Entries { entries, next: None } if !entries[0].folder));
        assert!(serde_json::from_str::<Message<Request>>("hello").is_err());
    }
}
