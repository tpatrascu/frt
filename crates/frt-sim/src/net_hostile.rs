//! Hostile partners and a hostile service, one test for each line of section 12 of
//! `plans/sync_y3_plan.md` (`--test net-hostile`). The last line, a service that asks for stores all
//! the time, is in `tests/sync.rs` of `frt-broker`, because only the broker can limit it.
//!
//! Partners are bare connections within this computer that send whatever they want. Behind the
//! attacked node is a real store.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use frt_net::announce::Scope;
use frt_net::endpoint::{self, ALPN};
use frt_net::links::{Action, DatabaseId, LinkId, Links, Partner, Removed, Rules, Space, Voice};
use frt_net::node::{Event, Node, Settings};
use frt_net::wire::STREAMS;
use frt_store::sync::SyncEvent;
use frt_sync::contact::{Address, Contact};
use frt_sync::crypto::{ConnectionKey, ConnectionSecret, DeviceSecret, InviteSecret};
use frt_sync::governance::Role;
use frt_sync::identity::{Invitation, JoinRequest};
use frt_sync::message::{Contacts, Message, SnapshotRequest, WireMessage};
use iroh::endpoint::{Connection, ConnectionError, SendStream};
use iroh::{Endpoint, EndpointAddr, PublicKey, TransportAddr};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{sleep, timeout};

use crate::net_store::{
    Answer, BEGIN_MS, Call, Content, Database, INVITED_SECS, Real, Result, Shared, Write, identity,
};
use crate::rng::Rng;

const SPACE: u64 = 7;
const DB: DatabaseId = DatabaseId(1);
const SECOND: u64 = 1_000;
/// The longest that anything may take on a busy computer.
const LONG: Duration = Duration::from_secs(30);

type Test = fn() -> Result;

pub const TESTS: [(&str, Test); 8] = [
    ("a stranger learns nothing", stranger_learns_nothing),
    ("a stranger tries invitations", stranger_tries_invitations),
    (
        "a member speaks for somebody else",
        member_speaks_for_somebody_else,
    ),
    (
        "a member names foreign addresses",
        member_names_foreign_addresses,
    ),
    ("a member sends an old contact", member_sends_an_old_contact),
    ("a removed member connects", removed_member_connects),
    ("a partner uses up everything", partner_uses_up_everything),
    ("the service was taken over", service_was_taken_over),
];

/// They do not share anything, so they run next to each other.
pub fn run_all() -> Result {
    let results = std::thread::scope(|scope| {
        let started = TESTS.map(|(name, test)| (name, scope.spawn(test)));
        started.map(|(name, thread)| (name, thread.join()))
    });
    let mut failed = Vec::new();
    for (name, result) in results {
        match result {
            Ok(Ok(())) => println!("  ok      {name}"),
            Ok(Err(err)) => failed.push(format!("{name}: {err}")),
            Err(_) => failed.push(format!("{name}: it panicked")),
        }
    }
    if failed.is_empty() {
        return Ok(());
    }
    Err(failed.join("\n"))
}

fn ensure(is_true: bool, text: impl FnOnce() -> String) -> Result {
    if is_true { Ok(()) } else { Err(text()) }
}

fn text(err: impl std::fmt::Debug) -> String {
    format!("{err:?}")
}

fn in_runtime(test: impl Future<Output = Result>) -> Result {
    let mut runtime = tokio::runtime::Builder::new_multi_thread();
    let runtime = runtime.worker_threads(2).enable_all().build();
    runtime.map_err(text)?.block_on(test)
}

fn connection_secret(number: usize) -> ConnectionSecret {
    ConnectionSecret::from_seed([number as u8 + 1; 32])
}

fn connection_key(number: usize) -> ConnectionKey {
    connection_secret(number).public()
}

fn address(number: usize) -> Address {
    let ip = Ipv4Addr::new(10, 0, 0, number as u8 + 1);
    Address::new(IpAddr::V4(ip), 7).expect("allowed")
}

fn voice(number: usize) -> Voice {
    Voice {
        database: DB,
        space: SPACE,
        device: identity(number).device(),
    }
}

// Stores with a carrier between them that can do what it wants.

struct Stores {
    shared: Shared,
    all: Vec<Real>,
    /// From, to, and the bytes.
    post: Vec<(usize, usize, Arc<Vec<u8>>)>,
    /// What each store wants the service to know.
    spaces: BTreeMap<usize, Space>,
}

