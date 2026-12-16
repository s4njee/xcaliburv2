use super::*;
use iroh::SecretKey;

fn addresses(packet: &[u8]) -> Vec<(EndpointId, Vec<SocketAddr>)> {
    match read(packet) {
        Some(Heard::Peers(peers)) => peers
            .into_iter()
            .map(|(id, data)| (id, data.ip_addrs().copied().collect()))
            .collect(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_answer_has_every_address_and_fits_in_a_packet() {
    let id = SecretKey::from_bytes(&[7; 32]).public();
    let mut sent = vec![
        SocketAddr::from(([192, 0, 2, 1], 47820)),
        SocketAddr::from(([203, 0, 113, 9], 1024)),
        "[2001:db8::7]:47820".parse().unwrap(),
    ];
    assert_eq!(answer(id, std::iter::empty()), None);
    let packet = answer(id, sent.iter().copied()).unwrap();
    let found = addresses(&packet);
    sent.sort_unstable();
    assert_eq!(found, [(id, sent)]);
    let text = format!("user-data={}", crate::fingerprint(id));
    assert!(
        packet
            .windows(text.len())
            .any(|part| part == text.as_bytes())
    );

    let many = (0..200).map(|n| SocketAddr::new(Ipv6Addr::from(n << 64 | 1).into(), 1));
    let packet = answer(id, many).unwrap();
    assert!(packet.len() <= LARGEST_PACKET, "{}", packet.len());
    assert_eq!(addresses(&packet)[0].1.len(), MOST_ADDRESSES);
}

#[test]
fn only_questions_about_xsh_count() {
    assert_eq!(read(&question()), Some(Heard::Question));
    let mut other = Message::new(0, MessageType::Query, OpCode::Query);
    other.add_query(Query::query(
        Name::from_str("_ipp._tcp.local.").unwrap(),
        RecordType::PTR,
    ));
    assert_eq!(read(&other.to_vec().unwrap()), None);
    assert_eq!(read(b"garbage"), None);
}

#[cfg(target_os = "linux")]
#[test]
fn the_kernel_drops_what_is_not_about_xsh() {
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    socket2::SockRef::from(&socket)
        .attach_filter(&filter())
        .unwrap();
    let wait = Some(Duration::from_millis(100));
    socket.set_read_timeout(wait).unwrap();
    let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut buffer = [0; LARGEST_PACKET];
    let mut passes = |packet: &[u8]| {
        sender
            .send_to(packet, socket.local_addr().unwrap())
            .unwrap();
        socket
            .recv(&mut buffer)
            .ok()
            .inspect(|length| assert_eq!(*length, packet.len()))
    };

    let id = SecretKey::from_bytes(&[9; 32]).public();
    let answer = answer(id, [([192, 0, 2, 1], 1).into()].into_iter()).unwrap();
    assert!(passes(&question()).is_some());
    assert!(passes(&answer).is_some());
    // Some versions start with the name of the peer.
    let mut named = Message::new(0, MessageType::Response, OpCode::Query);
    named.add_answer(Record::from_rdata(
        Name::from_str(&format!("{}.{SERVICE}", peer_label(id))).unwrap(),
        120,
        RData::TXT(TXT::try_new([*b"a=b"].into_iter()).unwrap()),
    ));
    assert!(passes(&named.to_vec().unwrap()).is_some());

    let mut printer = question();
    printer[14..17].copy_from_slice(b"ipp");
    assert!(passes(&printer).is_none());
    assert!(passes(b"short").is_none());
}

#[tokio::test(start_paused = true)]
async fn a_lookup_tells_what_changes_and_then_ends() {
    let me = SecretKey::from_bytes(&[1; 32]).public();
    let peer = SecretKey::from_bytes(&[2; 32]).public();
    let shared = Arc::new(Shared {
        sockets: [None, None],
        id: me,
        advertise: false,
        answer: Mutex::default(),
        announce: Notify::new(),
        peers: Mutex::default(),
        learned: watch::Sender::new(0),
    });
    let listening = tokio::spawn(std::future::pending::<()>()).abort_handle();
    let lan = Lan {
        shared: shared.clone(),
        listening,
    };
    let data = |port| {
        let address = SocketAddr::from(([192, 0, 2, 1], port));
        EndpointData::from_iter([iroh::TransportAddr::Ip(address)])
    };
    let ports = |item: Option<Result<Item, Error>>| {
        let item = item.unwrap().unwrap();
        let ports = item.endpoint_info().ip_addrs().map(|a| a.port());
        ports.collect::<Vec<_>>()
    };

    let mut found = lan.resolve(peer).unwrap();
    let later = shared.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        later.learn(vec![(me, data(1)), (peer, data(2))]);
        later.learn(vec![(peer, data(2))]);
        tokio::time::sleep(Duration::from_secs(2)).await;
        later.learn(vec![(peer, data(3))]);
    });
    let start = Instant::now();
    assert_eq!(ports(found.next().await), [2]);
    assert_eq!(start.elapsed().as_millis() / 10, 4);
    assert_eq!(ports(found.next().await), [3]);
    assert!(found.next().await.is_none());
    assert_eq!(start.elapsed().as_secs(), LOOKUP.as_secs());
    assert!(!shared.peers.lock().unwrap().contains_key(&me));

    // Known already.
    let start = Instant::now();
    assert_eq!(ports(lan.resolve(peer).unwrap().next().await), [3]);
    assert!(start.elapsed().is_zero());
    // Too old.
    tokio::time::advance(TTL).await;
    assert!(lan.resolve(peer).unwrap().next().await.is_none());
}
