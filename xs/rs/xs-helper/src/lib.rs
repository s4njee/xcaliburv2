//! The iroh endpoint shared by xs-helper and the xsend inbox protocol, and what other programs need
//! to reach a computer by its ID ([`session`]).

pub mod lan;
pub mod session;

use std::sync::Arc;

use iroh::{
    endpoint::{presets, Builder},
    Endpoint, RelayMode, SecretKey,
};

/// N0 supplies signed endpoint lookup, UDP hole punching, and relay fallback.
/// LAN-only endpoints use explicit addresses and skip external services.
pub fn endpoint_builder(key: SecretKey, alpns: Vec<Vec<u8>>, lan_only: bool) -> Builder {
    let builder = if lan_only {
        Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled)
    } else {
        Endpoint::builder(presets::N0)
    };
    builder.crypto_provider(crypto_provider()).secret_key(key).alpns(alpns)
}

/// Prefer the hybrid TLS 1.3 group even if a dependency changes the provider's default order.
pub fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(preferred_provider(xs_wire::hardware::has_aes()))
}

/// Offer exactly the hybrid group when the caller requires it.
pub fn hybrid_only_provider() -> Arc<rustls::crypto::CryptoProvider> {
    let mut provider = preferred_provider(xs_wire::hardware::has_aes());
    provider.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::X25519MLKEM768];
    Arc::new(provider)
}

fn preferred_provider(has_aes: bool) -> rustls::crypto::CryptoProvider {
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    provider.kx_groups.sort_by_key(|group| !post_quantum(group.name()));
    if !has_aes {
        provider.cipher_suites.sort_by_key(|suite| suite.suite() != rustls::CipherSuite::TLS13_CHACHA20_POLY1305_SHA256);
    }
    provider
}

pub fn post_quantum(group: rustls::NamedGroup) -> bool {
    use rustls::NamedGroup;
    matches!(group, NamedGroup::X25519MLKEM768 | NamedGroup::secp256r1MLKEM768 | NamedGroup::MLKEM768 | NamedGroup::MLKEM1024)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::CipherSuite;

    #[test]
    fn software_aes_hosts_prefer_chacha_in_both_providers() {
        let default = rustls::crypto::aws_lc_rs::default_provider();
        let portable = preferred_provider(false);
        assert_eq!(preferred_provider(true).cipher_suites, default.cipher_suites);
        assert_eq!(portable.cipher_suites[0].suite(), CipherSuite::TLS13_CHACHA20_POLY1305_SHA256);
        assert!(portable.cipher_suites.iter().any(|suite| suite.suite() == CipherSuite::TLS13_AES_128_GCM_SHA256));
        assert_eq!(crypto_provider().cipher_suites, hybrid_only_provider().cipher_suites);
        let default_order: Vec<_> = default.cipher_suites.iter().map(|suite| suite.suite()).collect();
        let local_order: Vec<_> = crypto_provider().cipher_suites.iter().map(|suite| suite.suite()).collect();
        eprintln!(
            "hardware AES: {}; upstream TLS order: {default_order:?}; helper order: {local_order:?}",
            xs_wire::hardware::has_aes()
        );
    }
}