impl Stores {
    /// The first one has the space, and the others have joined it.
    fn new(count: usize, members: usize) -> Result<Self> {
        let shared = Shared::default();
        shared.clock.store(BEGIN_MS, Ordering::Release);
        let all = (0..count).map(|n| Real::new(&shared, n)).collect();
        let mut stores = Self {
            shared,
            all,
            post: vec![],
            spaces: BTreeMap::new(),
        };
        for n in 0..count {
            let events = stores.all[n].open()?;
            stores.hear(n, events)?;
            stores.call(n, Call::Reachable(connection_key(n), vec![address(n)]))?;
        }
        stores.call(0, Call::CreateSpace(SPACE))?;
        for n in 1..members {
            let invitation = stores.invite()?;
            stores.call(n, Call::Join(invitation))?;
            stores.connect_all(members)?;
            stores.settle()?;
            ensure(stores.is_member(n)?, || format!("{n} has not joined"))?;
        }
        Ok(stores)
    }

    fn call(&mut self, n: usize, call: Call) -> Result<Answer> {
        let done = self.all[n].call(call, None)?;
        self.hear(n, done.events)?;
        Ok(done.answer)
    }

    fn hear(&mut self, from: usize, events: Vec<SyncEvent>) -> Result {
        for event in events {
            match event {
                SyncEvent::Message { out, .. } => self.send(from, out.to, &out.message),
                SyncEvent::Answer { to, message, .. } => self.send(from, to, &message),
                SyncEvent::Asked { request, .. } => {
                    self.call(from, Call::Admit(request))?;
                }
                SyncEvent::Partners {
                    space,
                    tags,
                    contacts,
                    removed,
                    ..
                } if space == SPACE => {
                    let partners = contacts.values().map(Partner::new);
                    let removed = removed.into_iter().map(|gone| Removed {
                        device: gone.device,
                        connection: gone.connection,
                        notice: Arc::new(gone.notice),
                    });
                    let new = Space {
                        tags: tags.into_iter().collect(),
                        partners: partners
                            .collect::<std::result::Result<_, _>>()
                            .map_err(text)?,
                        removed: removed.collect(),
                        ..Space::default()
                    };
                    self.spaces.insert(from, new);
                }
                SyncEvent::Failed { reason, .. } => return Err(reason),
                _ => {}
            }
        }
        Ok(())
    }

    fn send(&mut self, from: usize, to: frt_sync::crypto::DeviceKey, message: &WireMessage) {
        let all = 0..self.all.len();
        if let Some(to) = all.into_iter().find(|&n| identity(n).device() == to) {
            self.post.push((from, to, Arc::new(message.encode())));
        }
    }

    fn invite(&mut self) -> Result<Invitation> {
        let call = Call::Invite(SPACE, Role::Writer, connection_key(0), vec![address(0)]);
        match self.call(0, call)? {
            Answer::Invitation(invitation) => Ok(*invitation),
            other => Err(format!("no invitation: {other:?}")),
        }
    }

    fn connect_all(&mut self, count: usize) -> Result {
        for n in 0..count {
            for other in (0..count).filter(|&other| other != n) {
                let device = identity(other).device();
                self.call(n, Call::Lost(device))?;
                self.call(n, Call::Reached(device, None))?;
            }
        }
        Ok(())
    }

    /// An honest service carries everything, until nobody has anything to say.
    fn settle(&mut self) -> Result {
        for _ in 0..100_000 {
            if self.post.is_empty() {
                return Ok(());
            }
            let (_, to, bytes) = self.post.remove(0);
            if let Answer::Busy = self.call(to, Call::Deliver(Arc::clone(&bytes)))? {
                return Err("a store is busy although nothing else goes on".into());
            }
        }
        Err("they never have enough".into())
    }

    fn is_member(&mut self, n: usize) -> Result<bool> {
        Ok(self.all[n].content(SPACE)?.is_some())
    }

    fn pass(&self, time_ms: u64) {
        self.shared.clock.fetch_add(time_ms, Ordering::AcqRel);
    }

    fn insert(&mut self, n: usize, id: u64) -> Result {
        let title = format!("{id}");
        let write = Write::Insert { id, title, n: None };
        let answer = self.call(n, Call::Write(SPACE, vec![write]))?;
        ensure(matches!(answer, Answer::Done), || {
            format!("{n} cannot write {id}")
        })
    }
}

// Real connections.

