//! Memory owned by a direct TCP key or its control frame.

use std::io;
use std::ptr::{self, NonNull};
use std::sync::Mutex;

use aws_lc_sys as lc;
use xs_wire::algorithms::Aead;
use zeroize::Zeroize;

pub(crate) const KEY_LEN: usize = 32;
pub(crate) const TAG_LEN: usize = 16;

pub(crate) struct SecretMemory {
    base: NonNull<u8>,
    len: usize,
    _core_dumps: CoreDumpGuard,
}

// SAFETY: this allocation belongs to the owner. Mutation requires exclusive access.
unsafe impl Send for SecretMemory {}
unsafe impl Sync for SecretMemory {}

impl SecretMemory {
    pub(crate) fn new(len: usize) -> io::Result<Self> {
        let core_dumps = CoreDumpGuard::new()?;
        let mapped_len = len.max(1);
        // SAFETY: an anonymous mapping is zeroed and page-aligned. Using a separate
        // mapping keeps locking or unmapping it independent of other allocations.
        let base = unsafe {
            libc::mmap(ptr::null_mut(), mapped_len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0)
        };
        if base == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the mapping is live. These are best-effort additions to core dump suppression.
        unsafe {
            libc::mlock(base, mapped_len);
            #[cfg(target_os = "linux")]
            libc::madvise(base, mapped_len, libc::MADV_DONTDUMP);
        }
        Ok(Self { base: NonNull::new(base.cast()).unwrap(), len, _core_dumps: core_dumps })
    }
}

impl AsRef<[u8]> for SecretMemory {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: the non-null mapping remains live while borrowed.
        unsafe { std::slice::from_raw_parts(self.base.as_ptr(), self.len) }
    }
}

impl AsMut<[u8]> for SecretMemory {
    fn as_mut(&mut self) -> &mut [u8] {
        // SAFETY: the mapping is live and exclusively borrowed.
        unsafe { std::slice::from_raw_parts_mut(self.base.as_ptr(), self.len) }
    }
}

impl Drop for SecretMemory {
    fn drop(&mut self) {
        self.as_mut().zeroize();
        // SAFETY: this is our live mapping. Unmapping also releases its memory lock.
        unsafe { libc::munmap(self.base.as_ptr().cast(), self.len.max(1)) };
    }
}

pub(crate) fn extract(salt: &[u8], key: &[u8]) -> io::Result<SecretMemory> {
    let mut prk = SecretMemory::new(KEY_LEN)?;
    let mut len = 0;
    // SAFETY: the output is large enough for SHA-256 and all input slices are live.
    let extracted = unsafe {
        lc::HKDF_extract(
            prk.as_mut().as_mut_ptr(),
            &mut len,
            lc::EVP_sha256(),
            key.as_ptr(),
            key.len(),
            salt.as_ptr(),
            salt.len(),
        )
    };
    if extracted != 1 || len != KEY_LEN {
        return Err(io::Error::other("cannot derive the direct session key"));
    }
    Ok(prk)
}

pub(crate) fn expand(prk: &[u8], info: &[u8]) -> io::Result<SecretMemory> {
    let mut key = SecretMemory::new(KEY_LEN)?;
    // SAFETY: the output is writable for KEY_LEN bytes and both input slices are live.
    let expanded = unsafe {
        lc::HKDF_expand(key.as_mut().as_mut_ptr(), KEY_LEN, lc::EVP_sha256(), prk.as_ptr(), prk.len(), info.as_ptr(), info.len())
    };
    if expanded != 1 {
        return Err(io::Error::other("cannot derive a direct record key"));
    }
    Ok(key)
}

/// Keep AWS-LC's expanded AEAD state in place so it gets the same protection as the raw key.
pub(crate) struct RecordKey(SecretMemory);

impl RecordKey {
    pub(crate) fn new(algorithm: Aead, key: &[u8]) -> io::Result<Self> {
        let mut memory = SecretMemory::new(std::mem::size_of::<lc::EVP_AEAD_CTX>())?;
        aws_lc_rs::init();
        // SAFETY: the page-aligned mapping fits the context and stays put until cleanup.
        let initialized = unsafe {
            let ctx = memory.as_mut().as_mut_ptr().cast();
            let aead = match algorithm {
                Aead::Aes256Gcm => lc::EVP_aead_aes_256_gcm(),
                Aead::ChaCha20Poly1305 => lc::EVP_aead_chacha20_poly1305(),
            };
            lc::EVP_AEAD_CTX_zero(ctx);
            lc::EVP_AEAD_CTX_init(ctx, aead, key.as_ptr(), key.len(), TAG_LEN, ptr::null_mut())
        };
        let record_key = Self(memory);
        if initialized != 1 {
            return Err(io::Error::other("cannot initialize a direct record key"));
        }
        Ok(record_key)
    }

    pub(crate) fn seal(&self, nonce: &[u8; 12], record: &mut [u8]) -> io::Result<()> {
        let plain_len = record.len() - TAG_LEN;
        let mut sealed_len = 0;
        let data = record.as_mut_ptr();
        // SAFETY: the caller supplies TAG_LEN bytes of extra capacity. AWS-LC supports
        // exact in-place encryption and concurrent use of both direct AEAD contexts.
        let sealed = unsafe {
            lc::EVP_AEAD_CTX_seal(
                self.0.base.as_ptr().cast(),
                data,
                &mut sealed_len,
                record.len(),
                nonce.as_ptr(),
                nonce.len(),
                data,
                plain_len,
                ptr::null(),
                0,
            )
        };
        if sealed != 1 || sealed_len != record.len() {
            return Err(io::Error::other("cannot seal a direct record"));
        }
        Ok(())
    }

