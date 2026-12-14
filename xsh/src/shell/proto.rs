//! Frames between the client and a session's holder.
//!
//! Input and output carry stream offsets and are acknowledged, so a client that reconnects
//! continues exactly where it stopped. Receivers skip frame kinds they don't know: a holder can
//! be older than the daemon and the client.

use std::collections::BTreeMap;
use std::io;

use anyhow::{Context, Result, ensure};
use nix::pty::Winsize;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub(crate) const SERVICE: &str = "shell";
pub(crate) const VERSION: u16 = 1;

pub(crate) const MAX_FRAME: usize = 1 << 20;
/// Data bytes in one frame: small enough that a keystroke never waits long behind output.
pub(crate) const MAX_DATA: usize = 64 << 10;
/// Unacknowledged bytes per direction. A terminal's is short so that Ctrl-C takes effect soon.
pub(crate) const TTY_WINDOW: u64 = 256 << 10;
pub(crate) const PIPE_WINDOW: u64 = 4 << 20;
/// A terminal's stream goes before transfers on the same connection.
pub(crate) const TTY_PRIORITY: i32 = 10;

/// The first frame from the client, which the daemon reads.
pub(crate) const OPEN: u8 = 1;
pub(crate) const INPUT: u8 = 2;
pub(crate) const INPUT_END: u8 = 3;
pub(crate) const RESIZE: u8 = 4;
pub(crate) const SIGNAL: u8 = 5;
pub(crate) const ACK: u8 = 6;
pub(crate) const DETACH: u8 = 7;
/// The client is finished with the session. Anything still running is hung up.
pub(crate) const CLOSE: u8 = 8;
/// Nobody reads this output any more, so the program should see a closed pipe.
pub(crate) const CLOSE_OUTPUT: u8 = 9;
/// The first frames from the daemon to a holder.
pub(crate) const ATTACH: u8 = 10;
pub(crate) const INFO: u8 = 11;
/// The named peer lost its grant, so a session it is using ends.
pub(crate) const REVOKE: u8 = 12;

pub(crate) const ATTACHED: u8 = 20;
pub(crate) const OUTPUT: u8 = 21;
pub(crate) const INPUT_ACK: u8 = 22;
pub(crate) const EXIT: u8 = 23;
/// This client lost the session, which goes on without it.
pub(crate) const BYE: u8 = 24;
/// The request failed. No session exists, or it ended.
pub(crate) const ERROR: u8 = 25;
/// Output that this client can no longer get, in bytes.
pub(crate) const LOST: u8 = 26;
pub(crate) const SESSIONS: u8 = 27;

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Open {
    pub action: Action,
    /// The account the client asked for. User mode has only the daemon's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tty: Option<Tty>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    Start {
        /// Chosen by the client, so that a repeated request cannot start a second session.
        id: String,
        /// Attach to the session of this name if there is one.
        name: Option<String>,
        run: Run,
    },
    Attach {
        /// The session attached to most recently if absent.
        name: Option<String>,
        #[serde(default)]
        view: bool,
        #[serde(default)]
        resume: Option<Resume>,
    },
    List,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Run {
    Login,
    /// A command line for the user's shell.
    Shell(Vec<u8>),
    /// A program and its arguments, with no shell.
    Argv(Vec<Vec<u8>>),
    Subsystem(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Tty {
    pub term: String,
    pub size: Size,
    /// The compiled terminal description, in case the far side has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminfo: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Size {
    pub rows: u16,
    pub cols: u16,
    pub width: u16,
    pub height: u16,
}

impl From<Size> for Winsize {
    fn from(size: Size) -> Self {
        Self {
            ws_row: size.rows,
            ws_col: size.cols,
            ws_xpixel: size.width,
            ws_ypixel: size.height,
        }
    }
}

impl From<Winsize> for Size {
    fn from(size: Winsize) -> Self {
        Self {
            rows: size.ws_row,
            cols: size.ws_col,
            width: size.ws_xpixel,
            height: size.ws_ypixel,
        }
    }
}

/// Where a client that lost its connection stopped.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Resume {
    pub id: String,
    pub output: [u64; 2],
}

/// What the daemon asks of a holder on behalf of an authorized client.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Attach {
    pub peer: String,
    #[serde(default)]
    pub view: bool,
    #[serde(default)]
    pub resume: Option<Resume>,
    #[serde(default)]
    pub size: Option<Size>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Attached {
    pub id: String,
    pub name: String,
    pub tty: bool,
    /// Whether the session existed before this client.
    pub existing: bool,
    /// Input already received. The client sends again from here.
    pub input: u64,
    /// Where the output that follows starts.
    pub output: [u64; 2],
    /// Escape sequences that put a fresh terminal in the session's modes.
    #[serde(default)]
    pub modes: String,
    #[serde(default)]
    pub notice: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Exit {
    Code(i32),
    Signal { number: i32, name: String },
}

impl std::fmt::Display for Exit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Code(code) => write!(f, "exit {code}"),
            Self::Signal { name, .. } => write!(f, "killed by {name}"),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Info {
    pub id: String,
    pub name: String,
    pub tty: bool,
    pub peer: String,
    pub started: u64,
    /// The last time a client was attached, or now if one is.
    pub attached: Option<u64>,
    pub clients: usize,
    pub command: String,
    #[serde(default)]
    pub exit: Option<Exit>,
}

pub(crate) struct Frame {
    pub kind: u8,
    pub body: Vec<u8>,
}

impl Frame {
    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_slice(&self.body).context("invalid shell message")
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn array<const N: usize>(&self, at: usize) -> Result<[u8; N]> {
        self.body
            .get(at..at + N)
            .and_then(|bytes| bytes.try_into().ok())
            .context("short shell frame")
    }

    /// The offset and data of an INPUT, INPUT_END or INPUT_ACK frame.
    pub fn input(&self) -> Result<(u64, &[u8])> {
        Ok((u64::from_be_bytes(self.array(0)?), &self.body[8..]))
    }

    /// The stream, offset and data of an OUTPUT, ACK, LOST or CLOSE_OUTPUT frame.
    pub fn output(&self) -> Result<(usize, u64, &[u8])> {
        let [stream] = self.array(0)?;
        ensure!(stream < 2, "unknown output stream");
        Ok((
            stream.into(),
            u64::from_be_bytes(self.array(1)?),
            &self.body[9..],
        ))
    }
}

/// The next frame, or `None` at a clean end.
pub(crate) async fn read(stream: &mut (impl AsyncRead + Unpin)) -> Result<Option<Frame>> {
    let kind = match stream.read_u8().await {
        Ok(kind) => kind,
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let length = stream.read_u32().await? as usize;
    ensure!(length <= MAX_FRAME, "oversized shell frame");
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await?;
    Ok(Some(Frame { kind, body }))
}

pub(crate) async fn expect(stream: &mut (impl AsyncRead + Unpin)) -> Result<Frame> {
    read(stream)
        .await?
        .context("the shell session closed the connection")
}

/// Write one frame with a single call, so that it is not split over packets needlessly.
pub(crate) async fn write(
    stream: &mut (impl AsyncWrite + Unpin),
    kind: u8,
    parts: &[&[u8]],
) -> io::Result<()> {
    let length: usize = parts.iter().map(|part| part.len()).sum();
    if length > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the shell message is too long",
        ));
    }
    let mut frame = Vec::with_capacity(5 + length);
    frame.push(kind);
    frame.extend_from_slice(&(length as u32).to_be_bytes());
    for part in parts {
        frame.extend_from_slice(part);
    }
    stream.write_all(&frame).await
}

