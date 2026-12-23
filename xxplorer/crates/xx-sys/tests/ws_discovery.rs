//! N13: WS-Discovery against a stand-in Windows machine on loopback: it answers a probe with
//! where its metadata is, and the metadata names it. A machine that never answers its metadata
//! fails within the timeout instead of hanging.
#![cfg(target_os = "linux")]

use std::io::{Read, Write};
use std::net::{TcpListener, UdpSocket};
use std::time::{Duration, Instant};

use xx_sys::nearby::wsd;

#[test]
fn a_windows_machine_is_found_and_named() {
    let http = TcpListener::bind("127.0.0.1:0").unwrap();
    let http_port = http.local_addr().unwrap().port();
    let responder = UdpSocket::bind("127.0.0.1:0").unwrap();
    let target = responder.local_addr().unwrap();
    let endpoint = "urn:uuid:11111111-2222-4333-8444-555555555555";
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        let (n, from) = responder.recv_from(&mut buf).unwrap();
        let probe = String::from_utf8_lossy(&buf[..n]).into_owned();
        assert!(probe.contains("pub:Computer"), "{probe}");
        let reply = format!(
            "<soap:Envelope><soap:Body><wsd:ProbeMatches><wsd:ProbeMatch><wsa:EndpointReference>\
             <wsa:Address>{endpoint}</wsa:Address></wsa:EndpointReference>\
             <wsd:Types>wsdp:Device pub:Computer</wsd:Types>\
             <wsd:XAddrs>http://127.0.0.1:{http_port}/{endpoint}</wsd:XAddrs>\
             </wsd:ProbeMatch></wsd:ProbeMatches></soap:Body></soap:Envelope>"
        );
        responder.send_to(reply.as_bytes(), from).unwrap();
    });
    std::thread::spawn(move || {
        let (mut stream, _) = http.accept().unwrap();
        let mut request = Vec::new();
        let mut buf = [0u8; 4096];
        while !String::from_utf8_lossy(&request).contains("</soap:Envelope>") {
            let n = stream.read(&mut buf).unwrap();
            assert!(n > 0, "the request ended early");
            request.extend_from_slice(&buf[..n]);
        }
        let request = String::from_utf8_lossy(&request);
        assert!(request.starts_with("POST /urn:uuid:"), "{request}");
        assert!(request.contains("/transfer/Get</wsa:Action>"), "{request}");
        let body = "<soap:Envelope><soap:Body><wsx:Metadata><wsdp:Relationship><wsdp:Host>\
                    <pub:Computer>WINBOX/Workgroup:WORKGROUP</pub:Computer>\
                    </wsdp:Host></wsdp:Relationship></wsx:Metadata></soap:Body></soap:Envelope>";
        // Chunked, as HTTP.sys may answer.
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/soap+xml\r\n\
             Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
            body.len()
        )
        .unwrap();
    });
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let found = wsd::probe(&socket, target, Duration::from_secs(2)).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].endpoint, endpoint);
    let xaddr = &found[0].xaddrs[0];
    assert_eq!(
        wsd::computer_name(xaddr, endpoint, Duration::from_secs(2)).unwrap(),
        "WINBOX"
    );
    assert_eq!(wsd::smb_address(xaddr).as_deref(), Some("smb://127.0.0.1"));
}

#[test]
fn a_silent_machine_times_out() {
    // Accepts, never answers.
    let http = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = http.local_addr().unwrap().port();
    let _held = std::thread::spawn(move || {
        let held = http.accept();
        std::thread::sleep(Duration::from_secs(5));
        drop(held);
    });
    let started = Instant::now();
    let answer = wsd::computer_name(
        &format!("http://127.0.0.1:{port}/x"),
        "urn:uuid:x",
        Duration::from_millis(300),
    );
    assert!(answer.is_err());
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    // Nobody answers a probe: an empty list after the wait.
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let quiet = UdpSocket::bind("127.0.0.1:0").unwrap();
    let found = wsd::probe(
        &socket,
        quiet.local_addr().unwrap(),
        Duration::from_millis(300),
    );
    assert_eq!(found.unwrap(), []);
}
