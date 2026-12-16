//! A scoped archive passphrase; no serialization or diagnostic representation.
use crate::{Error, Result};
use std::cell::RefCell;
use std::sync::Arc;

#[doc(hidden)]
pub struct Secret(Vec<u8>);
impl Secret {
    #[doc(hidden)]
    pub fn from_input(mut bytes: Vec<u8>) -> Result<Self> {
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
        }
        let mut secret = Self(bytes);
        if secret.0.is_empty() || secret.0.contains(&0) || secret.0.len() > 4096 {
            return Err(Error::invalid_request(
                "archive password must contain 1 to 4096 non-NUL bytes",
            ));
        }
        secret.0.push(0);
        Ok(secret)
    }
    #[doc(hidden)]
    pub fn expose(&self) -> &[u8] {
        &self.0[..self.0.len() - 1]
    }
    #[cfg(feature = "libarchive")]
    pub(crate) fn as_ptr(&self) -> *const libc::c_char {
        self.0.as_ptr().cast()
    }
}
impl Drop for Secret {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            // SAFETY: this exclusive byte reference stays valid for the write.
            unsafe {
                std::ptr::write_volatile(byte, 0);
            }
        }
    }
}
#[doc(hidden)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ZipEncryption {
    Aes,
    ZipCrypto,
}

thread_local! {
    static PASSWORD: RefCell<Option<Arc<Secret>>> = const{RefCell::new(None)};
    static ENCRYPTION: RefCell<Option<ZipEncryption>> = const{RefCell::new(None)};
}
pub(crate) fn current() -> Option<Arc<Secret>> {
    PASSWORD.with(|password| password.borrow().clone())
}
#[cfg(feature = "libarchive")]
pub(crate) fn writing() -> Option<ZipEncryption> {
    ENCRYPTION.with(|option| *option.borrow())
}

#[doc(hidden)]
pub fn with<T>(
    password: Option<Arc<Secret>>,
    encryption: Option<ZipEncryption>,
    run: impl FnOnce() -> T,
) -> T {
    struct Restore(Option<Arc<Secret>>, Option<ZipEncryption>);
    impl Drop for Restore {
        fn drop(&mut self) {
            PASSWORD.with(|slot| {
                slot.replace(self.0.take());
            });
            ENCRYPTION.with(|slot| {
                slot.replace(self.1.take());
            });
        }
    }
    let _restore = Restore(
        PASSWORD.with(|slot| slot.replace(password)),
        ENCRYPTION.with(|slot| slot.replace(encryption)),
    );
    run()
}
