//! The server side of xv.
//!
//! Streetlight's `host-core` runs the session: QUIC control, pairing, permissions, adaptive bitrate
//! and the encrypted media stream. Each OS supplies a backend that captures a display, encodes it,
//! captures audio and injects input (E4–E7). Only the current OS's backend is compiled.

pub use streetlight_host_core as core;
pub use streetlight_host_core::desktop;

pub mod fake;
pub mod guard;
pub mod held;
mod leave_lock;
#[cfg(any(windows, all(target_os = "linux", feature = "streetlight-linux")))]
mod steam;
#[cfg(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", feature = "streetlight-linux")
))]
mod window;

use std::path::Path;

/// UDP port for QUIC control: xv's own, so `xv server` can run beside `streetlight-host`.
pub const CONTROL_PORT: u16 = 47810;
/// UDP port for encrypted media.
pub const MEDIA_PORT: u16 = 47811;
/// The mDNS service xv servers advertise and `xv list` browses.
pub const MDNS_SERVICE: &str = "_xv._udp.local.";

/// The desktop service settings for an xv server: xv's ports, mDNS service and TXT records
/// (`impl=xv`, `version`), on top of host-core's defaults. `data_dir` holds the server identity
/// and trusted devices. The backend fills in displays, codecs and limits.
pub fn service_config(name: &str, data_dir: &Path, width: u32, height: u32) -> desktop::Config {
    let mut config = desktop::Config::new(name, data_dir, width, height);
    config.control_port = CONTROL_PORT;
    config.media_port = MEDIA_PORT;
    config.live_video_quality = true;
    config.mdns_service = MDNS_SERVICE.into();
    config.mdns_txt.insert("impl".into(), "xv".into());
    config
        .mdns_txt
        .insert("version".into(), env!("CARGO_PKG_VERSION").into());
    config
}

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
pub mod platform;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
pub mod platform;
#[cfg(target_os = "windows")]
#[path = "windows.rs"]
pub mod platform;

/// The name of this build's server backend, for `xv --version` and `xv doctor`.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub const BACKEND: &str = platform::NAME;
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub const BACKEND: &str = "none";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_config_uses_xv_ports_and_service() {
        let config = service_config("desk", Path::new("/tmp/xv-test"), 1920, 1080);
        assert_eq!((config.control_port, config.media_port), (47810, 47811));
        assert_eq!(config.mdns_service, "_xv._udp.local.");
        assert_eq!(config.mdns_txt.get("impl").map(String::as_str), Some("xv"));
        let streetlight = desktop::Config::new("desk", "/tmp/xv-test", 1920, 1080);
        assert_ne!(
            config.control_port, streetlight.control_port,
            "must not collide with streetlight-host"
        );
        assert_ne!(config.mdns_service, streetlight.mdns_service);
    }
}
