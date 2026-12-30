use std::net::SocketAddr;

use netwatch::interfaces::Ipv6AddrFlags;

use super::*;
use crate::announce::Scope;
use crate::endpoint;

fn flags() -> Ipv6AddrFlags {
    Ipv6AddrFlags::default()
}

fn v6(address: &str, scope_id: u32, flags: Ipv6AddrFlags) -> IpNet {
    IpNet::V6 {
        net: address.parse().unwrap(),
        scope_id,
        flags,
    }
}

fn v4(address: &str) -> IpNet {
    IpNet::V4(address.parse().unwrap())
}

async fn opened() -> Opened {
    let secret = frt_sync::crypto::ConnectionSecret::from_seed([1; 32]);
    let mut opened = endpoint::open(&secret, None, &[], Scope::ThisComputer)
        .await
        .unwrap();
    opened.port = 4_433;
    opened.has_v6 = true;
    opened
}

fn texts(addresses: &[Address]) -> Vec<String> {
    let text = |address: &Address| SocketAddr::from(*address).to_string();
    addresses.iter().map(text).collect()
}

#[tokio::test]
async fn a_contact_contains_what_others_can_use_for_long() {
    let tentative = Ipv6AddrFlags {
        tentative: true,
        ..flags()
    };
    let deprecated = Ipv6AddrFlags {
        deprecated: true,
        ..flags()
    };
    let temporary = Ipv6AddrFlags {
        temporary: true,
        ..flags()
    };
    let own = OwnAddresses::among(
        [
            vec![
                v6("2001:db8::7/64", 0, flags()),
                v6("2001:db8::8/64", 0, temporary),
                v6("2001:db8::9/64", 0, deprecated),
                v6("2001:db8::a/64", 0, tentative),
                v6("fe80::7/64", 2, flags()),
                v4("192.168.1.7/24"),
            ],
            vec![
                v6("2001:db8:1::8/64", 0, temporary),
                v6("fe80::8/64", 3, tentative),
            ],
            vec![v4("127.0.0.1/8"), v6("::1/128", 0, flags())],
            vec![v6("fe80::9/64", 4, flags())],
        ]
        .into_iter(),
    );
    let mut opened = opened().await;
    let expected = [
        "192.168.1.7:4433",
        "[2001:db8::7]:4433",
        "[2001:db8:1::8]:4433",
    ];
    assert_eq!(texts(&own.contact(&opened, None)), expected);
    // The one that is the only way into its network comes first.
    let link_local = [("fe80::9", 4), ("fe80::7", 2)].map(|(address, interface)| LinkLocal {
        address: address.parse().unwrap(),
        interface,
    });
    assert_eq!(own.link_local, link_local);

    let entered = Address::new("203.0.113.9".parse().unwrap(), 5_000);
    let with_entered = texts(&own.contact(&opened, entered));
    assert_eq!(with_entered[0], "203.0.113.9:5000");
    assert_eq!(with_entered[1..], expected);

    opened.has_v6 = false;
    assert_eq!(texts(&own.contact(&opened, None)), expected[..1]);
}

#[tokio::test]
async fn a_contact_has_at_most_eight_addresses() {
    let nets = (1..=20).map(|n| v4(&format!("10.0.0.{n}/24"))).collect();
    let own = OwnAddresses::among([nets].into_iter());
    let entered = Address::new("203.0.113.9".parse().unwrap(), 5_000);
    let all = own.contact(&opened().await, entered);
    assert_eq!(all.len(), MAX_ADDRESSES);
    assert_eq!(all.first().copied(), entered);
}

#[test]
fn others_hear_only_what_has_stayed_the_same() {
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let mut settling = Settling::new();
    assert_eq!(settling.due(), None);
    // The first ones count soon, because somebody waits for them.
    settling.see(0, at(0));
    assert_eq!(settling.take(at(1_000)), Some(0));
    settling.see(1, at(2_000));
    settling.see(1, at(3_000));
    assert_eq!(settling.due(), Some(at(7_000)));
    settling.see(2, at(4_000));
    assert_eq!(settling.take(at(5_000)), None);
    assert_eq!(settling.take(at(9_000)), Some(2));
    assert_eq!((settling.due(), settling.take(at(9_000))), (None, None));
    // Back again before anybody heard of the change.
    settling.see(3, at(10_000));
    settling.see(2, at(11_000));
    assert_eq!(settling.due(), None);
}