fn free_port() -> Result<u16> {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).map_err(text)?;
    Ok(socket.local_addr().map_err(text)?.port())
}

struct Target {
    node: Node,
    events: UnboundedReceiver<Event>,
    port: u16,
}

impl Target {
    /// Computer 0 with this space. Nobody can be called.
    async fn new(space: Space, rules: Rules) -> Result<Self> {
        let port = free_port()?;
        let settings = Settings {
            port: Some(port),
            announce: false,
            scope: Scope::ThisComputer,
            rules,
            ..Settings::new(connection_secret(0))
        };
        let (node, events) = Node::start(settings).await.map_err(text)?;
        node.set_space(DB, 0, Space::default()).await;
        node.opened(DB).await;
        node.set_space(DB, SPACE, space).await;
        Ok(Self { node, events, port })
    }

    /// The next event that is not about addresses.
    async fn next(&mut self, time: Duration) -> Option<Event> {
        let end = Instant::now() + time;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match timeout(left, self.events.recv()).await.ok()?? {
                Event::Addresses(_) => {}
                event => return Some(event),
            }
        }
    }

    async fn hears_nothing(&mut self) -> Result {
        match self.next(Duration::from_millis(300)).await {
            None => Ok(()),
            Some(event) => Err(format!("somebody hears of it: {event:?}")),
        }
    }

    async fn reached(&mut self, number: usize) -> Result {
        match self.next(LONG).await {
            Some(Event::Reached(who)) if who == voice(number) => Ok(()),
            other => Err(format!("{number} is not connected: {other:?}")),
        }
    }

    async fn delivered(&mut self) -> Result<Vec<u8>> {
        match self.next(LONG).await {
            Some(Event::Deliver {
                message,
                database,
                bytes,
            }) => {
                self.node.taken(message, database).await;
                Ok(bytes.to_vec())
            }
            other => Err(format!("no message: {other:?}")),
        }
    }
}

/// Somebody with a key and a socket, and no rules.
struct Attacker(Endpoint);

/// All that an attacker gets: the bytes of each stream, and how the connection ends.
#[derive(Debug, PartialEq, Eq)]
struct Seen {
    streams: Vec<Vec<u8>>,
    end: (u64, Vec<u8>),
}

impl Attacker {
    async fn new(number: usize) -> Result<Self> {
        let secret = connection_secret(number);
        let opened = endpoint::open(&secret, None, &[], Scope::ThisComputer).await;
        Ok(Self(opened.map_err(text)?.endpoint))
    }

    async fn connect(&self, port: u16) -> Result<Connection> {
        let key = PublicKey::from_bytes(&connection_key(0).0).map_err(text)?;
        let to: SocketAddr = (Ipv4Addr::LOCALHOST, port).into();
        let to = EndpointAddr::from_parts(key, [TransportAddr::Ip(to)]);
        self.0.connect(to, ALPN).await.map_err(text)
    }
}

async fn send(connection: &Connection, bytes: &[u8]) -> Result<SendStream> {
    let mut stream = connection.open_uni().await.map_err(text)?;
    let length = (bytes.len() as u32).to_le_bytes();
    stream.write_all(&length).await.map_err(text)?;
    stream.write_all(bytes).await.map_err(text)?;
    Ok(stream)
}

/// Read until the other side ends the connection.
async fn see(connection: &Connection) -> Result<Seen> {
    let mut readers = tokio::task::JoinSet::new();
    let end = timeout(LONG, async {
        loop {
            match connection.accept_uni().await {
                Ok(mut stream) => {
                    readers.spawn(async move {
                        let mut all = Vec::new();
                        let mut part = [0; 4_096];
                        while let Ok(Some(count)) = stream.read(&mut part).await {
                            all.extend_from_slice(&part[..count]);
                        }
                        all
                    });
                }
                Err(end) => return end,
            }
        }
    });
    let end = end.await.map_err(|_| "the connection stays open")?;
    let ConnectionError::ApplicationClosed(end) = end else {
        return Err(format!("not closed by the other side: {end:?}"));
    };
    let mut streams = readers.join_all().await;
    streams.sort();
    Ok(Seen {
        streams,
        end: (end.error_code.into_inner(), end.reason.to_vec()),
    })
}

