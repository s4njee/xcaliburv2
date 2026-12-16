use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::num::NonZeroUsize;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use xs_wire::feature;
use xs_wire::io_control::IoControl;

use crate::context::{self, Context};
use crate::protocol::Options;

use super::{DataIn, DataLaneLimit, DataOut, DataOutputs, run_receiver, run_sender};

struct ObservedLane {
    socket: UnixStream,
    slot: usize,
    bytes: Arc<AtomicUsize>,
    limit: DataLaneLimit,
}

impl Write for ObservedLane {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.slot == 1 && self.limit.available(2) < 2 {
            return Err(io::Error::other("unused lane received a frame"));
        }
        let sent = self.socket.write(data)?;
        let total = self.bytes.fetch_add(sent, Ordering::Relaxed) + sent;
        if self.slot == 0 && total >= 256 << 10 {
            self.limit.set(NonZeroUsize::new(2).unwrap());
        }
        Ok(sent)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

#[test]
fn one_file_uses_a_new_data_lane_after_it_is_enabled() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let dest = temp.path().join("dest");
    let mut fixture = File::create(&source).unwrap();
    fixture.write_all(b"first").unwrap();
    fixture.seek(SeekFrom::Start(64 << 20)).unwrap();
    fixture.write_all(b"last").unwrap();
    drop(fixture);

    let limit = DataLaneLimit::default();
    let mut send = Vec::new();
    let mut receive = Vec::new();
    let mut counts = Vec::new();
    for slot in 0..2 {
        let (writer, reader) = UnixStream::pair().unwrap();
        let bytes = Arc::new(AtomicUsize::new(0));
        send.push(Box::new(ObservedLane { socket: writer, slot, bytes: bytes.clone(), limit: limit.clone() }) as DataOut);
        receive.push(DataIn::Pipe(crate::progress::Counted(File::from(std::os::fd::OwnedFd::from(reader)))));
        counts.push(bytes);
    }
    let (client, server) = UnixStream::pair().unwrap();
    let opts = Options { whole_file: true, auto_compress: false, jobs: 1, ..Options::default() };
    let features = feature::CORE | feature::DATA_STREAMS;
    std::thread::scope(|scope| {
        let receiver = scope.spawn(|| {
            let _run = context::enter(Arc::new(Context::new(None, false)));
            run_receiver(
                &mut BufReader::new(server.try_clone().unwrap()),
                server,
                &opts,
                features,
                dest.as_os_str().as_bytes(),
                Arc::new(IoControl::new()),
                None,
                receive,
            )
        });
        let _run = context::enter(Arc::new(Context::new(None, false)));
        let sent = run_sender(
            &mut BufReader::new(client.try_clone().unwrap()),
            client,
            &opts,
            features,
            &[source.as_os_str().to_owned()],
            Arc::new(IoControl::new()),
            None,
            DataOutputs { writers: send, limit: Some(limit) },
        );
        assert_eq!(sent.unwrap(), 0);
        assert_eq!(receiver.join().unwrap().unwrap(), 0);
    });
    assert!(counts.iter().all(|count| count.load(Ordering::Relaxed) > 256 << 10));

    let length = fs::metadata(&source).unwrap().len();
    assert_eq!(fs::metadata(&dest).unwrap().len(), length);
    let mut source = BufReader::new(File::open(source).unwrap());
    let mut dest = BufReader::new(File::open(dest).unwrap());
    let mut left = vec![0; 64 << 10];
    let mut right = vec![0; left.len()];
    let mut remaining = length;
    while remaining > 0 {
        let len = remaining.min(left.len() as u64) as usize;
        source.read_exact(&mut left[..len]).unwrap();
        dest.read_exact(&mut right[..len]).unwrap();
        assert!(left[..len] == right[..len], "mismatch at byte {}", length - remaining);
        remaining -= len as u64;
    }
}
