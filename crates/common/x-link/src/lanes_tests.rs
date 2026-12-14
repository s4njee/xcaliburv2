use super::*;

fn provisional(selector: u8, key: u8) -> LaneCredentials {
    LaneCredentials {
        selector: [selector; SELECTOR_LEN],
        secret: Zeroizing::new([key; PROOF_LEN]),
    }
}

async fn listener(
    key: &SecretKey,
    fast_aes: bool,
    trust: impl Fn(EndpointId) -> bool + Send + Sync + 'static,
) -> Arc<LaneListener> {
    Arc::new(
        LaneListener::bind("127.0.0.1:0".parse().unwrap(), key, fast_aes, trust)
            .await
            .unwrap(),
    )
}

#[tokio::test]
async fn authorized_lanes_carry_data_and_resume_with_hybrid_key_exchange() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let peer = a.public();
    let server = listener(&b, true, move |id| id == peer).await;
    let serving = tokio::spawn(server.clone().serve());
    let mut pending = server.register(peer, provisional(1, 2), 2, true).unwrap();
    assert_eq!(pending.cipher(), LaneCipher::Aes256Gcm);
    let client = LaneClient::new(&a, b.public(), pending.cipher()).unwrap();
    let address = server.local_addr().unwrap();
    let tickets = provisional(1, 2);
    let mut first = client.open(address, &tickets, 0).await.unwrap();
    assert_eq!(
        first.get_ref().1.negotiated_cipher_suite().unwrap().suite(),
        rustls::CipherSuite::TLS13_AES_256_GCM_SHA384,
    );
    let mut accepted = pending.receive(0).await.unwrap();
    first.write_all(b"outbound").await.unwrap();
    first.flush().await.unwrap();
    let mut read = [0; 8];
    accepted.read_exact(&mut read).await.unwrap();
    assert_eq!(&read, b"outbound");
    assert!(pending.receive(0).await.is_err());
    assert!(
        tokio::time::timeout(Duration::from_millis(20), pending.receive(1))
            .await
            .is_err()
    );

    let mut second = client.open(address, &tickets, 1).await.unwrap();
    assert_eq!(
        second.get_ref().1.handshake_kind(),
        Some(rustls::HandshakeKind::Resumed)
    );
    let mut accepted = pending.receive(1).await.unwrap();
    accepted.write_all(b"response").await.unwrap();
    accepted.flush().await.unwrap();
    second.read_exact(&mut read).await.unwrap();
    assert_eq!(&read, b"response");

    let fallback = server.register(peer, provisional(3, 4), 1, false).unwrap();
    assert_eq!(fallback.cipher(), LaneCipher::ChaCha20Poly1305);
    let client = LaneClient::new(&a, b.public(), fallback.cipher()).unwrap();
    let lane = client.open(address, &provisional(3, 4), 0).await.unwrap();
    assert_eq!(
        lane.get_ref().1.negotiated_cipher_suite().unwrap().suite(),
        rustls::CipherSuite::TLS13_CHACHA20_POLY1305_SHA256,
    );
    assert_eq!(fallback.collect().await.unwrap().len(), 1);
    serving.abort();
}

#[tokio::test]
async fn lanes_reject_foreign_sessions_unknown_peers_and_used_slots() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let peer = a.public();
    let server = listener(&b, false, move |id| id == peer).await;
    let serving = tokio::spawn(server.clone().serve());
    let address = server.local_addr().unwrap();
    let pending = server.register(peer, provisional(1, 2), 1, true).unwrap();
    assert_eq!(pending.cipher(), LaneCipher::ChaCha20Poly1305);
    let other = server.register(peer, provisional(3, 4), 1, false).unwrap();
    let client = LaneClient::new(&a, b.public(), pending.cipher()).unwrap();
    let stranger = LaneClient::new(&SecretKey::generate(), b.public(), pending.cipher()).unwrap();
    assert!(stranger.open(address, &provisional(1, 2), 0).await.is_err());
    assert!(client.open(address, &provisional(99, 2), 0).await.is_err());
    assert!(client.open(address, &provisional(3, 2), 0).await.is_err());
    let lane = client.open(address, &provisional(1, 2), 0).await.unwrap();
    assert!(client.open(address, &provisional(1, 2), 0).await.is_err());
    assert_eq!(pending.collect().await.unwrap().len(), 1);
    drop(lane);
    drop(other);
    assert!(client.open(address, &provisional(3, 4), 0).await.is_err());
    serving.abort();
}

