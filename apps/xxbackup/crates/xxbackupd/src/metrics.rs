//! What Prometheus reads (DMN-6): how backups went and how old they are.

use crate::log::{Level, log};
use crate::server::Server;
use jiff::Timestamp;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::io::{self, Read, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use xb_proto::{Job, State};

/// For one request with its answer.
const PATIENCE: Duration = Duration::from_secs(5);
/// The largest request, which is more than Prometheus sends.
const REQUEST: usize = 8 << 10;

/// Plan, repository and kind.
type Key = (String, String, String);

/// What is remembered of the jobs.
#[derive(Default)]
struct Known {
    last: BTreeMap<Key, Job>,
    success: BTreeMap<Key, Timestamp>,
    /// Since the start of the daemon.
    ended: BTreeMap<(Key, &'static str), u64>,
}

#[derive(Default)]
pub struct Metrics(Mutex<Known>);

fn time(text: &str) -> Option<Timestamp> {
    text.parse().ok()
}

fn state(state: State) -> &'static str {
    match state {
        State::Queued => "queued",
        State::Running => "running",
        State::Succeeded => "succeeded",
        State::Partial => "partial",
        State::Failed => "failed",
        State::Cancelled => "cancelled",
        State::Unknown => "unknown",
    }
}

impl Known {
    fn see(&mut self, job: &Job) -> Key {
        let key = (
            job.plan.clone().unwrap_or_default(),
            job.repository.clone(),
            job.kind.clone(),
        );
        // A backup that only left out some files is there.
        if matches!(job.state, State::Succeeded | State::Partial)
            && let Some(end) = job.finished.as_deref().and_then(time)
        {
            self.success.insert(key.clone(), end);
        }
        self.last.insert(key.clone(), job.clone());
        key
    }
}

impl Metrics {
    /// `history` has the oldest first.
    pub fn new(history: &[Job]) -> Self {
        let mut known = Known::default();
        for job in history {
            known.see(job);
        }
        Self(Mutex::new(known))
    }

    pub fn ended(&self, job: &Job) {
        let mut known = self.0.lock().unwrap();
        let key = known.see(job);
        *known.ended.entry((key, state(job.state))).or_default() += 1;
    }
}

/// The text format of Prometheus.
#[derive(Default)]
struct Page(String);

struct Label<'a>(&'a str);

impl fmt::Display for Label<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for letter in self.0.chars() {
            match letter {
                '\\' => f.write_str("\\\\")?,
                '"' => f.write_str("\\\"")?,
                '\n' => f.write_str("\\n")?,
                other => f.write_char(other)?,
            }
        }
        Ok(())
    }
}

impl Page {
    fn family(&mut self, name: &str, kind: &str, help: &str) {
        let _ = write!(
            self.0,
            "# HELP xxbackup_{name} {help}\n# TYPE xxbackup_{name} {kind}\n"
        );
    }

    fn sample(&mut self, name: &str, labels: &[(&str, &str)], value: f64) {
        let _ = write!(self.0, "xxbackup_{name}");
        for (index, (label, value)) in labels.iter().enumerate() {
            let open = if index == 0 { '{' } else { ',' };
            let _ = write!(self.0, "{open}{label}=\"{}\"", Label(value));
        }
        let close = if labels.is_empty() { "" } else { "}" };
        let _ = writeln!(self.0, "{close} {value}");
    }
}

fn seconds(time: Timestamp) -> f64 {
    time.as_millisecond() as f64 / 1000.
}

fn duration(job: &Job) -> Option<f64> {
    let end = time(job.finished.as_deref()?)?;
    Some((seconds(end) - seconds(time(&job.started)?)).max(0.))
}

