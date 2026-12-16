use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;

fn lan(listen: bool) -> LinkOptions {
    LinkOptions {
        listen: listen.then(|| "127.0.0.1:0".parse().unwrap()),
        lan_only: true,
        mdns: false,
        ..Default::default()
    }
}

fn address(link: &Link) -> EndpointAddr {
    EndpointAddr::from(link.id()).with_ip_addr(link.sockets()[0])
}

async fn accept(link: &Link) -> Result<Connection> {
    link.accept().await.context("endpoint closed")?.await
}

fn classical() -> Arc<rustls::crypto::CryptoProvider> {
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    provider.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::X25519];
    Arc::new(provider)
}

#[tokio::test]
async fn aes_gcm_only_where_both_ends_have_aes() {
    for (client_aes, server_aes, expected) in [
        (true, true, "AES-256-GCM"),
        (false, true, "ChaCha20-Poly1305"),
        (true, false, "ChaCha20-Poly1305"),
        (false, false, "ChaCha20-Poly1305"),
    ] {
        let a = SecretKey::generate();
        let b = SecretKey::generate();
        let (client_id, server_id) = (a.public(), b.public());
        let client = Link::with_provider(
            a,
            Arc::new(move |id| id == server_id),
            lan(false),
            provider_for(client_aes),
        )
        .await
        .unwrap();
        let server = Link::with_provider(
            b,
            Arc::new(move |id| id == client_id),
            lan(true),
            provider_for(server_aes),
        )
        .await
        .unwrap();
        let (dialed, accepted) = tokio::join!(client.dial(address(&server)), accept(&server));
        let (dialed, accepted) = (dialed.unwrap(), accepted.unwrap());
        assert_eq!(
            dialed.info().cipher,
            expected,
            "client AES {client_aes}, server AES {server_aes}"
        );
        assert_eq!(accepted.info().cipher, expected);
        client.close().await;
        server.close().await;
    }
}

#[tokio::test]
async fn a_classical_peer_cannot_dial_or_accept_a_hybrid_only_peer() {
    for dialer_is_classical in [false, true] {
        let a = SecretKey::generate();
        let b = SecretKey::generate();
        let client_id = a.public();
        let server_id = b.public();
        let (client_crypto, server_crypto) = if dialer_is_classical {
            (classical(), provider())
        } else {
            (provider(), classical())
        };
        let client = Link::with_provider(
            a,
            Arc::new(move |id| id == server_id),
            lan(false),
            client_crypto,
        )
        .await
        .unwrap();
        let server = Link::with_provider(
            b,
            Arc::new(move |id| id == client_id),
            lan(true),
            server_crypto,
        )
        .await
        .unwrap();

        let refused = tokio::join!(
            client.dial(address(&server)),
            tokio::time::timeout(Duration::from_secs(2), accept(&server)),
        );
        assert!(refused.0.is_err());
        assert!(!matches!(refused.1, Ok(Ok(_))));
        tokio::join!(client.close(), server.close());
    }
}

#[tokio::test]
async fn a_refused_stream_does_not_interrupt_other_requests() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let client_id = a.public();
    let server_id = b.public();
    let client = Link::bind(a, HashSet::from([server_id]), lan(false))
        .await
        .unwrap();
    let server = Link::bind(b, HashSet::from([client_id]), lan(true))
        .await
        .unwrap();

    let (dialed, accepted) = tokio::join!(client.dial(address(&server)), accept(&server));
    let dialed = dialed.unwrap();
    let accepted = accepted.unwrap();
    assert_eq!(dialed.info().key_exchange, "X25519MLKEM768");
    let server_task = async {
        let mut first = accepted.accept().await.unwrap();
        assert_eq!(first.request().await.unwrap(), Request::xs());
        first.ready().await.unwrap();
        let mut other = accepted.accept().await.unwrap();
        assert_eq!(other.request().await.unwrap(), Request::xs());
        other.refuse("refused on purpose".into()).await.unwrap();
        first.write_all(b"still running").await.unwrap();
        first.shutdown().await.unwrap();
        first.confirmed().await;
    };
    let client_task = async {
        let mut first = dialed.open(&Request::xs()).await.unwrap();
        let refusal = dialed.open(&Request::xs()).await.err().unwrap();
        assert!(refusal.to_string().contains("refused on purpose"));
        let mut data = Vec::new();
        first.read_to_end(&mut data).await.unwrap();
        assert_eq!(data, b"still running");
    };
    tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(server_task, client_task);
    })
    .await
    .unwrap();
    tokio::join!(client.close(), server.close());
}

#[tokio::test]
async fn first_bytes_arrive_before_the_answer() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let client_id = a.public();
    let server_id = b.public();
    let client = Link::bind(a, HashSet::from([server_id]), lan(false))
        .await
        .unwrap();
    let server = Link::bind(b, HashSet::from([client_id]), lan(true))
        .await
        .unwrap();
    let (dialed, accepted) = tokio::join!(client.dial(address(&server)), accept(&server));
    let (dialed, accepted) = (dialed.unwrap(), accepted.unwrap());
    let server_task = async {
        let mut first = accepted.accept().await.unwrap();
        assert_eq!(first.request().await.unwrap(), Request::xs());
        // Read before answering: the client did not wait for the answer to send them.
        let mut data = [0; 5];
        first.read_exact(&mut data).await.unwrap();
        assert_eq!(&data, b"hello");
        first.ready().await.unwrap();
        first.write_all(b"welcome").await.unwrap();
        first.shutdown().await.unwrap();
        first.confirmed().await;
        let other = accepted.accept().await.unwrap();
        other.refuse("not this one".into()).await.unwrap();
    };
    let client_task = async {
        let mut first = dialed.open_with(&Request::xs(), b"hello").await.unwrap();
        let mut data = Vec::new();
        first.read_to_end(&mut data).await.unwrap();
        assert_eq!(data, b"welcome");
        let refusal = dialed
            .open_with(&Request::xs(), b"unread")
            .await
            .err()
            .unwrap();
        assert!(refusal.to_string().contains("not this one"));
    };
    tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(server_task, client_task);
    })
    .await
    .unwrap();
    tokio::join!(client.close(), server.close());
}

#[test]
fn only_jumbo_interfaces_raise_the_packet_limit() {
    let largest = |mtus: &[u32]| jumbo_payload(mtus.iter().copied());
    assert_eq!(largest(&[]), None);
    assert_eq!(largest(&[1500, 1280]), None);
    assert_eq!(largest(&[1500, 4000]), Some(3952));
    // A whole batch of ten has to fit into one 64 KiB system call.
    assert_eq!(largest(&[9000, 1500]), Some(6500));
    assert_eq!(largest(&[65_536]), Some(6500));
}
