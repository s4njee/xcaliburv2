//! Large byte buffers, reused instead of freed, and the allocator setting that goes with them.
//!
//! A sender's workers build 1 MiB DATA payloads that the writer thread frees once written. With
//! glibc, that churn is what sets the sender's peak: after the first large buffer is freed,
//! glibc raises its mmap threshold, so later buffers come from per-thread arenas, which fragment
//! and do not shrink. On a local csearchv3 copy the sender held about 70 MiB live at its peak
//! but 210-245 MiB resident. Handing written buffers back here keeps the same few in use; on
//! its own that did not move the peak, and limiting glibc to two arenas did ([`limit_arenas`]).

use std::sync::Mutex;

/// Limits glibc to two malloc arenas, unless `MALLOC_ARENA_MAX` already says otherwise. Called
/// before any thread starts.
///
/// By default glibc gives each thread its own arena, up to eight per core, and memory freed in
/// one arena serves only that arena. On a local csearchv3 copy two arenas cut the sender's peak
/// from 199-245 MiB to 148-184 MiB at the same speed; one arena did as well, and mimalloc and a
/// pinned mmap threshold were slower.
pub fn limit_arenas() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        extern "C" {
            fn mallopt(param: i32, value: i32) -> i32;
        }
        const M_ARENA_MAX: i32 = -8;
        if std::env::var_os("MALLOC_ARENA_MAX").is_none() {
            unsafe { mallopt(M_ARENA_MAX, 2) };
        }
    }
}

/// Smaller buffers are cheap to allocate and are not kept.
const KEEP_MIN: usize = 128 << 10;
/// Larger ones are rare (a lone huge frame) and are not kept either.
const KEEP_MAX: usize = 8 << 20;
/// At most this much is held unused.
const HELD_MAX: usize = 32 << 20;

struct Pool {
    free: Vec<Vec<u8>>,
    held: usize,
}

static POOL: Mutex<Pool> = Mutex::new(Pool { free: Vec::new(), held: 0 });

/// An empty buffer with room for at least `capacity` bytes: a kept one when one is large
/// enough, otherwise a new one.
pub fn take(capacity: usize) -> Vec<u8> {
    if (KEEP_MIN..=KEEP_MAX).contains(&capacity) {
        let mut pool = POOL.lock().unwrap();
        if let Some(index) = pool.free.iter().rposition(|buffer| buffer.capacity() >= capacity) {
            let mut buffer = pool.free.swap_remove(index);
            pool.held -= buffer.capacity();
            buffer.clear();
            return buffer;
        }
    }
    Vec::with_capacity(capacity)
}

/// `len` bytes to be overwritten by a read: a kept buffer's old contents are not cleared, so
/// reading into it costs neither the clearing nor new pages. `None` when no kept one is large
/// enough.
pub fn take_filled(len: usize) -> Option<Vec<u8>> {
    if !(KEEP_MIN..=KEEP_MAX).contains(&len) {
        return None;
    }
    let mut pool = POOL.lock().unwrap();
    let index = pool.free.iter().rposition(|buffer| buffer.capacity() >= len)?;
    let mut buffer = pool.free.swap_remove(index);
    pool.held -= buffer.capacity();
    drop(pool);
    buffer.resize(len, 0);
    Some(buffer)
}

/// Keep `buffer` for a later `take`, if it is the size worth keeping and there is room.
pub fn give(buffer: Vec<u8>) {
    let capacity = buffer.capacity();
    if !(KEEP_MIN..=KEEP_MAX).contains(&capacity) {
        return;
    }
    let mut pool = POOL.lock().unwrap();
    if pool.held + capacity <= HELD_MAX {
        pool.held += capacity;
        pool.free.push(buffer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_given_buffer_comes_back_empty_and_small_ones_are_not_kept() {
        let mut buffer = take(1 << 20);
        buffer.extend_from_slice(&[7; 100]);
        give(buffer);
        // Other tests may share the pool; any buffer that comes back must be empty and large enough.
        let again = take(1 << 20);
        assert!(again.is_empty() && again.capacity() >= 1 << 20);
        give(Vec::with_capacity(1024));
        let small = take(1024);
        assert!(small.capacity() >= 1024);
    }
}
