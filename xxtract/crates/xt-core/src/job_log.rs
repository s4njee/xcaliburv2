//! Full job logs stream to disk independently of the bounded progress view.

use crate::{
    job_history::JobHistory,
    jobs::{LogLine, LogTag},
};
use std::{
    fs::{self, OpenOptions},
    io::{self, BufWriter, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use xc_core::job::{JobResult, Request};

pub struct Recorder {
    history: Option<Sender<(Arc<Request>, Arc<JobResult>)>>,
    done: Receiver<io::Result<()>>,
}

impl Recorder {
    pub fn finish(&mut self, request: Arc<Request>, result: Arc<JobResult>) {
        if let Some(history) = self.history.take() {
            let _ = history.send((request, result));
        }
    }

    pub fn poll(&self) -> Option<io::Result<()>> {
        match self.done.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(io::Error::other("job writer stopped"))),
        }
    }
}

pub fn record(directory: &Path, job: u64) -> (PathBuf, Sender<LogLine>, Recorder) {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = directory.join(format!("{timestamp}-{}-{job}.log", std::process::id()));
    let target = path.clone();
    let (sender, receiver) = mpsc::channel::<LogLine>();
    let (history, completed) = mpsc::channel::<(Arc<Request>, Arc<JobResult>)>();
    let (notify, done) = mpsc::channel();
    std::thread::spawn(move || {
        let write = || -> io::Result<()> {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&target)?;
            let mut file = BufWriter::new(file);
            for line in receiver {
                let tag = match line.tag {
                    LogTag::Ok => "ok",
                    LogTag::Error => "error",
                    LogTag::Warn => "warn",
                    LogTag::Skip => "skip",
                    LogTag::Info => "info",
                    LogTag::Volume => "volume",
                };
                writeln!(file, "{tag}\t{}", line.text)?;
            }
            file.flush()
        };
        let log_result = write();
        // Still save the result if logging failed. A file error is reported
        // separately and doesn't change the actual extraction outcome.
        let history_result = match completed.recv() {
            Ok((request, result)) => {
                JobHistory::write(&target.with_extension("json"), &request, &result)
            }
            Err(_) => Ok(()),
        };
        let _ = notify.send(history_result.and(log_result));
    });
    (
        path,
        sender,
        Recorder {
            history: Some(history),
            done,
        },
    )
}

#[cfg(test)]
#[test]
fn records_more_than_the_progress_ring_capacity() {
    use std::time::{Duration, Instant};

    let tmp = tempfile::tempdir().unwrap();
    let (path, output, _recorder) = record(tmp.path(), 1);
    let count = crate::job_view::LOG_CAPACITY + 100;
    let last = format!("info\tline {}\n", count - 1);
    for i in 0..count {
        output
            .send(LogLine {
                tag: LogTag::Info,
                text: format!("line {i}"),
            })
            .unwrap();
    }
    drop(output);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Ok(text) = fs::read_to_string(&path)
            && text.ends_with(&last)
        {
            assert_eq!(text.lines().count(), count);
            assert!(text.starts_with("info\tline 0\n"));
            break;
        }
        assert!(Instant::now() < deadline, "log worker did not flush");
        std::thread::sleep(Duration::from_millis(4));
    }
}

#[cfg(test)]
#[test]
fn finished_extraction_flushes_log_and_saves_history() {
    use std::time::{Duration, Instant};
    use xc_core::{
        job::{Engine, Extract, Status},
        questions::OnConflict,
    };

    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source.tar");
    let mut tar = tar::Builder::new(fs::File::create(&source).unwrap());
    let mut header = tar::Header::new_gnu();
    header.set_size(3);
    header.set_mode(0o644);
    header.set_entry_type(tar::EntryType::Regular);
    tar.append_data(&mut header, "member", &b"123"[..]).unwrap();
    tar.finish().unwrap();
    let request = Arc::new(Request::Extract(Extract {
        archive: source,
        destination: tmp.path().join("extracted"),
        conflicts: OnConflict::Ask,
        strip_components: 0,
        members: Vec::new(),
        keep_going: true,
        limits: Default::default(),
    }));
    let jobs = tmp.path().join("jobs");
    let (path, log, mut recorder) = record(&jobs, 1);
    let mut view = crate::jobs::JobView::new(Instant::now());
    view.record_log(log);
    let result = Engine::default().start((*request).clone()).unwrap().wait();
    assert_eq!(result.status, Status::Succeeded, "{:?}", result.error);
    view.apply(
        [crate::jobs::JobUpdate::Finished(Box::new(result))],
        Instant::now(),
    );
    assert!(!path.with_extension("json").exists());
    recorder.finish(request.clone(), view.result.unwrap());
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(saved) = recorder.poll() {
            saved.unwrap();
            break;
        }
        assert!(
            Instant::now() < deadline,
            "extraction records did not flush"
        );
        std::thread::sleep(Duration::from_millis(4));
    }
    let history = JobHistory::read(&path.with_extension("json")).unwrap();
    assert_eq!(history.request, *request);
    assert_eq!(history.result.status, Status::Succeeded);
    assert_eq!(history.result.entries, 1);
    assert_eq!(fs::read_to_string(path).unwrap(), "ok\tComplete\n");
}