/// The messages of a stream. The last ones are only lengths with another meaning.
fn frames(bytes: &[u8]) -> Result<Vec<WireMessage>> {
    let mut rest = bytes;
    let mut found = Vec::new();
    while let Some((length, after)) = rest.split_first_chunk::<4>() {
        let length = u32::from_le_bytes(*length);
        rest = after;
        if length != 0 && length != u32::MAX {
            let (message, after) = rest.split_at(length as usize);
            found.push(WireMessage::decode(message).map_err(text)?);
            rest = after;
        }
    }
    Ok(found)
}

fn ask(stores: &Stores) -> Message {
    Message::SnapshotRequest(SnapshotRequest {
        space_tag: stores.spaces[&0].tags[0],
        copy: None,
        from: 0,
    })
}

fn stranger_learns_nothing() -> Result {
    let stores = Stores::new(1, 1)?;
    in_runtime(async {
        let rules = Rules {
            silent_ms: 500,
            ..Rules::default()
        };
        let space = stores.spaces[&0].clone();
        let mut target = Target::new(space.clone(), rules).await?;
        let nothing = Seen {
            streams: vec![],
            end: (0, vec![]),
        };
        let stranger = Attacker::new(9).await?;
        // Nobody is invited.
        let seen = see(&stranger.connect(target.port).await?).await?;
        ensure(seen == nothing, || format!("closed with {seen:?}"))?;

        // Somebody is, so the connection stays open for a moment.
        let open = Space {
            invited_until: Some(target.node.now() + 600 * SECOND),
            ..space
        };
        target.node.set_space(DB, SPACE, open).await;
        let begin = Instant::now();
        let connection = stranger.connect(target.port).await?;
        let seen = see(&connection).await?;
        ensure(seen == nothing, || {
            format!("said nothing, and got {seen:?}")
        })?;
        ensure(begin.elapsed() >= Duration::from_millis(400), || {
            "it had no time to ask".into()
        })?;
        let device = DeviceSecret::from_seed([10; 32]);
        let attempts = [
            // The stranger even knows the tag.
            WireMessage::sign(&device, ask(&stores)).encode(),
            vec![1; 100],
            vec![],
            vec![1; 5_000],
        ];
        for bytes in attempts {
            let connection = stranger.connect(target.port).await?;
            // It can end before everything is sent.
            let _stream = send(&connection, &bytes).await;
            let seen = see(&connection).await?;
            ensure(seen == nothing, || {
                format!("sent {} bytes, and got {seen:?}", bytes.len())
            })?;
        }
        // Neither a message nor the start of a store.
        target.hears_nothing().await
    })
}

fn stranger_tries_invitations() -> Result {
    let mut stores = Stores::new(4, 1)?;
    let expired = stores.invite()?;
    stores.pass((INVITED_SECS + 60) * SECOND);
    let used = stores.invite()?;
    stores.call(1, Call::Join(used.clone()))?;
    stores.connect_all(2)?;
    stores.settle()?;
    ensure(stores.is_member(1)?, || "1 has not joined".into())?;
    // As long as this one is open, strangers may ask.
    let good = stores.invite()?;
    let made_up = Invitation {
        secret: InviteSecret::from_bytes([77; 32]),
        ..good.clone()
    };
    let elsewhere = Invitation {
        space: SPACE + 1,
        ..good.clone()
    };
    let request = |number: usize, invitation: &Invitation, looks: bool| {
        let own = identity(number);
        let cert = own.cert().clone();
        let request = if looks {
            JoinRequest::look(invitation, own.secret(), cert)
        } else {
            JoinRequest::create(invitation, own.secret(), cert)
        };
        let message = Message::JoinRequest(request.map_err(text)?);
        Ok::<_, String>(WireMessage::sign(own.secret(), message).encode())
    };
    in_runtime(async {
        let mut target = Target::new(Space::default(), Rules::default()).await?;
        let space = Space {
            invited_until: Some(target.node.now() + 600 * SECOND),
            ..stores.spaces[&0].clone()
        };
        target.node.set_space(DB, SPACE, space).await;
        let attacker = Attacker::new(3).await?;
        let mut answers = Vec::new();
        let kinds = [
            ("expired", &expired),
            ("used", &used),
            ("made up", &made_up),
            ("elsewhere", &elsewhere),
        ];
        for (name, invitation) in kinds {
            for looks in [false, true] {
                let connection = attacker.connect(target.port).await?;
                let _stream = send(&connection, &request(3, invitation, looks)?).await?;
                if invitation.space == SPACE {
                    let bytes = target.delivered().await?;
                    let done = stores.all[0].call(Call::Deliver(Arc::new(bytes)), None)?;
                    let mut has_answer = false;
                    for event in done.events {
                        if let SyncEvent::Answer { message, .. } = event {
                            has_answer = true;
                            target.node.answered(voice(3), Arc::new(*message)).await;
                        }
                    }
                    ensure(has_answer, || format!("the store has no answer to: {name}"))?;
                }
                answers.push((name, looks, see(&connection).await?));
            }
        }
        let first = &answers[0].2;
        ensure(!first.streams.is_empty(), || "there is no answer".into())?;
        for (name, looks, seen) in &answers {
            ensure(seen == first, || {
                format!("{name} (look: {looks}) differs: {seen:?} and {first:?}")
            })?;
            for stream in &seen.streams {
                ensure(frames(stream)?.is_empty(), || format!("{name}: a message"))?;
            }
        }
        // Two more, and then nobody is answered anymore, whoever asks.
        let mut answered = answers.len();
        for number in 4..14 {
            let other = Attacker::new(number).await?;
            let connection = other.connect(target.port).await?;
            let _stream = send(&connection, &request(number, &elsewhere, false)?).await;
            answered += usize::from(!see(&connection).await?.streams.is_empty());
        }
        let most = Rules::default().requests_per_minute;
        ensure(answered == most, || {
            format!("{answered} answers in a minute")
        })?;
        target.hears_nothing().await
    })
}

