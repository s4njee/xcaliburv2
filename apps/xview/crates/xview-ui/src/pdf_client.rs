//! Serial requests to the document worker, with cancellable reads and a per-request deadline.
use std::{
    fs::File,
    io::{self, BufReader, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{ChildStdout, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use image::RgbaImage;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use xview_core::pdf::{MAX_TILE_EDGE, REPLY_LIMIT, Reply, Request, read_message, write_message};

pub struct Response {
    pub reply: Reply,
    pub image: Option<RgbaImage>,
    pub file: Option<File>,
}

type Completion = async_channel::Sender<io::Result<Response>>;

pub struct PdfClient {
    tx: mpsc::Sender<(Request, Completion)>,
    stopped: Arc<AtomicBool>,
}

impl Drop for PdfClient {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
    }
}

impl PdfClient {
    pub fn new(source: &Path) -> io::Result<Self> {
        let library = library_path()?;
        let is_word = xview_core::document::DocumentKind::from_path(source)
            .and_then(xview_core::document::DocumentKind::word_suffix)
            .is_some();
        let mut process = Command::new("/proc/self/exe")
            .arg("--pdf-worker")
            .arg(std::process::id().to_string())
            .arg(library)
            .arg(source)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut output = process.stdin.take().expect("piped worker stdin");
        let input = process.stdout.take().expect("piped worker stdout");
        let stopped = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel::<(Request, Completion)>();
        let mut input = BufReader::new(DeadlineReader {
            input,
            stopped: stopped.clone(),
            deadline: Instant::now(),
        });
        thread::spawn(move || {
            for (mut request, result) in rx {
                if input.get_ref().stopped.load(Ordering::Relaxed) {
                    break;
                }
                let seconds = if (is_word && matches!(request, Request::Open { .. }))
                    || matches!(
                        request,
                        Request::Print(_)
                            | Request::PrintImage { .. }
                            | Request::Annotate(_)
                            | Request::Organize { .. }
                    ) {
                    30
                } else {
                    12
                };
                input.get_mut().deadline = Instant::now() + Duration::from_secs(seconds);
                let response = exchange(&mut output, &mut input, &mut request).map_err(|error| {
                    if is_word
                        && matches!(request, Request::Open { .. })
                        && error.kind() == io::ErrorKind::TimedOut
                    {
                        io::Error::new(io::ErrorKind::TimedOut, "Word conversion timed out")
                    } else {
                        error
                    }
                });
                let stop = response.is_err();
                let _ = result.send_blocking(response);
                if stop {
                    break;
                }
            }
            drop(output);
            let _ = process.kill();
            let _ = process.wait();
        });
        Ok(Self { tx, stopped })
    }

    /// Queue immediately without retaining a reference to the client in the UI task.
    pub fn request(&self, request: Request) -> async_channel::Receiver<io::Result<Response>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.tx.send((request, tx));
        rx
    }
}

pub fn library_path() -> io::Result<PathBuf> {
    if let Some(path) = std::env::var_os("XVIEW_PDFIUM") {
        let path = std::path::absolute(path)?;
        if path.is_file() {
            return Ok(path);
        }
    }
    let exe = std::env::current_exe()?;
    let local = exe.parent().unwrap_or_else(|| Path::new("."));
    let bundled = local.join("../lib/xview/libpdfium.so");
    if bundled.is_file() {
        return Ok(bundled);
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "PDF renderer missing. Install xview with its PDFium library.",
    ))
}

fn disconnected() -> io::Error {
    io::Error::other("PDF worker stopped")
}

fn exchange(
    output: &mut impl Write,
    input: &mut impl Read,
    request: &mut Request,
) -> io::Result<Response> {
    let write = write_message(output, request);
    if let Request::Open {
        password: Some(password),
    } = request
    {
        use zeroize::Zeroize;
        password.zeroize();
    }
    write?;
    output.flush()?;
    let reply = read_message(input, REPLY_LIMIT)?.ok_or_else(disconnected)?;
    let image = if let Reply::Bitmap { width, height } = &reply {
        xview_core::check_dimensions(*width, *height, MAX_TILE_EDGE)?;
        let mut raw = vec![0; *width as usize * *height as usize * 4];
        input.read_exact(&mut raw)?;
        Some(RgbaImage::from_raw(*width, *height, raw).ok_or_else(disconnected)?)
    } else {
        None
    };
    let file = if let Reply::File { bytes } = &reply {
        if *bytes == 0 || *bytes > xview_core::print::MAX_OUTPUT_BYTES {
            return Err(io::Error::other(
                "The PDF worker returned an invalid file size",
            ));
        }
        let mut file = tempfile::tempfile()?;
        if io::copy(&mut input.take(*bytes), &mut file)? != *bytes {
            return Err(disconnected());
        }
        file.rewind()?;
        Some(file)
    } else {
        None
    };
    Ok(Response { reply, image, file })
}

struct DeadlineReader {
    input: ChildStdout,
    stopped: Arc<AtomicBool>,
    deadline: Instant,
}

impl Read for DeadlineReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let interval = Timespec {
            tv_sec: 0,
            tv_nsec: 25_000_000,
        };
        loop {
            if self.stopped.load(Ordering::Relaxed) {
                return Err(io::Error::other("PDF worker cancelled"));
            }
            if Instant::now() >= self.deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "PDF worker timed out",
                ));
            }
            let mut fds = [PollFd::new(&self.input, PollFlags::IN)];
            match poll(&mut fds, Some(&interval)) {
                Ok(0) | Err(rustix::io::Errno::INTR) => continue,
                Ok(_) => return self.input.read(buffer),
                Err(error) => return Err(error.into()),
            }
        }
    }
}
