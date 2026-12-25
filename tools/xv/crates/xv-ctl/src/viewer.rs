//! The versioned stdin/stdout protocol of `xv connect --session-pipe`.

use std::fmt;
use std::io::{self, BufRead, Read, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub const VERSION: u32 = 1;
const MAX_LINE: u64 = 64 * 1024;

#[derive(Debug, Serialize, Deserialize)]
pub struct Packet<T> {
    pub version: u32,
    #[serde(flatten)]
    pub payload: T,
}

/// Read one bounded record. A partial final line is an error, including on a broken pipe.
pub fn read<T: DeserializeOwned>(input: &mut impl BufRead) -> io::Result<Option<Packet<T>>> {
    let mut line = Vec::new();
    if input.take(MAX_LINE + 1).read_until(b'\n', &mut line)? == 0 {
        return Ok(None);
    }
    if line.len() as u64 > MAX_LINE || line.last() != Some(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incomplete or oversized session record",
        ));
    }
    serde_json::from_slice(&line).map(Some).map_err(|_| {
        // A parser error can quote the input, including a PIN.
        io::Error::new(io::ErrorKind::InvalidData, "invalid session record")
    })
}

pub fn write(output: &mut impl Write, payload: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(&Packet {
        version: VERSION,
        payload,
    })?;
    line.push(b'\n');
    if line.len() as u64 > MAX_LINE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized session record",
        ));
    }
    output.write_all(&line)?;
    output.flush()
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Pin(String);

impl Pin {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Pin {
    type Error = &'static str;