fn member_speaks_for_somebody_else() -> Result {
    let stores = Stores::new(3, 3)?;
    in_runtime(async {
        let space = stores.spaces[&0].clone();
        let mut target = Target::new(space, Rules::default()).await?;
        let member = Attacker::new(1).await?;
        let connection = member.connect(target.port).await?;
        target.reached(1).await?;
        let own = WireMessage::sign(identity(1).secret(), ask(&stores)).encode();
        // Correctly signed, but by another member.
        let foreign = WireMessage::sign(identity(2).secret(), ask(&stores)).encode();
        let mut stream = send(&connection, &foreign).await?;
        for bytes in [&foreign, &own] {
            let length = (bytes.len() as u32).to_le_bytes();
            stream.write_all(&length).await.map_err(text)?;
            stream.write_all(bytes).await.map_err(text)?;
        }
        let got = target.delivered().await?;
        ensure(got == own, || {
            "the store gets the message of somebody else".into()
        })?;
        target.hears_nothing().await
    })
}

fn member_names_foreign_addresses() -> Result {
    let victim = Address::new([203, 0, 113, 5].into(), 53).ok_or("a normal address")?;
    let contact = |number: u64| {
        let secret = identity(1);
        Contact::sign(secret.secret(), connection_key(1), vec![victim], number).map_err(text)
    };
    // Some cannot even be written down.
    for ip in [
        "127.0.0.1",
        "0.0.0.0",
        "224.0.0.251",
        "255.255.255.255",
        "::1",
        "ff02::fb",
        "::ffff:127.0.0.1",
    ] {
        let ip: IpAddr = ip.parse().map_err(text)?;
        ensure(Address::new(ip, 80).is_none(), || {
            format!("{ip} is allowed")
        })?;
    }
    let own = [203, 0, 113, 5];
    let bytes = contact(1)?.encode();
    let place = bytes
        .windows(4)
        .position(|part| part == own)
        .ok_or("no address")?;
    for ip in [[127, 0, 0, 1], [224, 0, 0, 251], [255; 4], [0; 4]] {
        let mut bytes = bytes.clone();
        bytes[place..place + 4].copy_from_slice(&ip);
        ensure(Contact::decode(&bytes).is_err(), || {
            format!("{ip:?} is read")
        })?;
    }
    // Attempts within an hour, while nobody answers.
    let attempts = |renews: bool| {
        let mut links = Links::new(Rules::default(), connection_key(0), 1);
        let mut dials = 0;
        let mut pending: Vec<LinkId> = Vec::new();
        let mut act = |actions: Vec<Action>, pending: &mut Vec<LinkId>| {
            for action in actions {
                match action {
                    Action::Dial {
                        link,
                        to,
                        addresses,
                    } => {
                        dials += 1;
                        pending.push(link);
                        if (to, &addresses[..]) != (connection_key(1), &[victim][..]) {
                            return Err(format!("calls {to:?} at {addresses:?}"));
                        }
                    }
                    Action::Close(_) => {}
                    other => return Err(format!("{other:?}")),
                }
            }
            Ok(())
        };
        links.opened(DB, 0);
        for now in (0..3_600 * SECOND).step_by(100) {
            if now % SECOND == 0 && (renews || now == 0) {
                let space = Space {
                    partners: vec![Partner::new(&contact(1 + now)?).map_err(text)?],
                    ..Space::default()
                };
                act(links.set_space(DB, SPACE, space, now), &mut pending)?;
            }
            for link in std::mem::take(&mut pending) {
                act(links.closed(link, now), &mut pending)?;
            }
            if links.next_due().is_some_and(|due| due <= now) {
                act(links.tick(now), &mut pending)?;
            }
        }
        Ok::<_, String>(dials)
    };
    let (quiet, busy) = (attempts(false)?, attempts(true)?);
    ensure((5..=16).contains(&quiet), || {
        format!("{quiet} attempts in an hour")
    })?;
    // With a new contact each second, a pause ends once in a minute.
    ensure(busy <= 60 * 2 + 16, || {
        format!("{busy} attempts with new contacts")
    })
}

