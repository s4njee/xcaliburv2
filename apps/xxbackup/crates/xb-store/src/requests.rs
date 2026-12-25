//! How much this process asks of storage services, which charge for it.

use futures_util::StreamExt;
use opendal::{Buffer, HttpBody, HttpTransport, HttpTransporter};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Requests {
    /// Those that write or list, which cost the most.
    pub writes: u64,
    pub reads: u64,
    /// Most services charge nothing for them.
    pub deletions: u64,
    pub sent: u64,
    pub received: u64,
}

static WRITES: AtomicU64 = AtomicU64::new(0);
static READS: AtomicU64 = AtomicU64::new(0);
static DELETIONS: AtomicU64 = AtomicU64::new(0);
static SENT: AtomicU64 = AtomicU64::new(0);
static RECEIVED: AtomicU64 = AtomicU64::new(0);

/// All since the start of the process, also those that failed. SSH has none.
pub fn requests() -> Requests {
    let get = |count: &AtomicU64| count.load(Ordering::Relaxed);
    Requests {
        writes: get(&WRITES),
        reads: get(&READS),
        deletions: get(&DELETIONS),
        sent: get(&SENT),
        received: get(&RECEIVED),
    }
}

/// Counts what it sends.
struct Counting;

impl HttpTransport for Counting {
    async fn fetch(
        &self,
        request: http::Request<Buffer>,
    ) -> opendal::Result<http::Response<HttpBody>> {
        let query = request.uri().query().unwrap_or_default();
        let lists = ["list-type=", "comp=list", "prefix=", "restype=container"];
        let count = match *request.method() {
            http::Method::DELETE => &DELETIONS,
            http::Method::GET if !lists.iter().any(|name| query.contains(name)) => &READS,
            http::Method::HEAD => &READS,
            _ => &WRITES,
        };
        count.fetch_add(1, Ordering::Relaxed);
        SENT.fetch_add(request.body().len() as u64, Ordering::Relaxed);
        let response = HttpTransporter::default().fetch(request).await?;
        Ok(response.map(|body| {
            body.map_inner(|stream| {
                Box::new(stream.inspect(|piece| {
                    if let Ok(piece) = piece {
                        RECEIVED.fetch_add(piece.len() as u64, Ordering::Relaxed);
                    }
                }))
            })
        }))
    }
}

pub(crate) fn transport() -> HttpTransporter {
    HttpTransporter::new(Counting)
}
