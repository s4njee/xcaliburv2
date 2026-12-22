use std::collections::BTreeMap;
use std::net::{SocketAddr, ToSocketAddrs};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use iroh::{Endpoint, EndpointAddr, EndpointId};
use mdns_sd::{ServiceDaemon, ServiceInfo};
use serde::{Deserialize, Serialize};
use streetlight_client_core::discovery;

use crate::trust::{Pin, Trust};

const SERVICE: &str = "_xsend._udp.local.";
const CODE_PREFIX: &str = "xsend1-";

pub fn name(name: Option<String>) -> Result<String> {
    let name = name.unwrap_or_else(|| gethostname::gethostname().to_string_lossy().into_owned());
    valid_name(&name)?;
    Ok(name)
}

pub fn valid_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty() && name.len() <= 63 && !name.chars().any(|c| c.is_control() || c == '/'),
        "peer name must be 1–63 bytes without control characters or slashes"
    );
    Ok(())
}

pub struct Advertisement(ServiceDaemon);

impl Advertisement {
    pub fn start(endpoint: &Endpoint, name: &str) -> Result<Self> {
        let addr = endpoint
            .bound_sockets()
            .into_iter()
            .find(SocketAddr::is_ipv4)
            .context("mDNS advertisement needs an IPv4 socket")?;
        let id = endpoint.id().to_string();
        let hostname = format!("xsend-{}.local.", &id[..32]);
        let properties = [("id", id.as_str())];
        let mut service =
            ServiceInfo::new(SERVICE, name, &hostname, "", addr.port(), &properties[..])?;
        service = if addr.ip().is_unspecified() {
            service.enable_addr_auto()
        } else {
            ServiceInfo::new(
                SERVICE,
                name,
                &hostname,
                addr.ip(),
                addr.port(),
                &properties[..],
            )?
        };
        let daemon = ServiceDaemon::new()?;
        daemon.register(service)?;
        Ok(Self(daemon))
    }
}

impl Drop for Advertisement {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

pub struct Route {
    pub address: EndpointAddr,
    pub pin: Option<Pin>,
    pub xv_fingerprint: Option<String>,
}

pub async fn resolve(name: &str, trust: &Trust, pairing: bool, lan_only: bool) -> Result<Route> {
    valid_name(name)?;
    let hosts = x_hosts::Hosts::load()?.unwrap_or_default();
    let config = hosts.get(name).and_then(|host| host.tool("xsend"));
    let setting = |key: &str| -> Result<Option<&str>> {
        config
            .and_then(|table| table.get(key))
            .map(|value| {
                value
                    .as_str()
                    .with_context(|| format!("[host.xsend] {key} for {name:?} must be a string"))
            })
            .transpose()
    };
    let configured: Option<EndpointId> = setting("id")?
        .map(str::parse)
        .transpose()
        .context("invalid [host.xsend] id")?;
    let pin = if pairing {
        None
    } else {
        trust.sender_pin(name)?
    };
    let xv_fingerprint = if pairing || pin.as_ref().is_some_and(|pin| pin.xv.is_none()) {
        None
    } else {
        trust.known_xv_host(
            setting("xv_name")?.unwrap_or(name),
            pin.as_ref().and_then(|p| p.xv.as_deref()),
        )?
    };
    let pinned_id = pin.as_ref().map(|pin| pin.id);
    if let (Some(id), Some(pinned)) = (configured, pinned_id) {
        ensure!(
            id == pinned,
            "configured id for {name:?} differs from its saved identity"
        );
    }
    let remote = setting("address")?.map(str::to_owned);
    let direct = match remote {
        Some(addr) => {
            tokio::task::spawn_blocking(move || {
                addr.to_socket_addrs().map(|a| a.collect::<Vec<_>>())
            })
            .await??
        }
        None => Vec::new(),
    };
    let explicit = configured.or(pinned_id);
    let browse = direct.is_empty() && (configured.is_none() || lan_only);
    let discovered = if browse {
        tokio::task::spawn_blocking(|| {
            discovery::browse_service(SERVICE, Duration::from_millis(1500))
        })
        .await?
    } else {
        Vec::new()
    };
    let mut matches = BTreeMap::<EndpointId, Vec<SocketAddr>>::new();
    for found in discovered
        .into_iter()
        .filter(|entry| entry.name.eq_ignore_ascii_case(name))
    {
        if let Some(id) = found
            .txt
            .get("id")
            .and_then(|s| s.parse::<EndpointId>().ok())
            && explicit.is_none_or(|expected| expected == id)
            && let Ok(addr) = found.addr.parse()
        {
            matches.entry(id).or_default().push(addr);
        }
    }
    let (id, advertised) = match (explicit, matches.len()) {
        (Some(id), _) => (id, matches.remove(&id).unwrap_or_default()),
        (None, 1) => matches.pop_first().unwrap(),
        (None, 0) => bail!("cannot find {name:?}; start xrecv there or set its id in hosts.toml"),
        (None, _) => bail!("multiple receivers advertise {name:?}; set its id in hosts.toml"),
    };
    let mut address = EndpointAddr::new(id);
    for addr in advertised.into_iter().chain(direct) {
        address = address.with_ip_addr(addr);
    }
    ensure!(
        !lan_only || !address.addrs.is_empty(),
        "no direct address for {name:?}"
    );
    Ok(Route {
        address,
        pin,
        xv_fingerprint,
    })
}

#[derive(Serialize, Deserialize)]
pub struct Code {
    pub address: EndpointAddr,
    pub secret: [u8; 24],
}

impl Code {
    pub fn new(endpoint: &Endpoint) -> Result<Self> {
        let mut secret = [0; 24];
        getrandom::fill(&mut secret).map_err(|e| anyhow::anyhow!(e.to_string()))?;
        let mut address = endpoint.addr();
        // Iroh omits loopback and may still be learning addresses when the code is printed.
        for bound in endpoint.bound_sockets() {
            if !bound.ip().is_unspecified() {
                address = address.with_ip_addr(bound);
                continue;
            }
            for iface in if_addrs::get_if_addrs()?.into_iter().filter(|iface| {
                iface.ip().is_ipv4() == bound.is_ipv4()
                    && !matches!(iface.ip(), std::net::IpAddr::V6(ip) if ip.is_unicast_link_local())
            }) {
                address = address.with_ip_addr(SocketAddr::new(iface.ip(), bound.port()));
            }
        }
        Ok(Self { address, secret })
    }

    pub fn encode(&self) -> Result<String> {
        Ok(format!(
            "{CODE_PREFIX}{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(self)?)
        ))
    }

    pub fn decode(code: &str) -> Result<Self> {
        ensure!(code.len() <= 8192, "invalid receive code");
        let encoded = code
            .strip_prefix(CODE_PREFIX)
            .context("invalid receive code")?;
        let bytes = URL_SAFE_NO_PAD
            .decode(encoded)
            .context("invalid receive code")?;
        serde_json::from_slice(&bytes).context("invalid receive code")
    }
}
