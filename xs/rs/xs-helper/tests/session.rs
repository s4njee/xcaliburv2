//! Another program's protocol between two endpoints on this computer, without a relay.

use std::collections::HashSet;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use iroh::endpoint::ConnectionError;
use iroh::{Endpoint, EndpointAddr, SecretKey};
use xs_helper::session::{dial, secret_key, Allow, Listener, Refused, NOT_ALLOWED};

const ALPN: &[u8] = b"example/1";
const OLDER: &[u8] = b"example/0";

async fn endpoint(alpns: &[&[u8]]) -> Endpoint {
    let alpns = alpns.iter().map(|alpn| alpn.to_vec()).collect();
    let builder = xs_helper::endpoint_builder(SecretKey::generate(), alpns, true);
    builder.bind_addr("127.0.0.1:0").unwrap().bind().await.unwrap()
}

/// Where the listener is: its ID, and as there is no relay, its sockets.
fn address(endpoint: &Endpoint) -> EndpointAddr {
    endpoint.bound_sockets().into_iter().fold(EndpointAddr::from(endpoint.id()), EndpointAddr::with_ip_addr)
}

async fn soon<T>(work: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(60), work).await.expect("no answer within a minute")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_known_peer_is_let_in_and_heard() {
    let (server, client) = (endpoint(&[ALPN]).await, endpoint(&[]).await);
    let to = address(&server);
    let listener = Listener::new(server, Allow::Only([client.id()].into()));
    let id = client.id();
    let serving = tokio::spawn(async move {
        let connection = listener.next().await.unwrap().admit().await.unwrap();
        assert_eq!(connection.remote_id(), id);
        let (mut send, mut receive) = connection.accept_bi().await.unwrap();
        let said = receive.read_to_end(100).await.unwrap();
        send.write_all(&said.to_ascii_uppercase()).await.unwrap();
        send.finish().unwrap();
        connection.closed().await;
    });
    soon(async {
        // The other end knows only the second of the two names.
        let connection = dial(&client, to, &[b"example/2".to_vec(), ALPN.to_vec()]).await.unwrap();
        assert_eq!(connection.alpn(), ALPN);
        let (mut send, mut receive) = connection.open_bi().await.unwrap();
        send.write_all(b"hello").await.unwrap();
        send.finish().unwrap();
        assert_eq!(receive.read_to_end(100).await.unwrap(), b"HELLO");
        connection.close(0u32.into(), b"done");
        serving.await.unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_is_not_on_the_list_is_refused_and_the_next_is_served() {
    let (server, known, stranger) = (endpoint(&[ALPN]).await, endpoint(&[]).await, endpoint(&[]).await);
    let to = address(&server);
    let listener = Listener::new(server, Allow::Only([known.id()].into()));
    let arriving = async {
        let refused = listener.next().await.unwrap().admit().await;
        assert!(matches!(refused, Err(Refused::NotAllowed(peer)) if peer == stranger.id()));
        listener.next().await.unwrap().admit().await.unwrap()
    };
    let asking = async {
        // The handshake itself succeeds: it is how the listener learns who this is.
        let connection = dial(&stranger, to.clone(), &[ALPN.to_vec()]).await.unwrap();
        match connection.closed().await {
            ConnectionError::ApplicationClosed(close) => assert_eq!(close.error_code, NOT_ALLOWED.into()),
            other => panic!("{other}"),
        }
        assert!(connection.open_bi().await.is_err());
        dial(&known, to.clone(), &[ALPN.to_vec()]).await.unwrap()
    };
    let (server_side, _client_side) = soon(async { tokio::join!(arriving, asking) }).await;
    assert_eq!(server_side.remote_id(), known.id());
}

#[tokio::test(flavor = "multi_thread")]
async fn another_protocol_gets_no_connection() {
    let (server, client) = (endpoint(&[ALPN]).await, endpoint(&[]).await);
    let to = address(&server);
    let listener = Listener::new(server, Allow::Anyone);
    assert!(dial(&client, to.clone(), &[]).await.unwrap_err().to_string().contains("no protocol"));
    let older = [OLDER.to_vec()];
    // The listener's end can close before it has an arrival to give, and the client's can wait long
    // for the reason: the first to know settles it.
    soon(async {
        tokio::select! {
            arrival = async { listener.next().await.unwrap().admit().await } => {
                assert!(matches!(arrival, Err(Refused::Handshake(_))));
            }
            connection = dial(&client, to, &older) => assert!(connection.is_err()),
        }
    })
    .await;
}

#[test]
fn an_empty_list_lets_nobody_in() {
    let peer = SecretKey::generate().public();
    assert!(!Allow::Only(HashSet::new()).permits(peer));
    assert!(Allow::Only([peer].into()).permits(peer));
    assert!(Allow::Anyone.permits(peer));
}

#[test]
fn a_key_is_made_once_and_only_its_owner_reads_it() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("config/secret.key");
    let first = secret_key(&path).unwrap();
    assert_eq!(secret_key(&path).unwrap().public(), first.public());
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    // A damaged key is an error, not a new ID.
    std::fs::write(&path, b"short").unwrap();
    assert!(secret_key(&path).unwrap_err().to_string().contains("not a 32-byte key"));
    assert_eq!(std::fs::read(&path).unwrap(), b"short");
}
