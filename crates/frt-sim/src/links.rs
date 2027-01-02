//! Random runs of the rules of the sync service ([`frt_net::links`]) with an invented network
//! (`--test links`). [`crate::net`] does the same with real stores, joins and removals.
//!
//! 2 to 6 computers, each with its own rules, share one or two spaces. Connections break or cannot
//! be made in one direction, addresses change, services and stores crash, stores end when nobody
//! needs them, members are removed, and strangers and members send whatever they like.
//!
//! **What must hold:** [`Watch`] writes down everything that happens at a computer, and finds out
//! from the whole list, each time anew, what is allowed. At the end, everything works again. Then
//! all who can reach each other must be connected within the longest pause, unless one of them had no
//! place left. All who are connected must have the same, and nothing may happen anymore.
//!
//! The stores here are very simple: they only know how many changes of each device they have.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use frt_net::links::{
    Action, DatabaseId, Ending, LinkId, Links, MessageId, Partner, Removed, Rules, Space, Voice,
};
use frt_sync::contact::{Address, Contact};
use frt_sync::crypto::{
    ConnectionKey, ConnectionSecret, DeviceKey, DeviceSecret, Nonce, PersonKey, Signature,
    SpaceTag, X25519Public,
};
use frt_sync::envelope::{Envelope, OrderBatch, OrderedItem};
use frt_sync::identity::{DeviceCert, JoinRequest};
use frt_sync::message::{
    Changes, Contacts, Entries, Have, JoinResponse, JoinStatus, Message, RemovedNotice,
    SnapshotRequest, WireMessage,
};
use frt_sync::tx::Hash;

use crate::rng::Rng;
use crate::shorten::Seeded;

const SECOND: u64 = 1_000;
const MINUTE: u64 = 60 * SECOND;
/// A side that hears nothing notices the end of a connection within this time.
const SILENCE: u64 = 15 * SECOND;
const LONGEST_DELAY: u64 = 3 * SECOND;
const GENUINE: Signature = Signature([1; 64]);
const FORGED: Signature = Signature([2; 64]);

type Result<T = ()> = std::result::Result<T, String>;

macro_rules! counts {
    ($($field:ident: $name:literal,)*) => {
        #[derive(Debug, Default, Clone)]
        pub struct Counts {
            pub steps: u64,
            $($field: u64,)*
        }

        impl Counts {
            pub fn add(&mut self, other: &Self) {
                self.steps += other.steps;
                $(self.$field += other.$field;)*
            }

            pub fn all(&self) -> Vec<(&'static str, u64)> {
                vec![$(($name, self.$field),)*]
            }
        }
    };
}

counts! {
    dials: "attempts to connect",
    failed_dials: "failed attempts",
    connections: "connections",
    both_began: "connections that both sides began",
    no_place: "closed, because all places were taken",
    starts: "stores started for somebody",
    failed_starts: "stores that crashed while starting",
    stayed_asleep: "messages that started no store, because nothing was new",
    late_starts: "stores that had to wait before they started",
    store_crashes: "crashes of stores",
    service_crashes: "crashes of the service",
    new_addresses: "new addresses",
    removals: "removed members",
    notices: "removed members that were told",
    strangers: "strangers",
    joined: "strangers that joined",
    refused: "refused requests to join",
    ignored: "messages that no store was told of",
    waited: "messages that waited for room",
    stalled: "messages that were never complete",
    rests: "connections that rested to save energy",
    unknown_tags: "messages with a tag that is not known yet",
    connected_pairs: "pairs that were connected in the end",
    crowded: "pairs that had to wait for a place",
    apart: "pairs that could not reach each other in the end",
}

impl Counts {
    pub fn too_rare(&self) -> Vec<&'static str> {
        let all = self.all().into_iter();
        all.filter(|(_, count)| *count == 0)
            .map(|(name, _)| name)
            .collect()
    }
}

pub fn run(seed: u64, counts: &mut Counts) -> Result {
    let mut rng = Rng::new(seed);
    let count = 5 + rng.below(40);
    let (start, steps) = (rng.next(), Seeded::some(&mut rng, count));
    let mut done = Counts::default();
    Seeded::play(steps, |steps| {
        done = play(start, steps)?;
        Ok(())
    })?;
    counts.add(&done);
    Ok(())
}

fn play(start: u64, steps: &[Seeded]) -> Result<Counts> {
    let mut world = World::new(start);
    world.run_for(MINUTE)?;
    for step in steps {
        world.rng = Rng::new(step.seed);
        world.step(step.calm)?;
        world.counts.steps += 1;
        let pauses = [10, 500, 5 * SECOND, MINUTE, 20 * MINUTE];
        let pause = *world.rng.pick(&pauses);
        world.run_for(pause)?;
    }
    world.finish()?;
    Ok(world.counts)
}

// Keys and signed contacts. They are expensive, so each thread makes them once.

fn connection_key(computer: usize) -> ConnectionKey {
    ConnectionSecret::from_seed([computer as u8 + 1; 32]).public()
}

fn device_secret(computer: usize, database: usize) -> DeviceSecret {
    DeviceSecret::from_seed([(computer * 2 + database) as u8 + 50; 32])
}

/// The address of a computer after some changes. The numbers of contacts begin with 1.
fn address(computer: usize, number: u64) -> Address {
    let ip = Ipv4Addr::new(10, computer as u8, number as u8, 1);
    Address::new(IpAddr::V4(ip), 7).expect("allowed")
}

type Origin = (usize, usize, u64);

struct Known {
    connections: Vec<ConnectionKey>,
    devices: Vec<[DeviceKey; 2]>,
    contacts: BTreeMap<Origin, (Contact, Partner)>,
}

thread_local! {
    static KNOWN: RefCell<Known> = RefCell::new(Known {
        connections: (0..6).map(connection_key).collect(),
        devices: (0..6).map(|c| [0, 1].map(|d| device_secret(c, d).public())).collect(),
        contacts: BTreeMap::new(),
    });
}

fn with_contact<T>(origin: Origin, use_it: impl FnOnce(&(Contact, Partner)) -> T) -> T {
    KNOWN.with_borrow_mut(|known| {
        use_it(known.contacts.entry(origin).or_insert_with(|| {
            let (computer, database, number) = origin;
            let secret = device_secret(computer, database);
            let addresses = vec![address(computer, number)];
            let contact = Contact::sign(&secret, connection_key(computer), addresses, number);
            let contact = contact.expect("a valid number");
            let partner = Partner::new(&contact).expect("signed");
            (contact, partner)
        }))
    })
}

// The invented network.

#[derive(Debug, Clone)]
struct Packet {
    message: Arc<WireMessage>,
    bytes: u64,
    /// The rest of it never comes.
    stalls: bool,
    garbled: bool,
}

#[derive(Debug, Default)]
struct Stream {
    waiting: VecDeque<Packet>,
    busy: bool,
}

/// One side of a connection.
#[derive(Debug)]
struct End {
    /// `None` for a stranger, which has no rules.
    computer: Option<usize>,
    key: ConnectionKey,
    link: Option<LinkId>,
    closed: bool,
    /// Whatever comes later arrives later.
    last_arrival: u64,
    /// One for each space, on the way in.
    streams: BTreeMap<u64, Stream>,
}

#[derive(Debug)]
struct Conn {
    /// The first one began it.
    ends: [End; 2],
    /// Nothing arrives anymore.
    cut: bool,
    /// Whoever has ended it saves energy, and has said so.
    rests: bool,
}

#[derive(Debug)]
enum Event {
    /// An attempt arrives at the other side.
    Arrives(usize),
    /// The side that began learns that it has worked.
    Connected(usize),
    /// A side learns that the connection is gone.
    Gone(usize, usize),
    Packet(usize, usize, u64, Packet),
    Complete(usize, u32, MessageId),
    Opened(usize, usize, u32),
    OpenAgain(usize, usize),
    Work(usize, usize, u32),
    Idle(usize, usize, u32),
    ServiceStarts(usize),
    NewContact(usize, u64),
    Tick(usize, u32),
}

// The stores.

#[derive(Debug, Clone, Default)]
struct State {
    seen: BTreeMap<DeviceKey, u64>,
    contacts: BTreeMap<DeviceKey, u64>,
    /// How many of the lists of members it knows. Stands for the log and the epoch.
    version: u64,
    invited_until: Option<u64>,
    /// It was told that it is not a member anymore.
    left: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Asleep,
    Starting,
    Running,
}

#[derive(Debug)]
struct Store {
    id: DatabaseId,
    device: DeviceKey,
    /// Safely on the disk.
    states: BTreeMap<u64, State>,
    phase: Phase,
    life: u32,
    /// The service has asked for it.
    asked_for: bool,
    /// The service knows its spaces. Until then, the broker tries to open it.
    introduced: bool,
    inbox: VecDeque<MessageId>,
    connected: BTreeSet<Voice>,
    /// As each has said last. Forgotten with the process.
    versions: BTreeMap<(u64, DeviceKey), u64>,
    used: u64,
    /// What the user has done while it did not run.
    changes: Vec<u64>,
    new_contact: bool,
}

struct Reading {
    packet: Packet,
    conn: usize,
    side: usize,
    stream: u64,
    /// The stores that may get it.
    allowed: BTreeSet<DatabaseId>,
}

struct Computer {
    key: ConnectionKey,
    links: Links,
    up: bool,
    life: u32,
    contact: u64,
    stores: Vec<Store>,
    ends: BTreeMap<LinkId, (usize, usize)>,
    messages: BTreeMap<MessageId, Reading>,
    watch: Watch,
    /// Since when all its places are taken, or are not. Only from the end of the failures on.
    places: Vec<(u64, bool)>,
}

struct World {
    rng: Rng,
    rules: Rules,
    now: u64,
    last_event: u64,
    events: BTreeMap<(u64, u64), Event>,
    computers: Vec<Computer>,
    conns: Vec<Conn>,
    /// The first one cannot send anything to the second one.
    walls: BTreeSet<(usize, usize)>,
    /// Which devices are members, in each version of each space.
    members: Vec<Vec<BTreeSet<DeviceKey>>>,
    origins: BTreeMap<DeviceKey, (usize, usize)>,
    /// So long after its last use, a store ends.
    idle: u64,
    /// Nothing fails anymore.
    healed: bool,
    counts: Counts,
}

