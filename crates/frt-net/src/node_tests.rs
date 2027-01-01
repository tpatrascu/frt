//! Real connections within this computer.

use std::collections::{BTreeSet, HashSet};
use std::net::{IpAddr, Ipv4Addr};

use frt_sync::contact::Contact;
use frt_sync::crypto::{DeviceKey, DeviceSecret, Nonce, PersonSecret, Signature, SpaceTag};
use frt_sync::envelope::Envelope;
use frt_sync::message::{Changes, CopyId, MAX_MESSAGE_BYTES, Message, RemovedNotice, SnapshotPart};
use frt_sync::pairing::MAX_PAIRING_BYTES;
use iroh::Endpoint;
use iroh::endpoint::VarInt;

use super::*;
use crate::links::{Partner, Removed};
use crate::test_ports::free_port;
use crate::wire::{MAX_WAITING, STREAMS};

const DB: DatabaseId = DatabaseId(1);

impl Worker {
    pub(super) fn seen(&self) -> Seen {
        let waiting = |open: &Open| open.streams.waiting();
        Seen {
            open: self.open.len(),
            waiting: self.open.values().map(waiting).sum(),
            held: self.held.values().map(|bytes| bytes.len()).sum(),
            rooms: self.rooms.len(),
            farewells: self.farewells.len(),
        }
    }
}

/// What a node has at the moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Seen {
    open: usize,
    waiting: usize,
    held: usize,
    rooms: usize,
    farewells: usize,
}

fn connection_secret(number: u8) -> ConnectionSecret {
    ConnectionSecret::from_seed([number; 32])
}

fn device(number: u8) -> DeviceKey {
    DeviceSecret::from_seed([number; 32]).public()
}

fn tag(space: u64) -> SpaceTag {
    SpaceTag([space as u8; 32])
}

fn partner(number: u8) -> Partner {
    let secret = DeviceSecret::from_seed([number; 32]);
    let nowhere = Address::new(Ipv4Addr::new(192, 0, 2, number).into(), 9).unwrap();
    let key = connection_secret(number).public();
    Partner::new(&Contact::sign(&secret, key, vec![nowhere], 1).unwrap()).unwrap()
}

fn space(number: u64, partners: &[u8]) -> Space {
    Space {
        tags: vec![tag(number)],
        partners: partners.iter().copied().map(partner).collect(),
        ..Space::default()
    }
}

fn voice(space: u64, number: u8) -> Voice {
    Voice {
        database: DB,
        space,
        device: device(number),
    }
}

fn here(port: u16) -> SocketAddr {
    (Ipv4Addr::LOCALHOST, port).into()
}

fn settings(number: u8, port: u16, others: &[(u8, u16)]) -> Settings {
    let place = |&(number, port): &(u8, u16)| (connection_secret(number).public(), here(port));
    Settings {
        port: Some(port),
        announce: false,
        scope: Scope::ThisComputer,
        instead: others.iter().map(place).collect(),
        rules: Rules {
            // Breaks are frequent here, and each one is a failure.
            pause_ms: 10,
            longest_pause_ms: 100,
            ..Rules::default()
        },
        ..Settings::new(connection_secret(number))
    }
}

type Events = mpsc::UnboundedReceiver<Event>;

async fn start(settings: Settings, spaces: &[(u64, &[u8])]) -> (Node, Events) {
    let port = settings.port.unwrap();
    let (node, events) = Node::start(settings).await.unwrap();
    assert_eq!(node.port(), port);
    // First that the store runs, or the first contact would start it.
    node.set_space(DB, 0, Space::default()).await;
    node.opened(DB).await;
    for (number, partners) in spaces {
        node.set_space(DB, *number, space(*number, partners)).await;
    }
    (node, events)
}

async fn seen(node: &Node) -> Seen {
    let (sender, receiver) = oneshot::channel();
    node.tell(Command::Look(sender)).await;
    receiver.await.unwrap()
}

/// The next event that is not about something that depends on this computer.
async fn next(events: &mut Events) -> Event {
    loop {
        let event = timeout(Duration::from_secs(30), events.recv());
        match event.await.expect("nothing happens").unwrap() {
            Event::Addresses(_) => {}
            event => return event,
        }
    }
}