#[tokio::test]
async fn a_replacement_requires_the_live_offer_and_a_new_handshake() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let peer = a.public();
    let server = listener(&b, true, move |id| id == peer).await;
    let serving = tokio::spawn(server.clone().serve());
    let address = server.local_addr().unwrap();
    let mut pending = server.register(peer, provisional(1, 2), 1, true).unwrap();
    let credentials = provisional(1, 2);
    let client = LaneClient::new(&a, b.public(), pending.cipher()).unwrap();

    let mut slot = pending.take_slot(0).unwrap();
    assert!(pending.take_slot(0).is_err());
    drop(pending);
    assert!(slot.allow_replacement().is_err());
    let first = client.open(address, &credentials, 0).await.unwrap();
    let accepted = slot.receive().await.unwrap();
    drop(first);
    drop(accepted);
    assert!(client.open(address, &credentials, 0).await.is_err());

    slot.allow_replacement().unwrap();
    assert!(slot.allow_replacement().is_err());
    assert!(client.open(address, &provisional(1, 3), 0).await.is_err());
    let mut replacement = client.open(address, &credentials, 0).await.unwrap();
    let mut accepted = slot.receive().await.unwrap();
    replacement.write_all(b"moved").await.unwrap();
    replacement.flush().await.unwrap();
    let mut received = [0; 5];
    accepted.read_exact(&mut received).await.unwrap();
    assert_eq!(&received, b"moved");
    drop(slot);
    assert!(client.open(address, &credentials, 0).await.is_err());
    serving.abort();
}

#[tokio::test]
async fn a_captured_lane_proof_is_refused_on_a_fresh_tls_connection() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let peer = a.public();
    let server = listener(&b, false, move |id| id == peer).await;
    let serving = tokio::spawn(server.clone().serve());
    let address = server.local_addr().unwrap();
    let pending = server.register(peer, provisional(1, 2), 1, false).unwrap();
    let credentials = provisional(1, 2);
    let client = LaneClient::new(&a, b.public(), pending.cipher()).unwrap();
    let name = rustls::pki_types::ServerName::IpAddress(address.ip().into());

    // Capture a legitimate binding without consuming its slot, so only the TLS session
    // boundary makes a replay on the next socket invalid.
    let socket = TcpStream::connect(address).await.unwrap();
    let original = client.tls.connect(name.clone(), socket).await.unwrap();
    let mut frame = Zeroizing::new([0; PREFACE_LEN]);
    frame[..SELECTOR_LEN].copy_from_slice(&credentials.selector);
    original
        .get_ref()
        .1
        .export_keying_material(
            &mut frame[SELECTOR_LEN + 1..],
            PROOF_LABEL,
            Some(credentials.context(0).as_ref()),
        )
        .unwrap();
    drop(original);
    let socket = TcpStream::connect(address).await.unwrap();
    let mut replay = client.tls.connect(name, socket).await.unwrap();
    replay.write_all(frame.as_ref()).await.unwrap();
    replay.flush().await.unwrap();
    assert!(
        tokio::time::timeout(DIAL_LIMIT, replay.read_u8())
            .await
            .unwrap()
            .is_err()
    );
    client.open(address, &credentials, 0).await.unwrap();
    assert_eq!(pending.collect().await.unwrap().len(), 1);
    serving.abort();
}
