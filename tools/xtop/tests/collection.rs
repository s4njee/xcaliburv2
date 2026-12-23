use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use xtop::{
    app::App,
    collectors::{Sampler, Source},
    config::{Command, Config},
    history::{CounterRate, Series, autoscale},
    model::Snapshot,
};

#[test]
fn rates_handle_warmup_elapsed_time_resets_gaps_and_missing_values() {
    let mut rate = CounterRate::default();
    let gap = Duration::from_secs(3);
    let at = Duration::from_secs;
    assert_eq!(rate.update(at(0), Some(100), gap), None);
    assert_eq!(rate.update(at(2), Some(500), gap), Some(200.0));
    assert_eq!(rate.update(at(2), Some(600), gap), None);
    assert_eq!(rate.update(at(3), Some(10), gap), None);
    assert_eq!(rate.update(at(4), Some(10), gap), Some(0.0));
    assert_eq!(rate.update(at(8), Some(100), gap), None);
    assert_eq!(rate.update(at(9), None, gap), None);
    assert_eq!(rate.update(at(10), Some(200), gap), None);
    assert_eq!(rate.update(at(11), Some(300), gap), Some(100.0));
}

#[test]
fn history_is_a_bounded_time_window_with_real_gaps_and_peak_buckets() {
    let mut series = Series::default();
    series.push(Duration::ZERO, Some(100));
    series.push(Duration::from_millis(500), Some(80));
    series.push(Duration::from_millis(4500), Some(60));
    series.push(Duration::from_secs(5), Some(50));
    let bins = series.bins(Duration::from_secs(5));
    assert_eq!(bins[54], Some(100));
    assert_eq!(bins[55], Some(80));
    assert_eq!(bins[56], None);
    assert_eq!(bins[59], Some(60));
    series.push(Duration::from_secs(65), None);
    assert!(
        series
            .bins(Duration::from_secs(65))
            .iter()
            .all(Option::is_none)
    );
    assert!(autoscale(1024, &[Some(1_000_000)]) >= 1_000_000);
    assert!(autoscale(1_000_000, &[Some(1024)]) > 900_000);
}

#[test]
fn snapshots_preserve_selection_filter_and_reject_reused_pids() {
    let mut app = App::fixture(Config::default());
    let selected = app.selected.unwrap();
    let mut next = Snapshot::fixture();
    next.processes.reverse();
    app.update_snapshot(next);
    assert_eq!(app.selected, Some(selected));
    let mut next = Snapshot::fixture();
    next.processes
        .iter_mut()
        .find(|p| p.id == selected)
        .unwrap()
        .id
        .started += 1;
    app.update_snapshot(next);
    assert_ne!(app.selected, Some(selected));
    app.query = "safari".into();
    app.update_snapshot(Snapshot::fixture());
    assert_eq!(app.visible.len(), 2);
    let empty = Snapshot {
        status: "live".into(),
        ..Default::default()
    };
    app.update_snapshot(empty);
    assert!(app.selected.is_none());
}

#[test]
fn first_measured_sample_starts_with_busiest_process_without_overriding_navigation() {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    let mut warming = Snapshot::fixture();
    warming.fixture = false;
    warming.cpu_total = None;
    for process in &mut warming.processes {
        process.cpu = None;
    }
    let mut app = App::new(Config::default());
    app.update_snapshot(warming.clone());
    let mut measured = Snapshot::fixture();
    measured.fixture = false;
    app.update_snapshot(measured.clone());
    assert_eq!(app.selected_process().unwrap().name, "cargo");
    let mut app = App::new(Config::default());
    app.update_snapshot(warming);
    app.handle(Event::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)));
    let selected = app.selected;
    app.update_snapshot(measured);
    assert_eq!(app.selected, selected);
}

struct CountingSource(Arc<AtomicUsize>);
impl Source for CountingSource {
    fn sample(&mut self) -> Result<Snapshot, String> {
        let count = self.0.fetch_add(1, Ordering::Relaxed) + 1;
        if count == 1 {
            return Err("transient failure".into());
        }
        Ok(Snapshot {
            collection_ms: count as u128,
            ..Default::default()
        })
    }
}