async fn reached(events: &mut Events, voice: Voice) {
    match next(events).await {
        Event::Reached(who) => assert_eq!(who, voice),
        event => panic!("{event:?}"),
    }
}

async fn lost(events: &mut Events, voice: Voice) {
    match next(events).await {
        Event::Lost(who) => assert_eq!(who, voice),
        event => panic!("{event:?}"),
    }
}

/// Not really signed: the service does not check that.
fn from(number: u8, message: Message) -> WireMessage {
    WireMessage {
        from: device(number),
        message,
        sig: Signature([7; 64]),
    }
}

/// A copy has another stream than changes.
fn message(sender: u8, space: u64, number: u64, bytes: usize, is_copy: bool) -> WireMessage {
    let fill = |bytes| vec![(number % 251) as u8; bytes];
    if is_copy {
        let part = SnapshotPart {
            space_tag: tag(space),
            copy: CopyId([1; 16]),
            from: number,
            total: u64::MAX,
            bytes: fill(bytes.clamp(1, 1 << 20)),
        };
        return from(sender, Message::SnapshotPart(part));
    }
    // One envelope alone cannot have as many bytes as a message.
    const MOST: usize = 4_000_000;
    let envelope = |number, bytes: usize| Envelope {
        space_tag: tag(space),
        epoch: 1,
        from: device(sender),
        number,
        count: 1,
        nonce: Nonce([3; 24]),
        body: fill(bytes.max(16)),
        sig: Signature([9; 64]),
    };
    let mut envelopes = vec![envelope(number, bytes.min(MOST))];
    if bytes > MOST {
        envelopes.push(envelope(number + 1, bytes - MOST));
    }
    let changes = Changes {
        space_tag: tag(space),
        envelopes,
    };
    from(sender, Message::Changes(changes))
}

/// A change that makes the largest message that exists.
fn largest(sender: u8, space: u64, number: u64) -> WireMessage {
    let bytes = 4_100_000;
    let short = MAX_MESSAGE_BYTES - message(sender, space, number, bytes, false).encode().len();
    let message = message(sender, space, number, bytes + short, false);
    assert_eq!(message.encode().len(), MAX_MESSAGE_BYTES);
    message
}

/// The space, the number, and whether it is a part of a copy.
fn what(message: &WireMessage) -> (u64, u64, bool) {
    match &message.message {
        Message::Changes(changes) => (
            changes.space_tag.0[0].into(),
            changes.envelopes[0].number,
            false,
        ),
        Message::SnapshotPart(part) => (part.space_tag.0[0].into(), part.from, true),
        message => panic!("{message:?}"),
    }
}

/// Small steps of a random number, so that a failure can be repeated.
struct Random(u64);

impl Random {
    fn below(&mut self, end: u64) -> u64 {
        let next = self.0.wrapping_mul(6_364_136_223_846_793_005);
        self.0 = next.wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % end
    }

    /// Mostly small ones, and sometimes the largest.
    fn message(&mut self, sender: u8, space: u64, number: u64) -> WireMessage {
        let is_copy = self.below(10) == 0;
        let bytes = match self.below(1_000) {
            0 => return largest(sender, space, number),
            1..10 => self.below(4_000_000),
            10..100 => self.below(100_000),
            _ => self.below(2_000),
        };
        message(sender, space, number, bytes as usize, is_copy)
    }
}

/// One of two sides in the long test.
struct Side {
    number: u8,
    node: Node,
    events: Events,
    connected: BTreeSet<u64>,
    /// Numbers and sizes that the other side has not received, in each space.
    under_way: BTreeMap<(u64, bool), VecDeque<(u64, WireMessage)>>,
    next_number: u64,
    received: usize,
    lost: usize,
    breaks: usize,
}

impl Side {
    fn bytes_under_way(&self) -> usize {
        let all = self.under_way.values().flatten();
        all.map(|(_, message)| match &message.message {
            Message::Changes(changes) => changes.envelopes.iter().map(|e| e.body.len()).sum(),
            Message::SnapshotPart(part) => part.bytes.len(),
            _ => 0,
        })
        .sum()
    }

