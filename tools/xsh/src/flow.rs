//! One forwarded connection, in both directions, over whatever carries it at the moment.
//!
//! Both ends number the bytes they send and keep them until the other end holds them. So a flow can
//! go from its QUIC stream to a TCP lane and back, also when the old carrier broke in the middle.
//! The end of a direction counts as one more byte, which makes its arrival certain as well.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, Read};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, split};
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::{sleep, timeout};
use x_link::Stream;

use crate::bulk::{self, BULK, Duplex};
use crate::shell::proto;
use crate::status::Traffic;

/// The first frame on every carrier but the first one: how much this end has received, so where to
/// go on, and the number that an ACK would have. The window counts from that one, or every move
/// would allow another window of bytes that nobody reads.
const HELLO: u8 = 1;
const DATA: u8 = 2;
const END: u8 = 3;
const ACK: u8 = 4;
/// This end has everything and needs the flow no more.
const DONE: u8 = 5;
/// The local connection broke, and the other one should too, after what was sent before.
const ABORT: u8 = 6;

/// Bytes on the way per direction at first, as many flows are open at once.
const SMALL_WINDOW: u64 = 1 << 20;
/// A flow that carried this much without a lane is not about to get one.
const SETTLED: u64 = 4 * BULK;
const WINDOW: u64 = proto::PIPE_WINDOW;
/// Smaller than for pipes, because other flows and terminals may share the connection.
const CHUNK: usize = 128 << 10;
const GREETING: Duration = Duration::from_secs(10);
/// How long to wait until the other end has read the last frame.
const PARTING: Duration = Duration::from_secs(2);
/// How long the daemon keeps a flow whose carrier broke.
const RETURN: Duration = Duration::from_secs(15);

#[derive(Default)]
struct State {
    /// Local bytes that the other end does not hold yet. The first has number `base`.
    queue: VecDeque<u8>,
    base: u64,
    sent: u64,
    /// The last number from the other end that the window counts from.
    allowed: u64,
    /// The local end sends no more.
    ended: bool,
    end_confirmed: bool,
    /// What arrived and is still to be written to the local end, from a position in each frame.
    arrived: VecDeque<(Vec<u8>, usize)>,
    /// Including one for the end.
    received: u64,
    delivered: u64,
    confirmed: u64,
    over: bool,
    /// Nothing more can be written to the local end, or read from it.
    deaf: bool,
    mute: bool,
    /// The last frame is on its way, so the other end may hang up.
    parting: bool,
    /// The other end's local connection broke. What arrived before is still delivered.
    hung_up: bool,
    carriers: u64,
}

impl State {
    fn end(&self) -> u64 {
        self.base + self.queue.len() as u64
    }

    fn carried(&self) -> u64 {
        self.sent + self.received
    }

    fn window(&self) -> u64 {
        if self.carriers < 2 && self.carried() < SETTLED {
            SMALL_WINDOW
        } else {
            WINDOW
        }
    }

    fn complete(&self) -> bool {
        self.over && self.delivered == self.received
    }

    /// Whether as much is on its way as may be.
    fn full(&self) -> bool {
        self.end() - self.allowed.min(self.end()) >= self.window()
    }

    /// What this end holds is safe, so the other one can go on before it is delivered.
    fn safe(&self) -> u64 {
        if self.complete() {
            self.received
        } else {
            (self.received - u64::from(self.over)).min(self.delivered + self.window() / 4)
        }
    }

    /// The other end holds everything before this number.
    fn confirm(&mut self, offset: u64) -> Result<()> {
        let last = self.end() + u64::from(self.ended);
        ensure!(offset <= last, "a forward was confirmed beyond its end");
        self.allowed = self.allowed.max(offset);
        if offset < self.base {
            // It told this one before, when it took up the flow.
            return Ok(());
        }
        self.end_confirmed |= self.ended && offset == last;
        let count = (offset.min(self.end()) - self.base) as usize;
        self.queue.drain(..count);
        self.base += count as u64;
        Ok(())
    }
}

