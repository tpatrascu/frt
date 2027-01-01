//! The only place that creates an endpoint of iroh.
//!
//! By itself, iroh would use the servers of its makers, ask the router for a port, and look up
//! names. Nothing of that is wanted here, so nobody else may create an endpoint. The tests of this
//! crate check the settings, and that there is no second place.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket};
use std::time::Duration;

use frt_sync::crypto::ConnectionSecret;
use iroh::dns::{BoxIter, DnsError, DnsResolver, Resolver, TxtRecordData};
use iroh::endpoint::{
    BindOpts, Builder, IdleTimeout, PortmapperConfig, QuicTransportConfig, VarInt, presets,
};
use iroh::{Endpoint, NetReportConfig, RelayMode, SecretKey};
use tokio::time::{Instant, sleep};

use crate::announce::{Ports, Scope};
use crate::wire::STREAMS;

pub const ALPN: &[u8] = b"frt/sync/1";

/// A connection has ended if nothing was heard for this long.
///
/// Both sides send a sign of life every 5 s. The first one that gets no answer begins this time
/// again, so a partner that is gone is noticed after 14 s at most.
pub const SILENCE: Duration = Duration::from_secs(9);

/// How long a port of this computer can still be in use after its endpoint was closed. iroh first tries
/// for up to three seconds to tell all partners, and those of a network that is gone never answer.
const BUSY: Duration = Duration::from_secs(6);

/// The most bytes of a stream that wait in QUIC because nobody reads them.
const STREAM_WINDOW: u32 = 256 * 1024;
/// All streams together. If it was less than this sum, streams that wait for room could use it up,
/// and the one that everybody waits for could not go on.
const CONNECTION_WINDOW: u32 = STREAMS * STREAM_WINDOW;
/// The most bytes that wait in QUIC because a partner has not confirmed them.
const SEND_WINDOW: u64 = 2 * 1024 * 1024;

/// A link-local address. It says nothing without its interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LinkLocal {
    pub address: Ipv6Addr,
    pub interface: u32,
}

/// An endpoint and where it listens.
#[derive(Debug, Clone)]
pub struct Opened {
    pub endpoint: Endpoint,
    /// For all addresses that are not link-local.
    pub port: u16,
    pub has_v6: bool,
    /// Those that have a socket. All of these have the same port, but not the one above.
    pub link_local: Vec<LinkLocal>,
    pub link_local_port: Option<u16>,
}

impl Opened {
    /// What to say in announcements.
    pub fn ports(&self) -> Ports {
        Ports {
            v4: Some(self.port),
            v6: self.link_local_port,
        }
    }
}

/// There are no names here. Without this, iroh would read the servers for names of the computer,
/// and use public ones if there are none.
#[derive(Debug, Clone, Copy)]
struct NoNames;

type Answer<T> = std::pin::Pin<Box<dyn Future<Output = Result<BoxIter<T>, DnsError>> + Send>>;

fn no_answer<T: Send + 'static>() -> Answer<T> {
    Box::pin(async { Ok(Box::new(std::iter::empty()) as BoxIter<T>) })
}

impl Resolver for NoNames {
    fn lookup_ipv4(&self, _: String) -> Answer<Ipv4Addr> {
        no_answer()
    }

    fn lookup_ipv6(&self, _: String) -> Answer<Ipv6Addr> {
        no_answer()
    }

    fn lookup_txt(&self, _: String) -> Answer<TxtRecordData> {
        no_answer()
    }

    fn clear_cache(&self) {}

    fn reset(&self) -> Box<dyn Resolver> {
        Box::new(*self)
    }
}

fn transport() -> QuicTransportConfig {
    let silence = u32::try_from(SILENCE.as_millis()).expect("a few seconds");
    QuicTransportConfig::builder()
        // Each stream has one direction.
        .max_concurrent_bidi_streams(VarInt::from_u32(0))
        .max_concurrent_uni_streams(VarInt::from_u32(STREAMS))
        .stream_receive_window(VarInt::from_u32(STREAM_WINDOW))
        .receive_window(VarInt::from_u32(CONNECTION_WINDOW))
        .send_window(SEND_WINDOW)
        .datagram_receive_buffer_size(None)
        .max_idle_timeout(Some(IdleTimeout::from(VarInt::from_u32(silence))))
        .default_path_max_idle_timeout(SILENCE)
        // Nobody has to say from where somebody else has come.
        .send_observed_address_reports(false)
        .receive_observed_address_reports(false)
        .build()
}

/// Without sockets.
pub(crate) fn builder(secret: &ConnectionSecret) -> Builder {
    Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .clear_address_lookup()
        .dns_resolver(DnsResolver::custom(NoNames))
        .portmapper_config(PortmapperConfig::Disabled)
        .net_report_config(NetReportConfig::minimal())
        .transport_config(transport())
        .secret_key(SecretKey::from_bytes(&secret.to_seed()))
        .alpns(vec![ALPN.to_vec(), crate::pairing::ALPN.to_vec()])
        .clear_ip_transports()
}