pub(crate) async fn write_json(
    stream: &mut (impl AsyncWrite + Unpin),
    kind: u8,
    value: &impl Serialize,
) -> io::Result<()> {
    write(stream, kind, &[&serde_json::to_vec(value)?]).await
}

pub(crate) async fn write_output(
    stream: &mut (impl AsyncWrite + Unpin),
    kind: u8,
    index: usize,
    offset: u64,
    data: &[u8],
) -> io::Result<()> {
    write(stream, kind, &[&[index as u8], &offset.to_be_bytes(), data]).await
}

pub(crate) fn valid_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && !name.starts_with(['-', '.'])
}

/// Environment variables a client may set. Anything else could change what a command does.
pub(crate) fn env_allowed(name: &str) -> bool {
    matches!(
        name,
        "LANG" | "COLORTERM" | "TERM_PROGRAM" | "TERM_PROGRAM_VERSION" | "GIT_PROTOCOL"
    ) || name.strip_prefix("LC_").is_some_and(|rest| {
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frames_round_trip_and_bound_their_length() {
        let mut wire = Vec::new();
        write_output(&mut wire, OUTPUT, 1, 7, b"data")
            .await
            .unwrap();
        write(&mut wire, INPUT_END, &[&9u64.to_be_bytes()])
            .await
            .unwrap();
        let mut input = wire.as_slice();
        let frame = read(&mut input).await.unwrap().unwrap();
        assert_eq!(frame.output().unwrap(), (1, 7, &b"data"[..]));
        assert_eq!(
            read(&mut input).await.unwrap().unwrap().input().unwrap(),
            (9, &b""[..])
        );
        assert!(read(&mut input).await.unwrap().is_none());

        let mut oversized = vec![OUTPUT];
        oversized.extend_from_slice(&(MAX_FRAME as u32 + 1).to_be_bytes());
        assert!(read(&mut oversized.as_slice()).await.is_err());
        let truncated = Frame {
            kind: OUTPUT,
            body: vec![0; 8],
        };
        assert!(truncated.output().is_err());
    }

    #[test]
    fn names_and_environment_are_restricted() {
        assert!(valid_name("build-2.x"));
        for name in ["", ".", "../x", "-a", "a/b", "a b", &"x".repeat(33)] {
            assert!(!valid_name(name), "{name}");
        }
        assert!(env_allowed("LC_ALL") && env_allowed("LANG"));
        for name in ["LD_PRELOAD", "PATH", "LC_", "LC_x", "BASH_ENV"] {
            assert!(!env_allowed(name), "{name}");
        }
    }
}