/// Name, help and value of what the last job of each kind says.
type Of = (&'static str, &'static str, fn(&Job) -> Option<f64>);
const LAST: [Of; 11] = [
    (
        "last_job_end_timestamp_seconds",
        "When the last job ended, however it went.",
        |job| Some(seconds(time(job.finished.as_deref()?)?)),
    ),
    (
        "last_job_ok",
        "Whether the last job did all it should: 1, or 0.",
        |job| Some(f64::from(u8::from(job.state == State::Succeeded))),
    ),
    (
        "last_job_duration_seconds",
        "How long the last job ran.",
        duration,
    ),
    (
        "last_job_entries",
        "Files and folders that the last job went through.",
        |job| Some(job.progress.entries as f64),
    ),
    ("last_job_read_bytes", "What the last job read.", |job| {
        Some(job.progress.read as f64)
    }),
    (
        "last_job_written_bytes",
        "What the last job wrote, compressed.",
        |job| Some(job.progress.written as f64),
    ),
    (
        "last_job_deduplicated_bytes",
        "What the last job did not store, because the repository had it.",
        |job| Some(job.progress.saved as f64),
    ),
    (
        "last_job_failed_entries",
        "Files and folders that failed in the last job.",
        |job| Some(job.failed as f64),
    ),
    ("last_job_warnings", "Warnings of the last job.", |job| {
        Some(job.warnings as f64)
    }),
    (
        "drill_restore_seconds",
        "How long the restore of the last drill took.",
        |job| Some(job.drill.as_ref()?.millis as f64 / 1000.),
    ),
    (
        "drill_full_restore_estimate_seconds",
        "How long a restore of the whole snapshot would take, after the last drill.",
        |job| Some(job.drill.as_ref()?.estimate_millis? as f64 / 1000.),
    ),
];

/// All metrics as they are now.
pub fn page(server: &Server) -> String {
    let mut page = Page::default();
    page.family("info", "gauge", "The version of the daemon.");
    page.sample("info", &[("version", env!("CARGO_PKG_VERSION"))], 1.);
    let (running, queued) = server.jobs.count();
    page.family("jobs_running", "gauge", "Jobs that run now.");
    page.sample("jobs_running", &[], running as f64);
    page.family("jobs_queued", "gauge", "Jobs that wait for others.");
    page.sample("jobs_queued", &[], queued as f64);

    let (plans, broken) = server.config.plans().unwrap_or_default();
    page.family("plans_broken", "gauge", "Plan files with mistakes.");
    page.sample("plans_broken", &[], broken.len() as f64);
    let outlooks = server.outlooks.lock().unwrap().clone();
    page.family(
        "plan_next_run_timestamp_seconds",
        "gauge",
        "When the plan is due. This is in the past while it waits.",
    );
    for plan in &plans {
        let name = &plan.plan.name;
        if let Some(next) = outlooks.get(name).and_then(|it| it.next.as_ref()) {
            let labels = [("plan", &**name)];
            page.sample(
                "plan_next_run_timestamp_seconds",
                &labels,
                seconds(next.timestamp()),
            );
        }
    }
    page.family(
        "plan_rpo_seconds",
        "gauge",
        "How old the last good backup may get.",
    );
    for plan in &plans {
        if let Some(rpo) = plan.rpo {
            let labels = [("plan", &*plan.plan.name)];
            page.sample("plan_rpo_seconds", &labels, rpo.as_secs_f64());
        }
    }
    page.family(
        "backup_overdue",
        "gauge",
        "Whether the last good backup is older than the plan allows: 1, or 0.",
    );
    for plan in &plans {
        let name = &*plan.plan.name;
        let late = outlooks.get(name).map(|it| &*it.overdue).unwrap_or(&[]);
        for repository in plan.repositories() {
            let late = late.iter().any(|it| it == repository);
            let labels = [("plan", name), ("repository", repository)];
            page.sample("backup_overdue", &labels, f64::from(u8::from(late)));
        }
    }

    jobs(
        &mut page,
        &server.metrics,
        &plans.iter().map(|it| &*it.plan.name).collect(),
    );
    repositories(&mut page, server);
    page.0
}

