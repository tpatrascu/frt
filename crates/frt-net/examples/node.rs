//! Connects to other devices and sends them small messages, for `tests/net/node.sh` and
//! `tests/net/setup.sh`.
//!
//! ```text
//! node <own number> <run for seconds> <port> <announce or quiet> <number of a partner>[@<address>]...
//! ```
//!
//! Partners are found by their announcements, or at the address if there is one. At the end, it says
//! who was not reachable all the time.
//!
//! **It can announce itself in every local network,** so run it only in a test network.

use std::collections::{BTreeSet, HashMap};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use frt_net::links::{DatabaseId, Partner, Space, Voice};
use frt_net::node::{Event, Node, Settings};
use frt_sync::contact::{Address, Contact};
use frt_sync::crypto::{ConnectionSecret, DeviceSecret, SpaceTag};
use frt_sync::message::{CopyId, Message, SnapshotRequest, WireMessage};

const DB: DatabaseId = DatabaseId(1);
const TAG: SpaceTag = SpaceTag([1; 32]);

fn device(number: u8) -> DeviceSecret {
    DeviceSecret::from_seed([number; 32])
}

fn connection(number: u8) -> ConnectionSecret {
    ConnectionSecret::from_seed([number; 32])
}

#[tokio::main]
async fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [own, seconds, port, announce, others @ ..] = &arguments[..] else {
        panic!("node <own number> <seconds> <port> <announce or quiet> <partner>[@<address>]...");
    };
    let own: u8 = own.parse().expect("a number");
    let mut names = HashMap::new();
    let partners = others.iter().map(|other| {
        let (number, address) = match other.split_once('@') {
            Some((number, address)) => (number, Some(address)),
            None => (other.as_str(), None),
        };
        let number: u8 = number.parse().expect("a number");
        let address = address.map(|address| {
            let address: SocketAddr = address.parse().expect("an address");
            Address::new(address.ip(), address.port()).expect("an allowed address")
        });
        let secret = device(number);
        names.insert(secret.public(), number);
        let addresses = address.into_iter().collect();
        let contact = Contact::sign(&secret, connection(number).public(), addresses, 1);
        Partner::new(&contact.unwrap()).unwrap()
    });
    let space = Space {
        tags: vec![TAG],
        partners: partners.collect(),
        ..Space::default()
    };

    let start = Instant::now();
    let settings = Settings {
        port: Some(port.parse().expect("a port")),
        announce: announce == "announce",
        ..Settings::new(connection(own))
    };
    let (node, mut events) = Node::start(settings).await.expect("cannot open a port");
    node.set_space(DB, 1, Space::default()).await;
    node.opened(DB).await;
    node.set_space(DB, 1, space).await;

    let hello = Message::SnapshotRequest(SnapshotRequest {
        space_tag: TAG,
        copy: Some(CopyId([1; 16])),
        from: 0,
    });
    let hello = WireMessage::sign(&device(own), hello);
    let mut connected: HashMap<Voice, u64> = HashMap::new();
    let mut last_heard: HashMap<u8, Instant> = HashMap::new();
    let mut never_reached: BTreeSet<u8> = names.values().copied().collect();
    let mut pulse = tokio::time::interval(Duration::from_millis(100));
    let end = tokio::time::sleep(Duration::from_secs(seconds.parse().expect("seconds")));
    tokio::pin!(end);
    loop {
        let event = tokio::select! {
            () = &mut end => break,
            _ = pulse.tick() => {
                for voice in connected.keys() {
                    node.send(*voice, &hello).await;
                }
                continue;
            }
            Some(event) = events.recv() => event,
        };
        let time = start.elapsed().as_millis();
        match event {
            Event::Reached(voice) => {
                // Counts from the start again, also if this one replaces another connection.
                connected.insert(voice, 0);
                never_reached.remove(&names[&voice.device]);
                println!("reached {} after {time} ms", names[&voice.device]);
            }
            Event::Lost(voice) => {
                let number = connected.remove(&voice).unwrap_or_default();
                let name = names[&voice.device];
                println!("lost {name} after {time} ms, with {number} messages");
            }
            Event::Deliver {
                message,
                database,
                bytes,
            } => {
                let from = WireMessage::decode(&bytes).expect("was checked").from;
                node.taken(message, database).await;
                // Also if the connection seems to be there all the time.
                if let Some(last) = last_heard.insert(names[&from], Instant::now())
                    && last.elapsed() > Duration::from_secs(1)
                {
                    let silent = last.elapsed().as_millis();
                    println!("silent {} for {silent} ms after {time} ms", names[&from]);
                }
                for (voice, number) in &mut connected {
                    if voice.device == from {
                        *number += 1;
                        if *number == 1 {
                            println!("heard {} after {time} ms", names[&from]);
                        }
                    }
                }
            }
            Event::Addresses(addresses) => {
                let addresses = addresses.into_iter().map(SocketAddr::from);
                let addresses: Vec<_> = addresses.map(|a| a.to_string()).collect();
                println!("addresses {} after {time} ms", addresses.join(" "));
            }
            event => println!("{event:?} after {time} ms"),
        }
    }
    for name in never_reached {
        println!(
            "not reachable {name} after {} ms",
            start.elapsed().as_millis()
        );
    }
    node.close().await;
}
