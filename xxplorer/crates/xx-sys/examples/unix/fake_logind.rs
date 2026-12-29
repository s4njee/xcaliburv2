//! Private-bus logind fixture for the conversion end-to-end check. Each simulated
//! inhibitor remains visible as long as the app holds the D-Bus file descriptor.

use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::Mutex;

use xx_sys::inhibit::{PATH, SERVICE};
use zbus::blocking::connection::Builder;
use zbus::zvariant::OwnedFd as WireFd;

type Entry = (String, String, String, String, u32, u32);

#[derive(Default)]
struct Logind(Mutex<Vec<(Entry, UnixStream)>>);

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Logind {
    fn inhibit(
        &self,
        what: String,
        who: String,
        why: String,
        mode: String,
    ) -> zbus::fdo::Result<WireFd> {
        let fdo = |err: io::Error| zbus::fdo::Error::Failed(err.to_string());
        let (observed, lock) = UnixStream::pair().map_err(fdo)?;
        observed.set_nonblocking(true).map_err(fdo)?;
        let entry = (
            what,
            who,
            why,
            mode,
            rustix::process::getuid().as_raw(),
            std::process::id(),
        );
        self.0.lock().unwrap().push((entry, observed));
        Ok(OwnedFd::from(lock).into())
    }

    fn list_inhibitors(&self) -> Vec<Entry> {
        let mut locks = self.0.lock().unwrap();
        locks.retain_mut(|(_, fd)| {
            matches!(fd.read(&mut [0u8; 1]), Err(err) if err.kind() == io::ErrorKind::WouldBlock)
        });
        locks.iter().map(|(entry, _)| entry.clone()).collect()
    }
}

pub(super) fn main() -> anyhow::Result<()> {
    if !std::env::var("DBUS_SESSION_BUS_ADDRESS").is_ok_and(|a| a.contains("/tmp/dbus-")) {
        anyhow::bail!("refusing to run outside a private dbus-run-session bus");
    }
    let _bus = Builder::session()?
        .name(SERVICE)?
        .serve_at(PATH, Logind::default())?
        .build()?;
    println!("ready");
    loop {
        std::thread::park();
    }
}