    fn try_from(pin: String) -> Result<Self, Self::Error> {
        if pin.len() == 4 && pin.bytes().all(|b| b.is_ascii_digit()) {
            Ok(Self(pin))
        } else {
            Err("a PIN has four digits")
        }
    }
}

impl From<Pin> for String {
    fn from(pin: Pin) -> Self {
        pin.0
    }
}

impl fmt::Debug for Pin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Pin([redacted])")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Configuration,
    Resolve,
    Ssh,
    Route,
    Connect,
    Pair,
    Negotiate,
    StartStream,
    OpenWindow,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Configuration => "Reading settings",
            Self::Resolve => "Finding the machine",
            Self::Ssh => "Starting sharing over SSH",
            Self::Route => "Finding a route",
            Self::Connect => "Connecting",
            Self::Pair => "Pairing",
            Self::Negotiate => "Checking displays and video support",
            Self::StartStream => "Starting video",
            Self::OpenWindow => "Opening the session window",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Display {
    Next,
    Number(usize),
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scaling {
    Fit,
    Fill,
    Actual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Work,
    Play,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Command {
    Display {
        display: Display,
    },
    Scaling {
        scaling: Scaling,
    },
    Mode {
        mode: Mode,
    },
    ViewOnly {
        enabled: bool,
    },
    Mute {
        enabled: bool,
    },
    Microphone {
        enabled: bool,
    },
    Clipboard {
        enabled: bool,
    },
    Fullscreen {
        enabled: bool,
    },
    ConnectionPanel {
        enabled: bool,
    },
    Raise {
        #[serde(default)]
        activation_token: Option<String>,
    },
    SendFiles {
        paths: Vec<PathBuf>,
    },
    ReceiveFile {
        offer: u64,
        directory: PathBuf,
        rename: Option<String>,
    },
    RefuseFile {
        offer: u64,
    },
    CancelTransfer {
        id: u64,
    },
    Disconnect,
    Pin {
        pin: Pin,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub display: String,
    pub scaling: Scaling,
    pub mode: Mode,
    pub view_only: bool,
    pub muted: bool,
    pub microphone: bool,
    pub clipboard: bool,
    #[serde(default)]
    pub clipboard_kind: Option<ClipboardKind>,
    pub fullscreen: bool,
    pub connection_panel: bool,
}

/// The route category for diagnostics. The session's address stays in xv.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RouteKind {
    #[default]
    Unknown,
    Direct,
    Wired,
    Wifi,
    Loopback,
    Relay,
    Tunnel,
}

impl RouteKind {
    pub fn from_path(path: &str) -> Self {
        let lower = path.to_ascii_lowercase();
        if lower.starts_with("iroh direct ") {
            return Self::Direct;
        }
        if lower.starts_with("iroh relay ") {
            return Self::Relay;
        }
        if lower.starts_with("iroh ") || lower.is_empty() {
            return Self::Unknown;
        }
        let address = lower.split(',').next().unwrap_or("").trim();
        if address
            .parse::<std::net::SocketAddr>()
            .is_ok_and(|addr| addr.ip().is_loopback())
            || address
                .parse::<std::net::IpAddr>()
                .is_ok_and(|addr| addr.is_loopback())
        {
            return Self::Loopback;
        }
        // Native descriptions append the interface category after the address and interface.
        let category = lower.rsplit(',').nth(1).map(str::trim);
        match category {
            Some("on this machine" | "loopback") => Self::Loopback,
            Some("wired") => Self::Wired,
            Some("wi-fi" | "wifi") => Self::Wifi,
            Some("tunnel") => Self::Tunnel,
            _ => Self::Direct,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "Unavailable",
            Self::Direct => "Direct",
            Self::Wired => "Wired",
            Self::Wifi => "Wi-Fi",
            Self::Loopback => "Loopback",
            Self::Relay => "Relay",
            Self::Tunnel => "Tunnel",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphicsAdapter {
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub presented: u64,
    pub mailbox_overwrites: u64,
    pub received: u64,
    pub lost: u64,
    pub recovered: u64,
    pub fps: f32,
    pub mbps: f32,
    pub rtt_ms: f32,
    pub decode_ms: f32,
    pub queue_to_present_ms: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipboardKind {
    Text,
    Picture,
    Files,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileDirection {
    Upload,
    Download,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilePhase {
    Queued,
    Waiting,
    Moving,
    Reconnecting,
    Complete,
    Cancelled,
    Failed,
}

impl FilePhase {
    pub fn finished(self) -> bool {
        matches!(self, Self::Complete | Self::Cancelled | Self::Failed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOffer {
    pub id: u64,
    pub name: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTransfer {
    pub id: u64,
    pub name: String,
    pub direction: FileDirection,
    pub phase: FilePhase,
    pub bytes: u64,
    pub total: u64,
    pub elapsed_ms: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    Closed,
    Disconnected,
    Stopped,
    Done,
    Lost,
    Error,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Hello,
    Connecting {
        stage: Stage,
    },
    Waking {
        elapsed_seconds: u64,
        limit_seconds: u64,
    },
    ShowPin {
        pin: Pin,
        fingerprint: String,
        timeout_seconds: u64,
    },
    NeedPin,
    IdentityChanged {
        expected: Option<String>,
        presented: String,
    },
    FirstFrame {
        width: u32,
        height: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        adapter: Option<GraphicsAdapter>,
        #[serde(default)]
        route: RouteKind,
    },
    Settings {
        settings: Settings,
    },
    Stats {
        stats: Stats,
        #[serde(default)]
        route: RouteKind,
    },
    Reconnecting {
        reason: String,
    },
    Reconnected,
    CycleSession {
        forward: bool,
        activation_token: Option<String>,
    },
    ChooseFiles,
    FileOfferChanged {
        offer: Option<FileOffer>,
    },
    FileProgress {
        transfer: FileTransfer,
    },
    Rejected {
        reason: String,
    },
    Ended {
        reason: EndReason,
        code: u8,
        message: Option<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_first_frame_events_do_not_need_diagnostics_metadata() {
        let wire = b"{\"version\":1,\"event\":\"first_frame\",\"width\":1920,\"height\":1080}\n";
        let decoded = read::<Event>(&mut wire.as_slice()).unwrap().unwrap();
        assert!(matches!(
            decoded.payload,
            Event::FirstFrame {
                width: 1920,
                height: 1080,
                adapter: None,
                route: RouteKind::Unknown,
            }
        ));
    }

    #[test]
    fn a_pin_is_only_revealed_on_the_wire() {
        let event = Event::ShowPin {
            pin: Pin::try_from("0042".to_string()).unwrap(),
            fingerprint: "fixture".to_string(),
            timeout_seconds: 60,
        };
        assert!(!format!("{event:?}").contains("0042"));
        let mut wire = Vec::new();
        write(&mut wire, &event).unwrap();
        let decoded = read::<Event>(&mut wire.as_slice()).unwrap().unwrap();
        assert_eq!(decoded.version, VERSION);
        assert!(matches!(decoded.payload, Event::ShowPin { pin, .. } if pin.as_str() == "0042"));
    }

    #[test]
    fn malformed_records_do_not_echo_input() {
        let wire = b"{\"version\":1,\"command\":\"pin\",\"pin\":\"12345\"}\n";
        let error = read::<Command>(&mut wire.as_slice()).unwrap_err();
        assert!(!error.to_string().contains("12345"));
    }
}