fn tag(space: u64, version: u64) -> SpaceTag {
    let mut tag = [7; 32];
    tag[0] = space as u8;
    tag[1..9].copy_from_slice(&version.to_le_bytes());
    SpaceTag(tag)
}

fn signed(from: DeviceKey, message: Message) -> Arc<WireMessage> {
    let sig = GENUINE;
    Arc::new(WireMessage { from, message, sig })
}

fn notice(space: u64, device: DeviceKey) -> Message {
    let (by, sig) = (PersonKey([9; 32]), GENUINE);
    Message::RemovedNotice(RemovedNotice {
        space,
        by,
        device,
        sig,
    })
}

fn envelope(space_tag: SpaceTag, from: DeviceKey, number: u64, count: u32) -> Envelope {
    Envelope {
        space_tag,
        epoch: 1,
        from,
        number,
        count,
        nonce: Nonce::default(),
        body: vec![],
        sig: GENUINE,
    }
}

fn entries(space_tag: SpaceTag, after: u64, last: u64) -> Message {
    let item = OrderedItem::full(envelope(
        space_tag,
        DeviceKey::default(),
        1,
        (last - after) as u32,
    ));
    let batch = OrderBatch {
        space_tag,
        term: 1,
        first_number: after + 1,
        before_hash: Hash::default(),
        after_hash: Hash::default(),
        state: Hash::default(),
        entries: vec![item],
        home_sig: GENUINE,
        checkpoint_sig: GENUINE,
    };
    let batches = vec![batch];
    Message::Entries(Entries { space_tag, batches })
}

fn request(space: u64, device: DeviceKey) -> Message {
    let cert = DeviceCert {
        person: PersonKey([8; 32]),
        device,
        x25519: X25519Public::default(),
        sig_by_person: GENUINE,
        sig_by_device: GENUINE,
    };
    Message::JoinRequest(JoinRequest {
        space,
        is_look: false,
        cert,
        card: None,
        invite_mac: [0; 32],
        sig_by_device: GENUINE,
    })
}

/// What is higher or missing in `other`.
fn missing(
    own: &BTreeMap<DeviceKey, u64>,
    other: &BTreeMap<DeviceKey, u64>,
) -> Vec<(DeviceKey, u64, u64)> {
    let theirs = |device| other.get(device).copied().unwrap_or(0);
    let all = own.iter().map(|(device, &n)| (*device, theirs(device), n));
    all.filter(|(_, theirs, own)| theirs < own).collect()
}

impl World {
    fn new(seed: u64) -> Self {
        let mut rng = Rng::new(seed);
        let count = 2 + rng.below(5);
        let mut rules = Rules::default();
        if rng.percent(30) {
            rules.connections = 1 + rng.below(3);
        }
        if rng.percent(40) {
            // Little room, so that messages have to wait for each other.
            rules.partner_bytes = 10_000;
            rules.all_bytes = 15_000;
            rules.strangers = 2;
        }
        let two_databases = rng.percent(50);
        let spaces = 1 + rng.below(2) as u64;
        let (connections, devices) =
            KNOWN.with_borrow(|known| (known.connections.clone(), known.devices.clone()));
        let database_of = |space: u64| usize::from(two_databases && space == 1);
        let members: Vec<Vec<BTreeSet<DeviceKey>>> = (0..spaces)
            .map(|space| {
                // Everybody is in the first one.
                let is_in = |c: &usize| space == 0 || *c < 2 || c % 2 == 0;
                let all = (0..count).filter(is_in);
                vec![all.map(|c| devices[c][database_of(space)]).collect()]
            })
            .collect();
        let mut origins = BTreeMap::new();
        for (computer, own) in devices.iter().enumerate() {
            origins.extend((own.iter().enumerate()).map(|(d, &key)| (key, (computer, d))));
        }
        let idle = *rng.pick(&[2 * SECOND, 2 * MINUTE]);
        let mut computers = Vec::new();
        for c in 0..count {
            let store = |d: usize| {
                let device = devices[c][d];
                let is_in = |&space: &u64| {
                    database_of(space) == d && members[space as usize][0].contains(&device)
                };
                let states = (0..spaces).filter(is_in).map(|space| {
                    let state = State {
                        version: 1,
                        ..State::default()
                    };
                    (space, state)
                });
                Store {
                    id: DatabaseId(d as u64 + 1),
                    device,
                    states: states.collect(),
                    phase: Phase::Asleep,
                    life: 0,
                    asked_for: false,
                    introduced: false,
                    inbox: VecDeque::new(),
                    connected: BTreeSet::new(),
                    versions: BTreeMap::new(),
                    used: 0,
                    changes: vec![],
                    new_contact: true,
                }
            };
            let stores = (0..2).map(store).filter(|store| !store.states.is_empty());
            computers.push(Computer {
                key: connections[c],
                links: Links::new(rules, connections[c], rng.next()),
                up: false,
                life: 0,
                contact: 1,
                stores: stores.collect(),
                ends: BTreeMap::new(),
                messages: BTreeMap::new(),
                watch: Watch::new(rules),
                places: Vec::new(),
            });
        }
        // They know each other, or only the first one, who has invited them all.
        let all_known = rng.percent(70);
        for (c, computer) in computers.iter_mut().enumerate() {
            for store in &mut computer.stores {
                for (&space, state) in &mut store.states {
                    for &device in &members[space as usize][0] {
                        let is_first = origins[&device].0 == 0;
                        if device == store.device || all_known || c == 0 || is_first {
                            state.contacts.insert(device, 1);
                        }
                    }
                }
            }
        }
        let mut world = Self {
            rng,
            rules,
            now: 1,
            last_event: 0,
            events: BTreeMap::new(),
            computers,
            conns: Vec::new(),
            walls: BTreeSet::new(),
            members,
            origins,
            idle,
            healed: false,
            counts: Counts::default(),
        };
        for computer in 0..count {
            let at = world.rng.below(3_000) as u64;
            world.later(at, Event::ServiceStarts(computer));
        }
        world
    }

    fn later(&mut self, after: u64, event: Event) {
        self.last_event += 1;
        self.events
            .insert((self.now + after, self.last_event), event);
    }

    fn run_for(&mut self, time: u64) -> Result {
        let end = self.now + time;
        while let Some(entry) = self.events.first_entry()
            && entry.key().0 <= end
        {
            let ((at, _), event) = entry.remove_entry();
            self.now = at;
            self.handle(event)?;
        }
        self.now = end;
        Ok(())
    }

    fn delay(&mut self) -> u64 {
        let longest = if self.rng.percent(10) {
            LONGEST_DELAY
        } else {
            100
        };
        1 + self.rng.below(longest as usize) as u64
    }

    // Calls of the rules.

    /// Call the rules of a computer, check the answer, and do it.
    fn call(
        &mut self,
        c: usize,
        call: impl FnOnce(&mut Links, u64) -> Vec<Action>,
    ) -> Result<Vec<Action>> {
        let now = self.now;
        let computer = &mut self.computers[c];
        let actions = call(&mut computer.links, now);
        (computer.watch.check(now, &actions, &computer.links))
            .map_err(|err| format!("computer {c} at {now} ms: {err}\n{actions:?}"))?;
        if self.rng.percent(10) {
            let computer = &self.computers[c];
            (computer.watch.check_all(now)).map_err(|err| format!("{c} at {now} ms: {err}"))?;
        }
        for action in actions.clone() {
            self.act(c, action)?;
        }
        self.note_places(c);
        let computer = &self.computers[c];
        if let Some(due) = computer.links.next_due() {
            if due <= now {
                return Err(format!("computer {c} at {now} ms: still due since {due}"));
            }
            let life = computer.life;
            self.later(due - now, Event::Tick(c, life));
        }
        Ok(actions)
    }

    fn note_places(&mut self, c: usize) {
        if self.healed {
            let computer = &mut self.computers[c];
            let is_full = computer.watch.connected_partners() >= self.rules.connections;
            if computer.places.last().map(|&(_, full)| full) != Some(is_full) {
                computer.places.push((self.now, is_full));
            }
        }
    }

    fn act(&mut self, c: usize, action: Action) -> Result {
        match action {
            Action::Dial {
                link,
                to,
                addresses,
            } => {
                self.counts.dials += 1;
                let key = self.computers[c].key;
                let end = |computer, key, link| End {
                    computer,
                    key,
                    link,
                    closed: false,
                    last_arrival: 0,
                    streams: BTreeMap::new(),
                };
                let other = self.computers.iter().position(|other| other.key == to);
                let other = other.ok_or("nobody has this key")?;
                let id = self.conns.len();
                self.computers[c].ends.insert(link, (id, 0));
                self.conns.push(Conn {
                    ends: [end(Some(c), key, Some(link)), end(Some(other), to, None)],
                    cut: false,
                    rests: false,
                });
                let goal = address(other, self.computers[other].contact);
                let reachable = !self.walls.contains(&(c, other)) && addresses.contains(&goal);
                let delay = self.delay();
                if reachable && self.computers[other].up {
                    self.later(delay, Event::Arrives(id));
                } else {
                    self.counts.failed_dials += 1;
                    // Some say no, and others nothing.
                    if self.rng.percent(50) {
                        self.later(delay, Event::Gone(id, 0));
                    }
                }
            }
            Action::Close(link) => {
                if let Some(&(conn, side)) = self.computers[c].ends.get(&link) {
                    self.close_end(conn, side);
                }
            }
            Action::Rest(link) => {
                self.counts.rests += 1;
                let (conn, side) = self.computers[c].ends[&link];
                self.conns[conn].rests = true;
                self.close_end(conn, side);
            }
            Action::Refused(voice) => return Err(format!("{voice:?} has not asked anybody")),
            Action::Send { link, message, .. } => {
                let (conn, side) = self.computers[c].ends[&link];
                if matches!(message.message, Message::RemovedNotice(_)) {
                    self.counts.notices += 1;
                }
                self.transmit(conn, side, message);
            }
            Action::Refuse(link) => {
                self.counts.refused += 1;
                if !self.computers[c].ends.contains_key(&link) {
                    return Err("refused somebody who is gone".into());
                }
            }
            Action::Read(message) => {
                let reading = &self.computers[c].messages[&message];
                let life = self.computers[c].life;
                if reading.packet.stalls {
                    self.counts.stalled += 1;
                } else {
                    let delay = self.delay();
                    self.later(delay, Event::Complete(c, life, message));
                }
            }
            Action::Deliver { message, database } => {
                let reading = (self.computers[c].messages.get(&message))
                    .ok_or("a store gets a message that is gone")?;
                if !reading.allowed.contains(&database) {
                    let message = &reading.packet.message;
                    return Err(format!("{database:?} must not get {message:?}"));
                }
                let store = self.store_no(c, database);
                let delay = 1 + self.rng.below(50) as u64;
                let delay = if self.rng.percent(3) && !self.healed {
                    delay + 30 * SECOND
                } else {
                    delay
                };
                let store_life = self.computers[c].stores[store].life;
                self.computers[c].stores[store].inbox.push_back(message);
                self.later(delay, Event::Work(c, store, store_life));
            }
            Action::Drop(message) => {
                self.computers[c].messages.remove(&message);
            }
            Action::Start(database) => {
                self.counts.starts += 1;
                let store = self.store_no(c, database);
                self.computers[c].stores[store].asked_for = true;
                self.start_store(c, store);
            }
            Action::Reached(voice) => {
                let store = self.store_no(c, voice.database);
                let store = &mut self.computers[c].stores[store];
                if store.phase != Phase::Running {
                    return Err(format!("told a store that does not run about {voice:?}"));
                }
                store.connected.insert(voice);
                store.used = self.now;
                self.say_have(c, voice);
            }
            Action::Lost(voice) => {
                let store = self.store_no(c, voice.database);
                self.computers[c].stores[store].connected.remove(&voice);
            }
        }
        Ok(())
    }