enum Step {
    Frame(Vec<u8>),
    Last(Vec<u8>, End),
    Over(End),
    Wait,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum End {
    Complete,
    /// One of the two local connections broke before its end.
    Aborted,
}

pub(crate) struct Flow {
    state: Mutex<State>,
    /// Something to send.
    work: Notify,
    /// The queue got shorter.
    room: Notify,
    /// Something to write to the local end.
    news: Notify,
    /// This flow carried enough for a lane.
    bulk: Notify,
    /// Whether the end of what arrives is the end of it all.
    one_way: bool,
}

impl Flow {
    pub fn new(one_way: bool) -> Self {
        Self {
            state: Mutex::default(),
            work: Notify::new(),
            room: Notify::new(),
            news: Notify::new(),
            bulk: Notify::new(),
            one_way,
        }
    }

    /// How much it carried, in both directions.
    pub fn carried(&self) -> u64 {
        self.state.lock().unwrap().carried()
    }

    /// Completes once this flow carried so much.
    pub async fn carries(&self, bytes: u64) {
        while self.carried() < bytes {
            self.bulk.notified().await;
        }
    }

    /// Copy between the queues and the local end. Never completes: [`Self::carry`] tells the other
    /// end how it ended.
    pub async fn local(
        &self,
        mut reader: impl AsyncRead + Unpin,
        mut writer: impl AsyncWrite + Unpin,
    ) {
        let outgoing = async {
            let mut buffer = vec![0; CHUNK];
            loop {
                while self.state.lock().unwrap().full() {
                    self.room.notified().await;
                }
                let count = reader.read(&mut buffer).await?;
                let mut state = self.state.lock().unwrap();
                if count == 0 {
                    state.ended = true;
                    self.work.notify_one();
                    return Ok(());
                }
                state.queue.extend(&buffer[..count]);
                self.work.notify_one();
            }
        };
        let incoming = async {
            loop {
                let (next, over) = {
                    let mut state = self.state.lock().unwrap();
                    (state.arrived.pop_front(), state.over)
                };
                match next {
                    Some((frame, from)) => {
                        writer.write_all(&frame[from..]).await?;
                        let count = (frame.len() - from) as u64;
                        self.state.lock().unwrap().delivered += count;
                        self.work.notify_one();
                    }
                    None if over => {
                        writer.flush().await?;
                        writer.shutdown().await?;
                        self.state.lock().unwrap().delivered += 1;
                        self.work.notify_one();
                        return Ok(());
                    }
                    None => {
                        writer.flush().await?;
                        self.news.notified().await;
                    }
                }
            }
        };
        // Each direction goes on without the other: what the local end sent before it hung up counts.
        let outgoing = async {
            let result: io::Result<()> = outgoing.await;
            if result.is_err() {
                self.state.lock().unwrap().mute = true;
                self.work.notify_one();
            }
        };
        let incoming = async {
            let result: io::Result<()> = incoming.await;
            if result.is_err() {
                self.state.lock().unwrap().deaf = true;
                self.work.notify_one();
            }
        };
        tokio::join!(outgoing, incoming);
        std::future::pending().await
    }

