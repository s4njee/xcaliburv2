//! Compare full X25519 and X25519MLKEM768 handshakes over one iroh path.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, ensure, Context, Result};
use iroh::endpoint::{presets, Connection};
use iroh::{Endpoint, EndpointAddr, RelayMode, RelayUrl, SecretKey};
use rustls::crypto::aws_lc_rs::kx_group::{X25519, X25519MLKEM768};
use rustls::crypto::SupportedKxGroup;
use xs_helper::crypto_provider;

const ALPN: &[u8] = b"xs/handshake-bench/1";
const MARKER: [u8; 1] = [0x42];
const TIMEOUT: Duration = Duration::from_secs(20);

async fn endpoint(group: &'static dyn SupportedKxGroup, relay: Option<&RelayUrl>) -> Result<Endpoint> {
    let mut provider = (*crypto_provider()).clone();
    provider.kx_groups = vec![group];
    let builder = Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .crypto_provider(Arc::new(provider))
        .secret_key(SecretKey::generate())
        .alpns(vec![ALPN.to_vec()]);
    let endpoint = match relay {
        Some(url) => builder.relay_mode(RelayMode::custom([url.clone()])),
        None => builder.relay_mode(RelayMode::Disabled).bind_addr("127.0.0.1:0")?,
    }
    .bind()
    .await?;
    if relay.is_some() {
        tokio::time::timeout(TIMEOUT, endpoint.online()).await.context("relay registration")?;
    }
    Ok(endpoint)
}

fn checked_path(conn: &Connection, group: &'static dyn SupportedKxGroup, relay: bool) -> Result<Duration> {
    let handshake = conn.handshake_data().and_then(|data| data.downcast::<noq::crypto::rustls::HandshakeData>().ok());
    ensure!(
        handshake.and_then(|data| data.negotiated_key_exchange_group) == Some(group.name()),
        "TLS negotiated an unexpected group"
    );
    let paths = conn.paths();
    let path = paths.iter().find(|path| path.is_selected()).context("no selected QUIC path")?;
    ensure!(path.is_relay() == relay, "QUIC used an unexpected path");
    Ok(path.rtt())
}

async fn sample(block: usize, group: &'static dyn SupportedKxGroup, relay: Option<&RelayUrl>) -> Result<()> {
    let server = endpoint(group, relay).await?;
    let client = endpoint(group, relay).await?;
    let address = match relay {
        Some(url) => EndpointAddr::new(server.id()).with_relay_url(url.clone()),
        None => EndpointAddr::new(server.id()).with_ip_addr(*server.bound_sockets().first().context("no loopback socket")?),
    };
    let serve = async {
        let incoming = server.accept().await.context("endpoint closed")?;
        let conn = incoming.await?;
        checked_path(&conn, group, relay.is_some())?;
        let mut marker = conn.open_uni().await?;
        marker.write_all(&MARKER).await?;
        marker.finish()?;
        marker.stopped().await?;
        Ok::<_, anyhow::Error>(())
    };
    let dial = async {
        let start = Instant::now();
        let conn = client.connect(address, ALPN).await?;
        let connect = start.elapsed();
        let stats = conn.stats();
        let mut stream = conn.accept_uni().await?;
        let mut marker = [0; 1];
        stream.read_exact(&mut marker).await?;
        let first_byte = start.elapsed();
        ensure!(marker == MARKER, "marker byte mismatch");
        let rtt = checked_path(&conn, group, relay.is_some())?;
        Ok::<_, anyhow::Error>((conn, connect, first_byte, rtt, stats))
    };
    let (_, (conn, connect, first_byte, rtt, stats)) =
        tokio::time::timeout(TIMEOUT, async { tokio::try_join!(serve, dial) }).await??;
    conn.close(0u32.into(), b"sample complete");
    let path = relay.map(ToString::to_string).unwrap_or_else(|| "loopback".into());
    println!(
        "{block},{path},{:?},{},{},{},{},{},{},{}",
        group.name(),
        connect.as_nanos(),
        first_byte.as_nanos(),
        rtt.as_nanos(),
        stats.udp_tx.datagrams,
        stats.udp_rx.datagrams,
        stats.sent_packets,
        stats.lost_packets
    );
    tokio::join!(client.close(), server.close());
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let blocks = args.next().map_or(Ok(8), |value| value.parse::<usize>())?;
    let relay = args.next().map(|value| value.parse::<RelayUrl>()).transpose()?;
    if blocks == 0 || args.next().is_some() {
        return Err(anyhow!("usage: iroh-handshake [BLOCKS [RELAY_URL]]"));
    }
    println!("block,path,group,connect_ns,first_byte_ns,rtt_ns,client_tx_datagrams,client_rx_datagrams,client_tx_packets,client_lost_packets");
    for block in 1..=blocks {
        let mut groups = [X25519, X25519MLKEM768];
        if block % 2 == 0 {
            groups.reverse();
        }
        for group in groups {
            sample(block, group, relay.as_ref()).await.with_context(|| format!("block {block}, {:?}", group.name()))?;
        }
    }
    Ok(())
}