    // The network.

    /// One side ends the connection. The other one learns that after everything that was sent.
    fn close_end(&mut self, conn: usize, side: usize) {
        self.forget_end(conn, side);
        let delay = self.delay();
        // It can still read what was sent.
        let other = &self.conns[conn].ends[1 - side];
        let at = (self.now + delay).max(other.last_arrival + LONGEST_DELAY + 1);
        let silent = self.conns[conn].cut;
        let after = at - self.now + if silent { SILENCE } else { 0 };
        self.later(after, Event::Gone(conn, 1 - side));
    }

    fn forget_end(&mut self, conn: usize, side: usize) {
        let end = &mut self.conns[conn].ends[side];
        end.closed = true;
        end.streams.clear();
        let (computer, link) = (end.computer, end.link);
        if let (Some(c), Some(link)) = (computer, link) {
            let computer = &mut self.computers[c];
            computer.ends.remove(&link);
            // Those that are complete are still held for a store.
            let is_held = |reading: &Reading| !reading.allowed.is_empty();
            let own = |reading: &Reading| (reading.conn, reading.side) == (conn, side);
            (computer.messages).retain(|_, reading| !own(reading) || is_held(reading));
        }
    }

    /// Both sides notice it sometime.
    fn cut(&mut self, conn: usize) {
        if std::mem::replace(&mut self.conns[conn].cut, true) {
            return;
        }
        for side in 0..2 {
            let after = 1 + self.rng.below(SILENCE as usize) as u64;
            self.later(after, Event::Gone(conn, side));
        }
    }

    fn cut_all_of(&mut self, c: usize) {
        for conn in 0..self.conns.len() {
            let ends = &self.conns[conn].ends;
            let open = !ends.iter().all(|end| end.closed);
            if open && ends.iter().any(|end| end.computer == Some(c)) {
                self.cut(conn);
            }
        }
    }

    /// `side` sends a message.
    fn transmit(&mut self, conn: usize, side: usize, message: Arc<WireMessage>) {
        let most = self.rules.partner_bytes;
        let bytes = if self.rng.percent(10) {
            1 + self.rng.below(most)
        } else {
            1 + self.rng.below(2_000)
        };
        let packet = Packet {
            message,
            bytes: bytes as u64,
            stalls: false,
            garbled: false,
        };
        let end = &self.conns[conn].ends[side];
        if let (Some(c), Some(link)) = (end.computer, end.link) {
            self.computers[c].links.sent(link, self.now);
        }
        self.transmit_packet(conn, side, packet);
    }

    fn transmit_packet(&mut self, conn: usize, side: usize, packet: Packet) {
        let stream = match (&packet.message.message, packet.message.message.space_tag()) {
            (_, Some(tag)) => u64::from(tag.0[0]),
            _ => 9,
        };
        let delay = self.delay();
        let to = &mut self.conns[conn].ends[1 - side];
        let at = (self.now + delay).max(to.last_arrival + 1);
        to.last_arrival = at;
        self.later(at - self.now, Event::Packet(conn, 1 - side, stream, packet));
    }

    /// Offer the next message of a stream, unless the last one is still being read.
    fn offer(&mut self, conn: usize, side: usize, number: u64) -> Result {
        let end = &mut self.conns[conn].ends[side];
        let (Some(c), Some(link)) = (end.computer, end.link) else {
            return Ok(());
        };
        let stream = end.streams.entry(number).or_default();
        if end.closed || stream.busy {
            return Ok(());
        }
        let Some(packet) = stream.waiting.pop_front() else {
            return Ok(());
        };
        stream.busy = true;
        let mut offered = None;
        let bytes = packet.bytes;
        // The rules answer at once, but the packet has to be there before that is done.
        let (now, computer) = (self.now, &mut self.computers[c]);
        let (message, actions) = computer.links.offered(link, bytes, now);
        if let Some(message) = message {
            offered = Some(message);
            let reading = Reading {
                packet,
                conn,
                side,
                stream: number,
                allowed: BTreeSet::new(),
            };
            computer.messages.insert(message, reading);
            computer.watch.offered(message, link, bytes);
        }
        self.call(c, |_, _| actions.clone())?;
        if let Some(message) = offered
            && !actions.contains(&Action::Read(message))
        {
            self.counts.waited += 1;
        }
        Ok(())
    }

    fn handle(&mut self, event: Event) -> Result {
        match event {
            Event::Arrives(conn) => {
                let [from, to] = &self.conns[conn].ends;
                let (from_key, other) = (from.key, to.computer);
                let is_known = from.computer.is_some();
                let c = other.expect("strangers do not get connections");
                if !self.computers[c].up || self.conns[conn].cut {
                    return Ok(());
                }
                // Who has given up in the meantime is noticed a moment later.
                if std::mem::replace(&mut self.conns[conn].ends[1].closed, false) {
                    self.later(LONGEST_DELAY, Event::Gone(conn, 1));
                }
                let now = self.now;
                let computer = &mut self.computers[c];
                let had = computer.watch.is_open(from_key);
                let (link, actions) = computer.links.accepted(from_key, now);
                computer.ends.insert(link, (conn, 1));
                computer.watch.accepted(now, link, from_key);
                self.conns[conn].ends[1].link = Some(link);
                self.counts.both_began += u64::from(had);
                let closed = actions.contains(&Action::Close(link));
                if closed && !had && self.computers[c].watch.is_listed(from_key) {
                    self.counts.no_place += 1;
                }
                let delay = self.delay();
                if is_known {
                    let to = &mut self.conns[conn].ends[0];
                    to.last_arrival = now + delay;
                    self.later(delay, Event::Connected(conn));
                }
                self.call(c, |_, _| actions)?;
            }
            Event::Connected(conn) => {
                let end = &self.conns[conn].ends[0];
                if end.closed || self.conns[conn].cut {
                    return Ok(());
                }
                let (c, link) = (end.computer.expect("known"), end.link.expect("known"));
                self.counts.connections += 1;
                self.computers[c].watch.connected(self.now, link);
                self.call(c, |links, now| links.connected(link, now))?;
            }
            Event::Gone(conn, side) => {
                let end = &self.conns[conn].ends[side];
                if end.closed {
                    return Ok(());
                }
                let (computer, link) = (end.computer, end.link);
                self.forget_end(conn, side);
                if let (Some(c), Some(link)) = (computer, link) {
                    if self.conns[conn].rests && !self.conns[conn].cut {
                        self.computers[c].watch.rested(self.now, link);
                        self.call(c, |links, now| links.rested(link, now))?;
                    } else {
                        self.computers[c].watch.gone(self.now, link);
                        self.call(c, |links, now| links.closed(link, now))?;
                    }
                }
            }
            Event::Packet(conn, side, stream, packet) => {
                let is_cut = self.conns[conn].cut;
                let end = &mut self.conns[conn].ends[side];
                if !end.closed && !is_cut {
                    let stream = end.streams.entry(stream).or_default();
                    stream.waiting.push_back(packet);
                }
                self.offer(conn, side, stream)?;
            }
            Event::Complete(c, life, message) => self.complete(c, life, message)?,
            Event::Opened(c, store, life) => self.store_opens(c, store, life)?,
            Event::OpenAgain(c, store) => {
                if !self.computers[c].stores[store].introduced {
                    self.start_store(c, store);
                }
            }
            Event::Work(c, store, life) => {
                let computer = &mut self.computers[c];
                let own = &mut computer.stores[store];
                if own.life != life || own.phase != Phase::Running {
                    return Ok(());
                }
                if let Some(message) = own.inbox.pop_front() {
                    let id = own.id;
                    own.used = self.now;
                    if let Some(reading) = computer.messages.get_mut(&message) {
                        reading.allowed.remove(&id);
                        let wire = Arc::clone(&reading.packet.message);
                        let conn = reading.conn;
                        if reading.allowed.is_empty() {
                            computer.messages.remove(&message);
                        }
                        self.work(c, store, conn, &wire)?;
                        self.computers[c].watch.taken(message, id);
                        self.call(c, |links, now| links.taken(message, id, now))?;
                    }
                }
            }
            Event::Idle(c, store, life) => {
                let own = &self.computers[c].stores[store];
                if own.life != life || own.phase != Phase::Running {
                    return Ok(());
                }
                let impatient = !self.healed && self.rng.percent(10);
                let until = own.used + self.idle;
                if until > self.now {
                    self.later(until - self.now, Event::Idle(c, store, life));
                } else if !own.inbox.is_empty() && !impatient {
                    self.later(SECOND, Event::Idle(c, store, life));
                } else {
                    self.store_ends(c, store)?;
                }
            }
            Event::ServiceStarts(c) => self.service_starts(c)?,
            Event::NewContact(c, number) => {
                if self.computers[c].contact == number {
                    for store in 0..self.computers[c].stores.len() {
                        self.computers[c].stores[store].new_contact = true;
                        self.open_or_use(c, store)?;
                    }
                }
            }
            Event::Tick(c, life) => {
                let computer = &self.computers[c];
                let is_due = computer.links.next_due() == Some(self.now);
                if computer.up && computer.life == life && is_due {
                    let actions = self.call(c, Links::tick)?;
                    if actions.is_empty() {
                        return Err(format!("computer {c} woke up at {} for nothing", self.now));
                    }
                }
            }
        }
        Ok(())
    }