    /// Use one carrier until the flow is complete. An error says that the carrier broke.
    pub async fn carry(&self, carrier: impl AsyncRead + AsyncWrite) -> Result<End> {
        let (mut reader, mut writer) = split(carrier);
        let (first, received, safe) = {
            let mut state = self.state.lock().unwrap();
            state.carriers += 1;
            state.confirmed = state.safe();
            (state.carriers == 1, state.received, state.confirmed)
        };
        if !first {
            let numbers = [received.to_be_bytes(), safe.to_be_bytes()];
            proto::write(&mut writer, HELLO, &[numbers.as_flattened()]).await?;
            writer.flush().await?;
            let hello = timeout(GREETING, proto::expect(&mut reader)).await??;
            ensure!(hello.kind == HELLO, "unexpected first frame of a forward");
            let (offset, allowed) = hello.input()?;
            let allowed = u64::from_be_bytes(allowed.try_into().context("short first frame")?);
            let mut state = self.state.lock().unwrap();
            ensure!(
                offset >= state.base && allowed <= offset,
                "a forward lost its place"
            );
            state.confirm(offset)?;
            state.allowed = allowed;
            state.sent = offset;
            self.room.notify_one();
        }
        tokio::select! {
            result = self.send(&mut writer) => result,
            result = self.receive(&mut reader) => match result {
                // It read the last frame.
                Err(_) if self.parting() => Ok(self.end()),
                result => result,
            },
        }
    }

    /// Whether this end is done, and only waits for the other one to notice.
    pub fn parting(&self) -> bool {
        self.state.lock().unwrap().parting
    }

    /// Whether everything arrived and was delivered.
    pub fn delivered(&self) -> bool {
        self.state.lock().unwrap().complete()
    }

    fn end(&self) -> End {
        let state = self.state.lock().unwrap();
        if state.complete() && !state.mute {
            End::Complete
        } else {
            End::Aborted
        }
    }

    async fn send(&self, writer: &mut (impl AsyncWrite + Unpin)) -> Result<End> {
        // A lane keeps what the kernel did not take at once, until it is written to or flushed.
        let mut unflushed = true;
        loop {
            match self.step()? {
                Step::Frame(frame) => {
                    writer.write_all(&frame).await?;
                    unflushed = true;
                }
                Step::Over(end) => return Ok(end),
                Step::Last(frame, end) => {
                    // The other end hangs up once it has read this.
                    let _ = timeout(PARTING, async {
                        writer.write_all(&frame).await?;
                        writer.shutdown().await
                    })
                    .await;
                    sleep(PARTING).await;
                    return Ok(end);
                }
                Step::Wait => tokio::select! {
                    () = self.work.notified() => {}
                    result = writer.flush(), if unflushed => {
                        result?;
                        unflushed = false;
                    }
                },
            }
        }
    }

    fn step(&self) -> Result<Step> {
        let mut state = self.state.lock().unwrap();
        if state.hung_up {
            let wait = !state.deaf && state.delivered < state.received;
            return Ok(if wait {
                Step::Wait
            } else {
                Step::Over(End::Aborted)
            });
        }
        let complete = state.complete();
        let safe = state.safe();
        let due = safe.saturating_sub(state.confirmed);
        if due >= (state.window() / 8).min(SMALL_WINDOW / 2) || (due > 0 && complete) {
            state.confirmed = safe;
            return Ok(Step::Frame(proto::frame(ACK, &[&safe.to_be_bytes()])?));
        }
        if complete && (self.one_way || state.end_confirmed) {
            state.parting = true;
            return Ok(Step::Last(proto::frame(DONE, &[])?, End::Complete));
        }
        let (from, end) = (state.sent, state.end());
        let broken = state.mute || (state.deaf && (self.one_way || state.ended));
        if broken && (self.one_way || from >= end) {
            state.parting = true;
            return Ok(Step::Last(proto::frame(ABORT, &[])?, End::Aborted));
        }
        if from < end {
            let count = CHUNK.min((end - from) as usize);
            let at = (from - state.base) as usize;
            let [one, other] = proto::pieces(&state.queue, at, count);
            let frame = proto::frame(DATA, &[&from.to_be_bytes(), one, other])?;
            state.sent += count as u64;
            if state.carried() >= BULK {
                self.bulk.notify_one();
            }
            return Ok(Step::Frame(frame));
        }
        if state.ended && from == end {
            state.sent += 1;
            return Ok(Step::Frame(proto::frame(END, &[&from.to_be_bytes()])?));
        }
        Ok(Step::Wait)
    }

