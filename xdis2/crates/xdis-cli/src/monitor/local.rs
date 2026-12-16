//! Readings the monitor takes itself on the coordinator's machine: the cards' power, this
//! machine's `[[sensor]]` commands and the ledger's sizes. The stream carries them all once the
//! coordinator and agents are new enough and have read the settings. Until then they come from
//! here, and no running encode has to be restarted to see them.

use std::sync::mpsc;
use std::time::Duration;

use x_hosts::{stats::GpuStats, telemetry::HostSampler};
use xdis_agent::service::sensors::Sampler;
use xdis_monitor::{Local, Model};
use xdis_store::{EncodedJob, Store};
use xdis_wire::SensorReading;

use super::link::Target;
use crate::cli::Env;

const INTERVAL: Duration = Duration::from_secs(1);

struct Sample {
    gpus: Vec<GpuStats>,
    sensors: Vec<SensorReading>,
    jobs: Vec<EncodedJob>,
}

pub(super) struct Reader {
    host: String,
    machine: String,
    memory: u64,
    /// The coordinator's own machine is this one, not one behind a forwarded socket.
    here: bool,
    samples: mpsc::Receiver<Sample>,
}

impl Reader {
    pub fn start(env: &Env, target: &Target) -> Option<Self> {
        let Target::Local { database, .. } = target else {
            return None;
        };
        let hosts = x_hosts::Hosts::load().ok()??;
        let host = hosts.iter().find(|host| host.is_local())?.name.clone();
        let mut sampler = HostSampler::new("/");
        let memory = sampler.sample()?.mem_total;
        let machine = std::fs::read_to_string("/proc/sys/kernel/hostname")
            .map(|name| name.trim().to_owned())
            .unwrap_or_default();
        let mut sensors = Sampler::default();
        sensors.configure(
            env.config
                .sensors
                .iter()
                .filter(|sensor| sensor.host == host)
                .map(|sensor| sensor.command.clone())
                .collect(),
        );
        let database = database.clone();
        let (send, samples) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut store = None;
            loop {
                if store.is_none() {
                    store = Store::open_read_only(&database).ok();
                }
                let jobs = store.as_ref().and_then(|store| store.encoded_jobs().ok());
                if jobs.is_none() {
                    store = None;
                }
                let sample = Sample {
                    gpus: sampler.gpus(),
                    sensors: sensors.sample(),
                    jobs: jobs.unwrap_or_default(),
                };
                if send.send(sample).is_err() {
                    break;
                }
                std::thread::sleep(INTERVAL);
            }
        });
        Some(Self {
            host,
            machine,
            memory,
            here: false,
            samples,
        })
    }

    pub fn receive(&mut self, model: &mut Model) -> bool {
        let Some(sample) = self.samples.try_iter().last() else {
            return false;
        };
        if let Some(stats) = model
            .state
            .hosts
            .get(&self.host)
            .and_then(|host| host.stats.host.as_ref())
        {
            self.here = stats.mem_total == self.memory;
        }
        model.local = self.here.then(|| Local {
            host: self.host.clone(),
            machine: self.machine.clone(),
            gpus: sample.gpus,
            sensors: sample.sensors,
            totals: xdis_fleet::totals::by_queue(&sample.jobs, &model.state.jobs),
        });
        true
    }
}