/// Jobs of plans that are gone say nothing any more.
fn jobs(page: &mut Page, metrics: &Metrics, plans: &BTreeSet<&str>) {
    let known = metrics.0.lock().unwrap();
    let current = |key: &Key| key.0.is_empty() || plans.contains(&*key.0);
    fn labels(key: &Key) -> [(&str, &str); 3] {
        [("plan", &key.0), ("repository", &key.1), ("kind", &key.2)]
    }
    page.family(
        "last_success_timestamp_seconds",
        "gauge",
        "When the last good job ended.",
    );
    for (key, time) in known.success.iter().filter(|(key, _)| current(key)) {
        page.sample(
            "last_success_timestamp_seconds",
            &labels(key),
            seconds(*time),
        );
    }
    for (name, help, value) in LAST {
        page.family(name, "gauge", help);
        for (key, job) in known.last.iter().filter(|(key, _)| current(key)) {
            if let Some(value) = value(job) {
                page.sample(name, &labels(key), value);
            }
        }
    }
    page.family(
        "jobs_total",
        "counter",
        "Jobs that ended since the daemon started.",
    );
    for ((key, state), count) in known.ended.iter().filter(|((key, _), _)| current(key)) {
        let [plan, repository, kind] = labels(key);
        let labels = [plan, repository, kind, ("state", state)];
        page.sample("jobs_total", &labels, *count as f64);
    }
}

fn repositories(page: &mut Page, server: &Server) {
    let names: BTreeSet<_> = server
        .config
        .repositories()
        .map(|(all, _)| all.into_iter().map(|it| it.name).collect())
        .unwrap_or_default();
    let sizes = server.store.sizes();
    type Of = (&'static str, &'static str, fn(&xb_proto::Size) -> f64);
    let all: [Of; 4] = [
        ("repository_snapshots", "Snapshots.", |it| {
            it.snapshots as f64
        }),
        (
            "repository_restore_bytes",
            "The files of all snapshots.",
            |it| it.restore_bytes as f64,
        ),
        (
            "repository_content_bytes",
            "Their content without what is there twice.",
            |it| it.content_bytes as f64,
        ),
        (
            "repository_stored_bytes",
            "What the repository takes up.",
            |it| it.stored_bytes as f64,
        ),
    ];
    for (name, help, value) in all {
        page.family(name, "gauge", help);
        for (repository, size) in sizes.iter().filter(|(name, _)| names.contains(*name)) {
            page.sample(name, &[("repository", repository)], value(size));
        }
    }
}

/// Answer one request after the other, each within its time.
pub fn listen(address: SocketAddr, server: Arc<Server>) {
    let listener = match TcpListener::bind(address) {
        Ok(listener) => listener,
        // Backups are more important than what is said about them.
        Err(error) => {
            log(
                Level::Error,
                format!("there are no metrics, because {address} cannot be used: {error}"),
            );
            return;
        }
    };
    let address = listener.local_addr().unwrap_or(address);
    log(
        Level::Info,
        format!("metrics are at http://{address}/metrics"),
    );
    if !address.ip().is_loopback() {
        log(
            Level::Warning,
            "other computers can read the metrics, which have the names of plans and repositories",
        );
    }
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => drop(answer(stream, || page(&server))),
                // Such as too many open files, which pass.
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    });
}

