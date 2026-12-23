//! A per-worker secret channel over the existing JSON stream.

use crate::questions::{QuestionId, Secret};
use crate::{Error, Result};
use ring::{
    aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey},
    agreement::{self, EphemeralPrivateKey, UnparsedPublicKey, X25519},
    hkdf::{HKDF_SHA256, Salt},
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const CONTEXT: &[u8] = b"xc worker password protocol 1";
const MAX_PASSWORD: usize = 4096;

pub(super) struct Handshake {
    private: EphemeralPrivateKey,
    pub(super) public: [u8; 32],
}

impl Handshake {
    pub(super) fn new() -> Result<Self> {
        let private = EphemeralPrivateKey::generate(&X25519, &SystemRandom::new())
            .map_err(|_| Error::invalid_request("cannot create a worker password key"))?;
        let public = private
            .compute_public_key()
            .map_err(|_| Error::invalid_request("cannot create a worker password key"))?;
        Ok(Self {
            private,
            public: public.as_ref().try_into().expect("an X25519 public key"),
        })
    }

    pub(super) fn agree(self, peer: [u8; 32]) -> Result<Key> {
        agreement::agree_ephemeral(
            self.private,
            &UnparsedPublicKey::new(&X25519, peer),
            |secret| {
                let salt = Salt::new(HKDF_SHA256, CONTEXT);
                let extracted = salt.extract(secret);
                let info = [CONTEXT];
                let mut key = Zeroizing::new([0u8; 32]);
                extracted.expand(&info, HKDF_SHA256)?.fill(&mut *key)?;
                Ok(Key(key))
            },
        )
        .and_then(|result| result)
        .map_err(|_| Error::invalid_request("cannot agree on a worker password key"))
    }
}

/// The authenticated encryption payload of a worker password answer.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedPassword {
    nonce: [u8; 12],
    ciphertext: Vec<u8>,
}

impl std::fmt::Debug for SealedPassword {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SealedPassword(..)")
    }
}

pub(super) struct Key(Zeroizing<[u8; 32]>);

impl Key {
    fn cipher(&self) -> LessSafeKey {
        LessSafeKey::new(
            UnboundKey::new(&CHACHA20_POLY1305, &*self.0)
                .expect("the session key has the required length"),
        )
    }

    pub(super) fn seal(&self, question: QuestionId, password: Secret) -> Result<SealedPassword> {
        password.validate_password()?;
        let mut nonce = [0; 12];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| Error::invalid_request("cannot create a worker password nonce"))?;
        let mut buffer = Zeroizing::new(Vec::with_capacity(
            password.expose().len() + CHACHA20_POLY1305.tag_len(),
        ));
        buffer.extend_from_slice(password.expose());
        self.cipher()
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(question.0.to_le_bytes()),
                &mut *buffer,
            )
            .map_err(|_| Error::invalid_request("cannot encrypt the worker password"))?;
        Ok(SealedPassword {
            nonce,
            ciphertext: buffer.to_vec(),
        })
    }

    pub(super) fn open(&self, question: QuestionId, sealed: SealedPassword) -> Result<Secret> {
        let invalid =
            || Error::invalid_request("the worker password message could not be verified");
        if sealed.ciphertext.len() > MAX_PASSWORD + CHACHA20_POLY1305.tag_len() {
            return Err(invalid());
        }
        let mut buffer = Zeroizing::new(sealed.ciphertext);
        let plain = self
            .cipher()
            .open_in_place(
                Nonce::assume_unique_for_key(sealed.nonce),
                Aad::from(question.0.to_le_bytes()),
                &mut buffer,
            )
            .map_err(|_| invalid())?;
        let secret = Secret::new(plain.to_vec());
        secret.validate_password()?;
        Ok(secret)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sealed_answer_is_bound_to_its_question() {
        let client = Handshake::new().unwrap();
        let server = Handshake::new().unwrap();
        let (client_public, server_public) = (client.public, server.public);
        let client = client.agree(server_public).unwrap();
        let server = server.agree(client_public).unwrap();
        let secret = b"worker fixture password";
        let id = QuestionId(1);
        let sealed = client.seal(id, Secret::new(secret)).unwrap();
        assert!(server.open(QuestionId(2), sealed.clone()).is_err());
        assert_eq!(server.open(id, sealed).unwrap().expose(), secret);
    }
}
