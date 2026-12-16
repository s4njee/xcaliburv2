use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use streetlight_proto::control::{GamepadState, pad_buttons};
use vigem_client::{
    Client, Error, TargetId, XButtons, XGamepad, XRequestNotification, Xbox360Wired,
};

const SLOTS: usize = 4;
const RUMBLE_MS: u16 = 750;
const RUMBLE_RENEW: Duration = Duration::from_millis(350);

pub fn gamepad_driver() -> Result<()> {
    Client::connect()
        .map(drop)
        .context("connecting to ViGEmBus")
}

// Published WinGet manifest for the final upstream release, ViGEm.ViGEmBus 1.22.0.
const INSTALLER_URL: &str = "https://github.com/nefarius/ViGEmBus/releases/download/v1.22.0/ViGEmBus_1.22.0_x64_x86_arm64.exe";
const INSTALLER_SHA256: &str = "89220A7865076B342892F98865F3499FB7C4CFD673159E89D352C360FD014C6A";

fn installer_script() -> String {
    format!(
        r#"$ErrorActionPreference = 'Stop'
$folder = Join-Path ([IO.Path]::GetTempPath()) ('xv-vigembus-' + [guid]::NewGuid().ToString('N'))
try {{
    $null = New-Item -ItemType Directory -Path $folder
    $file = Join-Path $folder 'ViGEmBus-Setup.exe'
    Invoke-WebRequest -UseBasicParsing -Uri '{INSTALLER_URL}' -OutFile $file -TimeoutSec 120
    if ((Get-FileHash -Algorithm SHA256 -LiteralPath $file).Hash -ne '{INSTALLER_SHA256}') {{
        throw 'The ViGEmBus installer SHA-256 does not match the published release.'
    }}
    if ((Get-AuthenticodeSignature -LiteralPath $file).Status -ne 'Valid') {{
        throw 'Windows could not verify the ViGEmBus installer signature.'
    }}
    $installer = Start-Process -FilePath $file -ArgumentList '/norestart' -Wait -PassThru
    exit $installer.ExitCode
}} catch {{
    Write-Error -ErrorAction Continue $_
    exit 1
}} finally {{
    Remove-Item -LiteralPath $folder -Recurse -Force -ErrorAction SilentlyContinue
}}"#
    )
}

