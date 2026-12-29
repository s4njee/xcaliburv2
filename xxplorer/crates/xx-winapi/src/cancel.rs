//! End a file operation that another thread waits for.

use std::os::windows::io::AsRawHandle;
use std::thread::JoinHandle;

use windows_sys::Win32::System::IO::CancelSynchronousIo;

/// The operation `thread` is waiting for fails with `ERROR_OPERATION_ABORTED`. One that it starts
/// later goes on as usual.
pub fn blocked_io<T>(thread: &JoinHandle<T>) {
    // SAFETY: the handle is open for as long as `thread` is borrowed. Without a waiting operation
    // Windows only says so.
    unsafe { CancelSynchronousIo(thread.as_raw_handle()) };
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::thread;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::ERROR_OPERATION_ABORTED;

    use super::blocked_io;

    #[test]
    fn cancel_ends_a_blocked_read_and_the_next_read_succeeds() {
        let (mut reader, mut writer) = std::io::pipe().unwrap();
        let (report, result) = mpsc::channel();
        let (resume, proceed) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut byte = [0];
            report.send(reader.read(&mut byte)).unwrap();
            if proceed.recv().is_ok() {
                reader.read_exact(&mut byte)?;
            }
            Ok::<_, std::io::Error>(byte[0])
        });

        // The worker may not have entered ReadFile at the first cancellation request.
        let deadline = Instant::now() + Duration::from_secs(5);
        let first_read = loop {
            blocked_io(&worker);
            match result.recv_timeout(Duration::from_millis(10)) {
                Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => continue,
                received => break received,
            }
        };
        let cancelled = matches!(first_read, Ok(Err(ref error))
            if error.raw_os_error() == Some(ERROR_OPERATION_ABORTED as i32));
        if cancelled {
            writer.write_all(b"x").unwrap();
            resume.send(()).unwrap();
        }
        // Closing the pipe and the channel also releases the worker if cancellation failed.
        drop(writer);
        drop(resume);
        let second_read = worker.join().unwrap();
        assert!(
            cancelled,
            "expected ERROR_OPERATION_ABORTED, got {first_read:?}"
        );
        assert_eq!(second_read.unwrap(), b'x');
    }
}
