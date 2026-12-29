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

use frt_net::announce::{Announcer, Event, Ports, Scope};
use frt_sync::crypto::{ConnectionKey, ConnectionSecret};
use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, PublicKey, RelayMode, SecretKey, TransportAddr};
use tokio::sync::mpsc;

const ALPN: &[u8] = b"frt/announce-test/1";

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
    let (mut send, mut receive) = connection.open_bi().await.map_err(|e| e.to_string())?;
    send.write_all(b"hello").await.map_err(|e| e.to_string())?;
    send.finish().map_err(|e| e.to_string())?;
    let answer = receive.read_to_end(5).await.map_err(|e| e.to_string())?;
    connection.close(0u32.into(), b"");
    (answer == b"hello")
        .then_some(())
        .ok_or_else(|| "another answer".into())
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

    let endpoint = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .secret_key(SecretKey::from_bytes(&[*own; 32]))
        .alpns(vec![ALPN.to_vec()])
        .bind()
        .await
        .expect("cannot open a port");
    let port = |v4| {
        let sockets = endpoint.bound_sockets();
        let socket = sockets.iter().find(|socket| socket.is_ipv4() == v4);
        socket.map(SocketAddr::port)
    };
    let ports = Ports {
        v4: port(true),
        v6: port(false),
    };

    let accepting = endpoint.clone();
    tokio::spawn(async move {
        while let Some(incoming) = accepting.accept().await {
            tokio::spawn(async move {
                let connection = incoming.await.ok()?;
                let (mut send, mut receive) = connection.accept_bi().await.ok()?;
                let hello = receive.read_to_end(5).await.ok()?;
                send.write_all(&hello).await.ok()?;
                send.finish().ok()?;
                connection.closed().await;
                Some(())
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