fn member_sends_an_old_contact() -> Result {
    let mut stores = Stores::new(3, 3)?;
    let of_2 = identity(2).device();
    let number = |stores: &mut Stores| -> Result<u64> {
        let have = stores.all[0].haves()?.remove(&SPACE).ok_or("no space")?;
        have.contacts.get(&of_2).copied().ok_or("no contact".into())
    };
    let signed = |key: ConnectionKey, at: usize, number: u64, by: usize| {
        Contact::sign(identity(by).secret(), key, vec![address(at)], number).map_err(text)
    };
    let known = number(&mut stores)?;
    // It moves.
    stores.pass(10 * SECOND);
    stores.call(2, Call::Reachable(connection_key(2), vec![address(20)]))?;
    stores.settle()?;
    let newer = number(&mut stores)?;
    ensure(newer > known, || format!("{newer} after {known}"))?;
    let forged = Contact {
        number: newer + 100,
        ..signed(connection_key(2), 2, newer, 2)?
    };
    let attempts = [
        ("an old one", signed(connection_key(2), 2, known, 2)?),
        ("a changed one", forged),
    ];
    for (name, contact) in attempts {
        let message = Message::Contacts(Contacts {
            space_tag: stores.spaces[&0].tags[0],
            contacts: vec![contact],
        });
        let bytes = WireMessage::sign(identity(1).secret(), message).encode();
        stores.call(0, Call::Deliver(Arc::new(bytes)))?;
        ensure(number(&mut stores)? == newer, || {
            format!("{name} replaces the contact")
        })?;
        let expected = Partner::new(&signed(connection_key(2), 20, newer, 2)?).map_err(text)?;
        ensure(stores.spaces[&0].partners.contains(&expected), || {
            format!("{name} reaches the service")
        })?;
    }
    stores.settle()
}

fn removed_member_connects() -> Result {
    let mut stores = Stores::new(3, 3)?;
    let tags = stores.spaces[&0].tags.clone();
    stores.call(0, Call::Remove(SPACE, identity(1).person()))?;
    // It was not there when that happened.
    stores.post.retain(|(_, to, _)| *to != 1);
    stores.insert(0, 1)?;
    in_runtime(async {
        let space = stores.spaces[&0].clone();
        ensure(space.removed.len() == 1, || format!("{:?}", space.removed))?;
        let mut target = Target::new(space, Rules::default()).await?;
        let removed = Attacker::new(1).await?;
        let connection = removed.connect(target.port).await?;
        for space_tag in tags {
            let ask = Message::SnapshotRequest(SnapshotRequest {
                space_tag,
                copy: None,
                from: 0,
            });
            // The connection can end first.
            let _stream = send(
                &connection,
                &WireMessage::sign(identity(1).secret(), ask).encode(),
            )
            .await;
        }
        let seen = see(&connection).await?;
        let mut got = Vec::new();
        for stream in &seen.streams {
            got.extend(frames(stream)?);
        }
        let is_notice =
            matches!(&got[..], [only] if matches!(only.message, Message::RemovedNotice(_)));
        ensure(is_notice, || format!("it gets {got:?}"))?;
        target.hears_nothing().await
    })
}

/// How much memory this process has.
fn memory() -> Result<usize> {
    let status = std::fs::read_to_string("/proc/self/statm").map_err(text)?;
    let pages: usize = status
        .split(' ')
        .nth(1)
        .and_then(|n| n.parse().ok())
        .ok_or("no size")?;
    Ok(pages * 4_096)
}

