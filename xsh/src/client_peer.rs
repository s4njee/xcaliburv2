use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::net::lookup_host;
use tokio::time::{Instant, timeout, timeout_at};
use x_link::{Connection, EndpointAddr, EndpointId, Link, SecretKey};

use crate::identity::{self, PublicIdentity};
use crate::settings::{DEFAULT_PORT, Paths, Peer, Settings};

pub(crate) struct ClientPeer<'a> {
    pub paths: &'a Paths,
    settings: Settings,
    pub name: String,
    pub peer: Peer,
    pub key: SecretKey,
    pub public: PublicIdentity,
    pub lan_only: bool,
    preferred: Option<(String, u16)>,
}

pub(crate) struct Dialed {
    pub link: Link,
    pub connection: Connection,
    pub preferred: Vec<SocketAddr>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Way {
    pub key: EndpointId,
    pub lan_only: bool,
    addresses: Vec<SocketAddr>,
    preferred: Option<(String, u16)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    Normal,
    Lan,
    Configured,
    Introduced,
    RelayOnly,
}

impl<'a> ClientPeer<'a> {
    pub fn load(paths: &'a Paths, name: &str, lan_only: bool) -> Result<Self> {
        Self::find(paths, name, lan_only)?.with_context(|| format!("{name:?} is not paired"))
    }

    pub fn find(paths: &'a Paths, name: &str, lan_only: bool) -> Result<Option<Self>> {
        let settings = Settings::load(&paths.config)?;
        let Some(peer) = settings.peers.get(name).cloned() else {
            return Ok(None);
        };
        let preferred = x_hosts::Hosts::load()?.and_then(|hosts| {
            let host = hosts.get(name)?;
            Some((host.address.clone()?, host.port.unwrap_or(DEFAULT_PORT)))
        });
        let (key, public) = identity::load(paths)?;
        let lan_only = settings.net.lan_only || lan_only;
        Ok(Some(Self {
            paths,
            settings,
            name: name.to_owned(),
            peer,
            key,
            public,
            lan_only,
            preferred,
        }))
    }

    /// What decides where a connection to this peer goes.
    pub fn way(&self) -> Way {
        Way {
            key: self.peer.key,
            lan_only: self.lan_only,
            addresses: self.peer.addresses.clone(),
            preferred: self.preferred.clone(),
        }
    }

    pub async fn bind(&self, route: Route) -> Result<Link> {
        let mut net = self.settings.net.link(self.paths, false);
        net.lan_only |= self.lan_only || matches!(route, Route::Configured | Route::Lan);
        net.relay_only = route == Route::RelayOnly;
        net.mdns &= matches!(route, Route::Normal | Route::Lan);
        Link::bind(self.key.clone(), self.settings.trusted(), net).await
    }

    pub async fn resolve(&self) -> Result<Vec<SocketAddr>> {
        let Some((host, port)) = &self.preferred else {
            return Ok(Vec::new());
        };
        let addresses = lookup_host((host.as_str(), *port))
            .await
            .with_context(|| format!("resolve hosts.toml address {host:?}"))?;
        let addresses: Vec<_> = addresses
            .filter(|addr| !addr.ip().is_unspecified())
            .collect();
        anyhow::ensure!(
            !addresses.is_empty(),
            "hosts.toml address {host:?} returned no usable IPs"
        );
        Ok(addresses)
    }

    pub async fn dial(&self, lan_only: bool, auto: bool) -> Result<Dialed> {
        let mut preferred = Vec::new();
        let mut preferred_error = None;
        if let Some((host, port)) = &self.preferred {
            let budget = if auto {
                Duration::from_millis(150)
            } else {
                Duration::from_secs(2)
            };
            let deadline = Instant::now() + budget;
            // The first endpoint has no mDNS, relay or public discovery. If the
            // configured address answers, this very connection carries the request.
            let attempt = timeout(budget, async {
                preferred = self.resolve().await?;
                self.bind(Route::Configured).await
            })
            .await;
            preferred_error = Some(
                match attempt {
                    Ok(Ok(link)) => {
                        let target = preferred.iter().copied().fold(
                            EndpointAddr::from(self.peer.key),
                            EndpointAddr::with_ip_addr,
                        );
                        match timeout_at(deadline, link.dial(target))
                            .await
                            .context("configured direct dial timed out")
                            .and_then(|result| result)
                        {
                            Ok(connection) => {
                                return Ok(Dialed {
                                    link,
                                    connection,
                                    preferred,
                                });
                            }
                            Err(error) => {
                                // Draining an unanswered QUIC handshake can outlast
                                // xs-rs's entire auto selection budget. The failed
                                // direct-only endpoint has no requests or relay state.
                                tokio::spawn(async move { link.close().await });
                                error
                            }
                        }
                    }
                    Ok(Err(error)) => error,
                    Err(error) => error.into(),
                }
                .context(format!("try hosts.toml address {host:?} port {port}")),
            );
        }
        let route = if lan_only { Route::Lan } else { Route::Normal };
        let link = self.bind(route).await?;
        match link.dial(self.peer.target()).await {
            Ok(connection) => Ok(Dialed {
                link,
                connection,
                preferred,
            }),
            Err(error) => {
                link.close().await;
                match preferred_error {
                    Some(preferred_error) => {
                        Err(error).context(format!("{preferred_error:#}; discovery also failed"))
                    }
                    None => Err(error),
                }
            }
        }
    }
}
