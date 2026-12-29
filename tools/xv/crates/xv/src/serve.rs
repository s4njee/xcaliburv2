//! `xv server` (XV-202, XV-301..XV-303): share this desktop until Ctrl+C or `xv server stop`.
//!
//! The server uses the selected build's desktop backend. The hidden
//! `--fake-capture` flag runs pairing, trust, sessions and input with placeholder
//! frames for automated tests.
//!
//! Pairing requests are answered from this terminal, from `xv server pair PIN` through the control
//! channel, or, with `--print-pairing`, automatically for the one viewer `xv ssh` named.

use std::collections::HashMap;
use std::io::BufRead;
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use xv_ctl::{Device, PendingPairing, Reply, Request, ServerStatus};
use xv_server::core::control::{PairPrompt, PairedClient};
use xv_server::desktop::DesktopPlatform;
use xv_server::desktop::{Service, StreamFormat};
use xv_server::fake::FakePlatform;
use xv_viewer::core::{Codec, Permissions};

use crate::cli::ServerArgs;
use crate::config::{Config, Paths};
use crate::exit::{Code, fail};
use crate::hosts::short_fingerprint;

/// How long a pairing request may wait for an answer. Viewers give up at 60 s; the server refuses a
/// little later, for viewers that would wait longer.
const PAIR_TIMEOUT: Duration = Duration::from_secs(62);

/// What `--print-pairing` writes to stdout, one JSON line, for `xv ssh`.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct PairingTicket {
    pub xv_pairing: u32,
    pub name: String,
    pub fingerprint: String,
    pub port: u16,
    pub pin: String,
}

#[derive(Debug, Clone, Copy)]
enum Answer {
    Refused { timed_out: bool },
    Pin { guest: bool },
}

struct Shared {
    service: Arc<Service>,
    guard: Arc<xv_server::guard::Guard>,
    #[cfg(windows)]
    windows: Option<Arc<xv_server::platform::Windows>>,
    name: String,
    hardware_video: Vec<String>,
    /// Each prompt's owner → when it was first seen, and how it was answered.
    seen: Mutex<HashMap<u64, (Instant, Option<Answer>)>>,
    invites: Mutex<crate::invites::Invites>,
    open_grants: crate::desk::OpenGrants,
    pause: Mutex<crate::sharing::Pause>,
    events: crate::sharing::Events,
    viewers_control: bool,
    lock_on_leave: Option<bool>,
}

impl Shared {
    /// Answers the waiting request `owner`: a PIN pairs (as a guest: this connection only, view
    /// only), `None` refuses.
    fn answer(
        &self,
        owner: u64,
        pin: Option<&str>,
        guest: bool,
        timed_out: bool,
    ) -> Result<String, String> {
        if let Some(pin) = pin
            && (pin.len() != 4 || !pin.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(format!("\"{pin}\" is not a PIN: the viewer shows 4 digits"));
        }
        if !self.service.respond(owner, pin, !guest, false) {
            return Err("that pairing request is no longer waiting".into());
        }
        let answer = match pin {
            Some(_) => Answer::Pin { guest },
            None => Answer::Refused { timed_out },
        };
        self.seen
            .lock()
            .unwrap()
            .entry(owner)
            .or_insert((Instant::now(), None))
            .1 = Some(answer);
        Ok(match answer {
            Answer::Pin { guest: true } => {
                "answered as a guest: if the PIN matches, it may view until it disconnects".into()
            }
            Answer::Pin { guest: false } => "answered; pairing completes if the PIN matches".into(),
            Answer::Refused { .. } => "refused".into(),
        })
    }

    fn pending(&self) -> Option<PairPrompt> {
        self.service.status().pending
    }

    fn answer_pending(
        &self,
        expected: Option<&str>,
        pin: Option<&str>,
        guest: bool,
    ) -> Result<String, String> {
        let pending = self
            .pending()
            .ok_or_else(|| "no pairing request is waiting".to_owned())?;
        if expected.is_some_and(|fingerprint| fingerprint != pending.fingerprint) {
            return Err("a different device is now waiting to pair".into());
        }
        if pin.is_some() {
            self.invites.lock().unwrap().forget(&pending.fingerprint);
        }
        let message = self.answer(pending.owner, pin, guest, false)?;
        Ok(if pin.is_some() {
            format!("\"{}\": {message}", pending.client_name)
        } else {
            format!("refused \"{}\"", pending.client_name)
        })
    }