    pub(crate) fn open(&self, nonce: &[u8; 12], record: &mut [u8]) -> Option<usize> {
        let mut plain_len = 0;
        let data = record.as_mut_ptr();
        // SAFETY: the whole record is live and AWS-LC supports exact in-place decryption
        // and concurrent use of both direct AEAD contexts.
        let opened = unsafe {
            lc::EVP_AEAD_CTX_open(
                self.0.base.as_ptr().cast(),
                data,
                &mut plain_len,
                record.len(),
                nonce.as_ptr(),
                nonce.len(),
                data,
                record.len(),
                ptr::null(),
                0,
            )
        };
        (opened == 1 && plain_len + TAG_LEN == record.len()).then_some(plain_len)
    }
}

impl Drop for RecordKey {
    fn drop(&mut self) {
        // SAFETY: even on failed initialization, AWS-LC leaves a cleanable context.
        unsafe { lc::EVP_AEAD_CTX_cleanup(self.0.as_mut().as_mut_ptr().cast()) };
    }
}

// Dumpability is a process property. Keep it disabled until the last concurrent
// allocation has wiped its bytes, including keys owned by a finishing accept thread.
struct CoreDumpGuard;

#[derive(Default)]
struct CoreDumpState {
    users: usize,
    previous: Option<DumpSetting>,
}

static CORE_DUMPS: Mutex<CoreDumpState> = Mutex::new(CoreDumpState { users: 0, previous: None });

impl CoreDumpGuard {
    fn new() -> io::Result<Self> {
        let mut state = CORE_DUMPS.lock().unwrap();
        if state.users == 0 {
            state.previous = DumpSetting::disable()?;
        }
        state.users += 1;
        Ok(Self)
    }
}

impl Drop for CoreDumpGuard {
    fn drop(&mut self) {
        let mut state = CORE_DUMPS.lock().unwrap();
        state.users -= 1;
        if state.users == 0 {
            if let Some(previous) = state.previous.take() {
                previous.restore();
            }
        }
    }
}

#[cfg(target_os = "linux")]
struct DumpSetting;

#[cfg(target_os = "linux")]
impl DumpSetting {
    fn disable() -> io::Result<Option<Self>> {
        // SAFETY: PR_GET_DUMPABLE has no pointer arguments.
        match unsafe { libc::prctl(libc::PR_GET_DUMPABLE, 0, 0, 0, 0) } {
            0 => Ok(None),
            // SAFETY: PR_SET_DUMPABLE takes an integer value.
            1 if unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } == 0 => Ok(Some(Self)),
            1 | -1 => Err(io::Error::last_os_error()),
            _ => Err(io::Error::other("cannot temporarily change the process core dump policy")),
        }
    }

    fn restore(self) {
        // SAFETY: these prctl operations use integer arguments only.
        unsafe {
            if libc::prctl(libc::PR_GET_DUMPABLE, 0, 0, 0, 0) == 0 {
                libc::prctl(libc::PR_SET_DUMPABLE, 1, 0, 0, 0);
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn core_dumps_stay_disabled_until_the_last_secret_is_gone() {
        const CHILD: &str = "XS_TEST_DIRECT_SECRET_CHILD";
        if std::env::var_os(CHILD).is_none() {
            // The dump setting is process-wide. Test the transition in a fresh process
            // where other transfer and key tests cannot affect the counter.
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "direct_secret::tests::core_dumps_stay_disabled_until_the_last_secret_is_gone"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        // SAFETY: these prctl operations use only integer arguments.
        let dumpable = || unsafe { libc::prctl(libc::PR_GET_DUMPABLE, 0, 0, 0, 0) };
        assert_eq!(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 1, 0, 0, 0) }, 0);
        let mut first = SecretMemory::new(KEY_LEN).unwrap();
        first.as_mut().fill(7);
        assert_eq!(dumpable(), 0);
        let second = std::thread::spawn(|| SecretMemory::new(KEY_LEN).unwrap()).join().unwrap();
        drop(first);
        assert_eq!(dumpable(), 0);
        drop(second);
        assert_eq!(dumpable(), 1);
        assert_eq!(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) }, 0);
        drop(SecretMemory::new(KEY_LEN).unwrap());
        assert_eq!(dumpable(), 0);
    }
}

#[cfg(target_os = "macos")]
struct DumpSetting(libc::rlim_t);

#[cfg(target_os = "macos")]
impl DumpSetting {
    fn disable() -> io::Result<Option<Self>> {
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: limit is writable and initialized for getrlimit and setrlimit.
        if unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut limit) } != 0 {
            return Err(io::Error::last_os_error());
        }
        if limit.rlim_cur == 0 {
            return Ok(None);
        }
        let previous = Self(limit.rlim_cur);
        limit.rlim_cur = 0;
        if unsafe { libc::setrlimit(libc::RLIMIT_CORE, &limit) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Some(previous))
    }

    fn restore(self) {
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: limit is writable and initialized for getrlimit and setrlimit.
        unsafe {
            if libc::getrlimit(libc::RLIMIT_CORE, &mut limit) == 0 && limit.rlim_cur == 0 {
                limit.rlim_cur = self.0.min(limit.rlim_max);
                libc::setrlimit(libc::RLIMIT_CORE, &limit);
            }
        }
    }
}