    fn complete(&mut self, c: usize, life: u32, message: MessageId) -> Result {
        if self.computers[c].life != life {
            return Ok(());
        }
        let Some(reading) = self.computers[c].messages.get(&message) else {
            return Ok(());
        };
        let (packet, conn) = (reading.packet.clone(), reading.conn);
        let (side, stream) = (reading.side, reading.stream);
        let wire = packet.message;
        let computer = &mut self.computers[c];
        let key = self.conns[conn].ends[1 - side].key;
        let allowed = computer.watch.may_get(self.now, key, &wire);
        let running = |id: &DatabaseId| {
            let mut stores = computer.stores.iter();
            stores.any(|store| store.id == *id && store.phase == Phase::Running)
        };
        let expected: Vec<_> = allowed.iter().copied().filter(running).collect();
        let is_known = computer.watch.is_listed(key);
        let is_request = matches!(wire.message, Message::JoinRequest(_));
        if packet.garbled {
            self.call(c, |links, now| links.garbled(message, now))?;
            return Ok(());
        }
        let is_partner = computer.watch.has_device(key, wire.from);
        if is_partner && wire.message.space_tag().is_some() && allowed.is_empty() {
            self.counts.unknown_tags += 1;
        }
        let nobody = allowed.is_empty();
        if let Some(held) = computer.watch.messages.get_mut(&message) {
            held.is_request = is_request;
        }
        let reading = computer.messages.get_mut(&message).expect("just seen");
        reading.allowed = allowed;
        let actions = self.call(c, |links, now| links.arrived(message, &wire, now))?;
        // Unless it is gone together with its connection, it now waits for a store.
        if let Some(held) = self.computers[c].watch.messages.get_mut(&message) {
            held.complete = true;
        }
        for database in expected {
            // Requests to join are limited.
            if !is_request && !actions.contains(&Action::Deliver { message, database }) {
                return Err(format!("{database:?} did not get {wire:?}"));
            }
        }
        if actions.contains(&Action::Drop(message)) && is_known && !is_request {
            if nobody {
                self.counts.ignored += 1;
            } else if !actions.iter().any(|a| matches!(a, Action::Start(_))) {
                self.counts.stayed_asleep += 1;
            }
        }
        if let Some(stream) = self.conns[conn].ends[side].streams.get_mut(&stream) {
            stream.busy = false;
        }
        self.offer(conn, side, stream)
    }

    // The service and the stores.

    fn store_no(&self, c: usize, id: DatabaseId) -> usize {
        let mut stores = self.computers[c].stores.iter();
        stores.position(|store| store.id == id).expect("it exists")
    }

    fn service_starts(&mut self, c: usize) -> Result {
        let seed = self.rng.next();
        let computer = &mut self.computers[c];
        computer.up = true;
        computer.links = Links::new(self.rules, computer.key, seed);
        computer.watch = Watch::new(self.rules);
        // The broker opens all stores once, because the service knows nothing.
        for store in 0..self.computers[c].stores.len() {
            if self.computers[c].stores[store].phase == Phase::Running {
                self.introduce(c, store)?;
            } else {
                self.start_store(c, store);
            }
        }
        Ok(())
    }

    fn service_crashes(&mut self, c: usize) {
        let computer = &mut self.computers[c];
        if !computer.up {
            return;
        }
        self.counts.service_crashes += 1;
        computer.up = false;
        computer.life += 1;
        computer.messages.clear();
        for store in &mut computer.stores {
            store.inbox.clear();
            store.connected.clear();
            store.asked_for = false;
            store.introduced = false;
        }
        for (_, (conn, side)) in std::mem::take(&mut computer.ends) {
            self.conns[conn].ends[side].closed = true;
            self.cut(conn);
        }
        self.later(200, Event::ServiceStarts(c));
    }

    fn start_store(&mut self, c: usize, store: usize) {
        let own = &mut self.computers[c].stores[store];
        if own.phase == Phase::Asleep {
            own.phase = Phase::Starting;
            own.life += 1;
            let life = own.life;
            let delay = 50 + self.rng.below(500) as u64;
            self.later(delay, Event::Opened(c, store, life));
        }
    }

    fn store_opens(&mut self, c: usize, store: usize, life: u32) -> Result {
        let own = &mut self.computers[c].stores[store];
        if own.life != life || own.phase != Phase::Starting {
            return Ok(());
        }
        if !self.healed && self.rng.percent(5) {
            self.counts.failed_starts += 1;
            return self.store_crashes(c, store);
        }
        own.phase = Phase::Running;
        own.used = self.now;
        own.versions.clear();
        self.later(self.idle, Event::Idle(c, store, life));
        if self.computers[c].up {
            self.introduce(c, store)?;
        }
        self.do_wishes(c, store)
    }

    fn introduce(&mut self, c: usize, store: usize) -> Result {
        let own = &mut self.computers[c].stores[store];
        own.asked_for = false;
        own.introduced = true;
        let id = own.id;
        self.computers[c].watch.store_opened(self.now, id);
        self.call(c, |links, now| links.opened(id, now))?;
        self.publish(c, store)
    }

    fn store_crashes(&mut self, c: usize, store: usize) -> Result {
        let own = &mut self.computers[c].stores[store];
        // The service does not know of a start that it has not asked for.
        let is_known = own.phase == Phase::Running || own.asked_for;
        own.phase = Phase::Asleep;
        own.asked_for = false;
        own.life += 1;
        own.inbox.clear();
        own.connected.clear();
        let (id, introduced) = (own.id, own.introduced);
        if !introduced {
            self.later(10 * SECOND, Event::OpenAgain(c, store));
        }
        if self.computers[c].up && is_known {
            self.computers[c].watch.store_ended(self.now, id, true);
            self.call(c, |links, now| links.ended(id, Ending::Crashed, now))?;
        }
        Ok(())
    }

    fn store_ends(&mut self, c: usize, store: usize) -> Result {
        let own = &self.computers[c].stores[store];
        let mut haves = BTreeMap::new();
        for (&space, state) in own.states.iter().filter(|(_, state)| !state.left) {
            // It can forget one. Then it is started more often, and nothing else changes.
            if self.healed || !self.rng.percent(5) {
                let have = self.have(space, state, state.version);
                haves.insert(space, signed(own.device, Message::Have(have)));
            }
        }
        let own = &mut self.computers[c].stores[store];
        own.phase = Phase::Asleep;
        own.life += 1;
        own.inbox.clear();
        let heard_of = std::mem::take(&mut own.connected);
        let heard_of = heard_of.into_iter().map(|voice| voice.device).collect();
        let id = own.id;
        if self.computers[c].up {
            self.computers[c].watch.store_ended(self.now, id, false);
            let ending = Ending::InOrder { haves, heard_of };
            self.call(c, |links, now| links.ended(id, ending, now))?;
        }
        Ok(())
    }

    /// Tell the service who belongs to the spaces.
    fn publish(&mut self, c: usize, store: usize) -> Result {
        if !self.computers[c].up {
            return Ok(());
        }
        let own = &self.computers[c].stores[store];
        let id = own.id;
        for (number, state) in own.states.clone() {
            if state.left {
                self.computers[c]
                    .watch
                    .set_space(self.now, id, number, None);
                self.call(c, |links, now| links.remove_space(id, number, now))?;
                continue;
            }
            let device = self.computers[c].stores[store].device;
            let versions = &self.members[number as usize];
            let active = &versions[state.version as usize - 1];
            let partner = |(device, &contact): (&DeviceKey, &u64)| {
                let (computer, database) = self.origins[device];
                with_contact((computer, database, contact), |(_, partner)| {
                    partner.clone()
                })
            };
            let is_partner =
                |(other, _): &(&DeviceKey, &u64)| active.contains(*other) && **other != device;
            let once: BTreeSet<_> = versions[..state.version as usize].concat_all();
            let removed = once.difference(active).map(|&gone| Removed {
                device: gone,
                connection: Some(self.computers[self.origins[&gone].0].key),
                notice: signed(device, notice(number, gone)),
            });
            let space = Space {
                tags: (1..=state.version).map(|v| tag(number, v)).collect(),
                partners: state
                    .contacts
                    .iter()
                    .filter(is_partner)
                    .map(partner)
                    .collect(),
                removed: removed.collect(),
                invited_until: state.invited_until,
                ..Space::default()
            };
            let watch = &mut self.computers[c].watch;
            watch.set_space(self.now, id, number, Some(space.clone()));
            self.call(c, |links, now| links.set_space(id, number, space, now))?;
        }
        Ok(())
    }

    fn have(&self, space: u64, state: &State, tag_version: u64) -> Have {
        let active = &self.members[space as usize][state.version as usize - 1];
        let contacts = state.contacts.iter().filter(|(d, _)| active.contains(*d));
        Have {
            space_tag: tag(space, tag_version),
            term: 1,
            epoch: state.version,
            said_ms: 0,
            log_number: state.version,
            log_hash: Hash([state.version as u8; 32]),
            row_hash: Hash::default(),
            checkpoint: None,
            seen: state.seen.clone(),
            contacts: contacts
                .map(|(&device, &number)| (device, number))
                .collect(),
            cards: BTreeMap::new(),
            asks: false,
        }
    }

    /// The tag that a partner knows, as far as the store knows.
    fn tag_version(&self, c: usize, store: usize, space: u64, to: DeviceKey) -> u64 {
        let own = &self.computers[c].stores[store];
        let version = own.states[&space].version;
        (own.versions.get(&(space, to))).map_or(version, |&theirs| theirs.min(version))
    }

    fn say_have(&mut self, c: usize, to: Voice) {
        let store = self.store_no(c, to.database);
        let own = &self.computers[c].stores[store];
        let Some(state) = own.states.get(&to.space).filter(|state| !state.left) else {
            return;
        };
        let version = self.tag_version(c, store, to.space, to.device);
        let message = Message::Have(self.have(to.space, state, version));
        self.send(c, to, signed(own.device, message));
    }

