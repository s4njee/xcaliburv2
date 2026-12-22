use super::*;
use crate::{LaneClient, LaneCredentials, LaneListener, SecretKey};
use tokio::io::AsyncReadExt;

async fn pair(fast_aes: bool) -> (LaneStream, LaneStream) {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let peer = a.public();
    let server = Arc::new(
        LaneListener::bind("127.0.0.1:0".parse().unwrap(), &b, fast_aes, move |id| {
            id == peer
        })
        .await
        .unwrap(),
    );
    let serving = tokio::spawn(server.clone().serve());
    let credentials = || LaneCredentials {
        selector: [1; 16],
        secret: Zeroizing::new([2; 32]),
    };
    let pending = server.register(peer, credentials(), 1, fast_aes).unwrap();
    let near = LaneClient::new(&a, b.public(), pending.cipher())
        .unwrap()
        .detachable()
        .open(server.local_addr().unwrap(), &credentials(), 0)
        .await
        .unwrap();
    let far = pending.collect().await.unwrap().pop().unwrap();
    serving.abort();
    (near, far)
}

async fn moved(lane: LaneStream) -> (LaneReader, LaneWriter) {
    let (tcp, state) = DetachedLane::new(lane).await.unwrap();
    DetachedLane::from_bytes(&state.to_bytes())
        .unwrap()
        .resume(tcp)
        .unwrap()
}

fn sample(length: usize) -> Vec<u8> {
    (0..length).map(|n| ((n * 31) >> 3) as u8).collect()
}

#[tokio::test]
async fn a_lane_goes_on_elsewhere_with_what_was_on_its_way() {
    for fast_aes in [true, false] {
        for wait in [false, true] {
            let (near, mut far) = pair(fast_aes).await;
            let (mut near_read, mut near_write) = tokio::io::split(near);
            let up = sample(3_000_001);
            let down = sample(2_500_003);
            let sent = up.clone();
            let sending = tokio::spawn(async move {
                near_write.write_all(&sent).await.unwrap();
                near_write.flush().await.unwrap();
                near_write
            });
            // Read an uneven part before, so that rustls holds the rest of a record.
            let mut first = vec![0; 100_001];
            far.write_all(b"before").await.unwrap();
            far.read_exact(&mut first).await.unwrap();
            if wait {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            let (mut reader, mut writer) = moved(far).await;
            let (received, sent) = (reader.count(), writer.count());
            let reading = async {
                let mut rest = vec![0; up.len() - first.len()];
                reader.read_exact(&mut rest).await.unwrap();
                first.extend(rest);
                assert!(first == up);
            };
            let writing = async {
                for part in down.chunks(70_000) {
                    // Short pieces are gathered and long ones sealed where they are.
                    let (head, rest) = part.split_at(7);
                    let (one, other) = rest.split_at(rest.len() / 3);
                    let (short, other) = other.split_at(300);
                    writer.push(&[b"", head, one, b"", short, other]).unwrap();
                    writer.flush().await.unwrap();
                }
                writer.finish().await.unwrap();
            };
            let checking = async {
                let mut all = Vec::new();
                near_read.read_to_end(&mut all).await.unwrap();
                assert!(all == [b"before", &down[..]].concat());
            };
            tokio::join!(reading, writing, checking);
            assert_eq!(received.take(), up.len() as u64 - 100_001);
            assert_eq!(sent.take(), down.len() as u64);
            // The end of the other direction arrives as an end too.
            sending.await.unwrap().shutdown().await.unwrap();
            assert_eq!(reader.read(&mut [0; 8]).await.unwrap(), 0);
        }
    }
}

#[tokio::test]
async fn both_ends_can_leave_rustls_and_write_as_any_stream() {
    for fast_aes in [true, false] {
        let (near, mut far) = pair(fast_aes).await;
        far.write_all(b"before").await.unwrap();
        far.flush().await.unwrap();
        let (mut near_read, mut near_write) = moved(near).await;
        let (mut far_read, mut far_write) = moved(far).await;
        let data = sample(5_000_003);
        let (head, rest) = data.split_at(9);
        let sending = async {
            // More than the kernel takes at once, so a part waits for the flush.
            let pieces = [io::IoSlice::new(head), io::IoSlice::new(rest)];
            let count = near_write.write_vectored(&pieces).await.unwrap();
            assert_eq!(count, data.len());
            near_write.write_all(b"after").await.unwrap();
            near_write.flush().await.unwrap();
            near_write.shutdown().await.unwrap();
        };
        let receiving = async {
            let mut all = Vec::new();
            far_read.read_to_end(&mut all).await.unwrap();
            assert!(all == [&data[..], b"after"].concat());
            far_write.write_all(b"answer").await.unwrap();
            far_write.shutdown().await.unwrap();
        };
        tokio::join!(sending, receiving);
        let mut answer = Vec::new();
        near_read.read_to_end(&mut answer).await.unwrap();
        assert_eq!(answer, b"beforeanswer");
    }
}

#[tokio::test]
async fn a_moved_lane_refuses_changed_and_cut_records() {
    for change in [true, false] {
        let (near, far) = pair(true).await;
        let (tcp, state) = DetachedLane::new(far).await.unwrap();
        let (mut socket, tls) = match near {
            TlsStream::Client(near) => near.into_inner(),
            TlsStream::Server(_) => unreachable!(),
        };
        drop(tls);
        let (mut reader, _writer) = state.resume(tcp).unwrap();
        if change {
            socket
                .write_all(&[&[DATA, 3, 3, 0, 32][..], &[7; 32]].concat())
                .await
                .unwrap();
        } else {
            socket.write_all(&[DATA, 3, 3, 0, 32, 1]).await.unwrap();
        }
        socket.shutdown().await.unwrap();
        let error = reader.read(&mut [0; 8]).await.unwrap_err();
        let wanted = if change {
            io::ErrorKind::InvalidData
        } else {
            io::ErrorKind::UnexpectedEof
        };
        assert_eq!(error.kind(), wanted);
    }
}

#[tokio::test]
async fn a_moved_lane_ends_before_its_key_is_worn() {
    let (_near, far) = pair(true).await;
    let (tcp, mut state) = DetachedLane::new(far).await.unwrap();
    state.send.sequence = MOST_AES_RECORDS - 1;
    let (_reader, mut writer) = state.resume(tcp).unwrap();
    writer.push(&[b"last"]).unwrap();
    assert!(writer.push(&[b"one more"]).is_err());
}

#[test]
fn records_are_followed_in_parts_of_any_size() {
    let record = |length: usize| {
        let mut record = vec![DATA, 3, 3];
        record.extend_from_slice(&(length as u16).to_be_bytes());
        record.resize(HEADER + length, 9);
        record
    };
    let lengths = [1, 300, 17, 16_401];
    let all: Vec<u8> = lengths.iter().flat_map(|&length| record(length)).collect();
    for step in [1, 2, 4, 5, 6, 7, 1000, all.len()] {
        let mut boundary = Boundary::default();
        let (mut at, mut ends) = (0, Vec::new());
        while at < all.len() {
            at += boundary.pass(&all[at..all.len().min(at + step)]);
            if boundary.between() {
                ends.push(at);
            }
        }
        let mut sum = 0;
        let expected: Vec<_> = lengths
            .iter()
            .map(|length| {
                sum += HEADER + length;
                sum
            })
            .collect();
        assert_eq!(ends, expected, "in steps of {step}");
    }
}