fn answer(mut stream: TcpStream, page: impl FnOnce() -> String) -> io::Result<()> {
    let start = Instant::now();
    let mut request = Vec::new();
    let mut buffer = [0; 1024];
    while !request.windows(4).any(|it| it == b"\r\n\r\n") {
        let left = PATIENCE.checked_sub(start.elapsed());
        let left = left.filter(|left| !left.is_zero() && request.len() < REQUEST);
        stream.set_read_timeout(Some(left.ok_or(io::ErrorKind::TimedOut)?))?;
        match stream.read(&mut buffer)? {
            0 => return Ok(()),
            count => request.extend_from_slice(&buffer[..count]),
        }
    }
    let line = request.split(|&byte| byte == b'\r').next().unwrap_or(&[]);
    let line = String::from_utf8_lossy(line);
    let mut words = line.split(' ');
    let (method, path) = (words.next(), words.next().unwrap_or_default());
    let path = path.split('?').next();
    let (status, body) = match (method, path) {
        (Some("GET" | "HEAD"), Some("/metrics")) => ("200 OK", page()),
        (Some("GET" | "HEAD"), _) => ("404 Not Found", "The metrics are at /metrics\n".into()),
        _ => ("405 Method Not Allowed", String::new()),
    };
    stream.set_write_timeout(Some(PATIENCE))?;
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; version=0.0.4; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    if method != Some("HEAD") {
        stream.write_all(body.as_bytes())?;
    }
    stream.flush()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use xb_proto::{Drilled, Progress};

    pub fn job(kind: &str, state: State) -> Job {
        Job {
            id: 1,
            kind: kind.into(),
            repository: "nas".into(),
            plan: Some("home".into()),
            scheduled: true,
            state,
            started: "2026-12-25T10:00:00Z".into(),
            finished: Some("2026-12-25T10:01:30Z".into()),
            progress: Progress {
                entries: 7,
                read: 1000,
                ..Progress::default()
            },
            snapshot: None,
            error: None,
            warnings: 0,
            failed: 0,
            drill: None,
        }
    }

    #[test]
    fn a_failure_does_not_hide_the_last_success() {
        let metrics = Metrics::new(&[job("backup", State::Succeeded)]);
        let mut failed = job("backup", State::Failed);
        failed.finished = Some("2026-12-25T11:00:00Z".into());
        metrics.ended(&failed);
        metrics.ended(&Job {
            drill: Some(Drilled {
                millis: 2500,
                ..Drilled::default()
            }),
            ..job("drill", State::Succeeded)
        });
        metrics.ended(&Job {
            plan: Some("gone".into()),
            ..failed
        });
        let mut page = Page::default();
        jobs(&mut page, &metrics, &BTreeSet::from(["home"]));
        let labels = r#"{plan="home",repository="nas",kind="backup""#;
        for line in [
            format!("xxbackup_last_success_timestamp_seconds{labels}}} 1798192890"),
            format!("xxbackup_last_job_ok{labels}}} 0"),
            format!("xxbackup_last_job_read_bytes{labels}}} 1000"),
            format!("xxbackup_jobs_total{labels},state=\"failed\"}} 1"),
            r#"xxbackup_drill_restore_seconds{plan="home",repository="nas",kind="drill"} 2.5"#
                .into(),
        ] {
            assert!(page.0.lines().any(|it| it == line), "{line}\n{}", page.0);
        }
        assert!(!page.0.contains("gone"));
        assert!(!page.0.contains("estimate_seconds{"));
    }

    #[test]
    fn labels_are_escaped() {
        let mut page = Page::default();
        page.sample("x", &[("a", "b\"\\\nc")], 0.5);
        assert_eq!(page.0, "xxbackup_x{a=\"b\\\"\\\\\\nc\"} 0.5\n");
    }

    #[test]
    fn only_a_request_for_the_metrics_gets_them() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        for (request, status, body) in [
            ("GET /metrics HTTP/1.1\r\nHost: x\r\n\r\n", "200", "page"),
            ("GET /metrics?x HTTP/1.1\r\n\r\n", "200", "page"),
            ("HEAD /metrics HTTP/1.1\r\n\r\n", "200", ""),
            (
                "GET / HTTP/1.1\r\n\r\n",
                "404",
                "The metrics are at /metrics\n",
            ),
            ("POST /metrics HTTP/1.1\r\n\r\n", "405", ""),
        ] {
            let mut client = TcpStream::connect(address).unwrap();
            client.write_all(request.as_bytes()).unwrap();
            answer(listener.accept().unwrap().0, || "page".into()).unwrap();
            let mut text = String::new();
            client.read_to_string(&mut text).unwrap();
            assert!(text.starts_with(&format!("HTTP/1.1 {status} ")), "{text}");
            assert_eq!(text.split_once("\r\n\r\n").unwrap().1, body);
        }
        // One that never ends.
        let mut client = TcpStream::connect(address).unwrap();
        client.write_all(&[b'x'; REQUEST]).unwrap();
        assert!(answer(listener.accept().unwrap().0, String::new).is_err());
    }
}
