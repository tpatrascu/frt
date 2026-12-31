use tokio::time::timeout;

use super::*;

fn secret(number: u8) -> ConnectionSecret {
    ConnectionSecret::from_seed([number; 32])
}

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

#[test]
fn an_announcement_survives_and_every_changed_bit_is_noticed() {
    for (port, ask) in [(1, false), (47_000, true), (u16::MAX, false)] {
        let packet = Announcement::sign(&secret(1), port, ask);
        let read = Announcement::read(&packet).unwrap();
        assert_eq!(
            (read.key, read.port, read.ask),
            (secret(1).public(), port, ask)
        );
        assert!(read.is_signed(&packet));
        for bit in 0..packet.len() * 8 {
            let mut changed = packet;
            changed[bit / 8] ^= 1 << (bit % 8);
            let valid = Announcement::read(&changed).is_some_and(|read| read.is_signed(&changed));
            assert!(!valid, "bit {bit}");
        }
    }
}

#[test]
fn other_lengths_and_port_0_are_refused() {
    let packet = Announcement::sign(&secret(1), 5, true);
    for length in 0..packet.len() {
        assert_eq!(Announcement::read(&packet[..length]), None);
    }
    let mut longer = packet.to_vec();
    longer.push(0);
    assert_eq!(Announcement::read(&longer), None);
    assert_eq!(
        Announcement::read(&Announcement::sign(&secret(1), 0, true)),
        None
    );
}

#[test]
fn it_asks_every_second_for_30_seconds_and_then_becomes_quiet() {
    let start = Instant::now();
    let mut pace = Pace::start(start);
    let mut sent = Vec::new();
    while pace.next < start + Duration::from_secs(120) {
        let now = pace.next;
        sent.push(((now - start).as_secs(), pace.asks(now)));
        pace.sent(now);
    }
    let mut expected: Vec<_> = (0..30).map(|second| (second, true)).collect();
    expected.extend([(30, false), (60, false), (90, false)]);
    assert_eq!(sent, expected);
}

#[test]
fn it_becomes_even_quieter_to_save_energy_but_still_answers() {
    let start = Instant::now();
    let mut pace = Pace::start(start);
    pace.save(true, start);
    // It asks as often as always, or nobody would find it after a change of network.
    pace.sent(start);
    assert_eq!(pace.next, start + OFTEN);
    let quiet = start + ASKING;
    pace.sent(quiet);
    assert_eq!(pace.next, quiet + SAVING);

    let asked = quiet + Duration::from_secs(100);
    let delay = Duration::from_millis(50);
    pace.asked(asked, delay);
    assert_eq!(pace.next, asked + delay);
    pace.sent(asked + delay);

    // Back to normal, and at once, because the last one can be minutes ago.
    let later = asked + Duration::from_secs(200);
    pace.save(false, later);
    assert_eq!(pace.next, later);
    pace.sent(later);
    assert_eq!(pace.next, later + RARELY);
}

#[test]
fn an_answer_comes_soon_but_never_more_often_than_once_per_second() {
    let start = Instant::now();
    let delay = Duration::from_millis(50);
    let mut pace = Pace::start(start);
    let rarely = start + ASKING;
    pace.sent(rarely);
    assert_eq!(pace.next, rarely + RARELY);

    let asked = rarely + Duration::from_secs(10);
    pace.asked(asked, delay);
    assert_eq!(pace.next, asked + delay);
    pace.sent(asked + delay);
    // Asked again at once, a thousand times.
    for _ in 0..1000 {
        pace.asked(asked + delay, delay);
    }
    assert_eq!(pace.next, asked + delay + OFTEN);
    // A question never delays anything.
    pace.next = asked + delay;
    pace.asked(asked + delay, Duration::from_secs(9));
    assert_eq!(pace.next, asked + delay);
}