/// Called after the local user confirms. Returns true when the setup requires a reboot.
pub fn install_gamepad_driver() -> Result<bool> {
    super::require_user_desktop()
        .context("run the ViGEmBus installer from the interactive Windows desktop")?;
    let encoded = STANDARD.encode(
        installer_script()
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let status = super::privilege::run_as_admin(
        &super::privilege::system_powershell()?,
        ["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded],
        true,
    )
    .context("starting the ViGEmBus installer with administrator access")?;
    match status {
        0 => {
            gamepad_driver().context("the installer finished but xv cannot open ViGEmBus. Restart Windows and run xv doctor")?;
            Ok(false)
        }
        1641 | 3010 => Ok(true),
        _ => bail!("ViGEmBus installation did not complete (exit code {status})"),
    }
}

pub(super) struct Gamepads {
    client: Arc<Client>,
    slots: [Option<Pad>; SLOTS],
    retry_after: [Option<Instant>; SLOTS],
}

struct Pad {
    // Drop the pending notification before unplugging the target.
    notification: Option<Pin<Box<XRequestNotification>>>,
    target: Xbox360Wired<Arc<Client>>,
    pending: Option<XGamepad>,
    ready: bool,
    motors: (u8, u8),
    rumble_sent: Option<Instant>,
}

impl Gamepads {
    pub(super) fn connect() -> std::result::Result<Self, Error> {
        Ok(Self {
            client: Arc::new(Client::connect()?),
            slots: std::array::from_fn(|_| None),
            retry_after: [None; SLOTS],
        })
    }

    pub(super) fn update(&mut self, state: GamepadState) {
        let id = usize::from(state.id);
        if id >= SLOTS || self.retry_after[id].is_some_and(|until| Instant::now() < until) {
            return;
        }
        let report = report(state);
        match self.slots[id].as_mut() {
            Some(pad) => {
                pad.pending = Some(report);
                self.flush(id);
            }
            None => match Pad::connect(self.client.clone(), report) {
                Ok(pad) => {
                    tracing::debug!(id, "virtual Xbox controller connected");
                    self.slots[id] = Some(pad);
                    self.flush(id);
                }
                Err(error) => self.failed(id, error),
            },
        }
    }

    fn flush(&mut self, id: usize) {
        if let Some(pad) = &mut self.slots[id]
            && let Some(report) = pad.pending
        {
            match pad.target.update(&report) {
                Ok(()) => {
                    pad.pending = None;
                    if !pad.ready {
                        pad.ready = true;
                        pad.start_notifications();
                    }
                }
                // Windows completes Plug and Play asynchronously. Retain the latest state
                // until the first update succeeds, including a held button on connection.
                Err(Error::TargetNotReady) => {}
                Err(error) => self.failed(id, error),
            }
        }
    }

    fn failed(&mut self, id: usize, error: Error) {
        self.slots[id] = None;
        self.retry_after[id] = Some(Instant::now() + Duration::from_secs(1));
        tracing::warn!(id, %error, "virtual Xbox controller failed");
    }

    pub(super) fn remove(&mut self, id: u8) {
        let id = usize::from(id);
        if id < SLOTS {
            self.slots[id] = None;
            self.retry_after[id] = None;
        }
    }

    pub(super) fn clear(&mut self) {
        for id in 0..SLOTS {
            self.remove(id as u8);
        }
    }

    pub(super) fn poll(&mut self) -> Vec<(u8, u16, u16, u16)> {
        let mut rumble = Vec::new();
        for id in 0..SLOTS {
            self.flush(id);
            if let Some(pad) = &mut self.slots[id]
                && let Some((low, high, duration)) = pad.rumble()
            {
                rumble.push((id as u8, low, high, duration));
            }
        }
        rumble
    }
}

impl Pad {
    fn connect(client: Arc<Client>, report: XGamepad) -> std::result::Result<Self, Error> {
        let mut target = Xbox360Wired::new(client, TargetId::XBOX360_WIRED);
        target.plugin()?;
        Ok(Self {
            notification: None,
            target,
            pending: Some(report),
            ready: false,
            motors: (0, 0),
            rumble_sent: None,
        })
    }

    fn start_notifications(&mut self) {
        self.notification = match self.target.request_notification() {
            Ok(request) => {
                let mut request = Box::pin(request);
                request.as_mut().request();
                Some(request)
            }
            Err(error) => {
                tracing::debug!(%error, "virtual Xbox controller notifications unavailable");
                None
            }
        };
    }

    fn rumble(&mut self) -> Option<(u16, u16, u16)> {
        let mut changed = false;
        if let Some(request) = &mut self.notification {
            match request.as_mut().poll(false) {
                Ok(Some(event)) => {
                    let motors = (event.large_motor, event.small_motor);
                    changed = motors != self.motors;
                    self.motors = motors;
                    request.as_mut().request();
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::debug!(%error, "virtual Xbox controller notifications stopped");
                    self.notification = None;
                    changed = self.motors != (0, 0);
                    self.motors = (0, 0);
                }
            }
        }
        let active = self.motors != (0, 0);
        // XInput holds the last motor values. Renew a short pulse so that the
        // viewer times out naturally if the desktop, session or network goes away.
        if changed
            || active
                && self
                    .rumble_sent
                    .is_some_and(|time| time.elapsed() >= RUMBLE_RENEW)
        {
            self.rumble_sent = Some(Instant::now());
            let (low, high) = self.motors;
            return Some((
                u16::from(low) * 257,
                u16::from(high) * 257,
                if active { RUMBLE_MS } else { 0 },
            ));
        }
        None
    }
}

impl Drop for Pad {
    fn drop(&mut self) {
        // Release held input even if the operating system takes time to remove the device.
        let _ = self.target.update(&XGamepad::default());
    }
}

fn report(state: GamepadState) -> XGamepad {
    let buttons = [
        (pad_buttons::A, XButtons::A),
        (pad_buttons::B, XButtons::B),
        (pad_buttons::X, XButtons::X),
        (pad_buttons::Y, XButtons::Y),
        (pad_buttons::LB, XButtons::LB),
        (pad_buttons::RB, XButtons::RB),
        (pad_buttons::BACK, XButtons::BACK),
        (pad_buttons::START, XButtons::START),
        (pad_buttons::GUIDE, XButtons::GUIDE),
        (pad_buttons::LS, XButtons::LTHUMB),
        (pad_buttons::RS, XButtons::RTHUMB),
        (pad_buttons::UP, XButtons::UP),
        (pad_buttons::DOWN, XButtons::DOWN),
        (pad_buttons::LEFT, XButtons::LEFT),
        (pad_buttons::RIGHT, XButtons::RIGHT),
    ];
    let buttons = buttons
        .into_iter()
        .filter_map(|(wire, xinput)| (state.buttons & wire != 0).then_some(xinput))
        .fold(0, |mask, bit| mask | bit);
    XGamepad {
        buttons: XButtons(buttons),
        left_trigger: state.lt,
        right_trigger: state.rt,
        thumb_lx: state.lx,
        thumb_ly: state.ly,
        thumb_rx: state.rx,
        thumb_ry: state.ry,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::ensure;

    #[test]
    fn maps_wire_buttons_and_full_range_axes_to_xinput() {
        assert_eq!(report(GamepadState::default()), XGamepad::default());
        assert_eq!(
            report(GamepadState {
                id: 3,
                buttons: pad_buttons::A
                    | pad_buttons::GUIDE
                    | pad_buttons::LS
                    | pad_buttons::LEFT
                    | pad_buttons::UP
                    | (1 << 31),
                lx: i16::MIN,
                ly: i16::MAX,
                rx: -1337,
                ry: 42,
                lt: 255,
                rt: 115,
            }),
            XGamepad {
                buttons: vigem_client::XButtons!(A | GUIDE | LTHUMB | LEFT | UP),
                left_trigger: 255,
                right_trigger: 115,
                thumb_lx: i16::MIN,
                thumb_ly: i16::MAX,
                thumb_rx: -1337,
                thumb_ry: 42,
            }
        );
    }

    #[test]
    #[ignore = "requires ViGEmBus and two free XInput slots on the Windows desktop"]
    fn xbox_controllers_keep_independent_slots_and_unplug() -> Result<()> {
        use windows::Win32::UI::Input::XboxController::{XINPUT_STATE, XInputGetState};

        fn state(index: u32) -> Option<XINPUT_STATE> {
            let mut result = XINPUT_STATE::default();
            (unsafe { XInputGetState(index, &mut result) } == 0).then_some(result)
        }

        let mut pads = Gamepads::connect()?;
        pads.update(GamepadState {
            id: 0,
            buttons: pad_buttons::A,
            lx: 16384,
            ..Default::default()
        });
        pads.update(GamepadState {
            id: 1,
            buttons: pad_buttons::B,
            rt: 255,
            ..Default::default()
        });
        let until = Instant::now() + Duration::from_secs(5);
        let (first, second) = loop {
            pads.poll();
            if let (Some(first), Some(second)) = (
                pads.slots[0]
                    .as_mut()
                    .and_then(|pad| pad.target.get_user_index().ok()),
                pads.slots[1]
                    .as_mut()
                    .and_then(|pad| pad.target.get_user_index().ok()),
            ) && let (Some(a), Some(b)) = (state(first), state(second))
                && a.Gamepad.wButtons.0 == XButtons::A
                && a.Gamepad.sThumbLX == 16384
                && b.Gamepad.wButtons.0 == XButtons::B
                && b.Gamepad.bRightTrigger == 255
            {
                break (first, second);
            }
            ensure!(
                Instant::now() < until,
                "the expected XInput reports did not arrive"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_ne!(first, second);
        pads.remove(0);
        assert_eq!(state(second).unwrap().Gamepad.wButtons.0, XButtons::B);
        pads.clear();
        let until = Instant::now() + Duration::from_secs(5);
        while state(first).is_some() || state(second).is_some() {
            ensure!(Instant::now() < until, "an Xbox controller did not unplug");
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }
}
