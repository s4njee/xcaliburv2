//! A scoped archive passphrase; no serialization or diagnostic representation.
use crate::questions::{Answer, Asker, QuestionKind};
use crate::{Error, Result};
use std::cell::RefCell;
use std::sync::Arc;

#[doc(hidden)]
pub use crate::locked::no_core_dumps;
#[doc(hidden)]
pub use crate::questions::Secret;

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

pub(crate) fn can_ask() -> bool {
    ASKER.with(|slot| slot.borrow().is_some())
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
        Some(Answer::Password { password }) => password.into_archive_password().map(Some),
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