    fn forget_under_way(&mut self) {
        let gone = self
            .under_way
            .values_mut()
            .map(|queue| queue.drain(..).len());
        self.lost += gone.sum::<usize>();
    }

    async fn send(&mut self, random: &mut Random, spaces: u64) {
        let space = 1 + random.below(spaces);
        if !self.connected.contains(&space) || self.bytes_under_way() > 3_000_000 {
            return;
        }
        let message = random.message(self.number, space, self.next_number);
        self.node
            .send(voice(space, 3 - self.number), &message)
            .await;
        let (space, number, is_copy) = what(&message);
        let queue = self.under_way.entry((space, is_copy)).or_default();
        queue.push_back((number, message));
        self.next_number += 1;
    }

    /// `other` has sent what arrives here.
    async fn on(&mut self, event: Event, other: &mut Side) {
        match event {
            Event::Reached(voice) => {
                // Without `Lost` in between if another connection has replaced it.
                self.connected.insert(voice.space);
            }
            Event::Lost(voice) => {
                assert!(self.connected.remove(&voice.space));
                self.breaks += 1;
            }
            Event::Deliver {
                message,
                database,
                bytes,
            } => {
                let content = WireMessage::decode(&bytes).unwrap();
                self.node.taken(message, database).await;
                let (space, number, is_copy) = what(&content);
                let queue = other.under_way.get_mut(&(space, is_copy)).unwrap();
                // Those before it are lost. If it is not there itself, it came too late or twice.
                loop {
                    let (sent, expected) = queue.pop_front().expect("not in order");
                    if sent == number {
                        assert!(expected == content, "changed on its way");
                        break;
                    }
                    self.lost += 1;
                }
                self.received += 1;
            }
            Event::Addresses(_) => {}
            event => panic!("{event:?}"),
        }
    }
}

/// The exit check of phase E.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn messages_arrive_complete_and_in_order_or_not_at_all() {
    const SPACES: u64 = 8;
    const MESSAGES: usize = 10_000;
    let ports = [free_port(), free_port()];
    let mut sides = Vec::new();
    for number in [1, 2_u8] {
        let other = 3 - number;
        let port = |number: u8| ports[usize::from(number) - 1];
        let settings = settings(number, port(number), &[(other, port(other))]);
        let partners = [other];
        let spaces: Vec<_> = (1..=SPACES).map(|space| (space, &partners[..])).collect();
        let (node, events) = start(settings, &spaces).await;
        sides.push(Side {
            number,
            node,
            events,
            connected: BTreeSet::new(),
            under_way: BTreeMap::new(),
            next_number: 1,
            received: 0,
            lost: 0,
            breaks: 0,
        });
    }
    let (mut b, mut a) = (sides.pop().unwrap(), sides.pop().unwrap());
    let mut random = Random(1);
    let begin = Instant::now();
    let mut last = (0, begin);
    // How often it breaks is random. It goes on until that was often enough.
    let breaks = |a: &Side, b: &Side| (a.breaks + b.breaks) / 2 / SPACES as usize;
    while a.received + b.received < MESSAGES || breaks(&a, &b) < 10 {
        assert!(begin.elapsed() < Duration::from_secs(300), "it hangs");
        a.send(&mut random, SPACES).await;
        b.send(&mut random, SPACES).await;
        if random.below(400) == 0 {
            let side = if random.below(2) == 0 { &a } else { &b };
            side.node.tell(Command::Cut).await;
        }
        // Everything that has happened, or the next thing if both sides wait.
        let mut is_first = true;
        loop {
            let pause = Duration::from_millis(u64::from(is_first));
            is_first = false;
            tokio::select! {
                biased;
                Some(event) = a.events.recv() => a.on(event, &mut b).await,
                Some(event) = b.events.recv() => b.on(event, &mut a).await,
                () = tokio::time::sleep(pause) => break,
            }
        }
        // What was under way when the connection broke is lost. If nothing has moved for so long
        // within one computer, nothing of it will come anymore.
        let received = a.received + b.received;
        if received != last.0 {
            last = (received, Instant::now());
        } else if last.1.elapsed() > Duration::from_millis(500) {
            a.forget_under_way();
            b.forget_under_way();
            last.1 = Instant::now();
        }
    }
    let (received, lost) = (a.received + b.received, a.lost + b.lost);
    let breaks = breaks(&a, &b);
    println!(
        "{received} arrived, {lost} lost, {breaks} breaks, {:?}",
        begin.elapsed()
    );
    assert!(breaks >= 10, "{breaks}");
    a.node.close().await;
    b.node.close().await;
}

