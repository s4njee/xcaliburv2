//! Measures the window against the speed budgets of plan.md §8.1 on Windows (WIN-CI05):
//! `cargo test --release -p xxplorer --features test-socket --test windows_budgets -- --ignored --nocapture`.
//!
//! Each time is the best of a few, since anything else the PC does only makes it longer. They end
//! when the app says, through its pipe, that it shows the folder. With `XXPLORER_TEST_BUDGETS` it
//! fails if one is over its budget.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};
use std::{fs, thread};

use xx_sys::windows_app::{Instance, Service};

struct App {
    child: Child,
    pipe: Instance,
    key: u64,
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn command(key: u64, folder: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xxplorer"));
    command
        .env("XXPLORER_WINDOWS_TEST_PIPE", key.to_string())
        .env("XXPLORER_WINDOWS_TEST_EPHEMERAL", "1")
        .stdout(Stdio::null())
        .arg(folder);
    command
}

impl App {
    fn start(folder: &Path) -> Self {
        let key = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64;
        Self {
            child: command(key, folder).spawn().unwrap(),
            pipe: Instance::for_test(Service::Browser, key).unwrap(),
            key,
        }
    }

    /// When the first items of `folder` show, and when all do.
    fn shows(&self, folder: &Path, count: usize, start: Instant) -> [Duration; 2] {
        let mut first = None;
        loop {
            let lines = self.pipe.locations().unwrap_or_default();
            let mut fields = lines.first().map_or("", |line| line).split('\t');
            let here = fields.next().map(Path::new) == Some(folder);
            // `256…` until all are there.
            let told = fields.next().unwrap_or("");
            let shown: usize = told.trim_end_matches('…').parse().unwrap_or(0);
            if here && shown > 0 {
                let first = *first.get_or_insert_with(|| start.elapsed());
                if told == count.to_string() {
                    return [first, start.elapsed()];
                }
            }
            assert!(start.elapsed() < Duration::from_secs(60), "{lines:?}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Another start hands the folder over, as a click on a folder elsewhere does.
    fn open(&self, folder: &Path, count: usize) -> [Duration; 2] {
        let start = Instant::now();
        let mut handing = command(self.key, folder).spawn().unwrap();
        let times = self.shows(folder, count, start);
        assert!(handing.wait().unwrap().success());
        times
    }

    /// Seconds of processor time so far, and the memory that only the app uses, in MB.
    fn usage(&self) -> [f64; 2] {
        let got = Command::new("powershell")
            .env_remove("PSModulePath")
            .args(["-NoProfile", "-Command"])
            .arg(format!(
                "$p = Get-Process -Id {}; \
                 [string]::Format([cultureinfo]::InvariantCulture, '{{0}} {{1}}', \
                 $p.TotalProcessorTime.TotalSeconds, $p.PrivateMemorySize64 / 1MB)",
                self.child.id()
            ))
            .output()
            .unwrap();
        let text = String::from_utf8(got.stdout).unwrap();
        let numbers: Vec<f64> = text.split_whitespace().flat_map(str::parse).collect();
        numbers.try_into().expect(&text)
    }
}

fn folder(root: &Path, count: usize) -> PathBuf {
    let folder = root.join(format!("{count} items"));
    fs::create_dir(&folder).unwrap();
    let kinds = ["txt", "jpg", "rs", "pdf", "zip"];
    thread::scope(|scope| {
        for part in 0..4 {
            let folder = &folder;
            scope.spawn(move || {
                for i in (part..count).step_by(4) {
                    fs::write(folder.join(format!("item {i}.{}", kinds[i % 5])), b"").unwrap();
                }
            });
        }
    });
    folder
}

fn require_isolated_session() {
    #[cfg(not(feature = "test-socket"))]
    panic!("build with --features test-socket to keep the benchmark out of the saved session");
}

#[test]
#[ignore = "opens windows, makes 100,000 files and measures"]
fn the_window_keeps_to_its_budgets() {
    require_isolated_session();
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let [few, some, many] = [200, 1_000, 100_000].map(|count| (folder(&root, count), count));
    let mut results = Vec::new();
    let ms = |time: Duration| time.as_secs_f64() * 1000.0;
    // Budgets are those of the Mac, where the same is measured. A start that hands a folder over
    // is a whole process on Windows, so opening one gets that much more.
    const HANDING_OVER: f64 = 80.0;

    let starts = (0..5).map(|_| {
        let start = Instant::now();
        let app = App::start(&few.0);
        let [_, all] = app.shows(&few.0, few.1, start);
        thread::sleep(Duration::from_millis(500));
        ms(all)
    });
    let started: Vec<f64> = starts.collect();
    println!("starts: {started:.0?} ms");
    let best = |times: &[f64]| times.iter().copied().fold(f64::INFINITY, f64::min);
    results.push((
        "start_200_ms",
        "start with 200 items, ms",
        best(&started),
        400.0,
    ));

    let app = App::start(&few.0);
    app.shows(&few.0, few.1, Instant::now());
    thread::sleep(Duration::from_secs(8));
    let [_, small] = app.usage();
    results.push(("memory_200_mib", "memory with 200 items, MB", small, 150.0));
    // Which window is in front doesn't matter: this one shows, and nothing in it changes.
    let (start, [before, _]) = (Instant::now(), app.usage());
    thread::sleep(Duration::from_secs(20));
    let [after, _] = app.usage();
    let idle = (after - before) / start.elapsed().as_secs_f64() * 100.0;
    results.push(("idle_cpu_pct", "idle, % of a core", idle, 2.0));

    let mut times = [const { Vec::new() }; 3];
    for _ in 0..4 {
        let [_, all] = app.open(&some.0, some.1);
        times[0].push(ms(all));
        thread::sleep(Duration::from_millis(700));
        let [first, all] = app.open(&many.0, many.1);
        times[1].push(ms(first));
        times[2].push(ms(all));
        thread::sleep(Duration::from_millis(1500));
    }
    println!("opened: {times:.0?} ms");
    for (metric, what, times, budget) in [
        ("open_1000_ms", "open 1,000 items, ms", &times[0], 50.0),
        (
            "open_100000_first_ms",
            "open 100,000 items, first ones, ms",
            &times[1],
            100.0,
        ),
        (
            "open_100000_all_ms",
            "open 100,000 items, all, ms",
            &times[2],
            800.0,
        ),
    ] {
        results.push((metric, what, best(times), budget + HANDING_OVER));
    }
    let [_, large] = app.usage();
    results.push((
        "memory_100000_added_mib",
        "memory added by 100,000 items, MB",
        (large - small).max(0.0),
        120.0,
    ));

    let mut over = Vec::new();
    for (metric, what, got, budget) in results {
        let note = if got > budget { "  OVER" } else { "" };
        println!("budget: {what}: {got:.1} of {budget:.0}{note}");
        println!("xxplorer-benchmark\t{metric}\t{got:.6}");
        if got > budget {
            over.push(what);
        }
    }
    if std::env::var_os("XXPLORER_TEST_BUDGETS").is_some() {
        assert!(over.is_empty(), "over budget: {over:?}");
    }
}
