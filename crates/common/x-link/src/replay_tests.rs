use super::*;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{DuplexStream, duplex};
use tokio::time::timeout;

async fn pass_receipt(from: &mut DuplexStream, to: &mut DuplexStream) {
    let mut receipt = [0; RECEIPT_BYTES];
    from.read_exact(&mut receipt).await.unwrap();
    to.write_all(&receipt).await.unwrap();
}

#[tokio::test]
async fn resumes_after_an_unconfirmed_record_and_a_truncated_record() {
    let original: Vec<u8> = (0..3 * RECORD_BYTES + 193)
        .map(|i| (i % 251) as u8)
        .collect();
    let mut source = original.as_slice();
    let mut output = Vec::new();
    let mut tx = LaneSend::default();
    let mut rx = LaneReceive::default();
    let (mut client, mut left) = duplex(4096);
    let (mut right, mut server) = duplex(4096);
    let cut = async move {
        pass_receipt(&mut right, &mut left).await;
        let mut record = vec![0; HEADER_BYTES + RECORD_BYTES];
        left.read_exact(&mut record).await.unwrap();
        right.write_all(&record).await.unwrap();
        let mut lost_ack = [0; RECEIPT_BYTES];
        right.read_exact(&mut lost_ack).await.unwrap();
        assert_eq!(
            Receipt::decode(lost_ack).unwrap().delivered,
            RECORD_BYTES as u64
        );
        // Interrupt the socket after part of the next record has reached the peer.
        let fragment = &mut record[..HEADER_BYTES + 37];
        left.read_exact(fragment).await.unwrap();
        right.write_all(fragment).await.unwrap();
    };
    let (sent, received, _) = timeout(Duration::from_secs(3), async {
        tokio::join!(
            tx.send(&mut client, &mut source),
            rx.receive(&mut server, &mut output),
            cut
        )
    })
    .await
    .unwrap();
    assert!(matches!(sent, Err(LaneReplayError::Socket(_))));
    assert!(matches!(received, Err(LaneReplayError::Socket(_))));
    assert_eq!(tx.delivered, 0);
    assert_eq!(rx.delivered, RECORD_BYTES as u64);
    assert_eq!(&output, &original[..RECORD_BYTES]);

    let (mut client, mut server) = duplex(8192);
    let (sent, received) = timeout(Duration::from_secs(3), async {
        tokio::join!(
            tx.send(&mut client, &mut source),
            rx.receive(&mut server, &mut output)
        )
    })
    .await
    .unwrap();
    sent.unwrap();
    received.unwrap();
    assert_eq!(output, original);
    assert!(tx.records.is_empty());
}

#[tokio::test]
async fn the_completion_receipt_can_be_recovered_on_another_socket() {
    let original = b"last block";
    let mut source = &original[..];
    let mut output = Vec::new();
    let mut tx = LaneSend::default();
    let mut rx = LaneReceive::default();
    let (mut client, mut left) = duplex(64);
    let (mut right, mut server) = duplex(64);
    let cut = async move {
        pass_receipt(&mut right, &mut left).await;
        let mut record = [0; HEADER_BYTES + 10];
        left.read_exact(&mut record).await.unwrap();
        right.write_all(&record).await.unwrap();
        pass_receipt(&mut right, &mut left).await;
        let mut fin = [0; HEADER_BYTES];
        left.read_exact(&mut fin).await.unwrap();
        right.write_all(&fin).await.unwrap();
        let mut receipt = [0; RECEIPT_BYTES];
        right.read_exact(&mut receipt).await.unwrap();
        assert!(Receipt::decode(receipt).unwrap().finished);
    };
    let (sent, received, _) = timeout(Duration::from_secs(3), async {
        tokio::join!(
            tx.send(&mut client, &mut source),
            rx.receive(&mut server, &mut output),
            cut
        )
    })
    .await
    .unwrap();
    assert!(matches!(sent, Err(LaneReplayError::Socket(_))));
    received.unwrap();
    assert!(rx.finished);

    let (mut client, mut server) = duplex(64);
    let (sent, received) = timeout(Duration::from_secs(3), async {
        tokio::join!(
            tx.send(&mut client, &mut source),
            rx.receive(&mut server, &mut output)
        )
    })
    .await
    .unwrap();
    sent.unwrap();
    received.unwrap();
    assert_eq!(output, original);
}

#[test]
fn a_receipt_must_cover_only_complete_records_already_emitted() {
    let mut tx = LaneSend {
        records: [Record {
            end: 64,
            wire: Vec::new(),
        }]
        .into(),
        queued_end: 64,
        ..LaneSend::default()
    };
    for (delivered, emitted) in [(1, 64), (64, 32)] {
        let receipt = Receipt {
            delivered,
            finished: false,
        };
        assert!(matches!(
            tx.confirm(receipt, emitted, false),
            Err(LaneReplayError::Protocol(_))
        ));
    }
    assert_eq!(tx.delivered, 0);
    assert_eq!(tx.records.len(), 1);
}

struct LimitedOutput {
    bytes: Vec<u8>,
    limit: usize,
}

impl AsyncWrite for LimitedOutput {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let n = self.limit.saturating_sub(self.bytes.len()).min(data.len());
        if n == 0 {
            return Poll::Pending;
        }
        self.bytes.extend_from_slice(&data[..n]);
        Poll::Ready(Ok(n))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn a_record_partly_written_to_the_pipe_is_finished_before_the_new_receipt() {
    let original = b"record queued across the path change";
    let mut output = LimitedOutput {
        bytes: Vec::new(),
        limit: 5,
    };
    let mut rx = LaneReceive::default();
    let (mut peer, mut socket) = duplex(128);
    let first = async {
        let mut receipt = [0; RECEIPT_BYTES];
        peer.read_exact(&mut receipt).await.unwrap();
        assert_eq!(Receipt::decode(receipt).unwrap().delivered, 0);
        peer.write_all(&header(0, original.len() as u32))
            .await
            .unwrap();
        peer.write_all(original).await.unwrap();
    };
    let (received, ()) = tokio::join!(
        timeout(
            Duration::from_millis(100),
            rx.receive(&mut socket, &mut output)
        ),
        first
    );
    assert!(received.is_err());
    assert_eq!(output.bytes, original[..5]);

    output.limit = usize::MAX;
    let (mut peer, mut socket) = duplex(128);
    let resumed = async {
        let mut receipt = [0; RECEIPT_BYTES];
        peer.read_exact(&mut receipt).await.unwrap();
        assert_eq!(
            Receipt::decode(receipt).unwrap().delivered,
            original.len() as u64
        );
        peer.write_all(&header(original.len() as u64, 0))
            .await
            .unwrap();
        peer.read_exact(&mut receipt).await.unwrap();
        assert!(Receipt::decode(receipt).unwrap().finished);
    };
    let (received, ()) = timeout(Duration::from_secs(3), async {
        tokio::join!(rx.receive(&mut socket, &mut output), resumed)
    })
    .await
    .unwrap();
    received.unwrap();
    assert_eq!(output.bytes, original);
}
