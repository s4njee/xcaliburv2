use std::{
    io::{self, Read, Seek},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use image::RgbaImage;
use xview_core::{Overview, image_edit::ImageEdit};

pub enum Update {
    Overview(Overview),
    Finished(Result<RgbaImage, String>),
}

pub struct Job {
    pub path: PathBuf,
    pub edit: ImageEdit,
    /// The page or frame to decode.
    pub view: u32,
    pub cancelled: Arc<AtomicBool>,
    pub result: async_channel::Sender<Update>,
}

pub fn start(exe: PathBuf) -> io::Result<mpsc::Sender<Job>> {
    let (sender, receiver) = mpsc::channel::<Job>();
    thread::Builder::new()
        .name("xview-loader".into())
        .spawn(move || {
            for job in receiver {
                if !job.cancelled.load(Ordering::Relaxed) {
                    let result = decode(&exe, &job).map_err(|error| error.to_string());
                    let _ = job.result.send_blocking(Update::Finished(result));
                }
            }
        })?;
    Ok(sender)
}

/// Enough for a large RAW photo on a slow computer. The worker has its own limit on CPU time.
const TIME_LIMIT: Duration = Duration::from_secs(30);

fn decode(exe: &PathBuf, job: &Job) -> io::Result<RgbaImage> {
    let mut errors = tempfile::tempfile()?;
    let mut child = Command::new(exe)
        .arg("--image-worker")
        .arg(std::process::id().to_string())
        .arg(job.edit.rotation.to_string())
        .arg(&job.path)
        .args(job.edit.crop.map(|part| part.to_string()))
        .arg(job.view.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(errors.try_clone()?)
        .spawn()?;
    let mut output = io::BufReader::new(child.stdout.take().expect("piped image worker"));
    let updates = job.result.clone();
    let read = thread::spawn(move || {
        let overview = Overview::read(&mut output)?;
        let dimensions = overview.dimensions;
        updates
            .send_blocking(Update::Overview(overview))
            .map_err(io::Error::other)?;
        Overview::read_detail(output, dimensions)
    });
    let deadline = Instant::now() + TIME_LIMIT;
    let status = loop {
        let stop = if job.cancelled.load(Ordering::Relaxed) {
            Some("Cancelled")
        } else if Instant::now() >= deadline {
            Some("Image decode timed out")
        } else {
            None
        };
        if let Some(message) = stop {
            let _ = child.kill();
            let _ = child.wait();
            let _ = read.join();
            return Err(io::Error::other(message));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = read.join();
                return Err(error);
            }
        }
    };
    let image = read
        .join()
        .map_err(|_| io::Error::other("Image loader stopped"))?;
    if !status.success() {
        errors.rewind()?;
        let mut bytes = Vec::new();
        errors.take(4096).read_to_end(&mut bytes)?;
        let detail = String::from_utf8_lossy(&bytes);
        let detail = detail.trim();
        return Err(io::Error::other(if detail.is_empty() {
            format!("Image worker stopped ({status})")
        } else {
            detail.to_owned()
        }));
    }
    image
}
