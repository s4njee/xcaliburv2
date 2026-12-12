//! A scoped archive passphrase; no serialization or diagnostic representation.
use crate::questions::{Answer, Asker, QuestionKind};
use crate::{Error, Result};
use std::cell::RefCell;
use std::sync::Arc;

#[doc(hidden)]
pub struct Secret(Vec<u8>);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl Secret {
    #[doc(hidden)]
    pub fn from_input(mut bytes: Vec<u8>) -> Result<Self> {
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
        }
        Self::from_bytes(bytes)
    }

    pub(crate) fn from_answer(secret: crate::questions::Secret) -> Result<Arc<Self>> {
        Self::from_bytes(secret.expose().to_vec()).map(Arc::new)
    }

    fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        let source = crate::questions::Secret::new(bytes);
        let bytes = source.expose();
        if bytes.is_empty() || bytes.contains(&0) || bytes.len() > 4096 {
            return Err(Error::invalid_request(
                "archive password must contain 1 to 4096 non-NUL bytes",
            ));
        }
        let mut terminated = Vec::with_capacity(bytes.len() + 1);
        terminated.extend_from_slice(bytes);
        terminated.push(0);
        Ok(Self(terminated))
    }
    #[cfg(feature = "libarchive")]
    pub(crate) fn as_utf8(&self) -> Result<&str> {
        std::str::from_utf8(&self.0[..self.0.len() - 1])
            .map_err(|_| Error::invalid_request("7z passwords must be UTF-8"))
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
    static ASKER: RefCell<Option<Arc<Asker>>> = const { RefCell::new(None) };
    static ENCRYPTION: RefCell<Option<ZipEncryption>> = const{RefCell::new(None)};
}
pub(crate) fn current() -> Option<Arc<Secret>> {
    PASSWORD.with(|password| password.borrow().clone())
}
#[cfg(feature = "libarchive")]
pub(crate) fn writing() -> Option<ZipEncryption> {
    ENCRYPTION.with(|option| *option.borrow())
}

pub(crate) fn with_questions<T>(asker: Option<Arc<Asker>>, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<Arc<Asker>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            ASKER.with(|slot| slot.replace(self.0.take()));
        }
    }
    let _restore = Restore(ASKER.with(|slot| slot.replace(asker)));
    run()
}

pub(crate) fn ask(
    archive: &std::path::Path,
    member: Option<&std::path::Path>,
    attempt: u32,
) -> Result<Option<Arc<Secret>>> {
    let Some(asker) = ASKER.with(|slot| slot.borrow().clone()) else {
        return Ok(None);
    };
    match asker.ask(QuestionKind::Password {
        archive: archive.to_owned(),
        member: member.map(std::path::Path::to_owned),
        attempt,
        headers_encrypted: member.is_none(),
    })? {
        Some(Answer::Password { password }) => Secret::from_answer(password).map(Some),
        Some(Answer::Skip) | None => Ok(None),
        _ => unreachable!("the question mailbox validates answer types"),
    }
}

pub(crate) fn unsupported_rar() -> Error {
    Error::new(
        crate::ErrorKind::UnsupportedMethod {
            method: "RAR encryption".into(),
        },
        "the archive backend cannot decrypt encrypted RAR archives",
    )
}

pub(crate) fn accepted(password: Arc<Secret>) {
    PASSWORD.with(|slot| slot.replace(Some(password)));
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