    fn control(&self, request: Request) -> Reply {
        let ok = |message: String| Reply::Ok { message };
        let error = |message: String| Reply::Error { message };
        match request {
            Request::Status => Reply::Status(self.status()),
            Request::Events => error("use the server events stream".into()),
            Request::Pause { seconds } => {
                let mut pause = self.pause.lock().unwrap();
                match pause.pause(seconds) {
                    Ok(()) => {
                        self.guard.sharing_paused(true);
                        self.service.set_sharing(false);
                        ok("Sharing paused.".into())
                    }
                    Err(reason) => error(reason.to_string()),
                }
            }
            Request::Resume => self
                .resume(false)
                .map_or_else(error, |()| ok("Sharing resumed.".into())),
            Request::Pair { pin, guest } => self
                .answer_pending(None, Some(pin.trim()), guest)
                .map_or_else(error, ok),
            Request::PairPending {
                pin,
                fingerprint,
                guest,
            } => self
                .answer_pending(Some(&fingerprint), Some(pin.as_str()), guest)
                .map_or_else(error, ok),
            Request::Refuse => self
                .answer_pending(None, None, false)
                .map_or_else(error, ok),
            Request::RefusePending { fingerprint } => self
                .answer_pending(Some(&fingerprint), None, false)
                .map_or_else(error, ok),
            Request::Invite { seconds } => {
                let length = Duration::from_secs(seconds.clamp(1, 24 * 3600));
                let pin = self.invites.lock().unwrap().create(length);
                let until = chrono::Local::now() + length;
                ok(format!(
                    "PIN {pin}, until {}. One guest may watch until then: on their computer, \
                     `xv HOST --invited`. `xv server invite --cancel` ends it sooner.",
                    until.format("%H:%M")
                ))
            }
            Request::CancelInvite => {
                if self.invites.lock().unwrap().cancel() {
                    ok("the invitation is withdrawn, and its guest's session ends".into())
                } else {
                    ok("there was no open invitation; any guest from an earlier one leaves".into())
                }
            }
            Request::Devices => Reply::Devices {
                devices: self.devices(),
            },
            Request::Grant {
                device,
                permissions,
                allow,
            } => self
                .grant(&device, &permissions, allow)
                .unwrap_or_else(error),
            Request::Revoke { device } => match self.find_device(&device) {
                Ok(d) => match self
                    .open_grants
                    .set(&d.fingerprint, false)
                    .map_err(anyhow::Error::from)
                    .and_then(|()| self.service.set_device_policy(&d.fingerprint, None))
                {
                    Ok(()) => ok(format!(
                        "revoked \"{}\" ({}); it must pair again",
                        d.name, d.id
                    )),
                    Err(e) => error(format!("{e:#}")),
                },
                Err(e) => error(e),
            },
            Request::FilesStatus => self
                .files(|room| {
                    use streetlight_proto::transfer::Direction;
                    let transfers: Vec<_> = [
                        ("incoming", Direction::ToHost),
                        ("outgoing", Direction::ToViewer),
                    ]
                    .into_iter()
                    .filter_map(|(label, direction)| {
                        let transfer = room.status(direction)?;
                        Some(format!(
                            "{label} {} {:?} ({:?}, {}/{} bytes)",
                            transfer.id,
                            transfer.manifest.name,
                            transfer.phase,
                            transfer.done,
                            transfer.total,
                        ))
                    })
                    .collect();
                    Ok(if transfers.is_empty() {
                        "No file offers.".into()
                    } else {
                        transfers.join("\n")
                    })
                })
                .map_or_else(error, ok),
            Request::FilesStatusJson => {
                use streetlight_proto::transfer::Direction;
                use xv_ctl::viewer::FilePhase;
                let transfers = self
                    .file_room()
                    .map(|room| {
                        [(true, Direction::ToHost), (false, Direction::ToViewer)]
                            .into_iter()
                            .filter_map(|(incoming, direction)| {
                                use streetlight_proto::transfer::{Failure, Phase};
                                let file = room.status(direction)?;
                                let (phase, error) = match file.phase {
                                    Phase::Pending => (FilePhase::Waiting, None),
                                    Phase::Ready if !incoming && file.done == 0 => {
                                        (FilePhase::Waiting, None)
                                    }
                                    Phase::Ready => (FilePhase::Moving, None),
                                    Phase::Complete => (FilePhase::Complete, None),
                                    Phase::Failed(Failure::Cancelled) => {
                                        (FilePhase::Cancelled, None)
                                    }
                                    Phase::Failed(error) => {
                                        (FilePhase::Failed, Some(format!("{error:?}")))
                                    }
                                };
                                Some(xv_ctl::LocalFileTransfer {
                                    id: file.id,
                                    name: file.manifest.name,
                                    incoming,
                                    phase,
                                    done: file.done,
                                    total: file.total,
                                    error,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Reply::Files { transfers }
            }
            Request::FilesCancel { id, incoming } => self
                .files(|room| {
                    use streetlight_proto::transfer::{Action, Direction, Failure, Reply};
                    let direction = if incoming {
                        Direction::ToHost
                    } else {
                        Direction::ToViewer
                    };
                    match room.exchange(Action::Cancel { direction, id }) {
                        Reply::Progress { .. } => Ok("Cancelled transfer.".into()),
                        Reply::Failed(error) => Err(error),
                        _ => Err(Failure::Io),
                    }
                })
                .map_or_else(error, ok),
            Request::FilesOffer { path } => self
                .files(|room| {
                    let id = room.offer_path(&path)?;
                    Ok(format!("Offered file or folder {id}."))
                })
                .map_or_else(error, ok),
            Request::FilesApprove {
                id,
                directory,
                rename,
            } => self
                .files(|room| {
                    room.approve_in_directory(id, &directory, rename.as_deref())?;
                    Ok(format!("Approved file or folder {id}."))
                })
                .map_or_else(error, ok),
            Request::Kick => match self.service.status().client {
                Some(name) => {
                    self.service.disconnect_viewer();
                    ok(format!("disconnected \"{name}\""))
                }
                None => error("no viewer is connected".into()),
            },
            Request::Stop => {
                crate::signal::request_stop();
                ok("stopping".into())
            }
        }
    }

    fn files(
        &self,
        operation: impl FnOnce(
            &xv_server::desktop::SessionFiles,
        ) -> Result<String, streetlight_proto::transfer::Failure>,
    ) -> Result<String, String> {
        let room = self
            .file_room()
            .ok_or_else(|| "no active session with file permissions".to_owned())?;
        operation(&room).map_err(|failure| format!("file transfer: {failure:?}"))
    }

    fn file_room(&self) -> Option<std::sync::Arc<xv_server::desktop::SessionFiles>> {
        let id = self.service.status().files_room?;
        self.service.session_files(&id)
    }

    fn resume(&self, only_expired: bool) -> Result<(), String> {
        let mut pause = self.pause.lock().unwrap();
        if only_expired
            && pause
                .until
                .is_none_or(|until| until > crate::sharing::now())
        {
            return Ok(());
        }
        pause.resume().map_err(|error| error.to_string())?;
        self.guard.sharing_paused(false);
        self.service.set_sharing(true);
        Ok(())
    }

    fn status(&self) -> ServerStatus {
        let status = self.service.status();
        let input_only = status.client.is_some() && status.format.is_none();
        let own_viewer = status.client.is_some() && self.guard.blocked();
        let pending = status.pending.map(|p| PendingPairing {
            waiting_secs: self
                .seen
                .lock()
                .unwrap()
                .get(&p.owner)
                .map_or(0, |(t, _)| t.elapsed().as_secs()),
            client_name: p.client_name,
            fingerprint: p.fingerprint,
        });
        ServerStatus {
            name: self.name.clone(),
            pid: std::process::id(),
            version: env!("CARGO_PKG_VERSION").into(),
            port: self.service.port(),
            media_port: self.service.media_port(),
            fingerprint: self.service.fingerprint(),
            pending,
            viewer: status.client,
            stream: status
                .format
                .map(|f| {
                    let description = describe(&f, status.access);
                    match self.guard.capture_path() {
                        Some(path) => format!("{description}, {path}"),
                        None => description,
                    }
                })
                .or_else(|| input_only.then(|| "input only".into())),
            #[cfg(windows)]
            encoder: self.windows.as_ref().map(|windows| windows.encoder_name()),
            #[cfg(not(windows))]
            encoder: None,
            hardware_encode_profiles: self.hardware_video.clone(),
            #[cfg(windows)]
            input_integrity: self
                .windows
                .as_ref()
                .and_then(|windows| windows.input_integrity),
            #[cfg(not(windows))]
            input_integrity: None,
            #[cfg(windows)]
            last_blocked_input_window: self
                .windows
                .as_ref()
                .and_then(|windows| windows.last_blocked_window()),
            #[cfg(not(windows))]
            last_blocked_input_window: None,
            devices: status.devices.len(),
            input_ms_ago: self.guard.since_input().map(|d| d.as_millis() as u64),
            own_viewer,
            paused_until: self.pause.lock().unwrap().until,
            curtain_available: self.guard.supports_curtain(),
            viewers_control: self.viewers_control,
            watchers: status.watchers,
            lock_on_leave: self.lock_on_leave,
        }
    }

    fn devices(&self) -> Vec<Device> {
        self.service
            .status()
            .devices
            .into_iter()
            .map(|d| Device {
                id: d.fingerprint.chars().take(8).collect(),
                permissions: self.permissions(&d),
                name: d.name,
                key: crate::hosts::certificate_public_key(&d.certificate_der, &d.fingerprint),
                fingerprint: d.fingerprint,
                paired_at: d.paired_at,
            })
            .collect()
    }

    /// What a device may do, with what xv itself keeps track of.
    fn permissions(&self, client: &PairedClient) -> Vec<String> {
        let mut permissions = device_permissions(client);
        if self.open_grants.has(&client.fingerprint) {
            permissions.push("open".into());
        }
        permissions
    }

    /// A device by display fingerprint, hex prefix (4+ digits) or name.
    fn find_device(&self, query: &str) -> Result<Device, String> {
        let devices = self.devices();
        let hex: String = query
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_lowercase();
        let short = hex.strip_prefix("xsh:").map(|value| value.replace('-', ""));
        let hex = short.as_deref().unwrap_or(&hex);
        let by_id: Vec<&Device> = if hex.len() >= 4 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            devices
                .iter()
                .filter(|d| d.fingerprint.starts_with(hex))
                .collect()
        } else {
            Vec::new()
        };
        let matches = if by_id.is_empty() {
            devices
                .iter()
                .filter(|d| d.name.eq_ignore_ascii_case(query))
                .collect()
        } else {
            by_id
        };
        match matches.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(format!(
                "no paired device matches \"{query}\" (see `xv server devices`)"
            )),
            many => Err(format!(
                "\"{query}\" matches {} devices ({}); use more of the id",
                many.len(),
                many.iter()
                    .map(|d| d.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    fn grant(&self, device: &str, names: &[String], allow: bool) -> Result<Reply, String> {
        let d = self.find_device(device)?;
        let current = self
            .service
            .status()
            .devices
            .into_iter()
            .find(|p| p.fingerprint == d.fingerprint)
            .ok_or_else(|| "paired device disappeared".to_string())?;
        let mut next = current.permissions;
        let mut gamepad = current.gamepad;
        let mut apps = current.apps;
        let mut wake = current.wake;
        let mut curtain = current.curtain;
        let mut asks_for_gamepad = false;
        let mut open = None;
        let mut microphone = current.microphone;
        for name in names {
            if ["microphone", "mic"]
                .iter()
                .any(|own| name.eq_ignore_ascii_case(own))
            {
                if allow && !self.guard.supports_microphone() {
                    return Err("this server backend cannot take a viewer's microphone".into());
                }
                microphone = allow;
                next.view |= allow;
                continue;
            }
            if name.eq_ignore_ascii_case("open") {
                open = Some(allow);
                // Links arrive over the chat, as requests for files do.
                next.view |= allow;
                next.chat |= allow;
                continue;
            }
            if name.eq_ignore_ascii_case("curtain") {
                if allow && !self.guard.supports_curtain() {
                    return Err("this server backend does not support curtain mode".into());
                }
                curtain = allow;
                next.view |= curtain;
                continue;
            }
            if name.eq_ignore_ascii_case("wake") {
                wake = allow && self.guard.supports_wake_relay();
                curtain = allow && self.guard.supports_curtain();
                next.view |= wake;
                continue;
            }
            if name.eq_ignore_ascii_case("apps") {
                apps = allow && self.guard.supports_apps();
                next.view |= apps;
                continue;
            }
            let explicit = name.eq_ignore_ascii_case("gamepad");
            if explicit && allow && !self.guard.accepts_gamepads() {
                #[cfg(windows)]
                if self.windows.is_some() {
                    return Err("ViGEmBus is unavailable. Run xv doctor or xv server --install-gamepad-driver, then restart xv server".into());
                }
                return Err("the server backend does not support gamepads".into());
            }
            if explicit || name.eq_ignore_ascii_case("all") {
                asks_for_gamepad = true;
                gamepad = allow && self.guard.accepts_gamepads();
            }
            if name.eq_ignore_ascii_case("all") {
                open = Some(allow);
                // Allowed only by name: it becomes the microphone of this computer's calls.
                microphone &= allow;
                apps = allow && self.guard.supports_apps();
                wake = allow && self.guard.supports_wake_relay();
            }
            if !explicit {
                next = crate::perms::apply(next, name, allow).map_err(|e| e.to_string())?;
            }
        }
        if allow && asks_for_gamepad && !next.control {
            return Err("grant control before gamepad".into());
        }
        if !next.view {
            open = Some(false);
        }
        if let Some(open) = open {
            self.open_grants
                .set(&d.fingerprint, open)
                .map_err(|e| format!("cannot save who may open links: {e}"))?;
        }
        self.service
            .set_device_extended_grants(&d.fingerprint, next, gamepad, apps, wake, curtain)
            .map_err(|e| format!("{e:#}"))?;
        self.service
            .set_device_microphone(&d.fingerprint, microphone)
            .map_err(|e| format!("{e:#}"))?;
        let now = self
            .service
            .status()
            .devices
            .into_iter()
            .find(|p| p.fingerprint == d.fingerprint)
            .ok_or_else(|| "paired device disappeared".to_string())?;
        let granted = self.permissions(&now);
        let mut message = format!(
            "\"{}\" ({}) may now: {}",
            d.name,
            d.id,
            if granted.is_empty() {
                "nothing".into()
            } else {
                granted.join(", ")
            }
        );
        if allow
            && let Some(missing) = names.iter().find(|n| {
                if n.eq_ignore_ascii_case("apps") {
                    return !now.apps;
                }
                !["gamepad", "open", "microphone", "mic"]
                    .iter()
                    .any(|own| n.eq_ignore_ascii_case(own))
                    && !crate::perms::apply(now.permissions, n, true)
                        .is_ok_and(|p| p == now.permissions)
            })
        {
            message.push_str(&format!(
                ". This server does not offer {missing}, so it stays off"
            ));
        }
        if (now.permissions, now.gamepad) != (current.permissions, current.gamepad) {
            message.push_str(". Its current session, if any, was ended so the change applies");
        }
        Ok(Reply::Ok { message })
    }
}

pub(crate) fn device_permissions(client: &PairedClient) -> Vec<String> {
    let mut permissions = crate::perms::names(client.permissions);
    if client.gamepad {
        permissions.push("gamepad".into());
    }
    if client.apps {
        permissions.push("apps".into());
    }
    if client.wake {
        permissions.push("wake".into());
    }
    if client.curtain {
        permissions.push("curtain".into());
    }
    if client.microphone {
        permissions.push("microphone".into());
    }
    permissions
}

fn describe(f: &StreamFormat, access: Option<Permissions>) -> String {
    format!(
        "{}×{}@{} {}{}{}",
        f.width,
        f.height,
        f.fps,
        match f.codec {
            Codec::H264 => "H.264",
            Codec::H264444 => "H.264 4:4:4",
            Codec::Hevc => "HEVC",
            Codec::Av1 => "AV1",
            Codec::Auto => "auto",
        },
        if f.color == streetlight_proto::control::ColorSpace::Hdr10 {
            " HDR10"
        } else if f.color.bit_depth() == 10 {
            " 10-bit"
        } else {
            ""
        },
        match access {
            Some(p) if p.control => ", with control",
            _ => ", view only",
        }
    )
}

pub fn server_ports(requested: Option<u16>, configured: Option<u16>) -> Result<(u16, u16)> {
    let port = requested.or(configured).unwrap_or(crate::cli::CONTROL_PORT);
    let media_port = port.checked_add(1).filter(|_| port != 0).ok_or_else(|| {
        fail(
            Code::Usage,
            format!("port {port} leaves no room for the media port after it"),
        )
    })?;
    Ok((port, media_port))
}

pub fn run(paths: &Paths, config: &Config, args: &ServerArgs, quiet: bool) -> Result<()> {
    let defaults = &config.server;
    let name = args
        .name
        .clone()
        .or_else(|| defaults.name.clone())
        .unwrap_or_else(crate::this_computer);
    let (port, media_port) = server_ports(args.port, defaults.port)?;
    let view_only = args.view_only || args.window.is_some() || defaults.view_only.unwrap_or(false);
    let audio = !args.no_audio && defaults.audio.unwrap_or(true);
    let clipboard = !args.no_clipboard && defaults.clipboard.unwrap_or(true);
    let ticket_viewer = match (&args.viewer, args.print_pairing) {
        (Some(fp), true) => Some(fp.to_ascii_lowercase()),
        (None, true) => {
            return Err(fail(
                Code::Usage,
                "--print-pairing needs --viewer FINGERPRINT (xv ssh passes it)",
            ));
        }
        (Some(_), false) => return Err(fail(Code::Usage, "--viewer is only for --print-pairing")),
        (None, false) => None,
    };

    let backend = Backend::open(args, defaults.render_node.as_deref())?;

    let data_dir = paths.ensure(&paths.server_dir())?;
    let mut pause = crate::sharing::Pause::load(&data_dir).context("read saved sharing pause")?;
    if pause
        .until
        .is_some_and(|until| until <= crate::sharing::now())
    {
        pause.resume().context("clear expired sharing pause")?;
    }
    let listener = match xv_ctl::Listener::bind(&data_dir) {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            let running = match xv_ctl::call(&data_dir, &Request::Status) {
                Ok(Reply::Status(s)) => {
                    format!(" as \"{}\" on UDP {} (pid {})", s.name, s.port, s.pid)
                }
                _ => String::new(),
            };
            return Err(fail(
                Code::Usage,
                format!(
                    "an xv server is already running for this user{running}. See `xv server status`, or `xv server stop` to stop it"
                ),
            ));
        }
        Err(e) => {
            return Err(fail(
                Code::Usage,
                format!(
                    "cannot open the control channel in {}: {e}",
                    data_dir.display()
                ),
            ));
        }
    };

    let mut service_config =
        xv_server::service_config(&name, &data_dir, backend.size.0, backend.size.1);
    service_config.wake_targets = crate::wake::local_targets();
    #[cfg(windows)]
    if let Some(windows) = &backend.windows {
        if args.window.is_none() {
            service_config.displays = windows.displays.clone();
        }
        service_config.max_width = 3840;
        service_config.max_height = 2160;
        service_config.hdr_metadata = defaults.hdr_metadata.clone();
    }
    service_config.control_port = port;
    #[cfg(all(target_os = "linux", feature = "linux-server"))]
    if backend.kde.is_some() {
        service_config.max_fps = 240;
        service_config.max_width = backend.size.0.min(3840);
        service_config.max_height = backend.size.1.min(2160);
        service_config.hdr_metadata = defaults.hdr_metadata.clone();
    }
    // Viewers find this server by identity when its address changes (BL-102). Service::open loads
    // the same identity file.
    if let Ok(identity) = streetlight_proto::net::Identity::load_or_create(&data_dir, "host") {
        service_config.mdns_txt.insert(
            "fp".into(),
            streetlight_proto::pair::fingerprint_hex(&identity.fingerprint()),
        );
    }
    // Every LAN address, so a viewer that hears this on one link learns the others (BL-103).
    // A TXT string holds at most 255 bytes.
    let mut addrs = String::new();
    for ip in lan_addresses() {
        let next = ip.to_string();
        if addrs.len() + next.len() + 1 + "addrs=".len() > 255 {
            break;
        }
        if !addrs.is_empty() {
            addrs.push(',');
        }
        addrs.push_str(&next);
    }
    if !addrs.is_empty() {
        service_config.mdns_txt.insert("addrs".into(), addrs);
    }
    service_config.media_port = media_port;
    service_config.hardware_video = backend.hardware_video.clone();
    service_config.codecs = backend.codecs.clone();
    service_config.control = !view_only && backend.input.is_ok();
    service_config.audio = audio && backend.audio;
    let file_drag = service_config.control && backend.platform.supports_dragged_file();
    service_config.files = true;
    service_config.advertise = !args.no_advertise && !args.print_pairing;
    service_config.new_device_permissions = Permissions::basic(true, !view_only, audio);
    let forwarded = Arc::new(crate::remote::ForwardedPeers::default());
    let viewer_paths = paths.clone();
    let mut guard = xv_server::guard::Guard::new(backend.platform.clone())
        .with_own_viewer(move |peer| own_viewer_fingerprint(&viewer_paths).as_deref() == Some(peer))
        .with_clipboard(clipboard && backend.fake.is_none())
        .with_wake_sender(crate::wake::send_relay);
    if backend.fake.is_none() && defaults.lock_on_leave != Some(false) {
        let forwarded = forwarded.clone();
        let setting = defaults.lock_on_leave;
        guard = guard
            .with_lock_on_leave(move |peer| setting.unwrap_or_else(|| forwarded.off_lan(peer)));
    }
    guard.sharing_paused(pause.until.is_some());
    let viewers_control = service_config.control;
    let guard = Arc::new(guard);
    let service = Arc::new(Service::open(service_config, guard.clone()).map_err(|e| {
        let text = format!("{e:#}");
        if text.to_ascii_lowercase().contains("in use") {
            fail(
                Code::Usage,
                format!("UDP port {port} or {media_port} is in use by another program ({text})"),
            )
        } else {
            fail(Code::Usage, format!("cannot start the server: {text}"))
        }
    })?);
    service.set_sharing(pause.until.is_none());
    guard.bind_service(&service);
    let peers = forwarded.clone();
    let remote = defaults
        .remote
        .as_ref()
        .filter(|_| !args.print_pairing)
        .map(|config| {
            crate::remote::Server::start(
                config,
                &data_dir,
                [service.port(), service.media_port()],
                forwarded,
            )
        })
        .transpose()
        .context("cannot start remote access")?;
    let shared = Arc::new(Shared {
        service: service.clone(),
        guard: guard.clone(),
        #[cfg(windows)]
        windows: backend.windows.clone(),
        name: name.clone(),
        hardware_video: backend
            .hardware_video
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|profile| format!("{} {}-bit", profile.name(), profile.bit_depth()))
            .collect(),
        seen: Mutex::new(HashMap::new()),
        invites: Mutex::default(),
        open_grants: crate::desk::OpenGrants::load(&data_dir),
        pause: Mutex::new(pause),
        events: Default::default(),
        viewers_control,
        lock_on_leave: defaults.lock_on_leave,
    });
    let control_path = listener.path().to_path_buf();
    {
        let control = shared.clone();
        let events = shared.clone();
        listener.spawn_with_events(
            move |r| control.control(r),
            move |out| events.events.subscribe(out, || events.status()),
        )?;
    }

    // With --print-pairing stdout carries only the ticket; people read stderr.
    let to_stderr = args.print_pairing;
    let out = move |text: String| {
        if quiet {
        } else if to_stderr {
            eprintln!("{text}");
        } else {
            println!("{text}");
        }
    };
    out(format!("xv server \"{name}\""));
    out(format!("  addresses    {}", addresses().join(", ")));
    out(format!(
        "  ports        UDP {} (control), {} (media)",
        service.port(),
        service.media_port()
    ));
    if let Some(remote) = &remote {
        out(format!("  remote       iroh endpoint {}", remote.id()));
    }
    out(format!(
        "  mDNS         {}",
        if service_config_advertised(args) {
            format!("{} as \"{name}\"", crate::cli::MDNS_SERVICE)
        } else {
            "off".into()
        }
    ));
    backend.attach(&service);
    let files_folder = crate::desk::folder(defaults.files_folder.as_deref());
    out(format!(
        "  files        {} (for devices with the files permission)",
        files_folder.display()
    ));
    out(format!("  capture      {}", backend.capture));
    out(format!("  encoder      {}", backend.encoder));
    if let Err(why) = &backend.input {
        out(format!("  input        off: {why}"));
    }
    let mut offered = vec!["view"];
    if !view_only && backend.input.is_ok() {
        offered.push("control");
    }
    if audio && backend.audio {
        offered.push("audio");
    }
    out(format!(
        "  new viewers  {}{}{}",
        offered.join(", "),
        if file_drag {
            " (file-send grant enables drag out)"
        } else {
            ""
        },
        if service.status().clipboard_available {
            " (clipboard grant enables sync)"
        } else {
            " (clipboard off)"
        }
    ));
    out(format!(
        "  fingerprint  {}",
        short_fingerprint(&service.fingerprint())
    ));
    out(format!(
        "  control      {} (`xv server status`, `pair`, `devices`, `stop`)",
        control_path.display()
    ));
    #[cfg(windows)]
    if backend.windows.is_some() {
        out(
            "  firewall     If Windows asks, allow xv on private networks to accept viewers."
                .into(),
        );
    }

    let ticket_pin = ticket_viewer
        .as_ref()
        .map(|_| xv_viewer::core::random_pin());
    if let Some(pin) = &ticket_pin {
        let ticket = PairingTicket {
            xv_pairing: 1,
            name: name.clone(),
            fingerprint: service.fingerprint(),
            port: service.port(),
            pin: pin.clone(),
        };
        println!("{}", serde_json::to_string(&ticket)?);
        out("Waiting for the viewer that started this over ssh.".into());
    } else {
        out("Waiting for viewers. Ctrl+C stops.".into());
    }

    crate::signal::install();
    let frames = backend
        .fake
        .clone()
        .map(|fake| spawn_fake_frames(service.clone(), fake));
    let lines = stdin_lines();
    let mut stdin_open = true;
    let mut watch = Watch::default();
    let mut log = crate::audit::Log::new(&data_dir);
    let mut desk = crate::desk::Desk::new(files_folder, backend.fake.is_some());
    let hooks = crate::hooks::Runner::new(defaults.hooks.as_ref());
    let run_hooks = |changes: Vec<crate::audit::Change>| {
        use crate::audit::Change;
        use crate::hooks::{About, Event};
        for change in changes {
            let (event, entry) = match change {
                Change::Connected(entry) => (Event::Connect, entry),
                Change::Control(entry) => (Event::Control, entry),
                Change::Left(entry) => (Event::Disconnect, entry),
            };
            hooks.run(
                event,
                About {
                    host: name.clone(),
                    device: entry.device,
                    fingerprint: entry.fingerprint,
                    address: entry.address,
                    reason: entry.ended.unwrap_or_default(),
                },
            );
        }
    };
    let mut had_session = false;
    let mut guest_over = false;
    let mut decided: Option<String> = None;
    // Accessibility can be allowed while the server runs (BL-106).
    #[cfg(target_os = "macos")]
    let mut awaiting_control = !view_only && backend.mac.is_some() && backend.input.is_err();
    #[cfg(target_os = "macos")]
    let mut last_check = Instant::now();
    while !crate::signal::stopping() {
        std::thread::sleep(Duration::from_millis(50));
        if let Err(error) = shared.resume(true) {
            tracing::warn!(%error, "could not resume sharing after the pause expired");
        }
        shared.events.publish(|| shared.status());
        guard.lock_when_due(&service);
        #[cfg(target_os = "macos")]
        if awaiting_control && last_check.elapsed() >= Duration::from_secs(2) {
            last_check = Instant::now();
            if xv_server::platform::input_allowed() {
                awaiting_control = false;
                service.enable_input(true);
                out(
                    "  input        on: Accessibility is allowed now, so viewers can control this Mac \
                     (one watching now reconnects to get control)"
                        .into(),
                );
            }
        }
        let status = service.status();
        // A new session: is its viewer this machine's own? Its input waits until this says.
        match &status.client_fingerprint {
            Some(fp) if decided.as_deref() != Some(fp) => {
                let own = own_viewer_fingerprint(paths).is_some_and(|own| own == *fp);
                guard.decide(own);
                if own {
                    out(format!(
                        "\"{}\" is this machine's own xv viewer: its keyboard and mouse are ignored, \
                         so the pointer cannot chase itself",
                        status.client.as_deref().unwrap_or("the viewer")
                    ));
                }
                decided = Some(fp.clone());
            }
            Some(_) => guard.decide(guard.blocked()),
            None => decided = None,
        }
        if let Some(p) = &status.pending {
            let (first_seen, answer) = *shared
                .seen
                .lock()
                .unwrap()
                .entry(p.owner)
                .or_insert((Instant::now(), None));
            if answer.is_none() {
                match (&ticket_viewer, &ticket_pin) {
                    (Some(fp), Some(pin)) if p.fingerprint.eq_ignore_ascii_case(fp) => {
                        let _ = shared.answer(p.owner, Some(pin), false, false);
                    }
                    (Some(_), _) => {
                        let _ = shared.answer(p.owner, None, false, false);
                    }
                    _ if p.client_name.ends_with(crate::invites::MARK) => {
                        let pin = shared
                            .invites
                            .lock()
                            .unwrap()
                            .answer(&p.client_name, &p.fingerprint);
                        let _ = shared.answer(p.owner, pin.as_deref(), true, false);
                    }
                    _ if first_seen.elapsed()
                        >= args.pair_timeout.map_or(PAIR_TIMEOUT, Duration::from_secs) =>
                    {
                        let _ = shared.answer(p.owner, None, false, true);
                    }
                    _ => {}
                }
            }
        }
        {
            let mut invites = shared.invites.lock().unwrap();
            if let Some(news) = invites.look(status.client_fingerprint.as_deref()) {
                out(news);
            }
            let paired = |fp: &str| status.devices.iter().any(|d| d.fingerprint == fp);
            if status
                .client_fingerprint
                .as_deref()
                .is_some_and(|fp| invites.over(fp) && !paired(fp))
            {
                if !guest_over {
                    guest_over = true;
                    out("the guest's time is up".into());
                }
                service.disconnect_viewer();
            } else if status
                .watchers
                .iter()
                .any(|name| invites.over_by_name(name))
            {
                // Streetlight can end a watcher only together with everyone else.
                out("the guest's time is up; every viewer has to connect again".into());
                let pause = shared.pause.lock().unwrap();
                if pause.until.is_none() {
                    service.set_sharing(false);
                    service.set_sharing(true);
                }
            } else {
                guest_over = false;
            }
        }
        let opened = desk.tick(&service, &shared.open_grants, &out);
        watch.update(&shared, &out);
        run_hooks(log.tick(&service, &guard, |peer| peers.describe(peer)));
        if !opened.is_empty() {
            log.opened(opened);
        }
        had_session |= watch.client.is_some();
        if args.once && had_session && watch.client.is_none() && !guard.lock_pending() {
            out("the viewer left; stopping (--once)".into());
            break;
        }
        match lines.try_recv() {
            Ok(line) if ticket_viewer.is_none() => {
                if let Some(p) = &watch.prompt {
                    let text = line.trim();
                    let (guest, pin) = match text.strip_prefix(['g', 'G']) {
                        Some(rest) => (true, rest.trim()),
                        None => (false, text),
                    };
                    if !pin.is_empty() {
                        shared.invites.lock().unwrap().forget(&p.fingerprint);
                    }
                    let reply = if pin.is_empty() && !guest {
                        shared.answer(p.owner, None, false, false)
                    } else if pin.is_empty() {
                        Err("type g and then the PIN, like g 1234".into())
                    } else {
                        shared.answer(p.owner, Some(pin), guest, false)
                    };
                    match reply {
                        Ok(m) => out(format!("\"{}\": {m}", p.client_name)),
                        Err(m) => out(m),
                    }
                }
            }
            Ok(_) | Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                if stdin_open && args.once {
                    out("stdin closed; stopping (--once)".into());
                    break;
                }
                stdin_open = false;
            }
        }
    }
    let stopping = Instant::now();
    service.halt();
    guard.lock_due();
    run_hooks(log.stop(&guard));
    drop(frames);
    drop(shared);
    drop(service);
    // The listener thread lives until exit; take its socket away now so `status` says "not running".
    let _ = std::fs::remove_file(&control_path);
    drop(hooks);
    tracing::debug!(ms = stopping.elapsed().as_millis() as u64, "stopped");
    out("stopped".into());
    Ok(())
}

fn service_config_advertised(args: &ServerArgs) -> bool {
    !args.no_advertise && !args.print_pairing
}

/// What the server has already printed, so each change is printed once.
#[derive(Default)]
struct Watch {
    prompt: Option<PairPrompt>,
    client: Option<String>,
    microphone: Option<String>,
    format: Option<StreamFormat>,
    devices: Option<Vec<String>>,
    /// A PIN was typed for this (fingerprint, name): it paired unless the device fails to appear.
    unconfirmed: Option<(String, String, Instant)>,
}

impl Watch {
    fn update(&mut self, shared: &Shared, out: &impl Fn(String)) {
        let status = shared.service.status();
        let devices: Vec<String> = status
            .devices
            .iter()
            .map(|d| d.fingerprint.clone())
            .collect();
        if let Some(before) = &self.devices {
            for d in status
                .devices
                .iter()
                .filter(|d| !before.contains(&d.fingerprint))
            {
                out(format!(
                    "paired with \"{}\" ({})",
                    d.name,
                    short_fingerprint(&d.fingerprint)
                ));
            }
            for gone in before.iter().filter(|fp| !devices.contains(fp)) {
                out(format!("forgot device {}", short_fingerprint(gone)));
            }
        }
        let owner = status.pending.as_ref().map(|p| p.owner);
        if owner != self.prompt.as_ref().map(|p| p.owner) {
            if let Some(old) = self.prompt.take() {
                let answer = shared
                    .seen
                    .lock()
                    .unwrap()
                    .remove(&old.owner)
                    .and_then(|(_, a)| a);
                let name = &old.client_name;
                match answer {
                    Some(Answer::Refused { timed_out: false }) => {}
                    Some(Answer::Refused { timed_out: true }) => {
                        out(format!("no answer for \"{name}\" in time; refused"))
                    }
                    Some(Answer::Pin { guest: true }) => {}
                    Some(Answer::Pin { guest: false }) if devices.contains(&old.fingerprint) => {}
                    Some(Answer::Pin { guest: false }) => {
                        // The device can show up a moment after the request clears.
                        self.unconfirmed =
                            Some((old.fingerprint.clone(), name.clone(), Instant::now()));
                    }
                    None => out(format!(
                        "\"{name}\" gave up or disconnected before an answer"
                    )),
                }
            }
            if let Some(new) = &status.pending {
                out(format!(
                    "\"{}\" (fingerprint {}) wants to pair. Type the PIN the viewer shows and press Enter, \
                     g and the PIN for this connection only (view only), or Enter alone to refuse. \
                     From another terminal: `xv server pair PIN`.",
                    new.client_name,
                    short_fingerprint(&new.fingerprint)
                ));
            }
            self.prompt = status.pending.clone();
        }
        if let Some((fp, name, since)) = &self.unconfirmed {
            if devices.contains(fp) {
                self.unconfirmed = None;
            } else if since.elapsed() >= Duration::from_secs(3) {
                out(format!(
                    "the PIN did not match what \"{name}\" showed; not paired"
                ));
                self.unconfirmed = None;
            }
        }
        self.devices = Some(devices);
        if status.microphone != self.microphone {
            match (&self.microphone, &status.microphone) {
                (_, Some(name)) => out(format!("\"{name}\" turned its microphone on here")),
                (Some(name), None) => out(format!("\"{name}\"'s microphone is off")),
                _ => {}
            }
            self.microphone = status.microphone.clone();
        }
        if status.client != self.client || status.format != self.format {
            match (&self.client, &status.client, &status.format) {
                (_, Some(client), Some(f)) => out(format!(
                    "streaming {} to \"{client}\"",
                    match shared.guard.capture_path() {
                        Some(path) => format!("{}, {path}", describe(f, status.access)),
                        None => describe(f, status.access),
                    }
                )),
                (_, Some(client), None) => {
                    out(format!("sharing keyboard and mouse with \"{client}\""))
                }
                (Some(old), None, _) => out(format!("\"{old}\" disconnected")),
                _ => {}
            }
            self.client = status.client;
            self.format = status.format;
        }
    }
}

/// Placeholder access units at the stream's frame rate while a stream is live.
fn spawn_fake_frames(
    service: Arc<Service>,
    platform: Arc<FakePlatform>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("fake-frames".into())
        .spawn(move || {
            let mut n = 0u64;
            while !crate::signal::stopping() {
                let Some((epoch, _)) = platform.active() else {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                };
                let Some(controls) = service.video_controls(epoch) else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let fps = u64::from(controls.fps.max(1));
                let keyframe = controls.keyframe || n.is_multiple_of(fps);
                service.video(
                    epoch,
                    FakePlatform::frame(),
                    keyframe,
                    streetlight_proto::now_us() as u32,
                );
                n += 1;
                std::thread::sleep(Duration::from_secs_f64(1.0 / fps as f64));
            }
        })
        .expect("spawn fake frames")
}

/// Lines typed on stdin, read on their own thread so the server never blocks on the terminal.
/// The channel disconnects when stdin closes.
fn stdin_lines() -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("stdin".into())
        .spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        })
        .expect("spawn stdin reader");
    rx
}

/// The fingerprint of this machine's own xv viewer, if it has ever connected anywhere.
pub fn own_viewer_fingerprint(paths: &Paths) -> Option<String> {
    identity_fingerprint(&paths.viewer_dir(), "client")
}

/// The fingerprint of this machine's own xv server identity, if it has one.
pub fn own_server_fingerprint(paths: &Paths) -> Option<String> {
    identity_fingerprint(&paths.server_dir(), "host")
}

/// Return the server's complete DER SubjectPublicKeyInfo in hex for local status JSON.
pub fn server_public_key(paths: &Paths, pin: &str) -> Option<String> {
    let cert = std::fs::read(paths.server_dir().join("host.crt.der")).ok()?;
    crate::hosts::certificate_public_key(&cert, pin)
}

/// The fingerprint of the Streetlight identity `name` in `dir`, without creating one.
fn identity_fingerprint(dir: &std::path::Path, name: &str) -> Option<String> {
    let cert = std::fs::read(dir.join(format!("{name}.crt.der"))).ok()?;
    Some(streetlight_proto::pair::fingerprint_hex(
        &streetlight_proto::pair::fingerprint(&cert),
    ))
}

/// This machine's addresses that other machines can dial, IPv4 first.
fn lan_addresses() -> Vec<std::net::IpAddr> {
    let mut list: Vec<std::net::IpAddr> = if_addrs::get_if_addrs()
        .map(|list| {
            list.into_iter()
                .filter(|i| !i.is_loopback() && reachable_from_lan(&i.name, &i.ip()))
                .map(|i| i.ip())
                .collect()
        })
        .unwrap_or_default();
    list.sort_by_key(|ip| (ip.is_ipv6(), *ip));
    list.dedup();
    list
}

/// This machine's non-loopback addresses, IPv4 first.
fn addresses() -> Vec<String> {
    let list: Vec<(String, std::net::IpAddr)> = if_addrs::get_if_addrs()
        .map(|list| {
            list.into_iter()
                .filter(|i| !i.is_loopback())
                .map(|i| (i.name.clone(), i.ip()))
                .collect()
        })
        .unwrap_or_default();
    let mut shown: Vec<_> = list
        .iter()
        .filter(|(name, ip)| reachable_from_lan(name, ip))
        .map(|(_, ip)| *ip)
        .collect();
    if shown.is_empty() {
        shown = list.iter().map(|(_, ip)| *ip).collect();
    }
    shown.sort_by_key(|ip| (ip.is_ipv6(), *ip));
    shown.dedup();
    if shown.is_empty() {
        return vec!["none found (loopback only)".into()];
    }
    shown.into_iter().map(|ip| ip.to_string()).collect()
}

/// False for container and VM bridges and IPv6 link-local addresses, which no other machine dials.
fn reachable_from_lan(interface: &str, ip: &std::net::IpAddr) -> bool {
    if crate::iface::VIRTUAL
        .iter()
        .any(|p| interface.starts_with(p))
    {
        return false;
    }
    match ip {
        std::net::IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) != 0xfe80,
        std::net::IpAddr::V4(_) => true,
    }
}

/// `paired_at` as a date-free age, for `xv server devices`.
pub fn paired_age(paired_at: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    if paired_at == 0 || paired_at > now {
        return "unknown".into();
    }
    crate::hosts::ago(paired_at)
}

/// The capture backend `xv server` runs on.
struct Backend {
    platform: Arc<dyn DesktopPlatform>,
    fake: Option<Arc<FakePlatform>>,
    #[cfg(all(target_os = "linux", feature = "linux-server"))]
    kde: Option<Arc<xv_server::platform::Kde>>,
    #[cfg(target_os = "macos")]
    mac: Option<Arc<xv_server::platform::Mac>>,
    #[cfg(windows)]
    windows: Option<Arc<xv_server::platform::Windows>>,
    /// The captured display's size in pixels.
    size: (u32, u32),
    audio: bool,
    input: Result<(), String>,
    capture: String,
    encoder: String,
    codecs: Vec<Codec>,
    hardware_video: Option<Vec<streetlight_proto::video_caps::VideoProfile>>,
}

impl Backend {
    fn open(args: &ServerArgs, render_node: Option<&str>) -> Result<Self> {
        if args.fake_capture {
            let fake = Arc::new(FakePlatform::default());
            return Ok(Self {
                platform: fake.clone(),
                fake: Some(fake),
                #[cfg(all(target_os = "linux", feature = "linux-server"))]
                kde: None,
                #[cfg(target_os = "macos")]
                mac: None,
                #[cfg(windows)]
                windows: None,
                size: (1920, 1080),
                audio: false,
                input: Ok(()),
                capture: "fake: placeholder frames, nothing a viewer can show".into(),
                encoder: "none".into(),
                codecs: vec![Codec::H264],
                hardware_video: None,
            });
        }
        #[cfg(all(target_os = "linux", feature = "linux-server"))]
        {
            let node = render_node.unwrap_or("/dev/dri/renderD128");
            let kde = xv_server::platform::Kde::probe(node)
                .and_then(|kde| match &args.window {
                    Some(query) => kde.with_window(query),
                    None => Ok(kde),
                })
                .map_err(|e| {
                    fail(
                        Code::ServerCapture,
                        format!("cannot capture this desktop: {e:#}"),
                    )
                })?;
            let kde = Arc::new(kde);
            let profiles =
                xv_server::platform::hardware_encode_profiles(node).map_err(|error| {
                    fail(
                        Code::ServerCapture,
                        format!("cannot probe encoders on {node}: {error:#}"),
                    )
                })?;
            if profiles.is_empty() {
                return Err(fail(
                    Code::ServerCapture,
                    format!("no hardware H.264, HEVC, or AV1 encoder on {node}"),
                ));
            }
            return Ok(Self {
                platform: kde.clone(),
                fake: None,
                size: kde.size,
                audio: args.window.is_none(),
                input: kde.input_check(),
                capture: if args.window.is_some() {
                    format!(
                        "KWin window {:?} ({}×{})",
                        kde.output(),
                        kde.size.0,
                        kde.size.1
                    )
                } else {
                    format!(
                        "KWin, mirroring {} ({}×{}), cursor drawn in",
                        kde.output(),
                        kde.size.0,
                        kde.size.1
                    )
                },
                encoder: format!("VA-API on {node}"),
                codecs: [Codec::Av1, Codec::Hevc, Codec::H264]
                    .into_iter()
                    .filter(|codec| profiles.iter().any(|profile| profile.codec() == *codec))
                    .collect(),
                hardware_video: Some(profiles),
                kde: Some(kde),
            });
        }
        #[cfg(target_os = "macos")]
        {
            let _ = render_node;
            let mac = xv_server::platform::Mac::probe()
                .and_then(|mac| match &args.window {
                    Some(query) => mac.with_window(query),
                    None => Ok(mac),
                })
                .map_err(|e| {
                    fail(
                        Code::ServerCapture,
                        format!("cannot capture this desktop: {e:#}"),
                    )
                })?;
            let mac = Arc::new(mac);
            let profiles = xv_server::platform::hardware_encode_profiles();
            return Ok(Self {
                platform: mac.clone(),
                fake: None,
                size: mac.size,
                audio: args.window.is_none(),
                input: if args.window.is_some() {
                    Ok(())
                } else {
                    mac.input_check()
                },
                capture: if let Some(title) = mac.window_title() {
                    format!(
                        "ScreenCaptureKit window {title:?} ({}×{})",
                        mac.size.0, mac.size.1
                    )
                } else {
                    format!(
                        "ScreenCaptureKit, main display {} ({}×{}), cursor drawn in",
                        mac.display_id(),
                        mac.size.0,
                        mac.size.1
                    )
                },
                encoder: "VideoToolbox".into(),
                codecs: std::iter::once(Codec::H264)
                    .chain(
                        profiles
                            .iter()
                            .map(|profile| profile.codec())
                            .filter(|codec| *codec != Codec::H264),
                    )
                    .collect(),
                hardware_video: Some(profiles),
                mac: Some(mac),
            });
        }
        #[cfg(windows)]
        {
            let _ = render_node;
            let windows = Arc::new(
                xv_server::platform::Windows::probe(args.encoder.unwrap_or_default())
                    .and_then(|windows| match &args.window {
                        Some(query) => windows.with_window(query),
                        None => Ok(windows),
                    })
                    .map_err(|error| {
                        fail(
                            Code::ServerCapture,
                            format!("cannot capture this desktop: {error:#}"),
                        )
                    })?,
            );
            let first = &windows.displays[0];
            let window = windows
                .window_info()
                .map_err(|error| fail(Code::ServerCapture, format!("{error:#}")))?;
            return Ok(Self {
                platform: windows.clone(),
                fake: None,
                size: window.map_or((first.width, first.height), |(_, width, height)| {
                    (width, height)
                }),
                audio: window.is_none(),
                input: Ok(()),
                capture: if let Some((title, width, height)) = window {
                    format!("Windows Graphics Capture window {title:?} ({width}×{height})")
                } else {
                    format!(
                        "DXGI Desktop Duplication, {} connected display(s)",
                        windows.displays.len(),
                    )
                },
                encoder: windows.encoder_name(),
                codecs: windows.codecs(),
                hardware_video: Some(windows.hardware_encode_profiles()),
                windows: Some(windows),
            });
        }
        #[allow(unreachable_code)]
        {
            let _ = render_node;
            Err(fail(
                Code::ServerCapture,
                format!(
                    "this build cannot capture the {} desktop yet (E5–E7 in plan.md). `xv server --fake-capture` runs the server without capture, for testing",
                    xv_server::BACKEND
                ),
            ))
        }
    }

    fn attach(&self, service: &Arc<Service>) {
        #[cfg(all(target_os = "linux", feature = "linux-server"))]
        if let Some(kde) = &self.kde {
            kde.attach(service);
        }
        #[cfg(target_os = "macos")]
        if let Some(mac) = &self.mac {
            mac.attach(service);
        }
        #[cfg(windows)]
        if let Some(windows) = &self.windows {
            windows.attach(service);
        }
        let _ = service;
    }
}

#[cfg(test)]
mod tests {
    use super::reachable_from_lan;

    #[test]
    fn hides_bridges_and_link_local() {
        let ip = |s: &str| s.parse().unwrap();
        assert!(reachable_from_lan("wlan0", &ip("192.168.50.20")));
        assert!(reachable_from_lan("tailscale0", &ip("100.64.0.3")));
        assert!(!reachable_from_lan("docker0", &ip("172.17.0.1")));
        assert!(!reachable_from_lan("br-e132e87d027f", &ip("172.20.0.1")));
        assert!(!reachable_from_lan("wlan0", &ip("fe80::1")));
        assert!(reachable_from_lan("wlan0", &ip("2001:db8::5")));
    }
}