/// Its sockets stay open, but nobody reads them. That looks like a computer that is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_partner_that_is_gone_is_noticed_within_15_s() {
    let ports = [free_port(), free_port()];
    let (freeze, frozen) = std::sync::mpsc::channel::<()>();
    let (ready, is_ready) = oneshot::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread();
        let runtime = { runtime }.enable_all().build().unwrap();
        runtime.block_on(async {
            let (_node, mut events) = start(settings(2, ports[1], &[]), &[(1, &[1])]).await;
            ready.send(()).unwrap();
            reached(&mut events, voice(1, 1)).await;
            let waiting = async {
                while frozen.try_recv() == Err(std::sync::mpsc::TryRecvError::Empty) {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            };
            waiting.await;
            std::thread::sleep(Duration::from_secs(20));
        });
    });
    is_ready.await.unwrap();
    let settings = settings(1, ports[0], &[(2, ports[1])]);
    let (_node, mut events) = start(settings, &[(1, &[2])]).await;
    reached(&mut events, voice(1, 2)).await;
    // Long enough that only signs of life go on.
    tokio::time::sleep(Duration::from_secs(1)).await;
    freeze.send(()).unwrap();
    let begin = Instant::now();
    lost(&mut events, voice(1, 2)).await;
    let time = begin.elapsed();
    println!("noticed after {time:?}");
    assert!(time <= Duration::from_secs(15), "{time:?}");
    assert!(time > Duration::from_secs(5), "{time:?}");
}

/// Somebody who does not follow the rules.
struct Raw {
    endpoint: Endpoint,
}

impl Raw {
    async fn new(number: u8) -> Self {
        let secret = connection_secret(number);
        let opened = endpoint::open(&secret, None, &[], Scope::ThisComputer).await;
        Self {
            endpoint: opened.unwrap().endpoint,
        }
    }

    async fn connect(&self, to: u8, port: u16) -> Connection {
        self.connect_as(to, port, ALPN).await
    }