fn partner_uses_up_everything() -> Result {
    let stores = Stores::new(3, 3)?;
    in_runtime(async {
        let mut target = Target::new(stores.spaces[&0].clone(), Rules::default()).await?;
        // It reads all the time, and gets everything at once.
        let honest = Attacker::new(2).await?;
        let honest = honest.connect(target.port).await?;
        target.reached(2).await?;
        let (arrived, mut arrivals) = tokio::sync::mpsc::unbounded_channel();
        let reader = honest.clone();
        tokio::spawn(async move {
            while let Ok(mut stream) = reader.accept_uni().await {
                let arrived = arrived.clone();
                tokio::spawn(async move {
                    let mut part = [0; 65_536];
                    while let Ok(Some(count)) = stream.read(&mut part).await {
                        let _ = arrived.send(count);
                    }
                });
            }
        });
        let small = WireMessage::sign(identity(0).secret(), ask(&stores));
        let hostile = Attacker::new(1).await?;
        let before = memory()?;

        // Lengths of 4 GB, on as many streams as it gets.
        let connection = hostile.connect(target.port).await?;
        target.reached(1).await?;
        let mut open = Vec::new();
        while let Ok(stream) = timeout(Duration::from_millis(300), connection.open_uni()).await {
            let mut stream = stream.map_err(text)?;
            stream.write_all(&[0xFE]).await.map_err(text)?;
            open.push(stream);
            ensure(open.len() <= STREAMS as usize, || {
                "it gets more streams".into()
            })?;
        }
        ensure(open.len() == STREAMS as usize, || {
            format!("{} streams", open.len())
        })?;
        for stream in &mut open {
            // The first one ends the connection.
            let _ = stream.write_all(&[0xFF, 0xFF, 0xFF]).await;
        }
        ensure(timeout(LONG, connection.closed()).await.is_ok(), || {
            "it may go on after a length of 4 GB".into()
        })?;
        match target.next(LONG).await {
            Some(Event::Lost(who)) if who == voice(1) => {}
            other => return Err(format!("not lost: {other:?}")),
        }

        // It reads nothing, and gets large messages.
        let connection = hostile.connect(target.port).await?;
        target.reached(1).await?;
        let large = WireMessage::sign(
            identity(0).secret(),
            Message::SnapshotPart(frt_sync::message::SnapshotPart {
                space_tag: stores.spaces[&0].tags[0],
                copy: frt_sync::message::CopyId([1; 16]),
                from: 0,
                total: u64::MAX,
                bytes: vec![1; 1 << 20],
            }),
        );
        let mut slowest = Duration::ZERO;
        let mut sent = 0;
        while connection.close_reason().is_none() {
            sent += 1;
            ensure(sent <= 100, || "it is never given up".into())?;
            target.node.send(voice(1), &large).await;
            let begin = Instant::now();
            target.node.send(voice(2), &small).await;
            let got = timeout(LONG, arrivals.recv()).await;
            ensure(matches!(got, Ok(Some(_))), || {
                "the other partner gets nothing".into()
            })?;
            slowest = slowest.max(begin.elapsed());
            sleep(Duration::from_millis(10)).await;
        }
        ensure(honest.close_reason().is_none(), || {
            "the other partner is gone too".into()
        })?;
        ensure(slowest < Duration::from_secs(2), || {
            format!("others wait for {slowest:?}")
        })?;
        // Other tests of this process run at the same time, but none needs this much.
        let more = memory()?.saturating_sub(before);
        ensure(more < 400_000_000, || format!("{more} bytes more"))
    })
}

/// What a hostile service does with a message.
fn garble(rng: &mut Rng, bytes: &[u8]) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    match rng.below(3) {
        0 => {
            let at = rng.below(bytes.len());
            bytes[at] ^= 1 << rng.below(8);
        }
        1 => bytes.truncate(rng.below(bytes.len())),
        // The same content from a device that it has made up.
        _ => {
            if let Ok(wire) = WireMessage::decode(&bytes) {
                let secret = DeviceSecret::from_seed([200; 32]);
                bytes = WireMessage::sign(&secret, wire.message).encode();
            }
        }
    }
    bytes
}