    async fn receive(&self, reader: &mut (impl AsyncRead + Unpin)) -> Result<End> {
        loop {
            let frame = proto::expect(reader).await?;
            match frame.kind {
                DATA | END => {
                    let (offset, data) = frame.input()?;
                    let (count, from) = (data.len(), frame.body.len() - data.len());
                    let mut state = self.state.lock().unwrap();
                    ensure!(
                        offset == state.received && !state.over,
                        "a forward lost its place"
                    );
                    if frame.kind == END {
                        state.over = true;
                        state.received += 1;
                    } else {
                        let waiting = state.received - state.delivered;
                        ensure!(waiting <= 2 * WINDOW, "too much of a forward is on its way");
                        state.received += count as u64;
                        state.arrived.push_back((frame.body, from));
                    }
                    if state.carried() >= BULK {
                        self.bulk.notify_one();
                    }
                    drop(state);
                    self.news.notify_one();
                    self.work.notify_one();
                }
                ACK => {
                    let (offset, _) = frame.input()?;
                    self.state.lock().unwrap().confirm(offset)?;
                    self.room.notify_one();
                    self.work.notify_one();
                }
                DONE => return Ok(End::Complete),
                ABORT => {
                    self.state.lock().unwrap().hung_up = true;
                    self.work.notify_one();
                    // The other half sees to the rest.
                    return std::future::pending().await;
                }
                kind => bail!("unknown forward frame {kind}"),
            }
        }
    }
}

/// What a flow goes on with, and the stream that a lane belongs to.
type Next = (Box<dyn Duplex>, Option<Stream>);

/// The flows of one QUIC connection that the daemon serves, by their numbers. A peer cannot name
/// those of another connection.
#[derive(Clone, Default)]
pub(crate) struct Flows(Arc<Mutex<HashMap<String, Entry>>>);

#[derive(Clone)]
struct Entry {
    next: mpsc::Sender<Next>,
    /// How many moves the client has asked for that have not arrived yet.
    moving: watch::Sender<usize>,
}

impl Flows {
    /// Serve a flow until it is complete, or nobody continues it.
    pub async fn serve(
        &self,
        id: &str,
        local: (impl AsyncRead + Unpin, impl AsyncWrite + Unpin),
        first: impl Duplex + 'static,
        traffic: &Arc<Traffic>,
    ) -> Result<End> {
        let (sender, mut next) = mpsc::channel(1);
        let (moving, mut moves) = watch::channel(0);
        let _registered = {
            let mut flows = self.0.lock().unwrap();
            ensure!(
                valid_id(id) && !flows.contains_key(id),
                "invalid forward number"
            );
            let entry = Entry {
                next: sender,
                moving,
            };
            flows.insert(id.to_owned(), entry);
            Registered(self, id)
        };
        let flow = Flow::new(false);
        let carried = async {
            let mut carrier: Next = (Box::new(first), None);
            loop {
                let (io, control) = &mut carrier;
                let ended = async {
                    match control {
                        Some(control) => bulk::ended(control).await,
                        None => std::future::pending().await,
                    }
                };
                let broken = tokio::select! {
                    biased;
                    Some(another) = next.recv() => {
                        if flow.parting() {
                            return Ok(flow.end());
                        }
                        carrier = another;
                        continue;
                    }
                    result = flow.carry(traffic.network(io)) => match result {
                        Ok(end) => return Ok(end),
                        Err(error) => error,
                    },
                    () = ended => anyhow::anyhow!("the lane's stream ended"),
                };
                // A client that comes back keeps the lane's stream open until it has.
                let gone = async {
                    if let Some(control) = control {
                        let _ = control.read_u8().await;
                    }
                    let _ = moves.wait_for(|moving| *moving == 0).await;
                };
                let another = tokio::select! {
                    biased;
                    another = next.recv() => another,
                    _ = timeout(RETURN, gone) => next.try_recv().ok(),
                };
                carrier = another.ok_or(broken)?;
            }
        };
        tokio::select! {
            result = carried => result,
            () = flow.local(local.0, local.1) => unreachable!("it never completes"),
        }
    }

