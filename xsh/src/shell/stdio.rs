//! Standard input and output on the client's own thread.
//!
//! A pipe is often shared with other programs, so it must not become non-blocking for all of them.
//! Linux can instead give up one read or write that would have to wait. Where that is not possible,
//! as with terminals, named pipes, some file systems and other systems, a thread waits.

use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::os::fd::AsFd;

use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use tokio::io::unix::AsyncFd;
use tokio::sync::mpsc;

/// A file that is read and written without waiting in the system call.
pub(super) struct Quick {
    file: File,
    /// Tells when to try again. The system has no such thing for ordinary files.
    ready: Option<AsyncFd<File>>,
}

/// The file needs a thread.
pub(super) struct Slow;

impl Quick {
    /// Must be called on the runtime.
    pub fn new(file: &impl AsFd) -> io::Result<Self> {
        let file = File::from(file.as_fd().try_clone_to_owned()?);
        // SAFETY: the File keeps this one descriptor open until the AsyncFd drops it.
        let ready = unsafe { AsyncFd::register(file.try_clone()?) }.ok();
        Ok(Self { file, ready })
    }

    /// Write all of it. `done` says how much was written, also if this fails.
    pub async fn write(&self, data: &[u8], done: &mut usize) -> Result<io::Result<()>, Slow> {
        while *done < data.len() {
            let result = match &self.ready {
                Some(ready) => {
                    let Ok(mut ready) = ready.writable().await else {
                        return Err(Slow);
                    };
                    match ready.try_io(|_| now::write(&self.file, &data[*done..])) {
                        Ok(result) => result,
                        Err(_) => continue,
                    }
                }
                None => now::write(&self.file, &data[*done..]),
            };
            match result {
                Ok(0) => return Ok(Err(io::ErrorKind::WriteZero.into())),
                Ok(count) => *done += count,
                Err(error) => match error.kind() {
                    io::ErrorKind::Interrupted => {}
                    io::ErrorKind::WouldBlock | io::ErrorKind::Unsupported => return Err(Slow),
                    _ => return Ok(Err(error)),
                },
            }
        }
        Ok(Ok(()))
    }

    /// Append some data, or none at the end. Nothing is lost if this wait is given up.
    pub async fn read(&self, buffer: &mut Vec<u8>) -> Result<io::Result<()>, Slow> {
        loop {
            let result = match &self.ready {
                Some(ready) => {
                    let Ok(mut ready) = ready.readable().await else {
                        return Err(Slow);
                    };
                    match ready.try_io(|_| now::read(&self.file, buffer)) {
                        Ok(result) => result,
                        Err(_) => continue,
                    }
                }
                None => now::read(&self.file, buffer),
            };
            match result {
                Ok(()) => return Ok(Ok(())),
                Err(error) => match error.kind() {
                    io::ErrorKind::Interrupted => {}
                    io::ErrorKind::WouldBlock | io::ErrorKind::Unsupported => return Err(Slow),
                    _ => return Ok(Err(error)),
                },
            }
        }
    }
}

/// System calls that fail instead of waiting, with `WouldBlock`, or with `Unsupported` where the
/// system cannot promise that.
#[cfg(target_os = "linux")]
mod now {
    use std::os::fd::AsRawFd;

    use super::*;

    /// Where the file is, rather than at a position.
    const HERE: libc::off_t = -1;

    fn result(count: libc::ssize_t) -> io::Result<usize> {
        usize::try_from(count).map_err(|_| io::Error::last_os_error())
    }

    pub fn write(file: &File, data: &[u8]) -> io::Result<usize> {
        let piece = libc::iovec {
            iov_base: data.as_ptr().cast_mut().cast(),
            iov_len: data.len(),
        };
        // SAFETY: the kernel only reads from `data`, which outlives the call.
        result(unsafe { libc::pwritev2(file.as_raw_fd(), &piece, 1, HERE, libc::RWF_NOWAIT) })
    }

    /// Append to `buffer` as much as fits in its capacity.
    pub fn read(file: &File, buffer: &mut Vec<u8>) -> io::Result<()> {
        let space = buffer.spare_capacity_mut();
        let piece = libc::iovec {
            iov_base: space.as_mut_ptr().cast(),
            iov_len: space.len(),
        };
        // SAFETY: the kernel writes at most `iov_len` bytes into the spare capacity, and says how
        // many of them it set.
        unsafe {
            let count = result(libc::preadv2(
                file.as_raw_fd(),
                &piece,
                1,
                HERE,
                libc::RWF_NOWAIT,
            ))?;
            buffer.set_len(buffer.len() + count);
        }
        Ok(())
    }
}

#[cfg(not(target_os = "linux"))]
mod now {
    use super::*;

