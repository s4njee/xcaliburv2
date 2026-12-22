use std::{thread, time::Duration};
use xtop::{
    collectors::{LiveSource, Source},
    config::Config,
};

fn main() {
    let count = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "5".into())
        .parse::<usize>()
        .expect("sample count");
    let interval = Duration::from_millis(500);
    let mut source = LiveSource::new(Config {
        interval,
        ..Config::default()
    });
    for _ in 0..count {
        let sample = source.sample().expect("live collection");
        let own = sample
            .processes
            .iter()
            .find(|p| p.id.pid == std::process::id());
        println!(
            "cpu={:?} gpu={:?} ram={:?}/{:?} swap={:?} processes={} readable={} own_cpu={:?} own_rss={:?} disk_read={:?} disk_write={:?} net={} rx={:?} tx={:?} collect={}ms status={}",
            sample.cpu_total,
            sample.gpu.utilization,
            sample.memory_stats.used,
            sample.memory_stats.total,
            sample.memory_stats.swap,
            sample.processes.len(),
            sample
                .processes
                .iter()
                .filter(|p| p.rss_mib.is_some())
                .count(),
            own.and_then(|p| p.cpu),
            own.and_then(|p| p.rss_mib),
            sample.disk_stats.read,
            sample.disk_stats.write,
            sample.network_stats.label,
            sample.network_stats.read,
            sample.network_stats.write,
            sample.collection_ms,
            sample.status
        );
        if std::env::args().any(|arg| arg == "--details") {
            println!(
                "split user={:?} system={:?} idle={:?} iowait={:?} system={:?} memory={:?} mounts={} disks={} interfaces={} GPU-processes={}",
                sample.cpu_user,
                sample.cpu_system,
                sample.cpu_idle,
                sample.cpu_iowait,
                sample.system,
                sample.memory_stats,
                sample.mounts.len(),
                sample.disks.len(),
                sample.interfaces.len(),
                sample.processes.iter().filter(|p| p.gpu.is_some()).count()
            );
            for gpu in &sample.gpus {
                println!(
                    "gpu={} key={} util={:?} mem={:?}/{:?} temp={:?} power={:?} clock={:?} enc={:?} dec={:?}",
                    gpu.name,
                    gpu.device_key,
                    gpu.utilization,
                    gpu.memory_used,
                    gpu.memory_total,
                    gpu.temperature_c,
                    gpu.power_w,
                    gpu.clock_mhz,
                    gpu.encoder,
                    gpu.decoder
                );
            }
            for disk in &sample.disks {
                println!(
                    "disk={} read={:?} write={:?}",
                    disk.label, disk.read, disk.write
                );
            }
        }
        thread::sleep(interval);
    }
}
