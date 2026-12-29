//! Finding computers nearby through Windows' own DNS service (WIN-N06). The computer is made up by
//! `scripts/announce-computer.py`, which speaks for it on the real network.
#![cfg(windows)]

use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use xx_sys::nearby::{Computer, Service, watch};

#[test]
#[ignore = "needs Python, and announces a computer on the network"]
fn a_computer_is_found_until_it_leaves() {
    let name = "Xx made-up box v2.1";
    let (tx, changes) = channel::<Vec<Computer>>();
    watch(move |computers| {
        let _ = tx.send(computers);
    })
    .unwrap();
    let wait = |what: &str, seen: &dyn Fn(Option<&Computer>) -> bool| {
        let start = Instant::now();
        loop {
            let left = Duration::from_secs(40).saturating_sub(start.elapsed());
            let computers = (changes.recv_timeout(left)).unwrap_or_else(|_| panic!("not {what}"));
            println!("{:?}: {computers:#?}", start.elapsed());
            if seen(computers.iter().find(|computer| computer.name == name)) {
                return;
            }
        }
    };
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/announce-computer.py"
    );
    let mut other = Command::new("python")
        .args([script, name])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    wait("found", &|found| {
        found.is_some_and(|computer| {
            let remote = computer.remote.as_ref();
            computer.shares()
                && remote.is_some_and(|remote| remote.through == Service::Sftp && !remote.xs)
        })
    });
    drop(other.stdin.take());
    wait("gone", &|found| found.is_none());
    assert!(other.wait().unwrap().success());
}

#[test]
#[ignore = "TEMPORARY"]
fn raw_goodbyes() {
    let start = Instant::now();
    let mut searches = Vec::new();
    for kind in ["_smb._tcp", "_sftp-ssh._tcp", "_nfs._tcp"] {
        searches.push(
            xx_winapi::service_browse::browse(kind, move |answer| {
                println!("{:>6} {kind} {answer:?}", start.elapsed().as_millis())
            })
            .unwrap(),
        );
    }
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/announce-computer.py");
    let mut other = Command::new("python").args([script, "Raw"]).stdin(Stdio::piped()).spawn().unwrap();
    std::thread::sleep(Duration::from_secs(6));
    println!("---- bye {:?}", start.elapsed());
    drop(other.stdin.take());
    std::thread::sleep(Duration::from_secs(25));
}