    /// The client wants a flow to go on elsewhere. `None` if the flow ended.
    pub fn moving(&self, id: &str) -> Option<Moving> {
        let entry = self.0.lock().unwrap().get(id).cloned()?;
        entry.moving.send_modify(|moving| *moving += 1);
        Some(Moving(entry))
    }
}

pub(crate) struct Moving(Entry);

impl Moving {
    pub async fn go_on(&self, carrier: Box<dyn Duplex>, control: Option<Stream>) -> Result<()> {
        let sent = self.0.next.send((carrier, control)).await;
        sent.ok().context("the forward ended")
    }
}

impl Drop for Moving {
    fn drop(&mut self) {
        self.0.moving.send_modify(|moving| *moving -= 1);
    }
}

struct Registered<'a>(&'a Flows, &'a str);

impl Drop for Registered<'_> {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().remove(self.1);
    }
}

/// A number for a new flow.
pub(crate) fn new_id() -> Result<String> {
    let mut id = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut id)?;
    Ok(format!("{:032x}", u128::from_be_bytes(id)))
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{DuplexStream, duplex};

    /// The local end of one side, and that side running over carriers that arrive in a channel.
    fn side(
        one_way: bool,
    ) -> (
        DuplexStream,
        mpsc::Sender<DuplexStream>,
        tokio::task::JoinHandle<()>,
    ) {
        let (outside, inside) = duplex(50_000);
        let (sender, mut carriers) = mpsc::channel::<DuplexStream>(1);
        let task = tokio::spawn(async move {
            let flow = Flow::new(one_way);
            let (reader, writer) = split(inside);
            let carried = async {
                while let Some(carrier) = carriers.recv().await {
                    if flow.carry(carrier).await.is_ok() {
                        return;
                    }
                }
                // The other end is gone, as it knew that this one has everything.
                assert!(flow.delivered());
            };
            tokio::select! {
                () = carried => {}
                () = flow.local(reader, writer) => {}
            }
        });
        (outside, sender, task)
    }

    fn data(seed: u64, length: usize) -> Vec<u8> {
        let mut value = seed;
        std::iter::repeat_with(|| {
            value = value
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (value >> 56) as u8
        })
        .take(length)
        .collect()
    }

    /// A carrier that stops after some bytes in each direction, wherever that is in a frame.
    async fn cut(one: DuplexStream, other: DuplexStream, after: u64) {
        let (one, mut to_one) = split(one);
        let (other, mut to_other) = split(other);
        let (mut one, mut other) = (one.take(after), other.take(after));
        tokio::select! {
            _ = tokio::io::copy(&mut one, &mut to_other) => {}
            _ = tokio::io::copy(&mut other, &mut to_one) => {}
        }
    }

    #[tokio::test]
    async fn every_byte_arrives_once_over_carriers_that_break_anywhere() {
        let (left, to_left, one) = side(false);
        let (right, to_right, other) = side(false);
        let carriers = tokio::spawn(async move {
            for round in 0u64.. {
                let (a, a_far) = duplex(30_000);
                let (b, b_far) = duplex(30_000);
                if to_left.send(a).await.is_err() || to_right.send(b).await.is_err() {
                    return;
                }
                // The last ones carry everything that is left.
                let after = if round < 60 {
                    1 + round * round * 97
                } else {
                    u64::MAX
                };
                cut(a_far, b_far, after).await;
            }
        });
        let exchange = |end: DuplexStream, seed: u64, length: usize, theirs: (u64, usize)| async move {
            let (mut reader, mut writer) = split(end);
            let sent = data(seed, length);
            let mut received = Vec::new();
            tokio::try_join!(
                async {
                    writer.write_all(&sent).await?;
                    writer.shutdown().await
                },
                reader.read_to_end(&mut received),
            )
            .unwrap();
            assert!(
                received == data(theirs.0, theirs.1),
                "{} bytes",
                received.len()
            );
        };
        timeout(Duration::from_secs(60), async {
            tokio::join!(
                exchange(left, 1, 9_000_000, (2, 5_000_000)),
                exchange(right, 2, 5_000_000, (1, 9_000_000)),
            );
            one.await.unwrap();
            other.await.unwrap();
        })
        .await
        .unwrap();
        carriers.abort();
    }

    #[tokio::test]
    async fn a_direction_goes_on_while_nobody_reads_the_other() {
        let (left, to_left, _one) = side(false);
        let (right, to_right, _other) = side(false);
        let (a, b) = duplex(30_000);
        to_left.send(a).await.unwrap();
        to_right.send(b).await.unwrap();
        let (_unread, mut upload) = split(left);
        let (mut reader, mut answer) = split(right);
        let stuck = tokio::spawn(async move { answer.write_all(&data(3, 40_000_000)).await });
        let sent = tokio::spawn(async move {
            upload.write_all(&data(4, 30_000_000)).await.unwrap();
            upload
        });
        let mut received = vec![0; 30_000_000];
        timeout(Duration::from_secs(60), reader.read_exact(&mut received))
            .await
            .expect("the other direction held this one up")
            .unwrap();
        assert!(received == data(4, 30_000_000));
        assert!(!stuck.is_finished(), "more was taken than the window");
        sent.await.unwrap();
        stuck.abort();
    }

    #[tokio::test]
    async fn moves_allow_no_more_than_a_window_that_nobody_reads() {
        let (unread, inside) = duplex(1000);
        let (mut source, far_inside) = duplex(50_000);
        let (near, far) = (Flow::new(false), Flow::new(false));
        let length = 60 << 20;
        let feed = async {
            source.write_all(&data(5, length)).await.unwrap();
            source.shutdown().await.unwrap();
        };
        let moves = async {
            for round in 0..12 {
                let (a, b) = duplex(1 << 20);
                // The last one stays.
                let time = Duration::from_millis(if round < 8 { 200 } else { 60_000 });
                let _ = timeout(time, async {
                    tokio::try_join!(near.carry(a), far.carry(b)).unwrap()
                })
                .await;
                let state = near.state.lock().unwrap();
                let waiting = state.received - state.delivered;
                assert!(waiting <= 2 * WINDOW, "{waiting} bytes in round {round}");
                assert!(round < 8 || state.over);
                if state.complete() {
                    return;
                }
            }
        };
        let read = async {
            sleep(Duration::from_millis(1500)).await;
            let mut received = Vec::new();
            let mut unread = unread;
            let mut part = vec![0; 1 << 20];
            while received.len() < length {
                let count = unread.read(&mut part).await.unwrap();
                received.extend_from_slice(&part[..count]);
            }
            assert!(received == data(5, length));
            unread.shutdown().await.unwrap();
            let _ = unread.read(&mut part).await;
        };
        let (near_read, near_write) = split(inside);
        let (far_read, far_write) = split(far_inside);
        tokio::select! {
            ((), (), ()) = async { tokio::join!(feed, moves, read) } => {}
            () = near.local(near_read, near_write) => {}
            () = far.local(far_read, far_write) => {}
        }
    }

    #[tokio::test]
    async fn one_way_ends_with_what_arrives() {
        let (mut left, to_left, one) = side(true);
        let (mut right, to_right, other) = side(false);
        let (a, b) = duplex(30_000);
        to_left.send(a).await.unwrap();
        to_right.send(b).await.unwrap();
        right.write_all(b"answer").await.unwrap();
        right.shutdown().await.unwrap();
        let mut text = String::new();
        left.read_to_string(&mut text).await.unwrap();
        assert_eq!(text, "answer");
        timeout(Duration::from_secs(8), async {
            one.await.unwrap();
            other.await.unwrap();
        })
        .await
        .unwrap();
    }
}
