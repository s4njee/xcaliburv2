//! D-Bus activation and the single browse instance. Service structure modeled on
//! xxplorer crates/xx-sys/src/dbus.rs @ c53afb29f2a7d11389812b5275e2858875dc9576.

use async_channel::{Receiver, Sender};
use std::{
    collections::HashMap,
    ffi::OsString,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
};
use zbus::{
    blocking::{Connection, connection::Builder},
    fdo::{self, RequestNameFlags, RequestNameReply},
    interface,
    zvariant::{OwnedValue, Value},
};

const OBJECT: &str = "/dev/xxtract/Xxtract";
const INSTANCE: &str = "dev.xxtract.Xxtract.Instance";

pub(crate) struct Open {
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) activation: Option<String>,
}

pub(crate) enum LaunchRoute {
    Primary(Connection, Receiver<Open>),
    Forwarded,
    NoSessionBus,
}

struct Application(Sender<Open>);
struct RawPaths(Sender<Open>);

fn enqueue(
    sender: &Sender<Open>,
    paths: Vec<PathBuf>,
    activation: Option<String>,
) -> fdo::Result<()> {
    sender
        .try_send(Open { paths, activation })
        .map_err(|_| fdo::Error::Failed("xxtract is shutting down".into()))
}

fn token(platform: &HashMap<String, OwnedValue>) -> Option<String> {
    let value = platform.get("activation-token")?;
    let token = <&str>::try_from(value).ok()?;
    (!token.is_empty()).then(|| token.to_owned())
}

fn local_files(uris: Vec<String>) -> fdo::Result<Vec<PathBuf>> {
    uris.iter()
        .map(|uri| {
            url::Url::parse(uri)
                .ok()
                .and_then(|url| url.to_file_path().ok())
                .ok_or_else(|| fdo::Error::InvalidArgs("xxtract opens local file URLs".into()))
        })
        .collect()
}

#[interface(name = "org.freedesktop.Application")]
impl Application {
    fn activate(&self, platform_data: HashMap<String, OwnedValue>) -> fdo::Result<()> {
        enqueue(&self.0, Vec::new(), token(&platform_data))
    }

    fn open(
        &self,
        uris: Vec<String>,
        platform_data: HashMap<String, OwnedValue>,
    ) -> fdo::Result<()> {
        enqueue(&self.0, local_files(uris)?, token(&platform_data))
    }

    fn activate_action(
        &self,
        _action_name: &str,
        _parameter: Vec<Value<'_>>,
        _platform_data: HashMap<String, OwnedValue>,
    ) -> fdo::Result<()> {
        Err(fdo::Error::NotSupported(
            "xxtract has no D-Bus desktop actions".into(),
        ))
    }
}

#[interface(name = "dev.xxtract.Xxtract.Instance")]
impl RawPaths {
    fn open_paths(&self, raw_paths: Vec<Vec<u8>>, activation_token: String) -> fdo::Result<()> {
        let paths = raw_paths
            .into_iter()
            .map(|bytes| {
                let path = PathBuf::from(OsString::from_vec(bytes));
                path.is_absolute()
                    .then_some(path)
                    .ok_or_else(|| fdo::Error::InvalidArgs("Paths must be absolute".into()))
            })
            .collect::<fdo::Result<_>>()?;
        enqueue(
            &self.0,
            paths,
            Some(activation_token).filter(|value| !value.is_empty()),
        )
    }
}

pub(crate) fn claim_or_forward(paths: &[PathBuf]) -> zbus::Result<LaunchRoute> {
    let builder = match Builder::session() {
        Ok(builder) => builder,
        Err(error) => {
            tracing::debug!(%error, "no activation bus; using a standalone browser");
            return Ok(LaunchRoute::NoSessionBus);
        }
    };
    let (sender, receiver) = async_channel::unbounded();
    let connection = match builder
        .serve_at(OBJECT, Application(sender.clone()))?
        .serve_at(OBJECT, RawPaths(sender))?
        .build()
    {
        Ok(connection) => connection,
        Err(zbus::Error::InputOutput(error))
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(LaunchRoute::NoSessionBus);
        }
        Err(error) => return Err(error),
    };
    match connection.request_name_with_flags(xt_ui::APP_ID, RequestNameFlags::DoNotQueue.into()) {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
            Ok(LaunchRoute::Primary(connection, receiver))
        }
        Err(zbus::Error::NameTaken) | Ok(RequestNameReply::Exists) => {
            let paths: Vec<Vec<u8>> = paths
                .iter()
                .map(|path| {
                    std::path::absolute(path).map(|path| path.as_os_str().as_bytes().to_vec())
                })
                .collect::<Result<_, _>>()?;
            let token = std::env::var("XDG_ACTIVATION_TOKEN").unwrap_or_default();
            connection.call_method(
                Some(xt_ui::APP_ID),
                OBJECT,
                Some(INSTANCE),
                "OpenPaths",
                &(paths, token),
            )?;
            Ok(LaunchRoute::Forwarded)
        }
        Err(error) => Err(error),
        Ok(_) => Err(zbus::Error::Failure(
            "D-Bus did not grant or resolve the xxtract name".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freedesktop_open_keeps_escaped_filename_bytes_and_checks_the_scheme() {
        let paths = local_files(vec!["file:///tmp/has%20space-%FF.zip".into()]).unwrap();
        assert_eq!(paths[0].as_os_str().as_bytes(), b"/tmp/has space-\xff.zip");
        assert!(local_files(vec!["sftp://server/priv/archive.zip".into()]).is_err());
        assert!(local_files(vec!["file://server/share/archive.zip".into()]).is_err());
    }

    #[test]
    #[ignore = "run on an isolated dbus-run-session"]
    fn one_bus_owner_receives_raw_and_standard_open_requests() {
        let LaunchRoute::Primary(primary, incoming) = claim_or_forward(&[]).unwrap() else {
            panic!("test needs an isolated session bus");
        };
        let raw = PathBuf::from(OsString::from_vec(b"/tmp/a-\xff.zip".to_vec()));
        assert!(matches!(
            claim_or_forward(std::slice::from_ref(&raw)).unwrap(),
            LaunchRoute::Forwarded
        ));
        assert_eq!(incoming.try_recv().unwrap().paths, [raw]);
        let client = Connection::session().unwrap();
        let platform = HashMap::from([("activation-token", Value::from("synthetic-token"))]);
        client
            .call_method(
                Some(xt_ui::APP_ID),
                OBJECT,
                Some("org.freedesktop.Application"),
                "Open",
                &(vec!["file:///tmp/a%20book.7z"], platform),
            )
            .unwrap();
        let open = incoming.try_recv().unwrap();
        assert_eq!(open.paths, [PathBuf::from("/tmp/a book.7z")]);
        assert_eq!(open.activation.as_deref(), Some("synthetic-token"));
        drop(primary);
    }
}
