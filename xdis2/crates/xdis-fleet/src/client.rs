//! A pair of I/O threads per local client. The fleet loop never writes to a client socket.

use std::io::{self, BufReader};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, SyncSender};
use std::time::Duration;

use xdis_wire::{FleetReply, FleetRequest, VERSION};

pub(crate) enum Input {
    Connected(u64, SyncSender<FleetReply>),
    Request(u64, FleetRequest),
    Closed(u64),
}

pub(crate) fn attach(id: u64, socket: UnixStream, event: SyncSender<Input>) -> io::Result<()> {
    let mut output = socket.try_clone()?;
    output.set_write_timeout(Some(Duration::from_secs(2)))?;
    let (tx, rx) = mpsc::sync_channel(16);
    let mut input = BufReader::new(socket);
    let peer = event.clone();
    std::thread::spawn(move || {
        for reply in rx {
            if xdis_wire::write(&mut output, &reply).is_err() {
                break;
            }
        }
        let _ = output.shutdown(Shutdown::Both);
        let _ = peer.send(Input::Closed(id));
    });
    std::thread::spawn(move || {
        if !matches!(
            xdis_wire::read(&mut input),
            Ok(Some(FleetRequest::Hello { version: VERSION }))
        ) {
            let _ = tx.try_send(FleetReply::Error {
                code: 76,
                message: format!("expected Hello with protocol {VERSION}"),
            });
            return;
        }
        if tx.try_send(FleetReply::Hello { version: VERSION }).is_err()
            || event.send(Input::Connected(id, tx)).is_err()
        {
            return;
        }
        while let Ok(Some(request)) = xdis_wire::read(&mut input) {
            if event.send(Input::Request(id, request)).is_err() {
                return;
            }
        }
        let _ = event.send(Input::Closed(id));
    });
    Ok(())
}
