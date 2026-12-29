//! A fake plasmashell job tracker and notification server on the session bus, for the polish
//! B5 end-to-end script. Only ever run it on a private bus (`dbus-run-session --config-file=
//! scripts/e2e/session.conf`): it claims `org.kde.JobViewServer` and
//! `org.freedesktop.Notifications`.
//!   fake_plasma --log FILE [--no-jobs] [--script 300:suspendRequested,1200:resumeRequested]

#[cfg(target_os = "linux")]
#[path = "../tests/support/fake_plasma.rs"]
mod fake_plasma;

#[cfg(target_os = "linux")]
use std::time::Duration;

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    if !std::env::var("DBUS_SESSION_BUS_ADDRESS").is_ok_and(|a| a.contains("/tmp/dbus-")) {
        anyhow::bail!("refusing to run outside a private dbus-run-session bus");
    }
    let mut options = fake_plasma::Options {
        jobs: true,
        notifications: true,
        ..Default::default()
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--log" => options.log_file = args.next().map(Into::into),
            "--no-jobs" => options.jobs = false,
            "--invoke-notifications" => options.invoke_notification_action = true,
            "--paste-text" => return paste_text(),
            "--script" => {
                for step in args.next().unwrap_or_default().split(',') {
                    let (ms, signal) = step
                        .split_once(':')
                        .ok_or_else(|| anyhow::anyhow!("bad step {step}"))?;
                    options
                        .script
                        .push((Duration::from_millis(ms.parse()?), signal.into()));
                }
            }
            other => anyhow::bail!("unknown argument {other}"),
        }
    }
    let _plasma = fake_plasma::start(zbus::blocking::connection::Builder::session()?, options)?;
    println!("ready");
    loop {
        std::thread::park();
    }
}

#[cfg(target_os = "linux")]
fn paste_text() -> anyhow::Result<()> {
    use wl_clipboard_rs::paste::{ClipboardType, MimeType, Seat, get_contents};
    let (mut file, _) = get_contents(ClipboardType::Regular, Seat::Unspecified, MimeType::Text)?;
    std::io::copy(&mut file, &mut std::io::stdout().lock())?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("This example uses Plasma and Wayland.");
}
