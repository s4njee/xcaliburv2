//! Forward xq's native protocol to the receiving account's Unix socket.

use std::path::Path;

use anyhow::Result;
use tokio::io::copy_bidirectional;
use tokio::net::UnixStream;
use x_link::Stream;

use crate::status::{self, Activity};

pub(crate) const VERSION: u16 = 1;

pub(crate) async fn serve(mut stream: Stream, socket: &Path, activity: &Activity) -> Result<()> {
    let mut queue = match UnixStream::connect(socket).await {
        Ok(queue) => queue,
        Err(error) => {
            return stream
                .refuse(format!("xq daemon unavailable: {error}"))
                .await;
        }
    };
    // SAFETY: geteuid takes no arguments and has no side effects.
    let uid = unsafe { libc::geteuid() };
    if queue.peer_cred()?.uid() != uid {
        return stream
            .refuse("xq socket belongs to a different user".into())
            .await;
    }
    let _active = status::Service::start(&activity.services, "xq");
    stream.ready().await?;
    if let Err(error) =
        copy_bidirectional(&mut activity.traffic.network(&mut stream), &mut queue).await
    {
        stream.reset();
        return Err(error.into());
    }
    Ok(())
}