fn service_was_taken_over() -> Result {
    let results = std::thread::scope(|scope| {
        let runs = [1, 2, 3, 4].map(|seed| scope.spawn(move || taken_over(seed)));
        runs.map(|run| run.join().unwrap_or_else(|_| Err("it panicked".into())))
    });
    for (seed, result) in results.into_iter().enumerate() {
        result.map_err(|err| format!("seed {}: {err}", seed + 1))?;
    }
    Ok(())
}

fn taken_over(seed: u64) -> Result {
    const MEMBERS: usize = 3;
    let mut rng = Rng::new(seed);
    let mut stores = Stores::new(MEMBERS, MEMBERS)?;
    let mut written = BTreeSet::new();
    let mut old: Vec<(usize, usize, Arc<Vec<u8>>)> = Vec::new();
    for _ in 0..300 {
        let n = rng.below(MEMBERS);
        if rng.percent(30) {
            let id = written.len() as u64 + 1;
            stores.insert(n, id)?;
            written.insert(id);
        }
        if rng.percent(10) {
            // It lies about who is there, or says that the space does not want this device.
            let device = identity(rng.below(MEMBERS)).device();
            let lies = [
                Call::Lost(device),
                Call::Reached(device, None),
                Call::Refused(SPACE),
                Call::ConnectAnew,
            ];
            let lie = rng.pick(&lies).clone();
            stores.call(n, lie)?;
        }
        if rng.percent(20) {
            stores.pass(rng.below(30_000) as u64);
            stores.call(n, Call::Tick)?;
        }
        for _ in 0..rng.below(4) {
            if stores.post.is_empty() {
                break;
            }
            let at = rng.below(stores.post.len());
            let message = stores.post.remove(at);
            old.push(message.clone());
            let (_, to, bytes) = message;
            match rng.below(10) {
                0..=2 => {}
                3..=4 => {
                    let bytes = Arc::new(garble(&mut rng, &bytes));
                    stores.call(to, Call::Deliver(bytes))?;
                }
                // To somebody else.
                5 => drop(stores.call(rng.below(MEMBERS), Call::Deliver(bytes))?),
                _ => drop(stores.call(to, Call::Deliver(bytes))?),
            }
        }
        if rng.percent(30) && !old.is_empty() {
            let (_, to, bytes) = rng.pick(&old).clone();
            stores.call(to, Call::Deliver(bytes))?;
        }
    }
    // Otherwise, the last changes may still wait until others hear of them.
    stores.pass(120 * SECOND);
    for n in 0..MEMBERS {
        stores.call(n, Call::Tick)?;
    }
    for (n, store) in stores.all.iter_mut().enumerate() {
        let content = store.content(SPACE)?.ok_or("the space is gone")?;
        ensure(content.stopped.is_none(), || {
            format!("{n} has stopped: {:?}", content.stopped)
        })?;
        ensure(content.ids.is_subset(&written), || {
            format!("{n} has rows that nobody wrote")
        })?;
    }
    // An honest one takes its place.
    stores.post.clear();
    for _ in 0..3 {
        stores.pass(120 * SECOND);
        stores.connect_all(MEMBERS)?;
        for n in 0..MEMBERS {
            stores.call(n, Call::Tick)?;
        }
        stores.settle()?;
    }
    let mut all = Vec::new();
    for store in &mut stores.all {
        all.push(store.content(SPACE)?.ok_or("the space is gone")?);
    }
    for (n, content) in all.iter().enumerate() {
        ensure(content.ids == written, || {
            format!("{n} has {} of {} rows", content.ids.len(), written.len())
        })?;
        ensure(content.waiting == 0, || {
            format!("changes of {n} still wait")
        })?;
        let have = |content: &Content| {
            let have = content.have.clone();
            have.ok_or_else(|| format!("nobody else has the changes of the home: {content:?}"))
        };
        let (one, other) = (have(content)?, have(&all[0])?);
        let is_equal = content.rows == all[0].rows
            && (one.log_number, one.log_hash, one.row_hash)
                == (other.log_number, other.log_hash, other.row_hash);
        ensure(is_equal, || format!("{n} differs: {one:?} and {other:?}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    macro_rules! tests {
        ($($name:ident)*) => {
            $(#[test]
            fn $name() {
                super::$name().unwrap();
            })*
        };
    }

    tests! {
        stranger_learns_nothing
        stranger_tries_invitations
        member_speaks_for_somebody_else
        member_names_foreign_addresses
        member_sends_an_old_contact
        removed_member_connects
        partner_uses_up_everything
        service_was_taken_over
    }
}