#[test]
fn senders_outside_of_the_network_are_not_part_of_it() {
    let v4 = |address: &str, prefix| Network::V4 {
        name: "eth0".into(),
        address: address.parse().unwrap(),
        prefix,
    };
    let network = v4("192.168.4.7", 22);
    assert!(network.contains(ip("192.168.4.1")) && network.contains(ip("192.168.7.254")));
    for outside in ["192.168.8.1", "192.168.3.255", "8.8.8.8", "fe80::1"] {
        assert!(!network.contains(ip(outside)), "{outside}");
    }
    assert!(v4("10.0.0.1", 32).contains(ip("10.0.0.1")));
    assert!(!v4("10.0.0.1", 32).contains(ip("10.0.0.2")));
    assert!(v4("10.0.0.1", 0).contains(ip("8.8.8.8")));

    let network = Network::V6 {
        name: "eth0".into(),
        index: 2,
    };
    assert!(network.contains(ip("fe80::1")));
    for outside in [
        "2001:db8::1",
        "fd00::1",
        "::1",
        "::ffff:10.0.0.1",
        "10.0.0.1",
    ] {
        assert!(!network.contains(ip(outside)), "{outside}");
    }
}

#[test]
fn no_more_than_100_signatures_are_checked_per_second() {
    let start = Instant::now();
    let mut checks = Checks {
        second: start,
        left: MAX_CHECKS_PER_SECOND,
    };
    let allowed = (0..1000).filter(|_| checks.allow(start)).count();
    assert_eq!(allowed, 100);
    assert!(!checks.allow(start + Duration::from_millis(999)));
    assert!(checks.allow(start + Duration::from_secs(1)));
}

/// Announces only within this computer. The tests use random keys, because other tests announce
/// there at the same time.
struct Device {
    secret: ConnectionSecret,
    port: u16,
    announcer: Announcer,
    events: mpsc::Receiver<Event>,
}

impl Device {
    fn start(secret: ConnectionSecret, port: u16, known: &[&ConnectionSecret]) -> Self {
        let known: HashSet<_> = known.iter().map(|secret| secret.public()).collect();
        let (sender, events) = mpsc::channel(100);
        let ports = Ports {
            v4: Some(port),
            v6: None,
        };
        let announcer = Announcer::start(secret.clone(), ports, known, Scope::ThisComputer, sender);
        Self {
            secret,
            port,
            announcer,
            events,
        }
    }

    /// Whether this device hears of the `other` one within `time`.
    async fn finds(&mut self, other: &Device, time: Duration) -> bool {
        match timeout(time, self.events.recv()).await {
            Err(_) => false,
            Ok(Some(Event::Found { key, address })) => {
                assert_eq!(key, other.secret.public(), "a device that is not known");
                assert_eq!(address, SocketAddr::new(ip("127.0.0.1"), other.port));
                true
            }
            Ok(event) => panic!("{event:?}"),
        }
    }
}

const SOON: Duration = Duration::from_secs(3);

#[tokio::test]
async fn two_known_devices_find_each_other() {
    let (a, b) = (
        ConnectionSecret::generate().unwrap(),
        ConnectionSecret::generate().unwrap(),
    );
    let mut first = Device::start(a.clone(), 1001, &[&b]);
    let mut second = Device::start(b, 1002, &[&a]);
    assert!(first.finds(&second, SOON).await);
    assert!(second.finds(&first, SOON).await);
}

#[tokio::test]
async fn strangers_are_not_reported_until_they_are_known() {
    let (a, b) = (
        ConnectionSecret::generate().unwrap(),
        ConnectionSecret::generate().unwrap(),
    );
    let mut first = Device::start(a.clone(), 1003, &[]);
    let mut second = Device::start(b.clone(), 1004, &[&a]);
    assert!(second.finds(&first, SOON).await);
    assert!(!first.finds(&second, SOON).await);
    first.announcer.know(HashSet::from([b.public()]));
    assert!(first.finds(&second, SOON).await);
}

#[tokio::test]
async fn a_dropped_announcer_is_silent() {
    let (a, b) = (
        ConnectionSecret::generate().unwrap(),
        ConnectionSecret::generate().unwrap(),
    );
    let mut first = Device::start(a.clone(), 1005, &[&b]);
    let second = Device::start(b, 1006, &[&a]);
    assert!(first.finds(&second, SOON).await);
    drop(second);
    // What was already on its way.
    tokio::time::sleep(Duration::from_millis(200)).await;
    while first.events.try_recv().is_ok() {}
    assert!(timeout(SOON, first.events.recv()).await.is_err());
}