    pub fn write(_: &File, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn read(_: &File, _: &mut Vec<u8>) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// Write all of it, waiting as needed. Standard output may be shared with a program that made it
/// non-blocking.
pub(super) fn write_all(output: &mut File, mut data: &[u8]) -> io::Result<()> {
    while !data.is_empty() {
        match output.write(data) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(count) => data = &data[count..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                wait_for(output, PollFlags::POLLOUT)?;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn wait_for(file: &File, events: PollFlags) -> io::Result<()> {
    let mut files = [PollFd::new(file.as_fd(), events)];
    poll(&mut files, PollTimeout::NONE)?;
    Ok(())
}

/// Standard input. An empty chunk is its end.
pub(super) enum Input {
    /// With a buffer to use again.
    Quick(Quick, Vec<u8>, usize),
    Thread(mpsc::Receiver<Vec<u8>>),
}

impl Input {
    /// Chunks of at most this size.
    pub fn new(size: usize) -> io::Result<Self> {
        Ok(if io::stdin().is_terminal() {
            Self::Thread(read_in_thread(size)?)
        } else {
            Self::Quick(Quick::new(&io::stdin())?, Vec::new(), size)
        })
    }

    /// Nothing is lost if this wait is given up.
    pub async fn next(&mut self) -> Option<Vec<u8>> {
        loop {
            match self {
                Self::Quick(quick, buffer, size) => {
                    buffer.reserve_exact(*size);
                    match quick.read(buffer).await {
                        // As at its end, if it cannot be read.
                        Ok(_) => return Some(std::mem::take(buffer)),
                        Err(Slow) => *self = Self::Thread(read_in_thread(*size).ok()?),
                    }
                }
                Self::Thread(chunks) => return chunks.recv().await,
            }
        }
    }

    /// Use this chunk's memory for the next one.
    pub fn give_back(&mut self, mut chunk: Vec<u8>) {
        if let Self::Quick(_, buffer, _) = self {
            chunk.clear();
            *buffer = chunk;
        }
    }
}

fn read_in_thread(size: usize) -> io::Result<mpsc::Receiver<Vec<u8>>> {
    let mut input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let (sender, receiver) = mpsc::channel(4);
    std::thread::spawn(move || {
        let mut buffer = vec![0; size];
        loop {
            let count = match input.read(&mut buffer) {
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if wait_for(&input, PollFlags::POLLIN).is_err() {
                        return;
                    }
                    continue;
                }
                Err(_) => 0,
            };
            if sender.blocking_send(buffer[..count].to_vec()).is_err() || count == 0 {
                return;
            }
        }
    });
    Ok(receiver)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::time::Duration;

    use nix::fcntl::{FcntlArg, OFlag, fcntl};
    use tokio::time::timeout;

    use super::*;

    fn pipe() -> (File, File) {
        let (reader, writer) = nix::unistd::pipe().unwrap();
        (File::from(reader), File::from(writer))
    }

    fn blocks(file: &File) -> bool {
        let flags = OFlag::from_bits_retain(fcntl(file, FcntlArg::F_GETFL).unwrap());
        !flags.contains(OFlag::O_NONBLOCK)
    }

    #[tokio::test]
    async fn a_pipe_is_written_and_read_on_one_thread_and_stays_as_it_was() {
        let (reader, writer) = pipe();
        let (input, output) = (Quick::new(&reader).unwrap(), Quick::new(&writer).unwrap());
        assert!(
            timeout(
                Duration::from_millis(20),
                input.read(&mut Vec::with_capacity(9))
            )
            .await
            .is_err()
        );
        let data: Vec<u8> = (0..3_000_001u32).map(|n| ((n * 31) >> 3) as u8).collect();
        let writing = async {
            let mut done = 0;
            assert!(matches!(output.write(&data, &mut done).await, Ok(Ok(()))));
            assert_eq!(done, data.len());
        };
        let reading = async {
            let mut all = Vec::new();
            while all.len() < data.len() {
                let mut part = Vec::with_capacity(70_001);
                assert!(matches!(input.read(&mut part).await, Ok(Ok(()))));
                assert!(!part.is_empty());
                all.extend(part);
            }
            assert!(all == data);
        };
        tokio::join!(writing, reading);
        assert!(blocks(&reader) && blocks(&writer));

        drop((writer, output));
        let mut end = Vec::with_capacity(9);
        assert!(matches!(input.read(&mut end).await, Ok(Ok(()))));
        assert!(end.is_empty());
    }

    #[tokio::test]
    async fn a_closed_pipe_is_an_error_also_while_waiting() {
        let (reader, writer) = pipe();
        let output = Quick::new(&writer).unwrap();
        let mut done = 0;
        let data = vec![0; 1 << 20];
        let (result, ()) = tokio::join!(output.write(&data, &mut done), async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            drop(reader);
        });
        let Ok(Err(error)) = result else {
            panic!("the write must fail");
        };
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert!(done > 0 && done < data.len());
    }

    #[tokio::test]
    async fn what_cannot_be_left_undone_goes_to_a_thread() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("fifo");
        nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRWXU).unwrap();
        let fifo = File::options().read(true).write(true).open(path).unwrap();
        let quick = Quick::new(&fifo).unwrap();
        let mut done = 0;
        assert!(quick.write(b"data", &mut done).await.is_err());
        assert_eq!(done, 0);
    }
}
