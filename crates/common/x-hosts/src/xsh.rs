//! Read bounded NDJSON from the installed xsh client, or from another program.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[cfg(unix)]
use nix::{sys::signal, unistd::Pid};
use serde::de::DeserializeOwned;

type Latest<T> = Arc<Mutex<Option<Result<T, String>>>>;

/// Maximum JSON payload of one host sample, excluding its newline.
pub const MAX_SAMPLE: u64 = 1 << 20;

/// Own the subprocess and retain the most recent frame for the consumer.
pub struct JsonStream<T> {
    child: Child,
    reader: Option<JoinHandle<()>>,
    latest: Latest<T>,
    stderr: File,
    started: Instant,
    stop_deadline: Option<Instant>,
}

impl<T: DeserializeOwned + Send + 'static> JsonStream<T> {
    pub fn start(args: &[&str], max_frame: u64) -> io::Result<Self> {
        let mut command = Command::new("xsh");
        command.args(args).stdin(Stdio::null());
        Self::spawn(
            command,
            max_frame,
            |line| {
                serde_json::from_slice(line).map_err(|error| format!("invalid xsh output: {error}"))
            },
            || {},
        )
    }
}

impl<T: Send + 'static> JsonStream<T> {
    /// Run `command`, whose stdin is the caller's to set, and `decode` every line it prints.
    /// `notify` is called after each frame, and once more when the output ends.
    pub fn spawn(
        mut command: Command,
        max_frame: u64,
        mut decode: impl FnMut(&[u8]) -> Result<T, String> + Send + 'static,
        notify: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let stderr = tempfile::tempfile()?;
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::from(stderr.try_clone()?))
            .spawn()?;
        let stdout = child.stdout.take().expect("stdout is piped");
        let latest = Latest::default();
        let output = latest.clone();
        let worker = thread::Builder::new()
            .name("xsh-json".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = Vec::new();
                loop {
                    line.clear();
                    let frame = match (&mut reader)
                        .take(max_frame.saturating_add(2))
                        .read_until(b'\n', &mut line)
                    {
                        Ok(0) => break,
                        Ok(n) if (n - 1) as u64 <= max_frame && line.last() == Some(&b'\n') => {
                            decode(&line)
                        }
                        Ok(_) => Err("oversized or incomplete output".into()),
                        Err(error) => Err(error.to_string()),
                    };
                    let failed = frame.is_err();
                    *output.lock().unwrap() = Some(frame);
                    notify();
                    if failed {
                        break;
                    }
                }
                notify();
            });
        let reader = match worker {
            Ok(reader) => reader,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        Ok(Self {
            child,
            reader: Some(reader),
            latest,
            stderr,
            started: Instant::now(),
            stop_deadline: None,
        })
    }

    pub fn take(&self) -> Option<Result<T, String>> {
        self.latest.lock().unwrap().take()
    }

    pub fn ended(&mut self) -> Option<Result<(), String>> {
        let status = match self.child.try_wait() {
            Ok(None) => return None,
            Err(error) => return Some(Err(error.to_string())),
            Ok(Some(status)) => status,
        };
        if let Some(reader) = self.reader.take()
            && reader.join().is_err()
        {
            return Some(Err("reader stopped".into()));
        }
        if status.success() {
            return Some(Ok(()));
        }
        let mut message = Vec::new();
        if self.stderr.seek(SeekFrom::Start(0)).is_ok() {
            let _ = (&self.stderr).take(4096).read_to_end(&mut message);
        }
        let message = String::from_utf8_lossy(&message);
        let message = message.trim();
        Some(Err(if message.is_empty() {
            format!("ended with {status}")
        } else {
            message.to_owned()
        }))
    }
}

impl<T> JsonStream<T> {
    /// The program's stdin, if it was started with a pipe.
    pub fn stdin(&mut self) -> Option<&mut ChildStdin> {
        self.child.stdin.as_mut()
    }

    pub fn age(&self) -> Duration {
        self.started.elapsed()
    }

    pub fn request_stop(&mut self) {
        if self.stop_deadline.is_none() && matches!(self.child.try_wait(), Ok(None)) {
            #[cfg(unix)]
            {
                // The owned child has not been reaped, so its PID cannot be reused yet.
                let _ = signal::kill(Pid::from_raw(self.child.id() as i32), signal::SIGTERM);
            }
            #[cfg(windows)]
            {
                // Close piped input before the deadline. Windows has no SIGTERM for Child.
                drop(self.child.stdin.take());
            }
            self.stop_deadline = Some(Instant::now() + Duration::from_millis(500));
        }
    }

    /// After requesting a stop, callers may defer dropping until the child
    /// exits or its grace period expires.
    pub fn ready_to_drop(&mut self) -> bool {
        self.stop_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
            || !matches!(self.child.try_wait(), Ok(None))
    }
}

#[cfg(all(windows, test))]
mod tests {
    use super::*;

    #[test]
    fn stopping_a_windows_stream_closes_its_child_input() {
        let mut command = Command::new("cmd.exe");
        command
            .args(["/d", "/q", "/c", "set /p response="])
            .stdin(Stdio::piped());
        let mut stream = JsonStream::spawn(command, MAX_SAMPLE, |_| Ok(()), || {}).unwrap();
        assert!(stream.stdin().is_some());
        assert!(stream.child.try_wait().unwrap().is_none());
        stream.request_stop();
        assert!(stream.stdin().is_none());
        for _ in 0..100 {
            if stream.child.try_wait().unwrap().is_some() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("the input-driven child did not exit after EOF");
    }
}

impl<T> Drop for JsonStream<T> {
    fn drop(&mut self) {
        self.request_stop();
        while !self.ready_to_drop() {
            thread::sleep(Duration::from_millis(10));
        }
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}
