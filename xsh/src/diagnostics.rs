use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use futures_lite::StreamExt;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::{Instant, timeout};
use x_link::{Connection, EndpointAddr, LaneClient, LaneMode, Request, Stream, fingerprint};

use crate::client_peer::{ClientPeer, Dialed, Route};
use crate::lanes;
use crate::settings::Paths;

pub(crate) const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(4);
const LAN_TIMEOUT: Duration = Duration::from_secs(5);
const PUNCH_TIMEOUT: Duration = Duration::from_secs(8);
const TOKEN: u8 = 0x51;

pub(crate) async fn ping(paths: &Paths, name: &str, lan_only: bool) -> Result<()> {
    let target = ClientPeer::load(paths, name, lan_only)?;
    let started = Instant::now();
    let Dialed {
        link, connection, ..
    } = target.dial(false, false).await?;
    let result = async {
        let (setup, rtt) = quic_probe(&connection, started).await?;
        println!(
            "{name} {}: {}, {} setup, {} RTT",
            fingerprint(connection.peer()),
            path(&connection),
            ms(setup),
            ms(rtt)
        );
        Ok(())
    }
    .await;
    link.close().await;
    result
}

pub(crate) async fn trace(paths: &Paths, name: &str, lan_only: bool) -> Result<()> {
    let target = ClientPeer::load(paths, name, lan_only)?;
    println!("{name} {}", fingerprint(target.peer.key));

    let mut tcp = None;
    let direct = trace_direct(&target, &mut tcp).await;
    print_result("LAN/direct", &direct);

    let (punched, relay) = if target.lan_only {
        println!("punched: skipped (LAN-only mode)");
        println!("relay: skipped (LAN-only mode)");
        (false, false)
    } else {
        // Use one relay-connected endpoint at a time. Two registrations with the
        // same key at the same relay could change where incoming packets go.
        let punched = trace_introduced(&target, false, &mut tcp).await;
        print_result("punched", &punched);
        let relay = trace_introduced(&target, true, &mut tcp).await;
        print_result("relay", &relay);
        (punched.is_ok(), relay.is_ok())
    };

    let tcp =
        tcp.unwrap_or_else(|| Err(anyhow::anyhow!("no authenticated QUIC control connection")));
    print_result("TCP lane", &tcp);
    ensure!(
        direct.is_ok() || punched || relay,
        "no authenticated QUIC path to {name:?}"
    );
    Ok(())
}

async fn trace_direct(target: &ClientPeer<'_>, tcp: &mut Option<Result<String>>) -> Result<String> {
    let started = Instant::now();
    let Dialed {
        link,
        connection,
        preferred,
    } = timeout(LAN_TIMEOUT, target.dial(true, false))
        .await
        .context("no direct QUIC response from configured addresses or mDNS")??;
    let result = async {
        let (setup, rtt) = quic_probe(&connection, started).await?;
        let detail = format!(
            "{}, {} setup, {} RTT",
            path(&connection),
            ms(setup),
            ms(rtt)
        );
        *tcp = Some(trace_tcp(target, &connection, &preferred).await);
        Ok(detail)
    }
    .await;
    link.close().await;
    result
}

async fn trace_introduced(
    target: &ClientPeer<'_>,
    relay_only: bool,
    tcp: &mut Option<Result<String>>,
) -> Result<String> {
    let route = if relay_only {
        Route::RelayOnly
    } else {
        Route::Introduced
    };
    let link = target.bind(route).await?;
    let result = async {
        let started = Instant::now();
        let connection = link.dial(EndpointAddr::from(target.peer.key)).await?;
        let (setup, rtt) = quic_probe(&connection, started).await?;
        if relay_only {
            ensure!(
                connection.info().path == "relayed",
                "no relay path selected"
            );
            if tcp.is_none() {
                let preferred = resolve_for_tcp(target).await;
                *tcp = Some(trace_tcp(target, &connection, &preferred).await);
            }
            return Ok(format!("{} setup, {} RTT", ms(setup), ms(rtt)));
        }

        wait_for_punch(&connection).await?;
        let selected = started.elapsed();
        let mut stream = open_probe(&connection).await?;
        let rtt = exchange(&mut stream).await?;
        ensure!(
            connection.info().path == "punched",
            "direct path closed during the probe"
        );
        let detail = format!(
            "{}, {} setup, direct within {}, {} RTT",
            path(&connection),
            ms(setup),
            ms(selected),
            ms(rtt)
        );
        if tcp.as_ref().is_none_or(Result::is_err) {
            let preferred = resolve_for_tcp(target).await;
            *tcp = Some(trace_tcp(target, &connection, &preferred).await);
        }
        Ok(detail)
    }
    .await;
    link.close().await;
    result
}