    fn send(&mut self, c: usize, to: Voice, message: Arc<WireMessage>) {
        if let Some(link) = self.computers[c].links.link_to(to)
            && let Some(&(conn, side)) = self.computers[c].ends.get(&link)
        {
            self.computers[c].links.said(link, to);
            self.transmit(conn, side, message);
        }
    }

    /// Something was saved.
    fn tell_all(&mut self, c: usize, store: usize, space: u64) {
        for voice in self.computers[c].stores[store].connected.clone() {
            if voice.space == space {
                self.say_have(c, voice);
            }
        }
    }

    fn open_or_use(&mut self, c: usize, store: usize) -> Result {
        if self.computers[c].stores[store].phase == Phase::Running {
            return self.do_wishes(c, store);
        }
        self.start_store(c, store);
        Ok(())
    }

    /// What the user has done, and the own contact.
    fn do_wishes(&mut self, c: usize, store: usize) -> Result {
        let contact = self.computers[c].contact;
        let own = &mut self.computers[c].stores[store];
        own.used = self.now;
        let device = own.device;
        let mut changed: BTreeSet<u64> = own.changes.drain(..).collect();
        for space in &changed {
            let state = own.states.get_mut(space).expect("one of its spaces");
            *state.seen.entry(device).or_default() += 1;
        }
        if std::mem::take(&mut own.new_contact) {
            for (&space, state) in &mut own.states {
                state.contacts.insert(device, contact);
                changed.insert(space);
            }
        }
        for space in changed {
            self.tell_all(c, store, space);
        }
        Ok(())
    }

    /// The store does what a message says.
    fn work(&mut self, c: usize, store: usize, conn: usize, wire: &WireMessage) -> Result {
        let own = &self.computers[c].stores[store];
        let (id, from) = (own.id, wire.from);
        if wire.sig != GENUINE {
            return Ok(());
        }
        if let Message::JoinRequest(request) = &wire.message {
            return self.answer_request(c, store, conn, request);
        }
        if let Message::RemovedNotice(notice) = &wire.message {
            let own = &mut self.computers[c].stores[store];
            if notice.device == own.device
                && let Some(state) = own.states.get_mut(&notice.space)
            {
                state.left = true;
                return self.publish(c, store);
            }
            return Ok(());
        }
        let Some(tag) = wire.message.space_tag() else {
            return Ok(());
        };
        let space = u64::from(tag.0[0]);
        let Some(state) = own.states.get(&space).filter(|state| !state.left) else {
            return Ok(());
        };
        let to = Voice {
            database: id,
            space,
            device: from,
        };
        if !self.members[space as usize][state.version as usize - 1].contains(&from) {
            return Ok(());
        }
        let mut state = state.clone();
        match &wire.message {
            Message::Have(have) => {
                let own = &mut self.computers[c].stores[store];
                own.versions.insert((space, from), have.epoch);
                return self.answer_have(c, store, to, have);
            }
            Message::Changes(changes) => {
                for envelope in &changes.envelopes {
                    let end = envelope.number + u64::from(envelope.count) - 1;
                    let seen = state.seen.entry(envelope.from).or_default();
                    *seen = end.max(*seen);
                }
            }
            Message::Entries(entries) => {
                let last = entries.batches[0].last_number().expect("not empty");
                state.version = last.max(state.version);
            }
            Message::Contacts(contacts) => {
                for contact in &contacts.contacts {
                    let known = state.contacts.entry(contact.device()).or_default();
                    *known = contact.number.max(*known);
                }
            }
            _ => return Ok(()),
        }
        let own = self.computers[c].stores[store].states.get_mut(&space);
        let own = own.expect("just seen");
        let is_new = (&own.seen, &own.contacts, own.version)
            != (&state.seen, &state.contacts, state.version);
        *own = state;
        if is_new {
            self.publish(c, store)?;
            self.tell_all(c, store, space);
        }
        Ok(())
    }

    /// Send what the partner lacks. Ask only if there is nothing to send.
    fn answer_have(&mut self, c: usize, store: usize, to: Voice, have: &Have) -> Result {
        let own = &self.computers[c].stores[store];
        let (device, state) = (own.device, own.states[&to.space].clone());
        let space_tag = tag(to.space, have.epoch.min(state.version));
        let mut messages = Vec::new();
        if have.log_number < state.version {
            messages.push(entries(space_tag, have.log_number, state.version));
        }
        let envelopes: Vec<_> = missing(&state.seen, &have.seen)
            .into_iter()
            .map(|(from, theirs, own)| envelope(space_tag, from, theirs + 1, (own - theirs) as u32))
            .collect();
        if !envelopes.is_empty() {
            messages.push(Message::Changes(Changes {
                space_tag,
                envelopes,
            }));
        }
        let own_have = self.have(to.space, &state, state.version);
        let contacts: Vec<_> = missing(&own_have.contacts, &have.contacts)
            .into_iter()
            .map(|(device, _, number)| {
                let (computer, database) = self.origins[&device];
                with_contact((computer, database, number), |(contact, _)| contact.clone())
            })
            .collect();
        if !contacts.is_empty() {
            messages.push(Message::Contacts(Contacts {
                space_tag,
                contacts,
            }));
        }
        let lacks = !missing(&have.seen, &state.seen).is_empty()
            || !missing(&have.contacts, &own_have.contacts).is_empty();
        if have.log_number > state.version || (messages.is_empty() && lacks) {
            self.say_have(c, to);
        }
        for message in messages {
            self.send(c, to, signed(device, message));
        }
        Ok(())
    }

    fn answer_request(
        &mut self,
        c: usize,
        store: usize,
        conn: usize,
        request: &JoinRequest,
    ) -> Result {
        let own = &self.computers[c].stores[store];
        let statuses = [
            JoinStatus::Refused,
            JoinStatus::WaitingForHome,
            JoinStatus::Accepted,
        ];
        let status = *self.rng.pick(&statuses);
        let response = Message::JoinResponse(JoinResponse {
            space: request.space,
            status,
            home: own.device,
            key_package: None,
            checkpoint: None,
        });
        let to = Voice {
            database: own.id,
            space: request.space,
            device: request.cert.device,
        };
        let response = signed(own.device, response);
        let key = self.conns[conn].ends[0].key;
        let watch = &self.computers[c].watch;
        // Unless the space is gone in the meantime.
        let is_accepted =
            status == JoinStatus::Accepted && watch.spaces.contains_key(&(to.database, to.space));
        if is_accepted && !self.conns[conn].ends[1].closed {
            self.computers[c].watch.guests.insert((key, to));
        }
        self.call(c, |links, now| links.answered(to, response, now))?;
        if is_accepted && self.conns[conn].ends[0].computer.is_none() {
            // Now it may speak.
            self.counts.joined += 1;
            let space_tag = tag(request.space, 1);
            let ask = Message::SnapshotRequest(SnapshotRequest {
                space_tag,
                copy: None,
                from: 0,
            });
            if !self.conns[conn].ends[0].closed {
                self.transmit(conn, 0, signed(to.device, ask));
            }
        }
        Ok(())
    }

    // What happens to them.

    fn step(&mut self, calm: bool) -> Result {
        let count = self.computers.len();
        let c = self.rng.below(count);
        let other = (c + 1 + self.rng.below(count - 1)) % count;
        let store = self.rng.below(self.computers[c].stores.len());
        // Leaving out trouble makes a failure easier to understand.
        match if calm { 0 } else { self.rng.below(19) } {
            0..=2 => {
                let own = &mut self.computers[c].stores[store];
                let spaces = own.states.iter().filter(|(_, state)| !state.left);
                let spaces: Vec<u64> = spaces.map(|(&space, _)| space).collect();
                if !spaces.is_empty() {
                    let space = *self.rng.pick(&spaces);
                    own.changes.push(space);
                    self.open_or_use(c, store)?;
                }
            }
            3 | 4 => {
                // Nobody finds out at once. Often only one direction is closed.
                for pair in [(c, other), (other, c)] {
                    if self.rng.percent(70) && !self.walls.remove(&pair) {
                        self.walls.insert(pair);
                    }
                }
                self.cut_between(c, other);
            }
            5 | 6 => self.cut_between(c, other),
            7 => {
                self.counts.new_addresses += 1;
                self.computers[c].contact += 1;
                self.cut_all_of(c);
                if self.computers[c].up {
                    self.computers[c].watch.network(self.now);
                    self.call(c, Links::network_changed)?;
                }
                let number = self.computers[c].contact;
                self.later(5 * SECOND, Event::NewContact(c, number));
            }
            8 => self.service_crashes(c),
            9 => {
                if self.computers[c].stores[store].phase == Phase::Running {
                    self.counts.store_crashes += 1;
                    self.store_crashes(c, store)?;
                }
            }
            10 => self.remove_somebody(c, store)?,
            11 => {
                let until = self.now + [SECOND, 10 * MINUTE][self.rng.below(2)];
                let own = &mut self.computers[c].stores[store];
                if own.phase == Phase::Running {
                    for state in own.states.values_mut() {
                        state.invited_until = Some(until);
                    }
                    self.publish(c, store)?;
                    for _ in 0..1 + self.rng.below(14) {
                        self.stranger(c);
                    }
                }
            }
            12 => self.stranger(c),
            13 | 14 => self.odd_message(c),
            17 | 18 => {
                // On battery, or not anymore.
                let saves = self.rng.percent(70);
                if self.computers[c].up {
                    self.call(c, |links, now| links.set_saving(saves, now))?;
                }
            }
            15 => {
                // Everybody can say anything there.
                let right = address(other, self.computers[other].contact);
                let wrong = address(other, 200 + self.rng.below(3) as u64);
                let heard = if self.rng.percent(70) { right } else { wrong };
                let key = self.computers[other].key;
                if self.computers[c].up {
                    self.computers[c].watch.heard(self.now, key, heard);
                    self.call(c, |links, now| links.announced(key, vec![heard], now))?;
                }
            }
            _ => {
                if self.computers[c].up {
                    self.computers[c].watch.network(self.now);
                    self.call(c, Links::network_changed)?;
                }
            }
        }
        Ok(())
    }

