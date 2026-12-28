//! Transfers that take only part of a line.

use crate::{Backend, Capabilities, Cold, Object, ObjectLock, ObjectStat, Store, Thaw};
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// Bytes per second.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    pub upload: Option<u64>,
    pub download: Option<u64>,
}

struct Rate {
    /// Bytes per second.
    rate: u64,
    /// When the bytes so far are paid for.
    paid: Mutex<Instant>,
}

impl Rate {
    fn new(rate: Option<u64>) -> Option<Arc<Self>> {
        rate.map(|rate| {
            Arc::new(Self {
                rate: rate.max(1),
                paid: Mutex::new(Instant::now()),
            })
        })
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

    fn read(&self, from: &mut (impl Read + ?Sized), output: &mut [u8]) -> io::Result<usize> {
        // Short turns, so a small object need not wait for a large one.
        let most = (self.rate / 20).clamp(1, 1 << 20) as usize;
        let length = output.len().min(most);
        let count = from.read(&mut output[..length])?;
        self.pay(count);
        Ok(count)
    }
}

/// Another backend whose data goes at a limited average rate. All uploads
/// share one rate, and all downloads another. Data that has to be sent again
/// is not counted, and what is read ahead only once somebody takes it.
pub struct Limited<B> {
    inner: B,
    upload: Option<Arc<Rate>>,
    download: Option<Arc<Rate>>,
}

impl<B: Backend> Limited<B> {
    pub fn new(inner: B, limits: Limits) -> Self {
        Self {
            inner,
            upload: Rate::new(limits.upload),
            download: Rate::new(limits.download),
        }
    }
}

struct Upload<'a> {
    data: &'a mut dyn Read,
    rate: &'a Rate,
}

impl Read for Upload<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        self.rate.read(&mut *self.data, output)
    }
}

struct Download<R> {
    data: R,
    rate: Arc<Rate>,
}

impl<R: Read> Read for Download<R> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        self.rate.read(&mut self.data, output)
    }
}

impl<R: Seek> Seek for Download<R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.data.seek(to)
    }
}

impl<B: Backend> Store for Limited<B> {
    fn open(&self, key: &str) -> io::Result<Box<dyn Object>> {
        let data = self.inner.open(key)?;
        Ok(match &self.download {
            Some(rate) => Box::new(Download {
                data,
                rate: Arc::clone(rate),
            }),
            None => data,
        })
    }

    fn put_once(&self, key: &str, data: &mut dyn Read) -> io::Result<()> {
        match &self.upload {
            Some(rate) => self.inner.put_once(key, &mut Upload { data, rate }),
            None => self.inner.put_once(key, data),
        }
    }

    fn snapshot_names(&self) -> io::Result<Vec<String>> {
        self.inner.snapshot_names()
    }
    fn checkpoint_names(&self) -> io::Result<Vec<String>> {
        self.inner.checkpoint_names()
    }
    fn may_be_cold(&self) -> bool {
        self.inner.may_be_cold()
    }
    fn cold(&self, key: &str) -> io::Result<Option<Cold>> {
        self.inner.cold(key)
    }
    fn thaw(&self, key: &str, how: Thaw) -> io::Result<()> {
        self.inner.thaw(key, how)
    }
}

impl<B: Backend> Backend for Limited<B> {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
    fn get(&self, key: &str) -> io::Result<Box<dyn Object>> {
        self.open(key)
    }
    fn get_range(&self, key: &str, range: Range<u64>) -> io::Result<Box<dyn Read>> {
        let data = self.inner.get_range(key, range)?;
        Ok(match &self.download {
            Some(rate) => Box::new(Download {
                data,
                rate: Arc::clone(rate),
            }),
            None => data,
        })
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
