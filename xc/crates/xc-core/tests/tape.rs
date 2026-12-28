//! `stream::tape` against a tape drive in memory: `support/tape-shim.c`, which uses the system's
//! own headers, so the requests this crate sends are checked too.

use std::io::ErrorKind;
use std::path::Path;
use xc_core::stream::tape::Tape;

#[test]
fn what_is_not_a_drive_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("file");
    std::fs::write(&file, b"kept").unwrap();
    let missing = temp.path().join("missing");
    let expected = if cfg!(target_os = "linux") {
        [ErrorKind::InvalidInput, ErrorKind::NotFound]
    } else {
        [ErrorKind::Unsupported; 2]
    };
    for open in [Tape::open_read, Tape::open_write] {
        assert_eq!(open(&file).unwrap_err().kind(), expected[0]);
        assert_eq!(open(temp.path()).unwrap_err().kind(), expected[0]);
        assert_eq!(
            open(Path::new("/dev/null")).unwrap_err().kind(),
            expected[0]
        );
        assert_eq!(open(&missing).unwrap_err().kind(), expected[1]);
    }
    assert_eq!(std::fs::read(&file).unwrap(), b"kept");
    assert!(!missing.exists());
}

#[cfg(target_os = "linux")]
mod with_a_drive {
    use super::*;
    use std::io::{self, Read, Write};
    use std::process::Command;
    use xc_core::cancel::{self, CancelToken};
    use xc_core::stream::tape::LastRecord;

