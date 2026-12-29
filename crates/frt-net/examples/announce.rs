//! Finds other devices in the local network and connects to them, for `tests/net/announce.sh`.
//!
//! ```text
//! announce <own number> <run for seconds> <number of a known device>...
//! ```
//!
//! **It announces itself in every local network,** so run it only in a test network.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use frt_net::announce::{Announcer, Event, Scope};
use frt_net::endpoint::{self, ALPN, LinkLocal};
use frt_sync::crypto::{ConnectionKey, ConnectionSecret};
use iroh::{Endpoint, EndpointAddr, PublicKey, TransportAddr};
use netwatch::interfaces::{IpNet, State};
use tokio::sync::mpsc;

fn secret(number: u8) -> ConnectionSecret {
    ConnectionSecret::from_seed([number; 32])
}

async fn connect(
    endpoint: Endpoint,
    key: ConnectionKey,
    address: SocketAddr,
) -> Result<(), String> {
    let key = PublicKey::from_bytes(&key.0).map_err(|e| e.to_string())?;
    let address = EndpointAddr::from_parts(key, [TransportAddr::Ip(address)]);
    let connection = endpoint
        .connect(address, ALPN)
        .await
        .map_err(|e| format!("{e:#}"))?;
    // Whoever answers has proven its key.
    connection.close(0u32.into(), b"");
    Ok(())
}

#[tokio::main]
async fn main() {
    let numbers: Vec<u8> = std::env::args()
        .skip(1)
        .map(|number| number.parse().expect("a number"))
        .collect();
    let [own, seconds, known @ ..] = &numbers[..] else {
        panic!("announce <own number> <seconds> <known number>...");
    };
    let names: HashMap<_, _> = known.iter().map(|n| (secret(*n).public(), *n)).collect();

    let state = State::new().await;
    let interfaces = state.interfaces.values().filter(|i| i.is_up());
    let link_local = interfaces
        .flat_map(|i| i.addrs())
        .filter_map(|net| match net {
            IpNet::V6 {
                net,
                scope_id,
                flags,
            } if net.addr().is_unicast_link_local() && !flags.tentative => Some(LinkLocal {
                address: net.addr(),
                interface: scope_id,
            }),
            _ => None,
        });
    let link_local: Vec<_> = link_local.collect();
    let opened = endpoint::open(&secret(*own), None, &link_local, Scope::LocalNetworks).await;
    let opened = opened.expect("cannot open a port");
    let (endpoint, ports) = (opened.endpoint.clone(), opened.ports());

    let accepting = endpoint.clone();
    tokio::spawn(async move {
        while let Some(incoming) = accepting.accept().await {
            tokio::spawn(async move {
                if let Ok(connection) = incoming.await {
                    connection.closed().await;
                }
            });
        }
    });

    let start = Instant::now();
    let (sender, mut events) = mpsc::channel(100);
    let known: HashSet<_> = names.keys().copied().collect();
    let _announcer = Announcer::start(secret(*own), ports, known, Scope::LocalNetworks, sender);
    println!("started");
    let mut found = HashSet::new();
    let end = tokio::time::sleep(Duration::from_secs((*seconds).into()));
    tokio::pin!(end);
    loop {
        let event = tokio::select! {
            () = &mut end => break,
            Some(event) = events.recv() => event,
        };
        let time = start.elapsed().as_millis();
        match event {
            Event::Found { key, address } => {
                if !found.insert((key, address)) {
                    continue;
                }
                let name = names[&key];
                println!("found {name} at {address} after {time} ms");
                let endpoint = endpoint.clone();
                tokio::spawn(async move {
                    match connect(endpoint, key, address).await {
                        Ok(()) => {
                            let time = start.elapsed().as_millis();
                            println!("connected {name} at {address} after {time} ms");
                        }
                        Err(error) => println!("not connected {name} at {address}: {error}"),
                    }
                });
            }
            Event::Failed { interface, error } => {
                println!("failed {interface} after {time} ms: {error}");
            }
        }
    }
    endpoint.close().await;
}
