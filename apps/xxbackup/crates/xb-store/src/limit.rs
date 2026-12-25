//! Uploads that take only part of a line.

use crate::{Backend, Capabilities, Object, ObjectLock, ObjectStat, Store};
use std::io::{self, Read};
use std::ops::Range;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

/// Another backend that is given its data at a limited average rate. All
/// uploads share the rate. Data that has to be sent again is not counted.
pub struct Limited<B> {
    inner: B,
    /// Bytes per second.
    rate: u64,
    /// When the bytes so far are paid for.
    paid: Mutex<Instant>,
}

impl<B: Backend> Limited<B> {
    pub fn new(inner: B, rate: u64) -> Self {
        Self {
            inner,
            rate: rate.max(1),
            paid: Mutex::new(Instant::now()),
        }
    }

    fn pay(&self, bytes: usize) {
        let cost = Duration::from_secs_f64(bytes as f64 / self.rate as f64);
        let paid = {
            let mut paid = self.paid.lock().unwrap();
            *paid = (*paid).max(Instant::now()) + cost;
            *paid
        };
        std::thread::sleep(paid.saturating_duration_since(Instant::now()));
    }
}

struct Paced<'a, B> {
    data: &'a mut dyn Read,
    limit: &'a Limited<B>,
}

impl<B: Backend> Read for Paced<'_, B> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        // Short turns, so a small object need not wait for a large one.
        let most = (self.limit.rate / 20).clamp(1, 1 << 20) as usize;
        let length = output.len().min(most);
        let count = self.data.read(&mut output[..length])?;
        self.limit.pay(count);
        Ok(count)
    }
}

impl<B: Backend> Store for Limited<B> {
    fn open(&self, key: &str) -> io::Result<Box<dyn Object>> {
        self.inner.open(key)
    }

    fn put_once(&self, key: &str, data: &mut dyn Read) -> io::Result<()> {
        self.inner.put_once(key, &mut Paced { data, limit: self })
    }

    fn snapshot_names(&self) -> io::Result<Vec<String>> {
        self.inner.snapshot_names()
    }
    fn checkpoint_names(&self) -> io::Result<Vec<String>> {
        self.inner.checkpoint_names()
    }
}

impl<B: Backend> Backend for Limited<B> {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
    fn get(&self, key: &str) -> io::Result<Box<dyn Object>> {
        self.inner.get(key)
    }
    fn get_range(&self, key: &str, range: Range<u64>) -> io::Result<Box<dyn Read>> {
        self.inner.get_range(key, range)
    }
    fn list(&self, prefix: &str) -> io::Result<Vec<String>> {
        self.inner.list(prefix)
    }
    fn list_stats(&self, prefix: &str) -> io::Result<Vec<(String, ObjectStat)>> {
        self.inner.list_stats(prefix)
    }
    fn lock_objects(&self, lock: ObjectLock) -> io::Result<()> {
        self.inner.lock_objects(lock)
    }

    fn extend_lock(&self, key: &str) -> io::Result<bool> {
        self.inner.extend_lock(key)
    }

    fn delete(&self, key: &str) -> io::Result<()> {
        self.inner.delete(key)
    }
    fn stat(&self, key: &str) -> io::Result<ObjectStat> {
        self.inner.stat(key)
    }
    fn clean(&self, before: SystemTime) -> io::Result<u64> {
        self.inner.clean(before)
    }
}