    /// Run an ignored test of this file in a child process that has the drive.
    fn in_child(test: &str, settings: &[(&str, &str)]) {
        let temp = tempfile::tempdir().unwrap();
        let shim = temp.path().join("tape.so");
        let source = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/tape-shim.c");
        let built = Command::new("cc")
            .args(["-shared", "-fPIC", "-O2", "-Wall", "-Werror", "-o"])
            .arg(&shim)
            .arg(source)
            .status()
            .unwrap();
        assert!(built.success());
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "--test-threads=1"])
            .arg(format!("with_a_drive::{test}"))
            .env("LD_PRELOAD", &shim)
            .envs(settings.iter().copied())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && text.contains("1 passed"),
            "{text}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn drive() -> Tape {
        Tape::open_write(Path::new("/dev/null")).unwrap()
    }

    fn write(tape: &mut Tape, data: &[u8], record: usize, last: LastRecord) -> io::Result<u64> {
        let mut writer = tape.writer(record)?;
        writer.write_all(data)?;
        writer.finish(last)
    }

    fn read(tape: &mut Tape, record: usize) -> io::Result<Vec<u8>> {
        let mut data = Vec::new();
        tape.reader(record)?.read_to_end(&mut data)?;
        Ok(data)
    }

    #[test]
    fn files_are_written_and_read_back() {
        in_child("child_files", &[]);
    }

    #[test]
    #[ignore = "run by files_are_written_and_read_back"]
    fn child_files() {
        let first: Vec<u8> = (0..10_000).map(|index| (index % 251) as u8).collect();
        let mut tape = drive();
        assert_eq!(tape.block_size().unwrap(), None);
        assert_eq!(
            write(&mut tape, &first, 4096, LastRecord::Pad).unwrap(),
            12_288
        );
        assert_eq!(tape.file_number().unwrap(), 1);
        // No padding, and an exact number of records.
        assert_eq!(
            write(&mut tape, b"second", 4096, LastRecord::Short).unwrap(),
            6
        );
        assert_eq!(
            write(&mut tape, &[7; 8192], 4096, LastRecord::Pad).unwrap(),
            8192
        );
        tape.close().unwrap();

        // The position outlives closing. finish wrote the filemarks, and closing adds none.
        let mut tape = Tape::open_read(Path::new("/dev/null")).unwrap();
        assert_eq!(tape.file_number().unwrap(), 3);
        tape.rewind().unwrap();
        let back = read(&mut tape, 4096).unwrap();
        assert_eq!(back.len(), 12_288);
        assert_eq!(back[..first.len()], first);
        assert!(back[first.len()..].iter().all(|&byte| byte == 0));
        // Each reader stops at the filemark, and the next one goes on behind it.
        assert_eq!(read(&mut tape, 65_536).unwrap(), b"second");
        assert_eq!(read(&mut tape, 4096).unwrap(), [7; 8192]);
        tape.go_to_file(1).unwrap();
        assert_eq!(read(&mut tape, 4096).unwrap(), b"second");
        assert!(tape.go_to_file(9).is_err());

        // Small reads lose nothing of a record, and a reader stays at its filemark.
        tape.rewind().unwrap();
        let mut reader = tape.reader(4096).unwrap();
        let mut small = [0; 5];
        reader.read_exact(&mut small).unwrap();
        assert_eq!(small, first[..5]);
        let mut rest = Vec::new();
        reader.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, back[5..]);
        assert_eq!(reader.read(&mut small).unwrap(), 0);

        // Left inside a file, the drive has no file start to give.
        tape.rewind().unwrap();
        tape.reader(4096).unwrap().read_exact(&mut small).unwrap();
        assert_eq!(
            tape.file_number().unwrap_err().kind(),
            ErrorKind::NotSeekable
        );
        // A record larger than the buffer is an error, not a shorter record.
        tape.rewind().unwrap();
        let mut reader = tape.reader(1024).unwrap();
        let error = reader.read(&mut small).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
        assert!(
            error.to_string().contains("more than 1024 bytes"),
            "{error}"
        );
        assert!(reader.read(&mut small).is_err());
        tape.close().unwrap();

        // At the end nothing is replaced; elsewhere everything behind is.
        let mut tape = drive();
        tape.go_to_end().unwrap();
        assert_eq!(tape.file_number().unwrap(), 3);
        // The first record written there is inside a file, though the block number stays unknown.
        let mut writer = tape.writer(512).unwrap();
        writer.write_all(&[4; 512]).unwrap();
        drop(writer);
        assert_eq!(
            tape.file_number().unwrap_err().kind(),
            ErrorKind::NotSeekable
        );
        tape.go_to_file(3).unwrap();
        write(&mut tape, b"fourth", 512, LastRecord::Short).unwrap();
        assert_eq!(tape.file_number().unwrap(), 4);
        tape.go_to_file(3).unwrap();
        assert_eq!(read(&mut tape, 512).unwrap(), b"fourth");
        tape.go_to_file(1).unwrap();
        write(&mut tape, b"new", 512, LastRecord::Short).unwrap();
        assert!(tape.go_to_file(3).is_err());
        tape.rewind().unwrap();
        assert_eq!(read(&mut tape, 4096).unwrap(), back);
        assert_eq!(read(&mut tape, 4096).unwrap(), b"new");
    }

    #[test]
    fn a_fixed_block_size_limits_the_records() {
        in_child("child_fixed", &[("TAPE_FIXED_BLOCK", "1024")]);
    }

    #[test]
    #[ignore = "run by a_fixed_block_size_limits_the_records"]
    fn child_fixed() {
        let mut tape = drive();
        assert_eq!(tape.block_size().unwrap(), Some(1024));
        for size in [0, 512, 1025] {
            assert_eq!(
                tape.writer(size).unwrap_err().kind(),
                ErrorKind::InvalidInput
            );
            assert_eq!(
                tape.reader(size).unwrap_err().kind(),
                ErrorKind::InvalidInput
            );
        }
        let error = write(&mut tape, b"short", 2048, LastRecord::Short).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
        assert_eq!(tape.file_number().unwrap(), 0, "nothing was written");
        write(&mut tape, &[1; 3072], 2048, LastRecord::Short).unwrap();
        tape.rewind().unwrap();
        assert_eq!(read(&mut tape, 2048).unwrap(), [1; 3072]);
    }

    #[test]
    fn a_full_tape_and_a_failed_close_are_reported() {
        in_child(
            "child_errors",
            &[("TAPE_CAPACITY", "2"), ("TAPE_CLOSE_ERROR", "1")],
        );
    }

    #[test]
    #[ignore = "run by a_full_tape_and_a_failed_close_are_reported"]
    fn child_errors() {
        let mut tape = drive();
        let mut writer = tape.writer(512).unwrap();
        let error = writer.write_all(&[1; 1536]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::StorageFull);
        // It neither tries again nor ends the file as if it were whole.
        assert!(writer.write_all(b"more").is_err());
        assert!(writer.finish(LastRecord::Pad).is_err());
        assert!(tape.close().is_err());
    }

    #[test]
    fn a_cancelled_job_stops_between_records() {
        in_child("child_cancel", &[]);
    }

    #[test]
    #[ignore = "run by a_cancelled_job_stops_between_records"]
    fn child_cancel() {
        let mut tape = drive();
        let token = CancelToken::new();
        cancel::scope(&token, || {
            let mut writer = tape.writer(512).unwrap();
            writer.write_all(&[1; 600]).unwrap();
            token.cancel();
            assert!(writer.write_all(&[1; 600]).is_err());
            assert!(writer.finish(LastRecord::Pad).is_err());
        });
    }
}