async fn resolve_for_tcp(target: &ClientPeer<'_>) -> Vec<SocketAddr> {
    timeout(Duration::from_secs(2), target.resolve())
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default()
}

async fn trace_tcp(
    target: &ClientPeer<'_>,
    connection: &Connection,
    preferred: &[SocketAddr],
) -> Result<String> {
    let started = Instant::now();
    let request = Request::probe(true, xs_wire::hardware::has_aes());
    let mut stream = connection.open(&request).await?;
    let offer = stream
        .lane_offer()
        .context("peer did not offer a TCP lane")?;
    let address = lanes::tcp_address(connection, preferred, &target.peer.addresses, offer)
        .context("no direct IP address for TCP")?;
    let client = LaneClient::new(&target.key, connection.peer(), offer.cipher)?;
    let credentials = connection.lane_credentials(&stream)?;
    let mut lane = client
        .open(address, &credentials, 0)
        .await
        .with_context(|| format!("TCP lane to {address}"))?;
    stream.choose_lanes(LaneMode::Tcp).await?;
    let setup = started.elapsed();
    let rtt = exchange(&mut lane).await?;
    Ok(format!(
        "{address}, {} setup, {} RTT, {}",
        ms(setup),
        ms(rtt),
        offer.cipher.name()
    ))
}

async fn open_probe(connection: &Connection) -> Result<Stream> {
    connection.open(&Request::probe(false, false)).await
}

async fn quic_probe(connection: &Connection, started: Instant) -> Result<(Duration, Duration)> {
    let mut stream = open_probe(connection).await?;
    let setup = started.elapsed();
    let rtt = exchange(&mut stream).await?;
    Ok((setup, rtt))
}

pub(crate) async fn exchange(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
) -> Result<Duration> {
    timeout(EXCHANGE_TIMEOUT, async {
        let started = Instant::now();
        stream.write_u8(TOKEN).await?;
        stream.flush().await?;
        ensure!(
            stream.read_u8().await? == TOKEN,
            "peer returned a different probe byte"
        );
        Ok(started.elapsed())
    })
    .await
    .context("peer did not answer the round-trip probe")?
}

async fn wait_for_punch(connection: &Connection) -> Result<()> {
    let mut events = connection.path_events();
    timeout(PUNCH_TIMEOUT, async {
        loop {
            match connection.info().path {
                "punched" => return Ok(()),
                "direct" => bail!("the connection started direct without a relay introduction"),
                _ => {}
            }
            events
                .next()
                .await
                .context("connection closed before a direct path was selected")?;
        }
    })
    .await
    .context("no direct path was selected after relay introduction")?
}

fn path(connection: &Connection) -> String {
    let label = connection.info().path;
    connection.direct_addr().map_or_else(
        || label.to_owned(),
        |address| format!("{label} via {address}"),
    )
}

fn ms(duration: Duration) -> String {
    format!("{:.2} ms", duration.as_secs_f64() * 1000.0)
}

fn print_result(label: &str, result: &Result<String>) {
    match result {
        Ok(detail) => println!("{label}: ok ({detail})"),
        Err(error) => println!("{label}: unavailable ({error:#})"),
    }
}