    fn cut_between(&mut self, one: usize, other: usize) {
        for conn in 0..self.conns.len() {
            let ends = self.conns[conn].ends.each_ref();
            let open = !ends.iter().all(|end| end.closed);
            let pair = ends.map(|end| end.computer);
            if open && (pair == [Some(one), Some(other)] || pair == [Some(other), Some(one)]) {
                self.cut(conn);
            }
        }
    }

    fn remove_somebody(&mut self, c: usize, store: usize) -> Result {
        let own = &mut self.computers[c].stores[store];
        if own.phase != Phase::Running {
            return Ok(());
        }
        let device = own.device;
        let last = |space: u64| self.members[space as usize].len() as u64;
        let mut states = own.states.iter_mut();
        let state = states.find(|(space, state)| state.version == last(**space) && !state.left);
        let Some((&space, state)) = state else {
            return Ok(());
        };
        let versions = &mut self.members[space as usize];
        let mut active = versions[versions.len() - 1].clone();
        let others: Vec<_> = active.iter().copied().filter(|&d| d != device).collect();
        if !active.contains(&device) || others.len() < 2 {
            return Ok(());
        }
        active.remove(self.rng.pick(&others));
        versions.push(active);
        state.version += 1;
        self.counts.removals += 1;
        self.publish(c, store)?;
        self.tell_all(c, store, space);
        Ok(())
    }

    fn stranger(&mut self, c: usize) {
        self.counts.strangers += 1;
        let mut key = [0; 32];
        key[..8].copy_from_slice(&self.rng.next().to_le_bytes());
        let end = |computer, key| End {
            computer,
            key,
            link: None,
            closed: false,
            last_arrival: 0,
            streams: BTreeMap::new(),
        };
        let conn = self.conns.len();
        let ends = [
            end(None, ConnectionKey(key)),
            end(Some(c), self.computers[c].key),
        ];
        self.conns.push(Conn {
            ends,
            cut: false,
            rests: false,
        });
        self.later(1, Event::Arrives(conn));
        self.conns[conn].ends[1].last_arrival = self.now + 1;
        let device = DeviceKey(key);
        let space = self.rng.below(3) as u64;
        let count = [0, 1, 1, 1, 1, 2][self.rng.below(6)];
        for _ in 0..count {
            let message = match self.rng.below(10) {
                0 => notice(space, device),
                1 => entries(tag(space, 1), 0, 1),
                2 => request(space, DeviceKey([3; 32])),
                _ => request(space, device),
            };
            let bytes = if self.rng.percent(10) { 5_000 } else { 400 };
            let packet = Packet {
                message: signed(device, message),
                bytes,
                stalls: self.rng.percent(5),
                garbled: self.rng.percent(5),
            };
            self.transmit_packet(conn, 0, packet);
        }
    }

    /// A member sends something that it should not, or that nobody needs.
    fn odd_message(&mut self, c: usize) {
        let ends: Vec<_> = self.computers[c].ends.values().copied().collect();
        if ends.is_empty() {
            return;
        }
        let (conn, side) = *self.rng.pick(&ends);
        let devices: Vec<_> = self.origins.keys().copied().collect();
        // Somebody else, a device of another space, or its own.
        let from = *self.rng.pick(&devices);
        let space = self.rng.below(2) as u64;
        let tag = tag(space, 1 + self.rng.below(3) as u64);
        let state = State {
            version: 1,
            ..State::default()
        };
        let message = match self.rng.below(7) {
            0 => Message::Have(self.have(space.min(self.members.len() as u64 - 1), &state, 1)),
            1 => entries(tag, 0, 1),
            2 => Message::Changes(Changes {
                space_tag: tag,
                envelopes: vec![envelope(tag, from, 1, 1)],
            }),
            3 => notice(space, from),
            4 => request(space, from),
            5 => Message::SnapshotRequest(SnapshotRequest {
                space_tag: tag,
                copy: None,
                from: 0,
            }),
            _ => entries(SpaceTag([99; 32]), 0, 1),
        };
        // The store sees that it is not signed, so it changes nothing there.
        let sig = FORGED;
        let message = Arc::new(WireMessage { from, message, sig });
        let packet = Packet {
            message,
            bytes: [0, 100, 9_000, u64::MAX][self.rng.below(4)],
            stalls: self.rng.percent(10),
            garbled: self.rng.percent(10),
        };
        self.transmit_packet(conn, side, packet);
    }

    // The end.

    fn finish(&mut self) -> Result {
        self.healed = true;
        for c in 0..self.computers.len() {
            self.note_places(c);
        }
        if self.rng.percent(60) {
            self.walls.clear();
        }
        // Everybody looks at an app again. Otherwise the connections would rest most of the time.
        for c in 0..self.computers.len() {
            if self.computers[c].up {
                self.call(c, |links, now| links.set_saving(false, now))?;
            }
        }
        for c in 0..self.computers.len() {
            for store in 0..self.computers[c].stores.len() {
                let own = &self.computers[c].stores[store];
                if !own.changes.is_empty() || own.new_contact {
                    self.open_or_use(c, store)?;
                }
            }
        }
        let could: Vec<_> = self.pairs().filter(|&pair| self.can_meet(pair)).collect();
        // The end of the last connections, the last attempts of others, and the longest pause.
        self.run_for(self.rules.longest_pause_ms + 2 * MINUTE)?;
        for pair in could {
            let (one, other) = pair;
            if !self.are_connected(pair)? && self.can_meet(pair) {
                if self.was_full(pair) {
                    self.counts.crowded += 1;
                    continue;
                }
                let text = format!("{one} and {other} did not connect at {} ms", self.now);
                return Err(text);
            }
        }
        // They may have learned new addresses from each other since.
        self.run_for(3 * self.rules.longest_pause_ms)?;
        for (one, other) in self.pairs().collect::<Vec<_>>() {
            let pair = (one, other);
            if self.are_connected(pair)? {
                self.counts.connected_pairs += 1;
                self.check_equal(one, other)?;
            } else if self.can_meet(pair) && !self.was_full(pair) {
                return Err(format!("{one} and {other} are not connected in the end"));
            } else {
                self.counts.apart += 1;
            }
        }
        self.check_removed()?;

        // Everything sleeps, and stays like that.
        let starts = self.counts.starts;
        for (c, computer) in self.computers.iter().enumerate() {
            computer.watch.check_all(self.now)?;
            if computer.stores.iter().any(|s| s.phase != Phase::Asleep) {
                return Err(format!("a store of computer {c} still runs"));
            }
            if computer.links.used_bytes() != 0 {
                return Err(format!("computer {c} still holds messages"));
            }
            let waits = computer.watch.waits_for_somebody();
            if !waits && let Some(due) = computer.links.next_due() {
                return Err(format!(
                    "computer {c} will wake up at {due} without a reason"
                ));
            }
        }
        self.run_for(60 * MINUTE)?;
        // While places are missing, somebody can still get one, and has something to say then.
        let is_full = self.pairs().any(|pair| self.was_full(pair));
        if self.counts.starts != starts && !is_full {
            return Err("a store was started, although nothing has happened".into());
        }
        for computer in &self.computers {
            self.counts.late_starts += computer.watch.late_starts;
        }
        Ok(())
    }

    fn pairs(&self) -> impl Iterator<Item = (usize, usize)> + use<> {
        let count = self.computers.len();
        (0..count).flat_map(move |one| (one + 1..count).map(move |other| (one, other)))
    }

    /// Both know each other, and at least one knows the right address and is not walled off.
    fn can_meet(&self, (one, other): (usize, usize)) -> bool {
        let lists = |a: usize, b: usize| {
            let (a, b) = (&self.computers[a], &self.computers[b]);
            a.watch.is_listed(b.key)
        };
        let reaches = |a: usize, b: usize| {
            let known = self.computers[a].watch.addresses(self.computers[b].key);
            let right = address(b, self.computers[b].contact);
            !self.walls.contains(&(a, b)) && known.contains(&right)
        };
        lists(one, other) && lists(other, one) && (reaches(one, other) || reaches(other, one))
    }

    /// Whether one of them had no place for a while within the time of the longest pause. The
    /// attempts of others can take the last one, even if they are refused by the other side.
    fn was_full(&self, (one, other): (usize, usize)) -> bool {
        let since = self.now - self.rules.longest_pause_ms - 2 * MINUTE;
        let full = |c: usize| {
            let places = &self.computers[c].places;
            let before = places.partition_point(|&(at, _)| at <= since);
            let relevant = &places[before.saturating_sub(1)..];
            relevant.iter().any(|&(_, is_full)| is_full)
        };
        full(one) || full(other)
    }

    fn are_connected(&self, (one, other): (usize, usize)) -> Result<bool> {
        let to = |a: usize, b: usize| {
            let watch = &self.computers[a].watch;
            let link = watch.open_link(self.computers[b].key)?;
            Some(self.computers[a].ends[&link].0)
        };
        match (to(one, other), to(other, one)) {
            (None, None) => Ok(false),
            (a, b) if a == b => Ok(true),
            // One side is still waiting for the end of it, because the other one has no place or
            // does not know it.
            _ if !self.can_meet((one, other)) || self.was_full((one, other)) => Ok(false),
            (a, b) => Err(format!(
                "{one} and {other} do not have the same connection: {a:?} and {b:?}"
            )),
        }
    }

    fn check_equal(&self, one: usize, other: usize) -> Result {
        for store in &self.computers[one].stores {
            for (&space, state) in store.states.iter().filter(|(_, state)| !state.left) {
                let stores = self.computers[other].stores.iter();
                let partner = stores
                    .filter(|other| other.id == store.id)
                    .find_map(|other| {
                        let state = other.states.get(&space).filter(|state| !state.left)?;
                        Some((other.device, state))
                    });
                let Some((device, theirs)) = partner else {
                    continue;
                };
                // Each has to know the contact of the other one there.
                let lists = |a: usize, b: usize, device| {
                    let watch = &self.computers[a].watch;
                    let space = watch.spaces.get(&(store.id, space));
                    let key = self.computers[b].key;
                    let is_it = |p: &Partner| (p.connection(), p.device()) == (key, device);
                    space.is_some_and(|space| space.partners.iter().any(is_it))
                };
                if lists(one, other, device)
                    && lists(other, one, store.device)
                    && self.have(space, state, 1) != self.have(space, theirs, 1)
                {
                    return Err(format!(
                        "{one} and {other} have different contents of space {space}:\n{state:?}\n{theirs:?}"
                    ));
                }
            }
        }
        Ok(())
    }

