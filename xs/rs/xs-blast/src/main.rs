//! xs-blast: one byte stream over UDP, at a rate. The library does the work; see README.md.
//!
//!     XS_BLAST_KEY=<64 hex digits> xs-blast recv --bind ADDR [--timeout SECONDS] [--quiet] > OUT
//!     XS_BLAST_KEY=<64 hex digits> xs-blast send --to ADDR [--rate MBPS] [--max-rate MBPS]
//!         [--symbol BYTES] [--window CHUNKS] [--workers N] [--timeout SECONDS] < IN
use std::io::Write;
use std::net::SocketAddr;
use std::str::FromStr;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use xs_blast::{Key, ReceiveOptions, Receiver, SendOptions, Sender};

fn key() -> Result<Key> {
    let hex = std::env::var("XS_BLAST_KEY").context("XS_BLAST_KEY: 64 hex digits, the same on both ends")?;
    Key::from_hex(&hex).context("XS_BLAST_KEY must be 64 hex digits")
}

struct Args(Vec<String>);

impl Args {
    fn get<T: FromStr>(&self, name: &str) -> Result<Option<T>>
    where
        T::Err: std::error::Error + Send + Sync + 'static,
    {
        let value = self.0.iter().position(|a| a == name).map(|i| self.0.get(i + 1).context("needs a value"));
        value.map(|v| Ok::<T, anyhow::Error>(v?.parse()?)).transpose().with_context(|| name.to_string())
    }

    fn timeout(&self) -> Result<Duration> {
        Ok(self.get("--timeout")?.map_or(Duration::from_secs(30), Duration::from_secs))
    }
}

fn run_send(args: &Args) -> Result<()> {
    let to: SocketAddr = args.get("--to")?.context("--to ADDR")?;
    let d = SendOptions::default();
    let options = SendOptions {
        rate_mbps: args.get("--rate")?.unwrap_or(d.rate_mbps),
        max_rate_mbps: args.get("--max-rate")?.unwrap_or(d.max_rate_mbps),
        symbol: args.get("--symbol")?.unwrap_or(d.symbol),
        window: args.get("--window")?.unwrap_or(d.window),
        workers: args.get("--workers")?.unwrap_or(d.workers),
        timeout: args.timeout()?,
    };
    let mut sender = Sender::connect(to, &key()?, options)?;
    std::io::copy(&mut std::io::stdin().lock(), &mut sender)?;
    let s = sender.finish()?;
    let seconds = s.elapsed.as_secs_f64();
    eprintln!(
        "xs-blast: sent {} bytes in {seconds:.2} s ({:.1} MB/s), {} source and {} repair datagrams, final rate \
         {:.0} Mb/s, loss {:.2}%, rtt {:?} (min {:?})",
        s.bytes,
        s.bytes as f64 / seconds / 1e6,
        s.source_datagrams,
        s.repair_datagrams,
        s.rate_mbps,
        s.loss * 100.0,
        s.rtt,
        s.min_rtt
    );
    Ok(())
}

fn run_recv(args: &Args) -> Result<()> {
    let bind: SocketAddr = args.get("--bind")?.context("--bind ADDR")?;
    let options = ReceiveOptions { timeout: args.timeout()?, ..ReceiveOptions::default() };
    let mut receiver = Receiver::bind(bind, &key()?, options)?;
    let mut out = std::io::BufWriter::with_capacity(1 << 20, std::io::stdout().lock());
    std::io::copy(&mut receiver, &mut out)?;
    out.flush()?;
    if let Some(s) = receiver.stats().filter(|_| !args.0.iter().any(|a| a == "--quiet")) {
        let seconds = s.elapsed.as_secs_f64();
        eprintln!(
            "xs-blast: received {} bytes in {seconds:.2} s ({:.1} MB/s), {} datagrams, {} chunks whole, {} rebuilt \
             from repair symbols",
            s.bytes,
            s.bytes as f64 / seconds.max(1e-9) / 1e6,
            s.datagrams,
            s.whole_chunks,
            s.rebuilt_chunks
        );
    }
    Ok(())
}

fn main() -> Result<()> {
    let args = Args(std::env::args().skip(1).collect());
    match args.0.first().map(String::as_str) {
        Some("recv") => run_recv(&args),
        Some("send") => run_send(&args),
        _ => bail!("usage: xs-blast recv --bind ADDR | xs-blast send --to ADDR [--rate MBPS] [--max-rate MBPS]"),
    }
}
