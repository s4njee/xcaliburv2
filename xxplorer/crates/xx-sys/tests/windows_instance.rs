//! Two native processes share only the scoped WIN-S01 pipe.
#![cfg(windows)]

use std::{
    ffi::OsString,
    io,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    process::Command,
    time::{Instant, SystemTime},
};

use xx_sys::windows_instance::{Instance, Launch, Location, OpenRequest, OpenTarget, Service};

fn path() -> PathBuf {
    let raw = OsString::from_wide(&[0xd800, 46, 32]);
    PathBuf::from(r"\\?\C:\activation fixture").join(raw)
}

fn request() -> OpenRequest {
    OpenRequest {
        paths: vec![path()],
        target: OpenTarget::Tab,
        select: true,
        disk_usage: None,
    }
}

#[test]
fn second_process_receives_native_locations_and_forwards_one_open() -> io::Result<()> {
    let key = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    let instance = Instance::isolated(Service::Browser, key)?;
    let Launch::Primary(primary) = instance.launch(&request())? else {
        panic!("unexpected primary")
    };
    let receiver = primary.requests();
    let locations = primary.locations();
    let row = Location {
        window: 1,
        pane: 0,
        folder: path().parent().unwrap().into(),
        items: 1,
        loading: false,
        selected: vec![path()],
        disk_usage: None,
    };
    locations.publish(1, vec![row.clone()]);
    let output = Command::new(std::env::current_exe()?)
        .args(["--exact", "secondary_process", "--nocapture"])
        .env("XX_S01_CHILD", key.to_string())
        .output()?;
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    print!("{}", String::from_utf8_lossy(&output.stdout));
    assert_eq!(instance.locations()?, vec![row]);
    assert_eq!(receiver.try_recv().unwrap(), request());
    assert!(receiver.try_recv().is_err());
    let disk_usage = Instance::isolated(Service::DiskUsage, key)?;
    let Launch::Primary(du) = disk_usage.launch(&request())? else {
        panic!("xxdu collided with browser")
    };
    assert!(disk_usage.locations()?.is_empty());
    assert!(du.requests().try_recv().is_err());
    locations.remove(1);
    assert!(instance.locations()?.is_empty());
    Ok(())
}

#[test]
fn secondary_process() -> io::Result<()> {
    let Some(key) = std::env::var_os("XX_S01_CHILD") else {
        return Ok(());
    };
    let instance = Instance::isolated(Service::Browser, key.to_str().unwrap().parse().unwrap())?;
    let start = Instant::now();
    assert!(matches!(instance.launch(&request())?, Launch::Forwarded));
    println!(
        "native second-launch forwarding {:.1} ms",
        start.elapsed().as_secs_f64() * 1000.
    );
    assert_eq!(instance.locations()?[0].selected, vec![path()]);
    Ok(())
}

#[test]
fn invalid_commands_cannot_enqueue_a_preview_action() -> io::Result<()> {
    use std::{ffi::OsStr, time::Duration};
    use xx_winapi::instance_pipe::Endpoint;

    let key = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    let instance = Instance::isolated(Service::Browser, key)?;
    let Launch::Primary(primary) = instance.launch(&request())? else {
        panic!("unexpected primary");
    };
    let endpoint = Endpoint::isolated(Service::Browser, key)?;
    let relative = xx_core::path_codec::encode_text(OsStr::new("relative/path")).unwrap();
    for bad in [
        serde_json::json!({"version": 255, "command": {"kind": "locations"}}),
        serde_json::json!({"version": 1, "command": {"kind": "delete_all"}}),
        serde_json::json!({"version": 1, "command": {"kind": "open", "body": {
            "target": "tab", "paths": [relative], "select": true
        }}}),
    ] {
        let reply = endpoint.request(&serde_json::to_vec(&bad)?, Duration::from_secs(2), false)?;
        let reply: serde_json::Value = serde_json::from_slice(&reply)?;
        assert_eq!(reply["reply"]["kind"], "rejected");
    }
    assert!(primary.requests().try_recv().is_err());
    assert!(matches!(instance.launch(&request())?, Launch::Forwarded));
    assert_eq!(primary.requests().try_recv().unwrap(), request());
    Ok(())
}