    /// Whoever was removed and can reach somebody who knows that was told.
    fn check_removed(&self) -> Result {
        for (c, computer) in self.computers.iter().enumerate() {
            for store in &computer.stores {
                for (&space, state) in store.states.iter().filter(|(_, state)| !state.left) {
                    let versions = &self.members[space as usize];
                    let last = versions.len() as u64;
                    if versions[last as usize - 1].contains(&store.device) {
                        continue;
                    }
                    for (o, other) in self.computers.iter().enumerate() {
                        let knows = |s: &Store| {
                            let known = s.states.get(&space);
                            known.is_some_and(|known| known.version == last && !known.left)
                        };
                        let right = address(o, other.contact);
                        let reaches = !self.walls.contains(&(c, o))
                            && computer.watch.addresses(other.key).contains(&right);
                        let is_full = self.was_full((c, o));
                        if o != c && reaches && other.stores.iter().any(knows) && !is_full {
                            return Err(format!(
                                "{c} was not told by {o} that it was removed from {space}: {state:?}"
                            ));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

trait ConcatAll {
    fn concat_all(&self) -> BTreeSet<DeviceKey>;
}

impl ConcatAll for [BTreeSet<DeviceKey>] {
    fn concat_all(&self) -> BTreeSet<DeviceKey> {
        self.iter().flatten().copied().collect()
    }
}

// What is allowed.

#[derive(Debug, Clone, PartialEq)]
enum Note {
    Dial(LinkId, ConnectionKey),
    Up(LinkId, ConnectionKey),
    End(LinkId),
    /// It has ended because one side saves energy.
    Rest(LinkId),
    /// Everybody that the spaces list now.
    Listed(BTreeMap<ConnectionKey, BTreeSet<Address>>),
    Heard(ConnectionKey, Address),
    Network,
    Start(DatabaseId),
    Opened(DatabaseId),
    Ended(DatabaseId, bool),
    /// A request to join was handed to a store.
    Request,
}

/// Everything that has happened at a computer since its service has started. Slow and simple: each
/// question is answered from the whole list.
struct Watch {
    rules: Rules,
    notes: Vec<(u64, Note)>,
    spaces: BTreeMap<(DatabaseId, u64), Space>,
    guests: BTreeSet<(ConnectionKey, Voice)>,
    messages: BTreeMap<MessageId, Held>,
    /// Until when somebody could speak who is not listed anymore.
    former: BTreeMap<(DatabaseId, DeviceKey), u64>,
    late_starts: u64,
}

struct Held {
    link: LinkId,
    key: ConnectionKey,
    cost: usize,
    read: bool,
    is_request: bool,
    /// The stores that have it.
    at: BTreeSet<DatabaseId>,
    complete: bool,
}

/// How things are between two computers.
#[derive(Debug, Default)]
struct Relation {
    listed: BTreeSet<Address>,
    is_listed: bool,
    heard: Option<(Address, u64)>,
    failures: u32,
    ended: Option<u64>,
    /// One of both sides saves energy, and nobody has to try before.
    rests_until: u64,
    refreshed: Option<u64>,
    /// Since when, or none during an attempt.
    links: BTreeMap<LinkId, Option<u64>>,
}

impl Relation {
    fn refresh(&mut self, rules: &Rules, at: u64) {
        if self
            .refreshed
            .is_none_or(|last| last + rules.refresh_ms <= at)
        {
            self.refreshed = Some(at);
            self.failures = 0;
        }
    }
}

impl Watch {
    fn new(rules: Rules) -> Self {
        Self {
            rules,
            notes: Vec::new(),
            spaces: BTreeMap::new(),
            guests: BTreeSet::new(),
            messages: BTreeMap::new(),
            former: BTreeMap::new(),
            late_starts: 0,
        }
    }

    fn note(&mut self, at: u64, note: Note) {
        self.notes.push((at, note));
    }

    fn accepted(&mut self, at: u64, link: LinkId, key: ConnectionKey) {
        self.note(at, Note::Up(link, key));
    }

    fn connected(&mut self, at: u64, link: LinkId) {
        let key = self.notes.iter().find_map(|(_, note)| match note {
            Note::Dial(other, key) if *other == link => Some(*key),
            _ => None,
        });
        if self.all_links().contains_key(&link) {
            self.note(at, Note::Up(link, key.expect("it was dialed")));
        }
    }

    fn gone(&mut self, at: u64, link: LinkId) {
        if self.all_links().contains_key(&link) {
            self.note(at, Note::End(link));
        }
        self.forget_messages(link);
    }

    fn rested(&mut self, at: u64, link: LinkId) {
        if self.all_links().contains_key(&link) {
            self.note(at, Note::Rest(link));
        }
        self.forget_messages(link);
    }

    fn forget_messages(&mut self, link: LinkId) {
        (self.messages).retain(|_, held| held.link != link || held.complete);
    }

    fn network(&mut self, at: u64) {
        self.note(at, Note::Network);
    }

    fn heard(&mut self, at: u64, key: ConnectionKey, address: Address) {
        self.note(at, Note::Heard(key, address));
    }

    fn store_opened(&mut self, at: u64, id: DatabaseId) {
        self.note(at, Note::Opened(id));
    }

    fn store_ended(&mut self, at: u64, id: DatabaseId, crashed: bool) {
        self.note(at, Note::Ended(id, crashed));
        if crashed {
            for held in self.messages.values_mut() {
                held.at.remove(&id);
            }
        }
    }

    /// Whoever can start stores now.
    fn speakers(&self) -> BTreeSet<(DatabaseId, DeviceKey)> {
        let spaces = self.spaces.iter();
        let listed = spaces.flat_map(|((id, _), space)| {
            let partners = space.partners.iter();
            partners.map(|partner| (*id, partner.device()))
        });
        let guests = self.guests.iter();
        let guests = guests.map(|(_, voice)| (voice.database, voice.device));
        listed.chain(guests).collect()
    }

    fn set_space(&mut self, at: u64, id: DatabaseId, number: u64, space: Option<Space>) {
        let before = self.speakers().into_iter();
        self.former.extend(before.map(|speaker| (speaker, at)));
        match space {
            Some(space) => self.spaces.insert((id, number), space),
            None => self.spaces.remove(&(id, number)),
        };
        let mut listed: BTreeMap<ConnectionKey, BTreeSet<Address>> = BTreeMap::new();
        for partner in self.spaces.values().flat_map(|space| &space.partners) {
            let number = self.number_of(partner);
            let (computer, _) = KNOWN.with_borrow(|known| {
                let keys = &known.connections;
                (keys.iter().position(|k| *k == partner.connection()), ())
            });
            let address = address(computer.expect("a known key"), number);
            let all = listed.entry(partner.connection()).or_default();
            all.insert(address);
        }
        self.note(at, Note::Listed(listed));
        let spaces = &self.spaces;
        self.guests.retain(|(_, voice)| {
            let space = spaces.get(&(voice.database, voice.space));
            space.is_some_and(|s| !s.removed.iter().any(|r| r.device == voice.device))
        });
    }

    /// The number of the contact that a partner was made of.
    fn number_of(&self, partner: &Partner) -> u64 {
        KNOWN.with_borrow(|known| {
            let mut all = known.contacts.iter();
            let same = all.find(|(_, (_, other))| other == partner);
            same.expect("made from a contact").0.2
        })
    }

    fn offered(&mut self, message: MessageId, link: LinkId, bytes: u64) {
        let key = self.all_links()[&link].0;
        let held = Held {
            link,
            key,
            cost: bytes as usize,
            read: false,
            is_request: false,
            at: BTreeSet::new(),
            complete: false,
        };
        self.messages.insert(message, held);
    }

    fn taken(&mut self, message: MessageId, id: DatabaseId) {
        if let Some(held) = self.messages.get_mut(&message) {
            held.at.remove(&id);
            if held.at.is_empty() {
                self.messages.remove(&message);
            }
        }
    }

    /// All links that have not ended, with the time since they are open.
    fn all_links(&self) -> BTreeMap<LinkId, (ConnectionKey, Option<u64>)> {
        let mut links = BTreeMap::new();
        for (at, note) in &self.notes {
            match note {
                Note::Dial(link, key) => drop(links.insert(*link, (*key, None))),
                Note::Up(link, key) => drop(links.insert(*link, (*key, Some(*at)))),
                Note::End(link) | Note::Rest(link) => drop(links.remove(link)),
                _ => {}
            }
        }
        links
    }

    fn open_link(&self, key: ConnectionKey) -> Option<LinkId> {
        let links = self.all_links().into_iter();
        let mut open = links.filter(|(_, (other, since))| *other == key && since.is_some());
        open.next().map(|(link, _)| link)
    }

    fn is_open(&self, key: ConnectionKey) -> bool {
        self.open_link(key).is_some()
    }

    fn listed(&self) -> BTreeMap<ConnectionKey, BTreeSet<Address>> {
        let last = self.notes.iter().rev().find_map(|(_, note)| match note {
            Note::Listed(listed) => Some(listed.clone()),
            _ => None,
        });
        last.unwrap_or_default()
    }

    fn is_listed(&self, key: ConnectionKey) -> bool {
        self.listed().contains_key(&key)
    }

    fn connected_partners(&self) -> usize {
        let listed = self.listed();
        let links = self.all_links();
        let open = links.values().filter(|(_, since)| since.is_some());
        open.filter(|(key, _)| listed.contains_key(key)).count()
    }

    fn has_device(&self, key: ConnectionKey, device: DeviceKey) -> bool {
        let mut partners = self.spaces.values().flat_map(|space| &space.partners);
        partners.any(|p| (p.connection(), p.device()) == (key, device))
    }

    fn addresses(&self, key: ConnectionKey) -> BTreeSet<Address> {
        let relation = self.relation(key);
        let heard = relation.heard.map(|(address, _)| address);
        relation.listed.into_iter().chain(heard).collect()
    }

    /// Somebody is missing whose address is known.
    fn waits_for_somebody(&self) -> bool {
        let mut keys = self.listed().into_keys();
        keys.any(|key| !self.is_open(key) && !self.addresses(key).is_empty())
    }

    /// Go through everything that has happened with one computer.
    fn relation(&self, key: ConnectionKey) -> Relation {
        let mut now = Relation::default();
        for &(at, ref note) in &self.notes {
            match note {
                Note::Listed(listed) => match listed.get(&key) {
                    Some(addresses) => {
                        now.is_listed = true;
                        if !addresses.is_subset(&now.listed) {
                            now.refresh(&self.rules, at);
                        }
                        now.listed.clone_from(addresses);
                    }
                    None => {
                        let links = std::mem::take(&mut now.links);
                        now = Relation {
                            links,
                            ..Relation::default()
                        };
                    }
                },
                Note::Heard(other, address) if *other == key && now.is_listed => {
                    let is_new = now.heard.is_none_or(|(known, last)| {
                        known != *address || last + self.rules.lost_ms <= at
                    });
                    now.heard = Some((*address, at));
                    if is_new {
                        now.refresh(&self.rules, at);
                    }
                }
                Note::Network => {
                    now.heard = None;
                    now.failures = 0;
                }
                Note::Dial(link, other) if *other == key => drop(now.links.insert(*link, None)),
                Note::Up(link, other) if *other == key => {
                    now.links.insert(*link, Some(at));
                }
                Note::Rest(link) => {
                    if now.links.remove(link).is_some() {
                        // It is no failure, but nobody comes back in the same second.
                        now.failures = 0;
                        now.ended = Some(at);
                        now.rests_until = at + self.rules.rest_ms * 5 / 4;
                    }
                }
                Note::End(link) => {
                    let Some(since) = now.links.remove(link) else {
                        continue;
                    };
                    if now.is_listed && !now.links.values().any(Option::is_some) {
                        let healthy = since.is_some_and(|s| at - s >= self.rules.healthy_ms);
                        now.failures = if healthy { 1 } else { now.failures + 1 };
                        now.ended = Some(at);
                    }
                }
                _ => {}
            }
        }
        now
    }

    /// The pause without its random part.
    fn pause(&self, first: u64, failures: u32) -> u64 {
        let mut pause = first;
        for _ in 1..failures {
            pause = (pause * 2).min(self.rules.longest_pause_ms * 4 / 5);
        }
        pause
    }

    /// Which stores may get this message of whoever has this key.
    fn may_get(&self, now: u64, key: ConnectionKey, wire: &WireMessage) -> BTreeSet<DatabaseId> {
        let may = |(&(id, number), space): (&(DatabaseId, u64), &Space)| {
            let voice = Voice {
                database: id,
                space: number,
                device: wire.from,
            };
            let mut partners = space.partners.iter();
            let speaks = partners.any(|p| (p.connection(), p.device()) == (key, wire.from))
                || self.guests.contains(&(key, voice));
            let is_meant = match &wire.message {
                Message::JoinRequest(request) => {
                    return (request.space == number
                        && request.cert.device == wire.from
                        && space.invited_until.is_some_and(|until| until > now))
                    .then_some(id);
                }
                Message::RemovedNotice(notice) => notice.space == number,
                message => message
                    .space_tag()
                    .is_some_and(|tag| space.tags.contains(&tag)),
            };
            (speaks && is_meant).then_some(id)
        };
        self.spaces.iter().filter_map(may).collect()
    }

    /// Look at what the rules want to do.
    fn check(&mut self, now: u64, actions: &[Action], links: &Links) -> Result {
        for action in actions {
            match action {
                Action::Dial {
                    link,
                    to,
                    addresses,
                } => {
                    self.check_dial(now, *to, addresses)?;
                    self.note(now, Note::Dial(*link, *to));
                }
                Action::Rest(link) => self.rested(now, *link),
                Action::Close(link) => {
                    // One that lost against another connection was not a failure. So this must be
                    // known before it is written down that it has ended.
                    if self.all_links().contains_key(link) {
                        self.note(now, Note::End(*link));
                    }
                    self.forget_messages(*link);
                    let guest = |key| self.open_link(key).is_some();
                    let gone: Vec<_> = (self.guests.iter())
                        .filter(|(key, _)| !guest(*key))
                        .copied()
                        .collect();
                    for one in gone {
                        self.guests.remove(&one);
                        let (_, voice) = one;
                        self.former.insert((voice.database, voice.device), now);
                    }
                }
                Action::Start(id) => {
                    self.check_start(now, *id)?;
                    self.note(now, Note::Start(*id));
                }
                Action::Read(message) => {
                    let held = self.messages.get_mut(message);
                    held.ok_or("reads a message that is gone")?.read = true;
                }
                Action::Deliver { message, database } => {
                    let held = self.messages.get_mut(message).ok_or("it is gone")?;
                    held.at.insert(*database);
                    held.complete = true;
                    if held.is_request {
                        self.note(now, Note::Request);
                    }
                }
                Action::Drop(message) => drop(self.messages.remove(message)),
                Action::Send { link, .. } => {
                    if !self.all_links().contains_key(link) {
                        return Err(format!("sends something to {link:?}, which is gone"));
                    }
                }
                Action::Refuse(_) | Action::Refused(_) | Action::Reached(_) | Action::Lost(_) => {}
            }
        }
        // More than what is counted here may be in use: small ones count as more, and messages that
        // wait for a store are not known here.
        let used = |held: &&Held| held.read;
        let used: usize = self.messages.values().filter(used).map(|h| h.cost).sum();
        if used > links.used_bytes() || links.used_bytes() > self.rules.all_bytes {
            return Err(format!("{used} bytes used, {} known", links.used_bytes()));
        }
        let mut each: BTreeMap<ConnectionKey, usize> = BTreeMap::new();
        for held in self.messages.values().filter(used_by) {
            *each.entry(held.key).or_default() += held.cost;
        }
        if each.values().any(|&used| used > self.rules.partner_bytes) {
            return Err("one partner uses too much".into());
        }
        Ok(())
    }

    fn check_dial(&self, now: u64, to: ConnectionKey, addresses: &[Address]) -> Result {
        let relation = self.relation(to);
        if !relation.is_listed {
            return Err("connects to somebody who is not listed".into());
        }
        if !relation.links.is_empty() {
            return Err("connects twice".into());
        }
        let known = self.addresses(to);
        if addresses.is_empty() || !addresses.iter().all(|a| known.contains(a)) {
            return Err(format!("uses {addresses:?} instead of {known:?}"));
        }
        let listed = self.listed();
        let links = self.all_links();
        let keys: BTreeSet<_> = links.values().map(|(key, _)| *key).collect();
        if keys.iter().filter(|key| listed.contains_key(key)).count() >= self.rules.connections {
            return Err("has no place for another connection".into());
        }
        if let Some(ended) = relation.ended {
            let pause = self.pause(self.rules.pause_ms, relation.failures);
            if now < ended + pause {
                return Err(format!(
                    "the pause after {} failures was only {} ms",
                    relation.failures,
                    now - ended
                ));
            }
        }
        Ok(())
    }

    fn check_start(&mut self, now: u64, id: DatabaseId) -> Result {
        let mut crashes = 0;
        let (mut runs, mut ended, mut opened) = (false, None, None);
        let mut starts = Vec::new();
        for &(at, ref note) in &self.notes {
            match note {
                Note::Start(other) if *other == id => {
                    starts.push(at);
                    runs = true;
                    opened = None;
                }
                Note::Opened(other) if *other == id => {
                    runs = true;
                    opened = Some(at);
                }
                Note::Ended(other, crashed) if *other == id => {
                    runs = false;
                    let healthy = opened.is_some_and(|o| at - o >= self.rules.healthy_ms);
                    crashes = match (crashed, healthy) {
                        (false, _) => 0,
                        (true, true) => 1,
                        (true, false) => crashes + 1,
                    };
                    ended = Some(at);
                }
                _ => {}
            }
        }
        if runs {
            return Err("starts a store that runs".into());
        }
        let pause = self.pause(self.rules.start_ms, crashes);
        if crashes > 0 && ended.is_some_and(|ended| now < ended + pause) {
            return Err(format!("starts a store too early after {crashes} crashes"));
        }
        self.late_starts += u64::from(crashes > 0);
        let recent = starts.iter().filter(|at| **at + self.rules.start_ms > now);
        let former = self.former.iter();
        let former = former.filter(|(_, at)| **at + self.rules.start_ms > now);
        let mut devices = self.speakers();
        devices.extend(former.map(|(speaker, _)| *speaker));
        devices.retain(|(other, _)| *other == id);
        // All requests to join count as one.
        if recent.count() > devices.len() + 1 {
            return Err("starts a store too often".into());
        }
        Ok(())
    }

    /// Whatever must hold at any time.
    fn check_all(&self, now: u64) -> Result {
        let listed = self.listed();
        let links = self.all_links();
        let mut open = BTreeSet::new();
        for (key, since) in links.values() {
            let Some(since) = since else {
                continue;
            };
            if !open.insert(*key) {
                return Err("two connections with the same computer".into());
            }
            let is_guest = self.guests.iter().any(|(guest, _)| guest == key);
            let longest = self.rules.silent_ms + self.rules.answer_ms + self.rules.message_ms;
            if !listed.contains_key(key) && !is_guest && since + longest < now {
                return Err("a stranger stays".into());
            }
        }
        if self.connected_partners() > self.rules.connections {
            return Err("too many connections".into());
        }
        let is_request = |(at, note): &&(u64, Note)| *note == Note::Request && at + MINUTE > now;
        let requests = self.notes.iter().filter(is_request).count();
        if requests > self.rules.requests_per_minute {
            return Err(format!("{requests} requests to join in a minute"));
        }
        // Whoever can be reached is tried in time. Others can take the places in between.
        if self.rules.connections >= 6 {
            for &key in listed.keys() {
                let relation = self.relation(key);
                let pause = self.pause(self.rules.pause_ms, relation.failures);
                let latest = relation.ended.map_or(0, |ended| ended + pause + pause / 4);
                let latest = latest.max(relation.rests_until);
                if relation.links.is_empty() && !self.addresses(key).is_empty() && latest < now {
                    return Err(format!(
                        "nobody was tried since {latest} ms, after {} failures",
                        relation.failures
                    ));
                }
            }
        }
        Ok(())
    }
}

fn used_by(held: &&Held) -> bool {
    held.read
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_runs() {
        let mut counts = Counts::default();
        for seed in 1..=60 {
            run(seed, &mut counts).unwrap_or_else(|err| panic!("seed {seed}: {err}"));
        }
        assert!(counts.connected_pairs > 0, "{counts:?}");
    }
}
