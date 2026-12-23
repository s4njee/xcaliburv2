use std::io::{self, Write};
use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Notify, watch};
use tokio::time::{Instant, MissedTickBehavior, interval_at, timeout};
use x_hosts::{stats::HostSample, telemetry::HostSampler};
use x_link::Request;

use crate::client_peer::{ClientPeer, Dialed};
use crate::settings::Paths;

pub(crate) const SERVICE: &str = "stats";
pub(crate) const VERSION: u16 = 1;
const PERIOD: Duration = Duration::from_secs(1);
const DEADLINE: Duration = Duration::from_secs(5);
const MAX_SAMPLE: usize = 1 << 20;

type Sample = Result<Arc<[u8]>, Arc<str>>;

pub(crate) struct Sampler {
    samples: watch::Sender<Option<Sample>>,
    subscribers: Notify,
}

impl Sampler {
    pub fn new() -> Self {
        let (samples, _) = watch::channel(None);
        Self {
            samples,
            subscribers: Notify::new(),
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<Option<Sample>> {
        let mut receiver = self.samples.subscribe();
        if receiver.borrow().as_ref().is_some_and(Result::is_err) {
            receiver.mark_changed();
        }
        self.subscribers.notify_one();
        receiver
    }

    pub async fn run(&self) {
        loop {
            while self.samples.receiver_count() == 0 {
                self.samples.send_replace(None);
                self.subscribers.notified().await;
            }
            // Prime the rate counters at the start of each collection period.
            let Ok(mut sampler) = tokio::task::spawn_blocking(|| HostSampler::new("/")).await
            else {
                self.samples
                    .send_replace(Some(Err("host sampler could not start".into())));
                self.samples.closed().await;
                continue;
            };
            let mut ticks = interval_at(Instant::now() + PERIOD, PERIOD);
            ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    () = self.samples.closed() => break,
                    _ = ticks.tick() => {}
                }
                // Procfs and sysfs reads belong off the transport's async workers.
                match tokio::task::spawn_blocking(move || {
                    let frame = sample(&mut sampler);
                    (sampler, frame)
                })
                .await
                {
                    Ok((next, frame)) => {
                        sampler = next;
                        self.samples.send_replace(Some(
                            frame.map_err(|error| Arc::from(format!("{error:#}"))),
                        ));
                    }
                    Err(_) => {
                        self.samples
                            .send_replace(Some(Err("host sampler stopped".into())));
                        self.samples.closed().await;
                        break;
                    }
                }
            }
        }
    }
}

fn sample(sampler: &mut HostSampler) -> Result<Arc<[u8]>> {
    let host = sampler.sample().context("host telemetry is unavailable")?;
    let bytes = serde_json::to_vec(&HostSample {
        host,
        gpus: sampler.gpus(),
    })?;
    ensure!(bytes.len() <= MAX_SAMPLE, "host sample is too large");
    Ok(bytes.into())
}

pub(crate) async fn send_samples(
    mut stream: impl AsyncWrite + Unpin,
    mut updates: watch::Receiver<Option<Sample>>,
) -> Result<()> {
    while updates.changed().await.is_ok() {
        let update = updates.borrow_and_update().clone();
        if let Some(sample) = update {
            let sample = sample.map_err(|error| anyhow::anyhow!("{error}"))?;
            timeout(DEADLINE, async {
                stream.write_u32(sample.len() as u32).await?;
                stream.write_all(&sample).await?;
                stream.flush().await
            })
            .await
            .context("stats subscriber stopped reading")??;
        }
    }
    Ok(())
}

pub(crate) async fn show(
    paths: &Paths,
    peer: &str,
    lan_only: bool,
    count: Option<NonZeroU64>,
) -> Result<()> {
    let mut terminate = signal(SignalKind::terminate())?;
    let target = ClientPeer::load(paths, peer, lan_only)?;
    let Dialed {
        link, connection, ..
    } = target.dial(false, false).await?;
    let read_samples = async {
        let request = Request {
            service: SERVICE.into(),
            version: VERSION,
            args: Default::default(),
        };
        let mut stream = connection.open(&request).await?;
        let mut remaining = count.map(NonZeroU64::get);
        while remaining != Some(0) {
            let frame = timeout(DEADLINE, async {
                let size = stream.read_u32().await.context("read host sample header")? as usize;
                ensure!((1..=MAX_SAMPLE).contains(&size), "invalid host sample size");
                let mut frame = vec![0; size];
                stream
                    .read_exact(&mut frame)
                    .await
                    .context("read host sample")?;
                serde_json::from_slice::<HostSample>(&frame).context("decode host sample")
            })
            .await
            .context("peer stopped sending host samples")??;
            let mut out = io::stdout().lock();
            serde_json::to_writer(&mut out, &frame)?;
            writeln!(out)?;
            out.flush()?;
            if let Some(remaining) = &mut remaining {
                *remaining -= 1;
            }
        }
        Ok(())
    };
    let result = tokio::select! {
        result = read_samples => result,
        _ = terminate.recv() => Ok(()),
    };
    connection.close(0, b"stats finished");
    link.close().await;
    result
}
