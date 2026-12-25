use std::sync::mpsc::{SyncSender, sync_channel};

use anyhow::Result;
use serde_json::Value;
use xdis_store::now_ms;

use super::Coordinator;

pub(super) fn start() -> Result<SyncSender<Value>> {
    let (send, receive) = sync_channel::<Value>(64);
    std::thread::Builder::new()
        .name("xdis2-notify".into())
        .spawn(move || {
            for notice in receive {
                let kind = notice["kind"].as_str().unwrap_or_default();
                let subject = notice["host"]
                    .as_str()
                    .or_else(|| notice["queue"].as_str())
                    .unwrap_or_default();
                let message = notice["message"].as_str().unwrap_or_default();
                let title = if kind == "host-offline" {
                    format!("xdis2: {subject} {message}")
                } else {
                    format!("xdis2: {message}")
                };
                // The end of something goes to those who were told of its start.
                let kind = match kind {
                    "host-online" => "host-offline",
                    "attention-over" => "attention",
                    kind => kind,
                };
                xq::notify::fleet_notice(kind, subject, &title, &notice);
            }
        })?;
    Ok(send)
}

pub(super) fn send(sender: &SyncSender<Value>, notice: Value) {
    if sender.try_send(notice).is_err() {
        eprintln!("xdis2: notification worker unavailable; notice recorded in the fleet ledger");
    }
}

impl Coordinator {
    pub(super) fn check_host_outages(&mut self) -> Result<()> {
        let at = now_ms();
        for &index in &self.order {
            let host = &self.hosts[index];
            // One that comes and goes, or leaves, is not missed.
            if host.target.optional || host.leaving().is_some() {
                continue;
            }
            let Some(since) = host.disconnected else {
                continue;
            };
            let elapsed = i64::try_from(since.elapsed().as_millis()).unwrap_or(i64::MAX);
            if let Some(notice) = self.store.host_offline(
                &host.target.defaults.name,
                at.saturating_sub(elapsed),
                at,
                host.unavailable.as_deref(),
            )? {
                send(&self.notifications, notice);
            }
        }
        Ok(())
    }
}