#[test]
fn sampler_replaces_old_snapshots_recovers_errors_and_stops_promptly() {
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    let sampler =
        Sampler::spawn(Duration::from_millis(10), move || CountingSource(observed)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while count.load(Ordering::Relaxed) < 4 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    let snapshot = sampler.take().unwrap().unwrap();
    assert!(snapshot.collection_ms >= 3);
    // A sample is handed out once. A newer one may have come since.
    if let Some(next) = sampler.take() {
        assert!(next.unwrap().collection_ms > snapshot.collection_ms);
    }
    drop(sampler);
    let before = count.load(Ordering::Relaxed);
    thread::sleep(Duration::from_millis(30));
    assert_eq!(before, count.load(Ordering::Relaxed));
    let sampler = Sampler::spawn(Duration::from_secs(5), move || CountingSource(count)).unwrap();
    let began = Instant::now();
    drop(sampler);
    assert!(began.elapsed() < Duration::from_secs(1));
}

#[test]
fn live_config_rejects_invalid_intervals_and_accepts_fixture_mode() {
    let Command::Run(config) =
        Config::parse(["--interval=0.5", "--interface", "lo0", "--fixture"].map(String::from))
            .unwrap()
    else {
        panic!()
    };
    assert_eq!(config.interval, Duration::from_millis(500));
    assert_eq!(config.interface.as_deref(), Some("lo0"));
    assert!(config.fixture);
    for interval in ["0", "-1", "nan", "0.1", "inf"] {
        assert!(Config::parse(["--interval".into(), interval.into()]).is_err());
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "controlled CPU/memory/disk/loopback workload; run explicitly on macOS"]
fn controlled_live_cpu_memory_disk_and_network_workloads() {
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
    };
    use xtop::collectors::LiveSource;
    let mut source = LiveSource::new(Config {
        interval: Duration::from_millis(500),
        interface: Some("lo0".into()),
        ..Config::default()
    });
    let initial = source.sample().unwrap();
    assert!(initial.cpu_total.is_none());
    let own = |snapshot: &Snapshot| {
        snapshot
            .processes
            .iter()
            .find(|p| p.id.pid == std::process::id())
            .unwrap()
            .clone()
    };
    let base = own(&initial);
    let mut allocation = vec![0u8; 64 * 1048576];
    for i in (0..allocation.len()).step_by(4096) {
        allocation[i] = 42;
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut buffer = [0u8; 65536];
        let mut bytes = 0;
        while let Ok(n) = socket.read(&mut buffer) {
            if n == 0 {
                break;
            }
            bytes += n;
        }
        bytes
    });
    let mut socket = TcpStream::connect(address).unwrap();
    socket.write_all(&allocation[..16 * 1048576]).unwrap();
    drop(socket);
    assert_eq!(server.join().unwrap(), 16 * 1048576);
    let path = std::env::temp_dir().join(format!("xtop-workload-{}", std::process::id()));
    let mut file = std::fs::File::create(&path).unwrap();
    file.write_all(&allocation[..32 * 1048576]).unwrap();
    file.sync_all().unwrap();
    std::fs::remove_file(path).unwrap();
    let began = Instant::now();
    let mut value = 1u64;
    while began.elapsed() < Duration::from_millis(500) {
        value = std::hint::black_box(value.wrapping_mul(7).wrapping_add(1));
    }
    std::hint::black_box(&allocation);
    let measured = source.sample().unwrap();
    let process = own(&measured);
    eprintln!(
        "controlled: CPU {:?}%, RSS {} -> {} MiB, I/O {:?} MiB/s, rx {:?}, tx {:?}, GPU {:?}%",
        process.cpu,
        base.rss_mib.unwrap(),
        process.rss_mib.unwrap(),
        process.disk_mib,
        measured.network_stats.read,
        measured.network_stats.write,
        measured.gpu.utilization
    );
    assert!(process.cpu.unwrap() > 20.0 && process.cpu.unwrap() < 130.0);
    assert!(process.rss_mib.unwrap() >= base.rss_mib.unwrap() + 16);
    assert!(process.disk_mib.unwrap() > 0.0);
    assert!(
        measured.disk_stats.write.is_some_and(|bytes| bytes > 0.0),
        "synced file writes must reach physical disk counters: {:?}",
        measured.disk_stats
    );
    assert!(measured.network_stats.read.unwrap() > 0.0);
    assert!(measured.network_stats.write.unwrap() > 0.0);
    assert_eq!(base.id, process.id);
    assert!(
        measured
            .cpu_total
            .is_some_and(|v| (0.0..=100.0).contains(&v))
    );
    assert!(measured.gpu.utilization.is_none_or(|v| v <= 100));
}
