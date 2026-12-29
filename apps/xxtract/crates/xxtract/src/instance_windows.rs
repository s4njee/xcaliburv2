//! Ported from xxplorer crates/xx-sys/src/windows_app.rs @ c53afb29f2a7d11389812b5275e2858875dc9576.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use std::{
    ffi::OsString,
    io::{self, Read},
};

use async_channel::Receiver;
use xt_ui::DesktopAction;
use xx_core::{path_codec, windows_path};
use xx_winapi::instance_pipe::{Endpoint, MAX_FRAME, Service};

use crate::{Launch, Open};

const TIMEOUT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(100);
const ACCEPTED: &[u8] = b"xxtract-open-v1";

pub(crate) enum LaunchRoute {
    Primary(Running, Receiver<Open>),
    Forwarded,
}

pub(crate) struct Running {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

// Resolve in the launching process, which owns the working directory for relative arguments.
pub(crate) fn resolve_launch(mut launch: Launch) -> io::Result<Launch> {
    if let Launch::Archives(paths) | Launch::Desktop(_, paths) = &mut launch {
        for path in paths {
            *path = windows_path::resolve_folder_argument(path)?;
        }
    }
    Ok(launch)
}

/// The Shell passes the native path list on an inherited handle. The command
/// line contains a fixed action and stays small even with hundreds of paths.
pub(crate) fn explorer_launch(args: &[OsString], input: impl Read) -> io::Result<Launch> {
    let action = match args {
        [action] => match action.to_str() {
            Some("open") => None,
            Some("extract-here") => Some(DesktopAction::ExtractHere),
            Some("extract-to-folder") => Some(DesktopAction::ExtractToFolder),
            Some("extract-to") => Some(DesktopAction::ExtractTo),
            Some("compress") => Some(DesktopAction::Compress),
            Some("compress-zip") => Some(DesktopAction::CompressZip),
            Some("compress-7z") => Some(DesktopAction::CompressSevenZip),
            Some("test") => Some(DesktopAction::Test),
            Some("checksums") => Some(DesktopAction::Checksums),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Unknown Explorer action",
                ));
            }
        },
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Expected one Explorer action",
            ));
        }
    };
    let mut bytes = Vec::new();
    input.take(MAX_FRAME as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The Explorer selection is too large",
        ));
    }
    let paths = decode(&bytes)?;
    if paths.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The Explorer selection is empty",
        ));
    }
    if paths.len() > 4096 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The Explorer selection has too many items",
        ));
    }
    Ok(match action {
        None => Launch::Archives(paths),
        Some(action) => Launch::Desktop(action, paths),
    })
}

pub(crate) fn claim_or_forward(paths: &[PathBuf]) -> io::Result<LaunchRoute> {
    launch(&Endpoint::current(Service::ArchiveManager)?, paths)
}

fn launch(endpoint: &Endpoint, paths: &[PathBuf]) -> io::Result<LaunchRoute> {
    let Some(mut listener) = endpoint.reserve()? else {
        let sent = path_codec::encode_list(paths).map_err(io::Error::other)?;
        let answer = endpoint.request(&sent, TIMEOUT, true)?;
        if answer == ACCEPTED {
            return Ok(LaunchRoute::Forwarded);
        }
        return Err(io::Error::other("The running xxtract declined the request"));
    };
    let (sender, receiver) = async_channel::bounded(64);
    let stop = Arc::new(AtomicBool::new(false));
    let done = stop.clone();
    let worker = thread::Builder::new()
        .name("xxtract-activation".into())
        .spawn(move || {
            while !done.load(Ordering::Acquire) {
                let _ = listener.serve_next(POLL, TIMEOUT, |sent| {
                    let result = decode(sent).and_then(|paths| {
                        sender
                            .try_send(Open {
                                paths,
                                activation: None,
                            })
                            .map_err(io::Error::other)
                    });
                    Ok(if result.is_ok() {
                        ACCEPTED.to_vec()
                    } else {
                        b"xxtract-open-refused".to_vec()
                    })
                });
            }
        })?;
    Ok(LaunchRoute::Primary(
        Running {
            stop,
            worker: Some(worker),
        },
        receiver,
    ))
}

fn decode(sent: &[u8]) -> io::Result<Vec<PathBuf>> {
    let paths = path_codec::decode_list(sent)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    for path in &paths {
        windows_path::validate_persisted_path(path)?;
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::ffi::OsStringExt;

    #[test]
    fn explorer_frame_keeps_all_native_paths_and_rejects_invalid_batches() {
        let paths: Vec<_> = (0..500)
            .map(|number| {
                PathBuf::from(format!(
                    r"C:\archive folder\-照片 &% {number} {}.zip",
                    "a".repeat(130)
                ))
            })
            .collect();
        let bytes = path_codec::encode_list(&paths).unwrap();
        assert!(bytes.len() > 64 * 1024);
        let args = ["extract-to-folder".into()];
        let Launch::Desktop(DesktopAction::ExtractToFolder, decoded) =
            explorer_launch(&args, bytes.as_slice()).unwrap()
        else {
            panic!("expected one standalone launch");
        };
        assert_eq!(decoded, paths);
        assert!(explorer_launch(&args, &bytes[..bytes.len() - 1]).is_err());
        assert!(explorer_launch(&args, io::repeat(0)).is_err());
        let device = path_codec::encode_list(&[r"\\.\PhysicalDrive0".into()]).unwrap();
        assert!(explorer_launch(&args, device.as_slice()).is_err());
    }

    #[test]
    fn a_second_launch_delivers_native_paths_to_the_primary() {
        let key = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64;
        let pipe = Endpoint::isolated(Service::ArchiveManager, key).unwrap();
        let LaunchRoute::Primary(primary, incoming) = launch(&pipe, &[]).unwrap() else {
            panic!("expected a fresh listener");
        };
        let path = PathBuf::from(r"\\?\C:\archive folder")
            .join(OsString::from_wide(&[0xd800, 46, 122, 105, 112]));
        assert!(matches!(
            launch(&pipe, std::slice::from_ref(&path)).unwrap(),
            LaunchRoute::Forwarded
        ));
        assert_eq!(incoming.try_recv().unwrap().paths, [path]);
        assert!(matches!(
            launch(&pipe, &[]).unwrap(),
            LaunchRoute::Forwarded
        ));
        assert!(incoming.try_recv().unwrap().paths.is_empty());
        assert!(launch(&pipe, &[r"\\.\PhysicalDrive0".into()]).is_err());
        assert!(incoming.is_empty());
        drop(primary);
        assert!(matches!(
            launch(&pipe, &[]).unwrap(),
            LaunchRoute::Primary(..)
        ));
    }
}