    async fn connect_as(&self, to: u8, port: u16, alpn: &[u8]) -> Connection {
        let key = PublicKey::from_bytes(&connection_secret(to).public().0).unwrap();
        let to = EndpointAddr::from_parts(key, [TransportAddr::Ip(here(port))]);
        self.endpoint.connect(to, alpn).await.unwrap()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_partner_that_reads_nothing_costs_little_and_disturbs_nobody() {
    let ports = [free_port(), free_port()];
    let (node, mut events) = start(settings(1, ports[0], &[]), &[(1, &[8]), (2, &[2])]).await;
    let honest = settings(2, ports[1], &[(1, ports[0])]);
    let (_honest, mut honest_events) = start(honest, &[(2, &[1])]).await;
    reached(&mut events, voice(2, 2)).await;
    reached(&mut honest_events, voice(2, 1)).await;

    let raw = Raw::new(8).await;
    let connection = raw.connect(1, ports[0]).await;
    reached(&mut events, voice(1, 8)).await;
    let mut most = 0;
    let mut sent = 0;
    while seen(&node).await.open == 2 {
        assert!(sent < 10, "it is never given up");
        node.send(voice(1, 8), &largest(1, 1, sent + 1)).await;
        sent += 1;
        most = most.max(seen(&node).await.waiting);

        node.send(voice(2, 2), &message(1, 2, sent, 100, false))
            .await;
        let Event::Deliver { bytes, .. } = next(&mut honest_events).await else {
            panic!("something else");
        };
        assert_eq!(
            what(&WireMessage::decode(&bytes).unwrap()),
            (2, sent, false)
        );
    }
    println!("given up after {sent} messages, with {most} bytes");
    assert!(most <= MAX_WAITING, "{most}");
    lost(&mut events, voice(1, 8)).await;
    connection.closed().await;
    assert_eq!(seen(&node).await.waiting, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_store_that_takes_nothing_makes_the_sender_wait() {
    let port = free_port();
    let (node, mut events) = start(settings(1, port, &[]), &[(1, &[8]), (2, &[8])]).await;
    let raw = Raw::new(8).await;
    let connection = raw.connect(1, port).await;
    let mut senders = JoinSet::new();
    for space in [1, 2] {
        let connection = connection.clone();
        senders.spawn(async move {
            let mut stream = connection.open_uni().await.unwrap();
            for number in 1..=5 {
                let bytes = largest(8, space, number).encode();
                stream
                    .write_all(&(bytes.len() as u32).to_le_bytes())
                    .await
                    .unwrap();
                stream.write_all(&bytes).await.unwrap();
            }
            stream
        });
    }
    let mut arrived = BTreeMap::new();
    let mut waiting = Vec::new();
    // At most one of these messages fits at a time.
    while arrived.values().sum::<u64>() < 10 {
        match next(&mut events).await {
            Event::Deliver { message, bytes, .. } => {
                let (space, number, _) = what(&WireMessage::decode(&bytes).unwrap());
                let last = arrived.entry(space).or_default();
                *last += 1;
                assert_eq!(number, *last);
                waiting.push(message);
                tokio::time::sleep(Duration::from_millis(50)).await;
                let seen = seen(&node).await;
                assert_eq!((seen.held, waiting.len()), (MAX_MESSAGE_BYTES, 1));
                node.taken(waiting.pop().unwrap(), DB).await;
            }
            Event::Reached(_) | Event::Turn(_) => {}
            event => panic!("{event:?}"),
        }
    }
    let seen = seen(&node).await;
    assert_eq!((seen.held, seen.rooms), (0, 0));
}

/// Nobody will take the message anymore, so it must not stay in memory.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_is_forgotten_with_its_database() {
    let port = free_port();
    let (node, mut events) = start(settings(1, port, &[]), &[(1, &[8])]).await;
    let raw = Raw::new(8).await;
    let connection = raw.connect(1, port).await;
    reached(&mut events, voice(1, 8)).await;
    let mut stream = connection.open_uni().await.unwrap();
    let bytes = message(8, 1, 1, 1_000, false).encode();
    let length = bytes.len() as u32;
    stream.write_all(&length.to_le_bytes()).await.unwrap();
    stream.write_all(&bytes).await.unwrap();
    let event = next(&mut events).await;
    assert!(matches!(event, Event::Deliver { .. }), "{event:?}");
    assert_eq!(seen(&node).await.held, bytes.len());
    node.remove_database(DB).await;
    assert_eq!(seen(&node).await.held, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_partner_cannot_open_more_streams() {
    let port = free_port();
    let (_node, mut events) = start(settings(1, port, &[]), &[(1, &[8])]).await;
    let raw = Raw::new(8).await;
    let connection = raw.connect(1, port).await;
    reached(&mut events, voice(1, 8)).await;
    let mut streams = Vec::new();
    let mut opened = 0;
    while let Ok(stream) = timeout(Duration::from_millis(300), connection.open_uni()).await {
        let mut stream = stream.unwrap();
        // Something, or the other side does not know about it.
        stream.write_all(&[1]).await.unwrap();
        streams.push(stream);
        opened += 1;
    }
    assert_eq!(opened, STREAMS);
    let both = timeout(Duration::from_millis(300), connection.open_bi()).await;
    assert!(both.is_err());
}

/// The connection ends at the length, long before so many bytes could arrive.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_length_that_is_too_large_ends_the_connection() {
    let port = free_port();
    let (node, mut events) = start(settings(1, port, &[]), &[(1, &[8])]).await;
    let raw = Raw::new(8).await;
    for length in [MAX_MESSAGE_BYTES as u32 + 1, u32::MAX - 1] {
        let connection = raw.connect(1, port).await;
        reached(&mut events, voice(1, 8)).await;
        let mut stream = connection.open_uni().await.unwrap();
        stream.write_all(&length.to_le_bytes()).await.unwrap();
        lost(&mut events, voice(1, 8)).await;
        connection.closed().await;
    }
    // Something that is not a message, and one that ends too early.
    for (length, bytes) in [(100_u32, 100), (100, 50)] {
        let connection = raw.connect(1, port).await;
        reached(&mut events, voice(1, 8)).await;
        let mut stream = connection.open_uni().await.unwrap();
        stream.write_all(&length.to_le_bytes()).await.unwrap();
        stream.write_all(&vec![1; bytes]).await.unwrap();
        stream.finish().unwrap();
        lost(&mut events, voice(1, 8)).await;
        connection.closed().await;
    }
    assert_eq!((seen(&node).await.held, seen(&node).await.open), (0, 0));
}

/// The most address space that this process has had. Memory that was reserved but never written to is
/// not in use, so only this shows it.
fn most_reserved() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|line| line.strip_prefix("VmPeak:"));
    let kib = line.unwrap().trim().trim_end_matches(" kB");
    kib.parse::<u64>().unwrap() * 1_024
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_memory_is_reserved_for_a_length_before_it_is_checked() {
    let port = free_port();
    let (node, mut events) = start(settings(1, port, &[]), &[(1, &[8])]).await;
    let raw = Raw::new(8).await;
    let before = most_reserved();
    let connection = raw.connect(1, port).await;
    reached(&mut events, voice(1, 8)).await;
    let mut stream = connection.open_uni().await.unwrap();
    let length = u32::MAX - 1;
    stream.write_all(&length.to_le_bytes()).await.unwrap();
    lost(&mut events, voice(1, 8)).await;
    // Other tests of this process run at the same time, but none needs this much.
    let more = most_reserved() - before;
    assert!(more < u64::from(length) / 2, "{more} bytes");
    drop(node);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stranger_is_sent_away_and_nobody_hears_of_it() {
    let port = free_port();
    let (node, mut events) = start(settings(1, port, &[]), &[(1, &[8])]).await;
    let raw = Raw::new(9).await;
    let connection = raw.connect(1, port).await;
    let end = timeout(Duration::from_secs(1), connection.closed())
        .await
        .unwrap();
    // The number and the reason are always the same.
    let iroh::endpoint::ConnectionError::ApplicationClosed(end) = end else {
        panic!("{end:?}");
    };
    assert_eq!(
        (end.error_code, &end.reason[..]),
        (VarInt::from_u32(0), &b""[..])
    );
    assert_eq!(seen(&node).await.open, 0);
    let event = timeout(Duration::from_millis(200), next(&mut events)).await;
    assert!(event.is_err(), "{event:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_partner_that_leaves_one_space_stays_reached_in_the_other() {
    let (a, b) = (free_port(), free_port());
    // Only one side calls, or one of two connections would be closed again.
    let (second, _others) = start(settings(2, b, &[]), &[(1, &[1]), (2, &[1])]).await;
    let (first, mut events) = start(settings(1, a, &[(2, b)]), &[(1, &[2]), (2, &[2])]).await;
    for space in [1, 2] {
        reached(&mut events, voice(space, 2)).await;
    }
    first.set_space(DB, 1, space(1, &[])).await;
    lost(&mut events, voice(1, 2)).await;
    reached(&mut events, voice(2, 2)).await;
    first.close().await;
    second.close().await;
}

/// The side that sends the notice closes the connection right after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removed_device_gets_its_notice_before_the_connection_ends() {
    let notice = |space, number| {
        let person = PersonSecret::from_seed([1; 32]);
        let notice = RemovedNotice::sign(&person, space, device(number));
        Arc::new(from(1, Message::RemovedNotice(notice)))
    };
    let port = free_port();
    let (_owner, _events) = {
        let (node, events) = start(settings(1, port, &[]), &[]).await;
        let removed = (10..30).map(|number| Removed {
            device: device(number),
            connection: Some(connection_secret(number).public()),
            notice: notice(1, number),
        });
        let space = Space {
            removed: removed.collect(),
            ..space(1, &[])
        };
        node.set_space(DB, 1, space).await;
        (node, events)
    };
    let mut all = JoinSet::new();
    for number in 10..30 {
        all.spawn(async move {
            let own = settings(number, free_port(), &[(1, port)]);
            let (_node, mut events) = start(own, &[(1, &[1])]).await;
            reached(&mut events, voice(1, 1)).await;
            match next(&mut events).await {
                Event::Deliver { bytes, .. } => {
                    let message = WireMessage::decode(&bytes).unwrap();
                    assert!(matches!(message.message, Message::RemovedNotice(_)));
                }
                event => panic!("{number}: {event:?}"),
            }
            lost(&mut events, voice(1, 1)).await;
        });
    }
    while let Some(result) = all.join_next().await {
        result.unwrap();
    }
}

/// Also if the other side is slow, and if there are several streams.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn closing_waits_until_everything_was_read() {
    let ports = [free_port(), free_port()];
    let (a, mut a_events) = start(settings(1, ports[0], &[]), &[(1, &[2]), (2, &[2])]).await;
    let own = settings(2, ports[1], &[(1, ports[0])]);
    let (b, mut b_events) = start(own, &[(1, &[1]), (2, &[1])]).await;
    for space in [1, 2] {
        reached(&mut a_events, voice(space, 2)).await;
    }
    a.send(voice(1, 2), &message(1, 1, 1, 3_000_000, false))
        .await;
    a.send(voice(2, 2), &message(1, 2, 1, 3_000_000, false))
        .await;
    a.send(voice(1, 2), &message(1, 1, 2, 100, true)).await;
    let closing = tokio::spawn(a.close());
    let mut arrived = 0;
    loop {
        match next(&mut b_events).await {
            Event::Deliver {
                message, database, ..
            } => {
                arrived += 1;
                tokio::time::sleep(Duration::from_millis(200)).await;
                b.taken(message, database).await;
            }
            Event::Lost(_) => break,
            Event::Reached(_) | Event::Turn(_) => {}
            event => panic!("{event:?}"),
        }
    }
    assert_eq!(arrived, 3);
    closing.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_sleep_everybody_connects_again() {
    let ports = [free_port(), free_port()];
    let (_a, mut a_events) = start(settings(1, ports[0], &[]), &[(1, &[2])]).await;
    let own = settings(2, ports[1], &[(1, ports[0])]);
    let (b, mut b_events) = start(own, &[(1, &[1])]).await;
    reached(&mut a_events, voice(1, 2)).await;
    reached(&mut b_events, voice(1, 1)).await;
    // The others have not noticed it.
    b.slept(Duration::from_secs(5)).await;
    assert_eq!(seen(&b).await.open, 1);
    b.slept(Duration::from_secs(60)).await;
    let begin = Instant::now();
    lost(&mut b_events, voice(1, 1)).await;
    reached(&mut b_events, voice(1, 1)).await;
    assert!(begin.elapsed() < Duration::from_secs(1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_ends_at_once_with_its_address() {
    let ports = [free_port(), free_port()];
    let (_a, mut a_events) = start(settings(1, ports[0], &[]), &[(1, &[2])]).await;
    let own = settings(2, ports[1], &[(1, ports[0])]);
    let (b, mut b_events) = start(own, &[(1, &[1])]).await;
    reached(&mut a_events, voice(1, 2)).await;
    reached(&mut b_events, voice(1, 1)).await;
    let other = IpAddr::from([192, 0, 2, 1]);
    let own = HashSet::from([other, Ipv4Addr::LOCALHOST.into()]);
    b.tell(Command::Have(own)).await;
    assert_eq!(seen(&b).await.open, 1);
    b.tell(Command::Have(HashSet::from([other]))).await;
    let begin = Instant::now();
    lost(&mut b_events, voice(1, 1)).await;
    reached(&mut b_events, voice(1, 1)).await;
    assert!(begin.elapsed() < Duration::from_secs(1));
}

/// With announcements within this computer, as in the local network.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn own_addresses_are_told_once_they_are_stable() {
    let port = free_port();
    let (node, mut events) = start(settings(1, port, &[]), &[]).await;
    let begin = Instant::now();
    let entered = Address::new(Ipv4Addr::new(203, 0, 113, 9).into(), 5_000).unwrap();
    node.set_entered(Some(entered)).await;
    let event = timeout(Duration::from_secs(20), events.recv()).await;
    let Ok(Some(Event::Addresses(addresses))) = event else {
        panic!("{event:?}");
    };
    assert_eq!(addresses.first(), Some(&entered));
    assert!(addresses[1..].iter().all(|address| address.port() == port));
    assert!(begin.elapsed() >= crate::addresses::FIRST);
    let more = timeout(Duration::from_secs(1), events.recv()).await;
    assert!(more.is_err(), "{more:?}");
}

const PROMISE: [u8; 32] = [7; 32];

async fn pairing(events: &mut Events) -> PairingEvent {
    match next(events).await {
        Event::Pairing(event) => event,
        event => panic!("{event:?}"),
    }
}

fn anywhere() -> Vec<Address> {
    vec![Address::new(Ipv4Addr::new(192, 0, 2, 1).into(), 9).unwrap()]
}

/// The new device is 1, and the old one is 2.
async fn two_that_pair() -> ((Node, Events), (Node, Events), u16) {
    let ports = [free_port(), free_port()];
    let new = start(settings(1, ports[0], &[]), &[]).await;
    let old = start(settings(2, ports[1], &[(1, ports[0])]), &[]).await;
    (new, old, ports[0])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_that_do_not_know_each_other_talk_about_a_code() {
    let ((new, mut new_events), (old, mut old_events), _) = two_that_pair().await;
    new.wait_for_pair(PROMISE).await;
    let key = |number| connection_secret(number).public();
    old.pair(key(1), anywhere(), PROMISE).await;
    // This waits for the connection.
    old.say_to_pair(vec![1; MAX_PAIRING_BYTES]).await;
    let reached = pairing(&mut old_events).await;
    assert_eq!(reached, PairingEvent::Reached(key(1)));
    let reached = pairing(&mut new_events).await;
    assert_eq!(reached, PairingEvent::Reached(key(2)));
    let heard = pairing(&mut new_events).await;
    assert_eq!(heard, PairingEvent::Heard(vec![1; MAX_PAIRING_BYTES]));
    new.say_to_pair(vec![2]).await;
    let heard = pairing(&mut old_events).await;
    assert_eq!(heard, PairingEvent::Heard(vec![2]));
    // The last words arrive, although this side ends at once.
    for number in 0..100 {
        old.say_to_pair(vec![number]).await;
    }
    old.end_pair().await;
    for number in 0..100 {
        let heard = pairing(&mut new_events).await;
        assert_eq!(heard, PairingEvent::Heard(vec![number]));
    }
    assert_eq!(pairing(&mut new_events).await, PairingEvent::Lost);
    let more = timeout(Duration::from_millis(300), next(&mut old_events)).await;
    assert!(more.is_err(), "{more:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_first_one_with_the_code_is_heard() {
    let ((new, mut new_events), (old, mut old_events), port) = two_that_pair().await;
    let key = |number| connection_secret(number).public();
    // Nobody waits for it.
    old.pair(key(1), anywhere(), PROMISE).await;
    assert_eq!(pairing(&mut old_events).await, PairingEvent::Lost);

    new.wait_for_pair(PROMISE).await;
    old.pair(key(1), anywhere(), [8; 32]).await;
    assert_eq!(pairing(&mut old_events).await, PairingEvent::Lost);
    // Strangers that say nothing do not hold up anybody.
    let raw = Raw::new(8).await;
    let mut silent = Vec::new();
    for _ in 0..3 {
        silent.push(raw.connect_as(1, port, pairing::ALPN).await);
    }
    old.pair(key(1), anywhere(), PROMISE).await;
    assert_eq!(
        pairing(&mut old_events).await,
        PairingEvent::Reached(key(1))
    );
    assert_eq!(
        pairing(&mut new_events).await,
        PairingEvent::Reached(key(2))
    );
    // Somebody else who knows the code as well.
    let late = raw.connect_as(1, port, pairing::ALPN).await;
    if let Ok(mut to) = late.open_uni().await {
        let _ = to.write_all(&32u32.to_le_bytes()).await;
        let _ = to.write_all(&PROMISE).await;
    }
    late.closed().await;
    old.say_to_pair(vec![1]).await;
    assert_eq!(pairing(&mut new_events).await, PairingEvent::Heard(vec![1]));
    new.end_pair().await;
    assert_eq!(pairing(&mut old_events).await, PairingEvent::Lost);
}
