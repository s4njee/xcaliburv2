//! Pause and cancel while a connection waits for a server that sends nothing (DL-02.8).
//!
//! A blocked read can't look at its download's [`Control`], so this sits right above the socket,
//! under TLS, and waits in short turns. Requests and reads run on their stream's own thread,
//! which is how a connection from the client's pool finds the control of the download using it.
//!
//! ureq's `Agent::shutdown` isn't used: it can end a body that has no length as if it were whole.
use std::cell::RefCell;
use std::io;
use std::time::{Duration, Instant};

use ureq::unversioned::transport::{
    Buffers, ConnectProxyConnector, ConnectionDetails, Connector, NextTimeout, RustlsConnector, TcpConnector, Transport,
};

use crate::Control;

/// How long a stop can go unnoticed.
const TURN: Duration = Duration::from_millis(200);

thread_local! {
    static CONTROL: RefCell<Option<Control>> = const { RefCell::new(None) };
}

/// Runs a request or a read that fails soon after `control` is paused or cancelled.
pub(crate) fn heeding<T>(control: &Control, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<Control>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CONTROL.set(self.0.take());
        }
    }
    let _restore = Restore(CONTROL.replace(Some(control.clone())));
    run()
}

fn stopped() -> bool {
    CONTROL.with_borrow(|control| control.as_ref().is_some_and(|c| c.is_paused() || c.is_cancelled()))
}

/// ureq's own connections, as `DefaultConnector` makes them, with [`Heeding`] around the socket.
pub(crate) fn connector() -> impl Connector {
    ().chain(ConnectProxyConnector::default())
        .chain(TcpConnector::default())
        .chain(HeedingConnector)
        .chain(RustlsConnector::default())
}

#[derive(Debug)]
struct HeedingConnector;

impl<In: Transport> Connector<In> for HeedingConnector {
    type Out = Heeding<In>;

    fn connect(&self, _: &ConnectionDetails, chained: Option<In>) -> Result<Option<Self::Out>, ureq::Error> {
        Ok(chained.map(Heeding))
    }
}

#[derive(Debug)]
struct Heeding<T>(T);

impl<T: Transport> Transport for Heeding<T> {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.0.buffers()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.0.transmit_output(amount, timeout)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let whole = timeout.for_read();
        let started = Instant::now();
        loop {
            if stopped() {
                return Err(ureq::Error::Io(io::Error::other("the download was stopped")));
            }
            let limit = whole.not_zero();
            let left = limit.map(|limit| limit.saturating_sub(started.elapsed()));
            if left.is_some_and(|left| left.is_zero()) {
                return Err(ureq::Error::Timeout(whole.reason));
            }
            let mut turn = whole;
            turn.after = left.map_or(TURN, |left| left.min(TURN)).into();
            turn.per_read = None;
            match self.0.await_input(turn) {
                Err(ureq::Error::Timeout(_)) => continue,
                result => return result,
            }
        }
    }

    fn is_open(&mut self) -> bool {
        self.0.is_open()
    }

    fn is_tls(&self) -> bool {
        self.0.is_tls()
    }
}