/// A port that is free now. Somebody else can take it before it is used.
fn free_port(address: SocketAddr) -> io::Result<u16> {
    Ok(UdpSocket::bind(address)?.local_addr()?.port())
}

fn all_v4(scope: Scope) -> Ipv4Addr {
    match scope {
        Scope::LocalNetworks => Ipv4Addr::UNSPECIFIED,
        Scope::ThisComputer => Ipv4Addr::LOCALHOST,
    }
}

fn all_v6(scope: Scope) -> Ipv6Addr {
    match scope {
        Scope::LocalNetworks => Ipv6Addr::UNSPECIFIED,
        Scope::ThisComputer => Ipv6Addr::LOCALHOST,
    }
}

/// Opens `port` for all addresses, or another one if it is not free.
///
/// Each address in `link_local` needs a socket of its own: iroh forgets the interface of every
/// address, so otherwise it could not answer. With them, answers take the same way back. But a
/// connection to a link-local address always begins at the first one of the list, so only devices
/// in that network can be reached. Those in others have to begin themselves.
///
/// Addresses that cannot be used are left out.
pub async fn open(
    secret: &ConnectionSecret,
    port: Option<u16>,
    link_local: &[LinkLocal],
    scope: Scope,
) -> io::Result<Opened> {
    const ATTEMPTS: usize = 5;
    let mut wanted = port.filter(|port| *port != 0);
    let mut attempt = 1;
    loop {
        let any = SocketAddr::from((all_v4(scope), 0));
        let port = wanted.take().or_else(|| free_port(any).ok()).unwrap_or(0);
        match open_at(secret, port, link_local, scope).await {
            Ok(opened) => return Ok(opened),
            Err(error) if attempt == ATTEMPTS => return Err(error),
            Err(_) => attempt += 1,
        }
    }
}

/// The same after the last endpoint was closed. Its tasks can keep the port for a moment, and with
/// another one, nobody would find this computer behind a router that forwards the port.
pub(crate) async fn open_again(
    secret: &ConnectionSecret,
    port: u16,
    link_local: &[LinkLocal],
    scope: Scope,
) -> io::Result<Opened> {
    const PAUSE: Duration = Duration::from_millis(50);
    let end = Instant::now() + BUSY;
    while Instant::now() < end {
        if let Ok(opened) = open_at(secret, port, link_local, scope).await {
            return Ok(opened);
        }
        sleep(PAUSE).await;
    }
    open(secret, None, link_local, scope).await
}

async fn open_at(
    secret: &ConnectionSecret,
    port: u16,
    link_local: &[LinkLocal],
    scope: Scope,
) -> io::Result<Opened> {
    let optional = || BindOpts::default().set_is_required(false);
    let mut builder = builder(secret);
    let at = |local: &LinkLocal, port| SocketAddrV6::new(local.address, port, 0, local.interface);
    let link_local_port = link_local
        .iter()
        .find_map(|local| free_port(at(local, 0).into()).ok());
    if let Some(port) = link_local_port {
        for local in link_local {
            // All link-local addresses, or iroh would send to them from the port for the others.
            // The first socket of several with this length is used.
            let options = optional().set_prefix_len(64).set_is_default_route(false);
            builder = (builder.bind_addr_with_opts(at(local, port), options))
                .map_err(io::Error::other)?;
        }
    }
    // These come last, because iroh takes no more sockets after them.
    let builder = builder
        .bind_addr((all_v4(scope), port))
        .map_err(io::Error::other)?
        .bind_addr_with_opts((all_v6(scope), port), optional())
        .map_err(io::Error::other)?;
    let endpoint = builder.bind().await.map_err(io::Error::other)?;

    let mut opened = Opened {
        endpoint,
        port,
        has_v6: false,
        link_local: Vec::new(),
        link_local_port: None,
    };
    for socket in opened.endpoint.bound_sockets() {
        match socket {
            SocketAddr::V4(socket) => opened.port = socket.port(),
            SocketAddr::V6(socket) if *socket.ip() == all_v6(scope) => opened.has_v6 = true,
            SocketAddr::V6(socket) => {
                opened.link_local_port = Some(socket.port());
                // iroh does not say to which interface it belongs.
                let same = |local: &&LinkLocal| local.address == *socket.ip();
                opened.link_local.extend(link_local.iter().filter(same));
            }
        }
    }
    Ok(opened)
}

/// Whether an address needs a socket of its own.
pub(crate) fn is_link_local(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V6(ip) if ip.is_unicast_link_local())
}

#[cfg(test)]
#[path = "endpoint_tests.rs"]
mod tests;
