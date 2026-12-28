//! Tell the user when a copy goes through a relay. A relay carries only what its owner allows, so a
//! big copy over one can look stuck though nothing is wrong.

use std::time::Duration;

use iroh::endpoint::Connection;

/// A connection starts on a relay and normally finds a direct path within a second or two.
const PATIENCE: Duration = Duration::from_secs(5);
const LOOK_AGAIN: Duration = Duration::from_secs(1);

const RELAYED: &str = "no direct connection to the other computer: the data goes through a relay, which can be very slow. \
                       A firewall may be blocking UDP; see \"When iroh is slow\" in xs/docs/transports.md";
const DIRECT: &str = "now connected directly";

/// Say once that one of `conns` still uses a relay after a few seconds, and once when none does.
pub async fn report(conns: Vec<Connection>, say: impl Fn(&str)) {
    tokio::time::sleep(PATIENCE).await;
    if !relayed(&conns) {
        return;
    }
    say(RELAYED);
    while relayed(&conns) {
        tokio::time::sleep(LOOK_AGAIN).await;
    }
    if conns.iter().all(|conn| conn.close_reason().is_none()) {
        say(DIRECT);
    }
}

/// A connection between paths, with none selected, counts as neither.
fn relayed(conns: &[Connection]) -> bool {
    conns
        .iter()
        .any(|conn| conn.close_reason().is_none() && conn.paths().iter().any(|path| path.is_selected() && path.is_relay()))
}
