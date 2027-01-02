//! Random runs of whole computers with an invented network: real stores, the rules of the sync
//! service ([`frt_net::links`]), and simple versions of the broker and the users.
//!
//! 2 to 6 computers share one or two spaces. Everybody but the first one joins with an invitation
//! over the network. Meanwhile, connections break or cannot be made in one direction, addresses
//! change, services and stores crash, also in the middle of a transaction, stores end when nobody
//! needs them, members are removed or leave, and users change rows.
//!
//! **What must hold all the time:**
//!
//! - A store sends contents only to members, and nobody but members gets them.
//! - A store never says that it has something that a crash can still take away.
//! - Nothing fails that is not a crash.
//!
//! **What must hold at the end,** when nothing breaks anymore:
//!
//! - All members who know how to reach each other are connected and have the same.
//! - Every change that a user has made is there, unless a rule was against it.
//! - Whoever was removed knows it, joins and leaves are done, and nothing of them is left.
//! - Nobody sends anything, and no store starts.
//!
//! [`crate::links`] tests the rules of the service alone, but more of them, and against a model.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use frt_net::links::{
    Action, DatabaseId, Ending, LinkId, Links, MessageId, Partner, Removed, Rules, Space, Voice,
};
use frt_store::outside::{Host, Stage};
use frt_store::sync::{Member, SyncEvent};
use frt_sync::contact::{Address, Contact};
use frt_sync::crypto::{ConnectionKey, ConnectionSecret, DeviceKey, PersonKey};
use frt_sync::governance::Role;
use frt_sync::identity::Invitation;
use frt_sync::message::{Have, Message, WireMessage};

use crate::net_memory::Memory;
use crate::net_store::{Answer, BEGIN_MS, Call, Database, Real, Result, Shared, Write, identity};
use crate::rng::Rng;
use crate::shorten::Seeded;
use crate::store::StoreKind;

const SECOND: u64 = 1_000;
const MINUTE: u64 = 60 * SECOND;
/// A side that hears nothing notices the end of a connection within this time.
const SILENCE: u64 = 15 * SECOND;
const LONGEST_DELAY: u64 = 3 * SECOND;
/// Each computer has one database.
const DB: DatabaseId = DatabaseId(1);
/// The stream of refusals. The numbers of spaces are small.
const REFUSALS: u64 = 1_000;
const COPIES: u64 = 1_001;

/// As rarely as real devices do it when nothing changes.
const ANNOUNCE_MS: u64 = 30_000;

macro_rules! counts {
    ($($field:ident: $name:literal,)*) => {
        #[derive(Debug, Default, Clone)]
        pub struct Counts {
            pub steps: u64,
            $($field: u64,)*
        }

        impl Counts {
            fn add(&mut self, other: &Self) {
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
    changes: "changes",
    no_changes: "changes that were not possible",
    messages: "messages",
    connections: "connections",
    cuts: "connections that broke",
    lost: "messages lost with their connection",
    new_addresses: "new addresses",
    service_crashes: "crashes of the service",
    store_starts: "stores started",
    store_ends: "stores ended in order",
    store_crashes: "crashes of stores between calls",
    crashes_inside: "crashes of stores during a call",
    failed_starts: "stores that crashed while starting",
    invitations: "invitations",
    looks: "previews of an invitation",
    joined: "joins",
    refused: "refused joins",
    interrupted: "joins that began again",
    removals: "removed members",
    told: "removed members that know it",
    unbelieved: "removed members that do not know the owner who did it",
    stranded: "changes that never leave a member, because the one that has invited it is gone",
    left: "members that left",
    rests: "connections that rested to save energy",
    connected_pairs: "pairs that were connected in the end",
    unheard: "homes that do not know yet that somebody has their last changes",
    apart: "pairs that could not reach each other in the end",
}

impl Counts {
    /// Without the changes of stranded members, which about one in 100,000 runs has and nobody wants,
    /// without members that do not know who has removed them, which one in 14,000 has, and without homes
    /// that crash just when they hear that somebody has their changes, which one in 3,000 has.
    pub fn too_rare(&self) -> Vec<&'static str> {
        let wanted = Self {
            stranded: 1,
            unbelieved: 1,
            unheard: 1,
            ..self.clone()
        };
        let all = wanted.all().into_iter();
        all.filter(|(_, count)| *count == 0)
            .map(|(name, _)| name)
            .collect()
    }
}

pub fn run(kind: StoreKind, seed: u64, counts: &mut Counts) -> Result {
    match kind {
        StoreKind::Memory => run_with::<Memory>(seed, counts),
        StoreKind::Fdb => run_with::<Real>(seed, counts),
    }
}

fn run_with<D: Database>(seed: u64, counts: &mut Counts) -> Result {
    let mut rng = Rng::new(seed);
    let count = 5 + rng.below(35);
    let (start, steps) = (rng.next(), Seeded::some(&mut rng, count));
    let mut done = Counts::default();
    Seeded::play(steps, |steps| {
        done = play::<D>(start, steps)?;
        Ok(())
    })?;
    counts.add(&done);
    Ok(())
}

fn play<D: Database>(start: u64, steps: &[Seeded]) -> Result<Counts> {
    let mut world = World::<D>::new(start);
    let result = world.play(steps);
    result.map_err(|err| format!("{err}\nafter {} ms:\n{}", world.now, world.story()))?;
    Ok(world.counts)
}

fn connection_key(number: usize) -> ConnectionKey {
    ConnectionSecret::from_seed([number as u8 + 1; 32]).public()
}

/// The address of a computer after some changes.
fn address(number: usize, change: u64) -> Address {
    let ip = Ipv4Addr::new(10, number as u8, change as u8, 1);
    Address::new(IpAddr::V4(ip), 7).expect("allowed")
}

// The invented network.

#[derive(Debug, Clone)]
enum Content {
    Message(Arc<WireMessage>, Arc<Vec<u8>>),
    Refused,
}

#[derive(Debug, Default)]
struct Stream {
    waiting: VecDeque<Content>,
    busy: bool,
}

/// One side of a connection.
#[derive(Debug, Default)]
struct End {
    computer: usize,
    link: Option<LinkId>,
    closed: bool,
    /// Nothing arrives before the connection itself.
    opens: u64,
    /// Whatever comes later on the same stream arrives later.
    arrivals: BTreeMap<u64, u64>,
    last_arrival: u64,
    /// On the way in.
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
// There are never many of them.
#[allow(clippy::large_enum_variant)]
enum Event {
    /// An attempt arrives at the other side.
    Arrives(usize),
    /// The side that began learns that it has worked.
    Connected(usize),
    /// A side learns that the connection is gone.
    Gone(usize, usize),
    Packet(usize, usize, u64, Content),
    Complete(usize, u32, MessageId),
    Opened(usize, u32),
    /// The broker opens the store so that the service hears from it.
    Greet(usize),
    /// The store does the next thing.
    Work(usize, u32),
    Idle(usize, u32),
    Tick(usize, u32),
    StoreTick(usize, u32),
    ServiceStarts(usize),
    /// Everybody in the local network says where it is.
    Announce,
    /// A user or a broker wants something from a store.
    Wish(usize, Call),
}

// The computers.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Asleep,
    Starting,
    Running,
}

/// What the store of a computer has told about a space.
#[derive(Debug, Default)]
struct Told {
    members: Vec<Member>,
    is_removed: bool,
    contacts: BTreeMap<DeviceKey, Contact>,
    host: Option<Host>,
    /// Those that it can tell that they were removed. Only the home and whoever has decided it can.
    notices: BTreeMap<DeviceKey, PersonKey>,
    /// Those whose contact it had at any time, so it recognizes them.
    known: BTreeSet<DeviceKey>,
}

impl Told {
    fn has(&self, device: DeviceKey) -> bool {
        self.members
            .iter()
            .any(|member| member.devices.contains(&device))
    }
}

#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
enum Order {
    Call(Call),
    Deliver(MessageId, Arc<Vec<u8>>),
}

struct Reading {
    wire: Arc<WireMessage>,
    bytes: Arc<Vec<u8>>,
    conn: usize,
    side: usize,
    stream: u64,
    is_complete: bool,
}

/// A space that is not here: how far it is, who has invited this computer, and who can let it go.
type Away = (Stage, Option<Host>, BTreeMap<DeviceKey, Contact>);

struct Computer<D> {
    key: ConnectionKey,
    device: DeviceKey,
    links: Links,
    up: bool,
    life: u32,
    /// How often its address has changed.
    address: u64,
    db: D,
    phase: Phase,
    store_life: u32,
    used: u64,
    /// From the service. Gone with it, or with the store.
    orders: VecDeque<Order>,
    /// The devices of which the store has heard that it can reach them.
    heard_of: BTreeSet<DeviceKey>,
    /// From users and the broker.
    wishes: VecDeque<Call>,
    works: bool,
    /// The spaces that are here.
    told: BTreeMap<u64, Told>,
    /// The others.
    away: BTreeMap<u64, Away>,
    /// Those that a user only looks at.
    looks: BTreeSet<u64>,
    /// What others were told that it has.
    claims: BTreeMap<u64, Have>,
    ends: BTreeMap<LinkId, (usize, usize)>,
    messages: BTreeMap<MessageId, Reading>,
    /// The next call ends with a crash.
    crash_at: Option<usize>,
}

struct World<D> {
    rng: Rng,
    now: u64,
    last_event: u64,
    events: BTreeMap<(u64, u64), Event>,
    shared: Shared,
    computers: Vec<Computer<D>>,
    conns: Vec<Conn>,
    /// The first one cannot connect to the second one.
    walls: BTreeSet<(usize, usize)>,
    /// All are in the same local network and hear each other.
    is_local: bool,
    spaces: u64,
    /// Whoever has a space or has asked for it.
    begun: BTreeSet<(usize, u64)>,
    /// Until when somebody can use the invitation that it has.
    expires: BTreeMap<(usize, u64), u64>,
    /// Who has invited a computer into a space.
    hosts: BTreeMap<(usize, u64), DeviceKey>,
    /// Whoever knows that it was removed. A store forgets it at its end, and the broker does not.
    removed: BTreeSet<(usize, u64)>,
    /// Tasks that a user has inserted, and by whom. Nobody has deleted them.
    written: BTreeMap<(u64, u64), usize>,
    next_id: u64,
    /// So long after its last use, a store ends.
    idle: u64,
    /// Whether all stores are opened before the end is compared. That repairs what nobody would have
    /// noticed otherwise, so it happens in every other run only.
    opens_all: bool,
    /// Nothing fails anymore.
    healed: bool,
    counts: Counts,
    /// The last things that happened, `FRT_STORY` lines of them.
    log: VecDeque<String>,
    log_lines: usize,
}

impl<D: Database> World<D> {
    fn new(seed: u64) -> Self {
        let mut rng = Rng::new(seed);
        let shared = Shared::default();
        shared.clock.store(BEGIN_MS, Ordering::Release);
        let count = 2 + rng.below(5);
        let computers = (0..count).map(|c| Computer {
            key: connection_key(c),
            device: identity(c).device(),
            links: Links::new(Rules::default(), connection_key(c), rng.next()),
            up: false,
            life: 0,
            address: 1,
            db: D::new(&shared, c),
            phase: Phase::Asleep,
            store_life: 0,
            used: 0,
            orders: VecDeque::new(),
            heard_of: BTreeSet::new(),
            wishes: VecDeque::new(),
            works: false,
            told: BTreeMap::new(),
            away: BTreeMap::new(),
            looks: BTreeSet::new(),
            claims: BTreeMap::new(),
            ends: BTreeMap::new(),
            messages: BTreeMap::new(),
            crash_at: None,
        });
        let computers = computers.collect();
        let mut world = Self {
            now: 1,
            last_event: 0,
            events: BTreeMap::new(),
            shared,
            computers,
            conns: vec![],
            walls: BTreeSet::new(),
            is_local: rng.percent(40),
            spaces: 1 + u64::from(rng.percent(30)),
            begun: BTreeSet::new(),
            expires: BTreeMap::new(),
            hosts: BTreeMap::new(),
            removed: BTreeSet::new(),
            written: BTreeMap::new(),
            next_id: 1,
            idle: *rng.pick(&[5 * SECOND, 2 * MINUTE]),
            opens_all: !seed.is_multiple_of(2),
            healed: false,
            counts: Counts::default(),
            log: VecDeque::new(),
            log_lines: std::env::var("FRT_STORY").map_or(60, |n| n.parse().unwrap_or(60)),
            rng,
        };
        for c in 0..count {
            let at = world.rng.below(1_000) as u64;
            world.later(at, Event::ServiceStarts(c));
        }
        if world.is_local {
            world.later(ANNOUNCE_MS, Event::Announce);
        }
        for space in 1..=world.spaces {
            let home = world.home(space);
            world.begun.insert((home, space));
            world.wish(home, Call::CreateSpace(space));
        }
        world
    }

    /// The home of a space is the computer that has created it.
    fn home(&self, space: u64) -> usize {
        space as usize - 1
    }

    fn play(&mut self, steps: &[Seeded]) -> Result {
        self.run_for(2 * SECOND)?;
        for space in 1..=self.spaces {
            for c in 0..self.computers.len() {
                if self.rng.percent(70) {
                    self.invite(self.home(space), c, space);
                }
            }
        }
        self.run_for(MINUTE)?;
        for step in steps {
            self.rng = Rng::new(step.seed);
            self.step(step.calm)?;
            self.counts.steps += 1;
            let pauses = [10, 500, 5 * SECOND, MINUTE, 20 * MINUTE];
            let pause = *self.rng.pick(&pauses);
            self.run_for(pause)?;
        }
        self.finish()
    }

    fn note(&mut self, text: impl FnOnce() -> String) {
        if self.log.len() >= self.log_lines {
            self.log.pop_front();
        }
        self.log.push_back(format!("{:>9} {}", self.now, text()));
    }

    fn story(&self) -> String {
        self.log.iter().map(|line| format!("  {line}\n")).collect()
    }

    fn later(&mut self, after: u64, event: Event) {
        self.last_event += 1;
        (self.events).insert((self.now + after, self.last_event), event);
    }

    fn set_now(&mut self, now: u64) {
        self.now = now;
        self.shared.clock.store(BEGIN_MS + now, Ordering::Release);
    }

    fn run_for(&mut self, time: u64) -> Result {
        let end = self.now + time;
        while let Some(entry) = self.events.first_entry()
            && entry.key().0 <= end
        {
            let ((at, _), event) = entry.remove_entry();
            self.set_now(at);
            self.handle(event)?;
        }
        self.set_now(end);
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

    fn at(&self, device: DeviceKey) -> Option<usize> {
        self.computers.iter().position(|c| c.device == device)
    }

    fn by_key(&self, key: ConnectionKey) -> Option<usize> {
        self.computers.iter().position(|c| c.key == key)
    }

    // The service.

    /// Do what the rules say, and look when they want to be asked again.
    fn act(&mut self, c: usize, actions: Vec<Action>) -> Result {
        for action in self.computers[c].links.for_stores(actions) {
            self.act_one(c, action)?;
        }
        let computer = &self.computers[c];
        if let Some(due) = computer.links.next_due().filter(|_| computer.up) {
            if due <= self.now {
                return Err(format!("computer {c}: still due since {due}"));
            }
            let life = computer.life;
            self.later(due - self.now, Event::Tick(c, life));
        }
        Ok(())
    }

    fn act_one(&mut self, c: usize, action: Action) -> Result {
        match action {
            Action::Dial {
                link,
                to,
                addresses,
            } => {
                let other = self.by_key(to).ok_or("nobody has this key")?;
                let id = self.conns.len();
                self.computers[c].ends.insert(link, (id, 0));
                let end = |computer, link| End {
                    computer,
                    link,
                    ..End::default()
                };
                self.conns.push(Conn {
                    ends: [end(c, Some(link)), end(other, None)],
                    cut: false,
                    rests: false,
                });
                let goal = address(other, self.computers[other].address);
                let is_open = !self.walls.contains(&(c, other)) && addresses.contains(&goal);
                self.note(|| {
                    let how = if is_open { "" } else { " in vain" };
                    format!("{c} calls {other}{how} as {link:?}")
                });
                let delay = self.delay();
                if is_open && self.computers[other].up {
                    self.later(delay, Event::Arrives(id));
                } else if self.rng.percent(50) {
                    // Some say no, and others nothing.
                    self.later(delay, Event::Gone(id, 0));
                }
            }
            Action::Close(link) => {
                self.note(|| format!("{c} closes {link:?}"));
                if let Some(&(conn, side)) = self.computers[c].ends.get(&link) {
                    self.close_end(conn, side);
                }
            }
            Action::Rest(link) => {
                self.counts.rests += 1;
                self.note(|| format!("{c} lets {link:?} rest"));
                let (conn, side) = self.computers[c].ends[&link];
                self.conns[conn].rests = true;
                self.close_end(conn, side);
            }
            Action::Send {
                link,
                about,
                message,
            } => {
                self.note(|| {
                    let what = short(&message.message);
                    format!("the service of {c} says {what} over {link:?}")
                });
                self.transmit(c, link, about.1, message);
            }
            Action::Refuse(link) => {
                if let Some(&(conn, side)) = self.computers[c].ends.get(&link) {
                    self.packet(conn, side, REFUSALS, Content::Refused);
                }
            }
            Action::Read(message) => {
                let (life, delay) = (self.computers[c].life, self.delay());
                self.later(delay, Event::Complete(c, life, message));
            }
            Action::Deliver { message, .. } => {
                let reading = &self.computers[c].messages[&message];
                let order = Order::Deliver(message, Arc::clone(&reading.bytes));
                self.order(c, order);
            }
            Action::Drop(message) => {
                self.computers[c].messages.remove(&message);
            }
            Action::Start(_) => self.start_store(c),
            Action::Reached(voice) => {
                let is_host = self.computers[c].links.is_host(voice);
                let turn = is_host.then_some(voice.space);
                self.order(c, Order::Call(Call::Reached(voice.device, turn)));
            }
            Action::Lost(voice) => self.order(c, Order::Call(Call::Lost(voice.device))),
            Action::Refused(voice) => self.order(c, Order::Call(Call::Refused(voice.space))),
        }
        Ok(())
    }

    fn start_service(&mut self, c: usize) -> Result {
        if self.computers[c].up {
            return Ok(());
        }
        let seed = self.rng.next();
        let computer = &mut self.computers[c];
        computer.up = true;
        computer.life += 1;
        computer.links = Links::new(Rules::default(), computer.key, seed);
        self.announce(c)?;
        if self.computers[c].phase == Phase::Running {
            self.attach(c)
        } else {
            self.start_store(c);
            Ok(())
        }
    }

    fn crash_service(&mut self, c: usize) {
        if !self.computers[c].up {
            return;
        }
        self.counts.service_crashes += 1;
        self.note(|| format!("the service of {c} crashes"));
        self.cut_all_of(c);
        let computer = &mut self.computers[c];
        computer.up = false;
        computer.messages.clear();
        computer.orders.clear();
        for (conn, side) in std::mem::take(&mut computer.ends).into_values() {
            let end = &mut self.conns[conn].ends[side];
            end.closed = true;
            end.streams.clear();
        }
        let after = 1 + self.rng.below(30_000) as u64;
        self.later(after, Event::ServiceStarts(c));
    }

    /// In the same local network, everybody hears where a computer is, and it hears the others.
    fn announce(&mut self, c: usize) -> Result {
        if !self.is_local {
            return Ok(());
        }
        for other in 0..self.computers.len() {
            for (from, to) in [(c, other), (other, c)] {
                if from != to && self.computers[from].up && self.computers[to].up {
                    let key = self.computers[from].key;
                    let addresses = vec![address(from, self.computers[from].address)];
                    let links = &mut self.computers[to].links;
                    let actions = links.announced(key, addresses, self.now);
                    self.act(to, actions)?;
                }
            }
        }
        Ok(())
    }

    // The network.

    /// One side ends the connection. The other one learns that after everything that was sent.
    fn close_end(&mut self, conn: usize, side: usize) {
        self.forget_end(conn, side);
        let delay = self.delay();
        let other = &self.conns[conn].ends[1 - side];
        let at = (self.now + delay).max(other.last_arrival + LONGEST_DELAY + 1);
        let silent = if self.conns[conn].cut { SILENCE } else { 0 };
        self.later(at - self.now + silent, Event::Gone(conn, 1 - side));
    }

    fn forget_end(&mut self, conn: usize, side: usize) {
        let end = &mut self.conns[conn].ends[side];
        end.closed = true;
        end.streams.clear();
        if let Some(link) = end.link {
            let computer = &mut self.computers[end.computer];
            if computer.ends.remove(&link).is_some() {
                let before = computer.messages.len();
                (computer.messages)
                    .retain(|_, r| (r.conn, r.side) != (conn, side) || r.is_complete);
                self.counts.lost += (before - computer.messages.len()) as u64;
            }
        }
    }

    /// Both sides notice it sometime.
    fn cut(&mut self, conn: usize) {
        if std::mem::replace(&mut self.conns[conn].cut, true) {
            return;
        }
        self.counts.cuts += 1;
        let [one, other] = [0, 1].map(|side: usize| self.conns[conn].ends[side].computer);
        self.note(|| format!("the connection of {one} and {other} breaks"));
        for side in 0..2 {
            let after = 1 + self.rng.below(SILENCE as usize) as u64;
            self.later(after, Event::Gone(conn, side));
        }
    }

    fn open_conns(&self) -> Vec<usize> {
        let is_open = |&conn: &usize| !self.conns[conn].ends.iter().all(|end| end.closed);
        (0..self.conns.len()).filter(is_open).collect()
    }

    fn cut_all_of(&mut self, c: usize) {
        for conn in self.open_conns() {
            if self.conns[conn].ends.iter().any(|end| end.computer == c) {
                self.cut(conn);
            }
        }
    }

    fn transmit(&mut self, c: usize, link: LinkId, space: u64, message: Arc<WireMessage>) {
        let Some(&(conn, side)) = self.computers[c].ends.get(&link) else {
            return;
        };
        self.counts.messages += 1;
        let to = self.conns[conn].ends[1 - side].computer;
        self.note(|| format!("{c} -> {to}: {}", short(&message.message)));
        let is_copy = matches!(message.message, Message::SnapshotPart(_));
        let bytes = Arc::new(message.encode());
        let stream = if is_copy { COPIES } else { space };
        self.packet(conn, side, stream, Content::Message(message, bytes));
    }

    fn packet(&mut self, conn: usize, side: usize, stream: u64, content: Content) {
        let delay = self.delay();
        let to = &mut self.conns[conn].ends[1 - side];
        let last = to.arrivals.entry(stream).or_default();
        let at = (self.now + delay).max(*last + 1).max(to.opens + 1);
        *last = at;
        to.last_arrival = to.last_arrival.max(at);
        self.later(
            at - self.now,
            Event::Packet(conn, 1 - side, stream, content),
        );
    }

    /// Offer the next message of a stream, unless the last one is still being read.
    fn offer(&mut self, conn: usize, side: usize, number: u64) -> Result {
        let end = &mut self.conns[conn].ends[side];
        let (c, Some(link)) = (end.computer, end.link) else {
            return Ok(());
        };
        let stream = end.streams.entry(number).or_default();
        if end.closed || stream.busy {
            return Ok(());
        }
        let now = self.now;
        let computer = &mut self.computers[c];
        let actions = match stream.waiting.pop_front() {
            None => return Ok(()),
            Some(Content::Refused) => computer.links.refused(link, now),
            Some(Content::Message(wire, bytes)) => {
                stream.busy = true;
                let length = bytes.len() as u64;
                let (message, actions) = computer.links.offered(link, length, now);
                if let Some(message) = message {
                    let reading = Reading {
                        wire,
                        bytes,
                        conn,
                        side,
                        stream: number,
                        is_complete: false,
                    };
                    computer.messages.insert(message, reading);
                }
                actions
            }
        };
        self.act(c, actions)
    }

    fn handle(&mut self, event: Event) -> Result {
        match event {
            Event::Arrives(conn) => {
                let [from, to] = &self.conns[conn].ends;
                let (from_key, c) = (self.computers[from.computer].key, to.computer);
                if !self.computers[c].up || self.conns[conn].cut {
                    return Ok(());
                }
                // Who has given up in the meantime is noticed a moment later.
                if std::mem::replace(&mut self.conns[conn].ends[1].closed, false) {
                    self.later(LONGEST_DELAY, Event::Gone(conn, 1));
                }
                let (link, actions) = self.computers[c].links.accepted(from_key, self.now);
                self.computers[c].ends.insert(link, (conn, 1));
                self.conns[conn].ends[1].link = Some(link);
                let delay = self.delay();
                let end = &mut self.conns[conn].ends[0];
                (end.opens, end.last_arrival) = (self.now + delay, self.now + delay);
                self.later(delay, Event::Connected(conn));
                self.act(c, actions)
            }
            Event::Connected(conn) => {
                let end = &self.conns[conn].ends[0];
                if end.closed || self.conns[conn].cut {
                    return Ok(());
                }
                let (c, link) = (end.computer, end.link.expect("it began"));
                self.counts.connections += 1;
                let other = self.conns[conn].ends[1].computer;
                self.note(|| format!("{c} is connected to {other}"));
                let (c, link) = (self.conns[conn].ends[0].computer, link);
                let actions = self.computers[c].links.connected(link, self.now);
                self.act(c, actions)
            }
            Event::Gone(conn, side) => {
                let end = &self.conns[conn].ends[side];
                if end.closed {
                    return Ok(());
                }
                let (c, link) = (end.computer, end.link);
                self.forget_end(conn, side);
                let Some(link) = link.filter(|_| self.computers[c].up) else {
                    return Ok(());
                };
                self.note(|| format!("{c} hears that {link:?} is gone"));
                let links = &mut self.computers[c].links;
                let actions = if self.conns[conn].rests && !self.conns[conn].cut {
                    links.rested(link, self.now)
                } else {
                    links.closed(link, self.now)
                };
                self.act(c, actions)
            }
            Event::Packet(conn, side, stream, content) => {
                if self.conns[conn].cut || self.conns[conn].ends[side].closed {
                    self.counts.lost += 1;
                    return Ok(());
                }
                let streams = &mut self.conns[conn].ends[side].streams;
                streams
                    .entry(stream)
                    .or_default()
                    .waiting
                    .push_back(content);
                self.offer(conn, side, stream)
            }
            Event::Complete(c, life, message) => {
                let computer = &mut self.computers[c];
                if computer.life != life || !computer.up {
                    return Ok(());
                }
                let Some(reading) = computer.messages.get_mut(&message) else {
                    return Ok(());
                };
                if self.conns[reading.conn].cut {
                    return Ok(());
                }
                reading.is_complete = true;
                let (conn, side, stream) = (reading.conn, reading.side, reading.stream);
                let wire = Arc::clone(&reading.wire);
                let actions = computer.links.arrived(message, &wire, self.now);
                self.act(c, actions)?;
                if let Some(stream) = self.conns[conn].ends[side].streams.get_mut(&stream) {
                    stream.busy = false;
                }
                self.offer(conn, side, stream)
            }
            Event::Opened(c, life) => self.store_opens(c, life),
            Event::Greet(c) => {
                self.start_store(c);
                Ok(())
            }
            Event::Work(c, life) => self.work(c, life),
            Event::Idle(c, life) => {
                let computer = &self.computers[c];
                if computer.store_life != life || computer.phase != Phase::Running {
                    return Ok(());
                }
                let until = computer.used + self.idle;
                // A store never ends in order before the service has heard about its spaces.
                let greets = |order: &Order| matches!(order, Order::Call(Call::ConnectAnew));
                let is_new = computer.up && computer.orders.iter().any(greets);
                if until > self.now || !computer.wishes.is_empty() || is_new {
                    let after = until.saturating_sub(self.now).max(SECOND);
                    self.later(after, Event::Idle(c, life));
                    return Ok(());
                }
                // Until the user has seen what it is, or does not want to know anymore.
                if let Some(&space) = computer.looks.first() {
                    if computer.used + 10 * MINUTE <= self.now {
                        self.wish(c, Call::Leave(space));
                    }
                    self.later(MINUTE, Event::Idle(c, life));
                    return Ok(());
                }
                self.store_ends(c)
            }
            Event::Tick(c, life) => {
                let computer = &mut self.computers[c];
                if computer.life != life || !computer.up {
                    return Ok(());
                }
                if computer.links.next_due().is_none_or(|due| due > self.now) {
                    // Another one comes later.
                    return Ok(());
                }
                let actions = computer.links.tick(self.now);
                self.act(c, actions)
            }
            Event::StoreTick(c, life) => {
                let computer = &self.computers[c];
                if computer.store_life != life || computer.phase != Phase::Running {
                    return Ok(());
                }
                let is_due = |due| due <= BEGIN_MS + self.now;
                if !computer.away.is_empty() || computer.db.next_due().is_some_and(is_due) {
                    self.call(c, Call::Tick)?;
                }
                Ok(())
            }
            Event::ServiceStarts(c) => self.start_service(c),
            Event::Announce => {
                self.later(ANNOUNCE_MS, Event::Announce);
                (0..self.computers.len()).try_for_each(|c| self.announce(c))
            }
            Event::Wish(c, call) => {
                self.wish(c, call);
                Ok(())
            }
        }
    }

    // The stores.

    /// Something for the store from the service.
    fn order(&mut self, c: usize, order: Order) {
        let computer = &mut self.computers[c];
        if let Order::Call(Call::Reached(device, _) | Call::Lost(device)) = &order {
            computer.heard_of.remove(device);
        }
        computer.orders.push_back(order);
        self.plan_work(c);
    }

    /// Something for the store from anybody else. It starts for that.
    fn wish(&mut self, c: usize, call: Call) {
        self.computers[c].wishes.push_back(call);
        self.start_store(c);
        self.plan_work(c);
    }

    fn plan_work(&mut self, c: usize) {
        let computer = &self.computers[c];
        let has_work = !computer.orders.is_empty() || !computer.wishes.is_empty();
        if computer.phase == Phase::Running && !computer.works && has_work {
            let life = computer.store_life;
            self.computers[c].works = true;
            let is_slow = self.rng.percent(2) && !self.healed;
            let after = 1 + self.rng.below(if is_slow { 20_000 } else { 20 }) as u64;
            self.later(after, Event::Work(c, life));
        }
    }

    fn start_store(&mut self, c: usize) {
        if self.computers[c].phase != Phase::Asleep {
            return;
        }
        let computer = &mut self.computers[c];
        computer.phase = Phase::Starting;
        computer.store_life += 1;
        let life = computer.store_life;
        let after = 5 + self.rng.below(300) as u64;
        self.later(after, Event::Opened(c, life));
    }

    fn store_opens(&mut self, c: usize, life: u32) -> Result {
        let computer = &mut self.computers[c];
        if computer.store_life != life || computer.phase != Phase::Starting {
            return Ok(());
        }
        if !self.healed && self.rng.percent(2) {
            self.counts.failed_starts += 1;
            computer.phase = Phase::Asleep;
            return self.store_is_gone(c, Ending::Crashed);
        }
        self.counts.store_starts += 1;
        let events = computer
            .db
            .open()
            .map_err(|err| format!("computer {c}: {err}"))?;
        computer.phase = Phase::Running;
        computer.used = self.now;
        computer.works = false;
        self.note(|| format!("the store of {c} opens"));
        self.check_claims(c)?;
        // The service does not listen yet.
        let is_heard = |event: &SyncEvent| {
            !matches!(
                event,
                SyncEvent::Message { .. } | SyncEvent::Answer { .. } | SyncEvent::Partners { .. }
            )
        };
        self.hear(c, events.into_iter().filter(is_heard).collect())?;
        // Looking at an invitation ends with the process.
        let computer = &mut self.computers[c];
        computer.looks.clear();
        let outside = computer.db.outside();
        computer.away.retain(|space, _| outside.contains_key(space));
        self.later(self.idle, Event::Idle(c, life));
        if self.computers[c].up {
            self.attach(c)?;
        }
        self.plan_work(c);
        self.plan_tick(c);
        Ok(())
    }

    /// The service gets a channel to the store.
    fn attach(&mut self, c: usize) -> Result {
        let computer = &mut self.computers[c];
        computer.orders.clear();
        let own = vec![address(c, computer.address)];
        let reachable = Call::Reachable(computer.key, own);
        let actions = computer.links.opened(DB, self.now);
        self.order(c, Order::Call(Call::ConnectAnew));
        self.order(c, Order::Call(reachable));
        self.act(c, actions)
    }

    fn plan_tick(&mut self, c: usize) {
        let computer = &self.computers[c];
        if computer.phase == Phase::Running
            && let Some(due) = computer.db.next_due()
        {
            let life = computer.store_life;
            let after = due.saturating_sub(BEGIN_MS + self.now).max(1);
            self.later(after, Event::StoreTick(c, life));
        }
    }

    fn work(&mut self, c: usize, life: u32) -> Result {
        let computer = &mut self.computers[c];
        if computer.store_life != life || computer.phase != Phase::Running {
            return Ok(());
        }
        computer.works = false;
        // What the service says first tells the store whom it can reach.
        let order = computer.orders.pop_front();
        match order {
            Some(Order::Call(call)) => {
                if let Call::Reached(device, _) = &call {
                    computer.heard_of.insert(*device);
                }
                self.call(c, call)?;
            }
            Some(Order::Deliver(message, bytes)) => {
                computer.used = self.now;
                match self.call(c, Call::Deliver(Arc::clone(&bytes)))? {
                    // It has crashed, or the service has.
                    None => {}
                    Some(Answer::Busy) => {
                        let orders = &mut self.computers[c].orders;
                        orders.push_front(Order::Deliver(message, bytes));
                    }
                    Some(_) => {
                        self.computers[c].messages.remove(&message);
                        let actions = self.computers[c].links.taken(message, DB, self.now);
                        self.act(c, actions)?;
                    }
                }
            }
            None => {
                if let Some(call) = computer.wishes.pop_front() {
                    computer.used = self.now;
                    self.grant(c, call)?;
                }
            }
        }
        self.plan_work(c);
        Ok(())
    }

    /// Returns the answer, or `None` if the store has crashed.
    fn call(&mut self, c: usize, call: Call) -> Result<Option<Answer>> {
        self.note(|| format!("{c} {:.70}", format!("{call:?}")));
        let computer = &mut self.computers[c];
        let crash_at = computer.crash_at.take();
        let name = crash_at.map(|_| format!("{call:?}").chars().take(60).collect::<String>());
        let done = computer.db.call(call, crash_at);
        let done = done.map_err(|err| format!("computer {c}: {err}"))?;
        if !done.crashed {
            self.hear(c, done.events)?;
            self.plan_tick(c);
            return Ok(Some(done.answer));
        }
        self.counts.crashes_inside += 1;
        self.note(|| {
            format!(
                "the store of {c} crashes during {}",
                name.unwrap_or_default()
            )
        });
        // It is gone for the broker and the service only after they have heard this.
        self.computers[c].phase = Phase::Asleep;
        self.hear(c, done.events)?;
        self.store_is_gone(c, Ending::Crashed)?;
        Ok(None)
    }

    fn store_ends(&mut self, c: usize) -> Result {
        self.counts.store_ends += 1;
        self.note(|| format!("the store of {c} ends"));
        let closed = self.computers[c].db.close();
        let (events, haves) = closed.map_err(|err| format!("computer {c}: {err}"))?;
        self.computers[c].phase = Phase::Asleep;
        self.hear(c, events)?;
        let heard_of = std::mem::take(&mut self.computers[c].heard_of);
        self.store_is_gone(c, Ending::InOrder { haves, heard_of })
    }

    fn crash_store(&mut self, c: usize) -> Result {
        self.counts.store_crashes += 1;
        self.note(|| format!("the store of {c} crashes"));
        self.computers[c].db.crash()?;
        self.computers[c].phase = Phase::Asleep;
        self.store_is_gone(c, Ending::Crashed)
    }

    fn store_is_gone(&mut self, c: usize, ending: Ending) -> Result {
        let has_crashed = ending == Ending::Crashed;
        let computer = &mut self.computers[c];
        computer.orders.clear();
        computer.heard_of.clear();
        computer.works = false;
        if computer.up {
            let actions = computer.links.ended(DB, ending, self.now);
            self.act(c, actions)?;
        }
        if has_crashed {
            // The service may not have heard everything.
            let after = SECOND + self.rng.below(5_000) as u64;
            self.later(after, Event::Greet(c));
        }
        if !self.computers[c].wishes.is_empty() {
            self.start_store(c);
        }
        Ok(())
    }

    /// What others were told is still there.
    fn check_claims(&mut self, c: usize) -> Result {
        let computer = &mut self.computers[c];
        if computer.claims.is_empty() {
            return Ok(());
        }
        let haves = computer.db.haves()?;
        for (space, claimed) in &computer.claims {
            let Some(have) = haves.get(space) else {
                continue;
            };
            let is_less = |(device, number): (&DeviceKey, &u64)| {
                have.seen.get(device).is_some_and(|has| has < number)
            };
            if have.log_number < claimed.log_number
                || have.epoch < claimed.epoch
                || claimed.seen.iter().any(is_less)
            {
                return Err(format!(
                    "computer {c} has said that it has {claimed:?}, but after a crash it has {have:?}"
                ));
            }
        }
        Ok(())
    }

    /// Everything that a store says.
    fn hear(&mut self, c: usize, events: Vec<SyncEvent>) -> Result {
        let mut sent = Vec::new();
        for event in events {
            match event {
                SyncEvent::Message { space, out } => {
                    if let Message::Have(have) = &out.message.message {
                        self.computers[c].claims.insert(space, have.clone());
                    }
                    sent.push((
                        space,
                        out.to,
                        short(&out.message.message),
                        is_content(&out.message),
                    ));
                    let voice = Voice {
                        database: DB,
                        space,
                        device: out.to,
                    };
                    let computer = &mut self.computers[c];
                    if let Some(link) = computer.links.link_to(voice).filter(|_| computer.up) {
                        computer.links.said(link, voice);
                        computer.links.sent(link, self.now);
                        self.transmit(c, link, space, Arc::new(out.message));
                    }
                }
                SyncEvent::Answer { space, to, message } => {
                    let voice = Voice {
                        database: DB,
                        space,
                        device: to,
                    };
                    let computer = &mut self.computers[c];
                    if computer.up {
                        let message = Arc::new(*message);
                        let actions = computer.links.answered(voice, message, self.now);
                        self.act(c, actions)?;
                    }
                }
                SyncEvent::Partners {
                    space,
                    tags,
                    contacts,
                    removed,
                    invited_until,
                    host,
                } => {
                    let partners = contacts.values().map(Partner::new);
                    let partners = partners.collect::<std::result::Result<_, _>>();
                    let of_host = |host: &Host| {
                        Partner::host(host.device, host.connection, host.addresses.clone())
                    };
                    let notices = removed
                        .iter()
                        .filter_map(|gone| match &gone.notice.message {
                            Message::RemovedNotice(notice) => Some((gone.device, notice.by)),
                            _ => None,
                        });
                    let notices = notices.collect();
                    let left = |until: u64| (until * 1_000).checked_sub(BEGIN_MS);
                    let new = Space {
                        tags: tags.into_iter().collect(),
                        partners: partners.map_err(|err| format!("a wrong contact: {err}"))?,
                        removed: (removed.into_iter())
                            .map(|gone| Removed {
                                device: gone.device,
                                connection: gone.connection,
                                notice: Arc::new(gone.notice),
                            })
                            .collect(),
                        invited_until: invited_until.and_then(left).filter(|&at| at > self.now),
                        host: host.as_ref().map(of_host),
                        has_joined: host.as_ref().is_some_and(|host| host.has_joined),
                    };
                    let computer = &mut self.computers[c];
                    if let Some(told) = computer.told.get_mut(&space) {
                        told.known.extend(contacts.keys());
                        (told.contacts, told.host, told.notices) = (contacts, host, notices);
                    } else if let Some(away) = computer.away.get_mut(&space) {
                        (away.1, away.2) = (host, contacts);
                    } else {
                        computer.away.insert(space, (Stage::Asking, host, contacts));
                    }
                    if computer.up {
                        let actions = computer.links.set_space(DB, space, new, self.now);
                        self.act(c, actions)?;
                    }
                }
                SyncEvent::Spaces { all } => {
                    let computer = &mut self.computers[c];
                    if computer.up {
                        let actions = computer.links.keep_spaces(DB, &all, self.now);
                        self.act(c, actions)?;
                    }
                }
                SyncEvent::SpaceGone { space } => {
                    let computer = &mut self.computers[c];
                    if computer.up {
                        let actions = computer.links.remove_space(DB, space, self.now);
                        self.act(c, actions)?;
                    }
                }
                // Spaces with a server have a simulation of their own, see `crate::mailbox`.
                SyncEvent::Mail { .. }
                | SyncEvent::ListWanted { .. }
                | SyncEvent::SignersWanted { .. } => {}
                SyncEvent::Members {
                    space,
                    members,
                    is_removed,
                    ..
                } => {
                    self.computers[c].away.remove(&space);
                    let told = self.computers[c].told.entry(space).or_default();
                    if is_removed && self.removed.insert((c, space)) {
                        self.counts.told += 1;
                    }
                    let is_removed = self.removed.contains(&(c, space));
                    (told.members, told.is_removed) = (members, is_removed);
                }
                SyncEvent::Outside { space, stage } => self.on_stage(c, space, stage),
                SyncEvent::Asked { request, .. } => {
                    let after = 1 + self.rng.below(200) as u64;
                    self.later(after, Event::Wish(c, Call::Admit(request)));
                }
                SyncEvent::LeaveAsked { request, .. } => {
                    let after = 1 + self.rng.below(200) as u64;
                    self.later(after, Event::Wish(c, Call::LetGo(request)));
                }
                SyncEvent::State { .. } => {}
                SyncEvent::Failed { space, reason } => {
                    return Err(format!("computer {c}, space {space}: {reason}"));
                }
            }
        }
        // Behind everything, because whoever joins or leaves is a member only then, or no longer.
        let computer = &self.computers[c];
        for (space, to, what, is_content) in sent {
            let is_member = computer.told.get(&space).is_some_and(|told| told.has(to));
            if is_content && !is_member {
                return Err(format!(
                    "computer {c} sends {what} to somebody who is no member"
                ));
            }
        }
        Ok(())
    }

    fn on_stage(&mut self, c: usize, space: u64, stage: Stage) {
        self.note(|| format!("space {space} at {c}: {stage:?}"));
        let computer = &mut self.computers[c];
        match stage {
            Stage::Joined => {
                if let Some(told) = computer.told.get(&space)
                    && !told.is_removed
                    && computer.away.is_empty()
                {
                    self.counts.joined += 1;
                }
            }
            Stage::Refused | Stage::Gone | Stage::Preview { .. } => {
                computer.away.remove(&space);
                computer.told.remove(&space);
                computer.claims.remove(&space);
                computer.looks.remove(&space);
                match stage {
                    Stage::Refused => {
                        self.counts.refused += 1;
                        self.begun.remove(&(c, space));
                    }
                    Stage::Preview { .. } => self.counts.looks += 1,
                    _ => {}
                }
            }
            Stage::Leaving { .. } | Stage::Deleting => {
                computer.told.remove(&space);
                computer.claims.remove(&space);
                let away = computer.away.entry(space);
                away.or_insert((stage, None, BTreeMap::new())).0 = stage;
            }
            Stage::Asking | Stage::WaitingForHome | Stage::Copying { .. } => {
                let away = computer.away.entry(space);
                let away = away.or_insert((stage, None, BTreeMap::new()));
                if stage == Stage::Asking && matches!(away.0, Stage::Copying { .. }) {
                    self.counts.interrupted += 1;
                }
                away.0 = stage;
            }
        }
    }

    // The users.

    /// Do what somebody wants from a store that runs.
    fn grant(&mut self, c: usize, call: Call) -> Result {
        let again = call.clone();
        let Some(answer) = self.call(c, call)? else {
            // It may have been saved.
            if let Call::Write(space, writes) = &again {
                for write in writes {
                    if let Write::Delete { id } = write {
                        self.written.remove(&(*space, *id));
                    }
                }
            }
            // The user sees that, and does the important things again.
            if matches!(again, Call::CreateSpace(_) | Call::Join(_)) {
                let after = 10 * SECOND;
                self.later(after, Event::Wish(c, again));
            }
            return Ok(());
        };
        let is_done = matches!(answer, Answer::Done);
        if let Call::Look(invitation) = &again
            && self.computers[c].away.contains_key(&invitation.space)
        {
            self.computers[c].looks.insert(invitation.space);
        }
        if let Call::Join(invitation) = &again {
            let expires = invitation.expires * 1_000 - BEGIN_MS;
            self.expires.insert((c, invitation.space), expires);
            let host = invitation.owner_device;
            self.hosts.insert((c, invitation.space), host);
            self.computers[c].looks.remove(&invitation.space);
        }
        match (again, answer) {
            (Call::Write(space, writes), _) => {
                let count = if is_done {
                    &mut self.counts.changes
                } else {
                    &mut self.counts.no_changes
                };
                *count += 1;
                for write in writes.iter().filter(|_| is_done) {
                    match write {
                        // Somebody else can take the same number.
                        Write::Insert { id, n: None, .. } => {
                            self.written.insert((space, *id), c);
                        }
                        Write::Delete { id } => drop(self.written.remove(&(space, *id))),
                        _ => {}
                    }
                }
                // With one that is refused later, everything in it is.
                if writes
                    .iter()
                    .any(|write| !matches!(write, Write::Insert { n: None, .. }))
                {
                    for write in &writes {
                        self.written.remove(&(space, write.parts().2));
                    }
                }
            }
            (Call::Invite(..), Answer::Invitation(invitation)) => self.send_invitation(*invitation),
            (Call::Leave(space), _) if is_done => {
                if self.begun.contains(&(c, space)) {
                    self.counts.left += 1;
                }
            }
            (Call::Remove(..), _) if is_done => self.counts.removals += 1,
            _ => {}
        }
        Ok(())
    }

    /// Invite somebody who does not have the space yet.
    fn invite(&mut self, by: usize, who: usize, space: u64) {
        if self.begun.contains(&(who, space)) {
            return;
        }
        let computer = &self.computers[by];
        let own = vec![address(by, computer.address)];
        let role = *self
            .rng
            .pick(&[Role::Writer, Role::Writer, Role::Owner, Role::Reader]);
        self.counts.invitations += 1;
        self.wish(by, Call::Invite(space, role, computer.key, own));
    }

    /// Somebody gets an invitation, in some other way.
    fn send_invitation(&mut self, invitation: Invitation) {
        let space = invitation.space;
        let all = 0..self.computers.len();
        let free: Vec<usize> = all.filter(|&c| !self.begun.contains(&(c, space))).collect();
        if free.is_empty() {
            return;
        }
        let who = *self.rng.pick(&free);
        let after = *self.rng.pick(&[10, 10, SECOND, MINUTE, 20 * MINUTE]);
        let after = if self.healed { 10 } else { after };
        if self.rng.percent(20) {
            self.later(after, Event::Wish(who, Call::Look(invitation.clone())));
        }
        self.begun.insert((who, space));
        let after = after + 30 * SECOND * u64::from(self.rng.percent(30));
        if self.rng.percent(10)
            && let Some(&other) = free.iter().find(|&&other| other != who)
        {
            // Two have it, and only one can use it.
            self.begun.insert((other, space));
            self.later(after, Event::Wish(other, Call::Join(invitation.clone())));
        }
        self.later(after, Event::Wish(who, Call::Join(invitation)));
    }

    /// A computer that has the space, with a role that may do something.
    fn some_member(&mut self, space: u64, is_owner: bool) -> Option<usize> {
        let may = |c: &usize| {
            let computer = &self.computers[*c];
            let told = computer.told.get(&space).filter(|told| !told.is_removed);
            let own = told.and_then(|told| {
                let mut members = told.members.iter();
                members.find(|member| member.devices.contains(&computer.device))
            });
            own.is_some_and(|own| own.role == Role::Owner || !is_owner)
        };
        let all: Vec<usize> = (0..self.computers.len()).filter(may).collect();
        (!all.is_empty()).then(|| *self.rng.pick(&all))
    }

    fn some_writes(&mut self, space: u64) -> Vec<Write> {
        let known: Vec<u64> = self
            .written
            .range((space, 0)..(space + 1, 0))
            .map(|(k, _)| k.1)
            .collect();
        let mut writes = Vec::new();
        for _ in 0..1 + self.rng.below(4) {
            let id = self.next_id;
            self.next_id += 1;
            let title = format!("{id}");
            writes.push(match self.rng.below(20) {
                0..=2 if !known.is_empty() => Write::Rename {
                    id: *self.rng.pick(&known),
                    title,
                },
                3 if !known.is_empty() => Write::Delete {
                    id: *self.rng.pick(&known),
                },
                4 => {
                    let n = Some(self.rng.below(5) as u64);
                    Write::Insert { id, title, n }
                }
                5 => {
                    let length = 1 + self.rng.below(20_000);
                    let text = title.repeat(length / title.len() + 1);
                    Write::Note { id, text }
                }
                _ => Write::Insert { id, title, n: None },
            });
        }
        writes
    }

    fn step(&mut self, calm: bool) -> Result {
        let c = self.rng.below(self.computers.len());
        let space = 1 + self.rng.below(self.spaces as usize) as u64;
        match self.rng.below(100) {
            0..=39 => {
                for _ in 0..1 + self.rng.below(4) {
                    if let Some(by) = self.some_member(space, false) {
                        let writes = self.some_writes(space);
                        self.wish(by, Call::Write(space, writes));
                    }
                }
            }
            40..=47 => {
                if let Some(by) = self.some_member(space, true) {
                    self.invite(by, c, space);
                }
            }
            48..=53 => {
                let by = self.some_member(space, true);
                let is_known = self.computers[c].told.contains_key(&space);
                if let Some(by) = by.filter(|&by| by != c && c != self.home(space) && is_known) {
                    self.note(|| format!("{by} removes {c} from {space}"));
                    let person = identity(c).person();
                    self.wish(by, Call::Remove(space, person));
                }
            }
            54..=57 => {
                if self.computers[c].told.contains_key(&space) && c != self.home(space) {
                    self.note(|| format!("{c} leaves {space}"));
                    self.wish(c, Call::Leave(space));
                }
            }
            58..=63 => {
                self.counts.new_addresses += 1;
                self.note(|| format!("{c} gets a new address"));
                self.cut_all_of(c);
                self.computers[c].address += 1;
                self.tell_address(c)?;
            }
            64..=71 => {
                let open = self.open_conns();
                if !open.is_empty() {
                    let conn = *self.rng.pick(&open);
                    self.cut(conn);
                }
            }
            72..=75 => {
                let other = self.rng.below(self.computers.len());
                if other != c && !self.walls.remove(&(c, other)) {
                    self.walls.insert((c, other));
                }
            }
            76..=79 => {
                let saves = self.rng.percent(70);
                if self.computers[c].up {
                    let actions = self.computers[c].links.set_saving(saves, self.now);
                    self.act(c, actions)?;
                }
            }
            80..=84 if !calm => self.crash_service(c),
            85..=90 if !calm => {
                if self.computers[c].phase == Phase::Running {
                    self.crash_store(c)?;
                }
            }
            91..=99 if !calm => self.computers[c].crash_at = Some(self.rng.below(6)),
            _ => {}
        }
        Ok(())
    }

    fn tell_address(&mut self, c: usize) -> Result {
        if !self.computers[c].up {
            return Ok(());
        }
        let actions = self.computers[c].links.network_changed(self.now);
        self.act(c, actions)?;
        if self.computers[c].phase == Phase::Running {
            let computer = &self.computers[c];
            let own = vec![address(c, computer.address)];
            self.order(c, Order::Call(Call::Reachable(computer.key, own)));
        }
        self.announce(c)
    }

    // The end.

    /// Whether `from` knows how to reach `to`, because of any space.
    fn can_reach(&self, from: usize, to: usize) -> bool {
        if self.walls.contains(&(from, to)) {
            return false;
        }
        let now = address(to, self.computers[to].address);
        let (device, key) = (self.computers[to].device, self.computers[to].key);
        let is_host = |host: &Option<Host>| {
            let is_there = |host: &Host| host.addresses.contains(&now) || self.is_local;
            host.as_ref()
                .is_some_and(|host| host.connection == key && is_there(host))
        };
        let knows = |contacts: &BTreeMap<DeviceKey, Contact>| {
            let contact = contacts.get(&device);
            contact.is_some_and(|contact| contact.addresses.contains(&now) || self.is_local)
        };
        let computer = &self.computers[from];
        computer
            .told
            .values()
            .any(|told| knows(&told.contacts) || is_host(&told.host))
            || (computer.away.values()).any(|(_, host, helpers)| knows(helpers) || is_host(host))
    }

    fn can_meet(&self, a: usize, b: usize) -> bool {
        (self.can_reach(a, b) && self.recognizes(b, a))
            || (self.can_reach(b, a) && self.recognizes(a, b))
    }

    /// Whether `at` accepts a connection of `c`, also without an invitation.
    fn recognizes(&self, at: usize, c: usize) -> bool {
        let device = self.computers[c].device;
        let is_known = |host: &Option<Host>, contacts: &BTreeMap<DeviceKey, Contact>| {
            contacts.contains_key(&device) || host.as_ref().is_some_and(|h| h.device == device)
        };
        let computer = &self.computers[at];
        computer
            .told
            .values()
            .any(|told| is_known(&told.host, &told.contacts))
            || (computer.away.values()).any(|(_, host, helpers)| is_known(host, helpers))
    }

    /// Whoever has joined knows at least the one that has invited it. Otherwise it would refuse
    /// everybody, forever.
    fn check_knows_somebody(&self, c: usize) -> Result {
        let computer = &self.computers[c];
        for (&space, told) in &computer.told {
            let knows = told.host.is_some() || told.contacts.keys().any(|&d| d != computer.device);
            let is_known_by_all = self.counts.removals == 0 && self.counts.left == 0;
            if c != self.home(space) && is_known_by_all && !knows {
                return Err(format!("{c} knows nobody in {space}"));
            }
        }
        Ok(())
    }

    fn finish(&mut self) -> Result {
        self.healed = true;
        self.note(|| "nothing breaks anymore".into());
        if self.rng.percent(80) {
            self.walls.clear();
        }
        for c in 0..self.computers.len() {
            self.computers[c].crash_at = None;
            self.start_service(c)?;
            let actions = self.computers[c].links.set_saving(false, self.now);
            self.act(c, actions)?;
        }
        // The longest pause, a few times: whoever is reached first can tell how to reach others.
        self.run_for(90 * MINUTE)?;
        if self.opens_all {
            for c in 0..self.computers.len() {
                self.start_store(c);
            }
        }
        self.run_for(MINUTE)?;
        // Somebody may just have come to ask again.
        for _ in 0..20 {
            let is_busy = |c: &Computer<D>| {
                !c.orders.is_empty() || !c.wishes.is_empty() || c.links.used_bytes() > 0
            };
            if self.computers.iter().any(is_busy) {
                self.run_for(SECOND)?;
            }
        }
        self.check_end()?;
        // From now on, nothing happens.
        let before = (self.counts.messages, self.counts.store_starts);
        self.run_for(MINUTE)?;
        let is_waiting =
            |c: &Computer<D>| !c.away.is_empty() || c.told.values().any(|t| t.host.is_some());
        // Whoever was removed from one of two spaces still comes for its notice now and then.
        let is_quiet = self.walls.is_empty()
            && self.removed.is_empty()
            && !self.computers.iter().any(is_waiting)
            && !(0..self.computers.len()).any(|c| self.is_unaware(c));
        self.run_for(40 * MINUTE)?;
        let after = (self.counts.messages, self.counts.store_starts);
        if is_quiet && before != after {
            return Err(format!(
                "it does not come to rest: {before:?}, then {after:?}"
            ));
        }
        Ok(())
    }

    fn check_end(&mut self) -> Result {
        let count = self.computers.len();
        let mut contents = BTreeMap::new();
        for (c, computer) in self.computers.iter_mut().enumerate() {
            if !computer.orders.is_empty() || !computer.wishes.is_empty() {
                return Err(format!("computer {c} still has something to do"));
            }
            if computer.links.used_bytes() > 0 {
                return Err(format!("the service of {c} still holds messages"));
            }
            if computer.phase != Phase::Running {
                computer.phase = Phase::Running;
                computer.db.open()?;
            }
            for (&space, told) in &computer.told {
                // After a crash, somebody has to tell it again.
                if told.is_removed && self.counts.store_crashes + self.counts.crashes_inside == 0 {
                    return Err(format!("{c} was removed from {space}, but still has it"));
                }
                if let Some(content) = computer.db.content(space)? {
                    if let Some(stop) = content.stopped {
                        return Err(format!("space {space} of {c} has stopped: {stop:?}"));
                    }
                    contents.insert((c, space), content);
                }
            }
            let is_done =
                computer.away.is_empty() && computer.told.values().all(|t| t.host.is_none());
            let left = computer.db.leftovers()?;
            if is_done && !left.is_empty() {
                return Err(format!("computer {c} still has {left:?}"));
            }
        }
        for a in 0..count {
            self.check_away(a)?;
            self.check_knows_somebody(a)?;
            for b in 0..count {
                if a != b {
                    self.check_pair(a, b, &contents)?;
                }
            }
        }
        for (&(space, id), &by) in &self.written {
            let home = self.home(space);
            let told = self.computers[by].told.get(&space);
            let is_member = told.is_some_and(|told| !told.is_removed);
            let was_heard = by == home || self.is_connected(by, home);
            let Some(content) = contents
                .get(&(home, space))
                .filter(|_| is_member && was_heard)
            else {
                continue;
            };
            if self.is_member_at(home, by, space) && !content.ids.contains(&id) {
                let own = contents.get(&(by, space));
                if self.is_stranded(by, space) && own.is_some_and(|own| own.ids.contains(&id)) {
                    self.counts.stranded += 1;
                    continue;
                }
                return Err(format!("task {id} of {by} is gone from space {space}"));
            }
        }
        Ok(())
    }

    /// Whether the one that has invited `c` was gone before it could tell the home how to reach `c`.
    /// Then nobody else can, and the home does not recognize it.
    fn is_stranded(&self, c: usize, space: u64) -> bool {
        let home = &self.computers[self.home(space)].told[&space];
        let host = self.hosts.get(&(c, space));
        host.is_some_and(|host| !home.has(*host))
            && !home.contacts.contains_key(&self.computers[c].device)
    }

    /// Whether `c` was removed, but has met nobody who can tell it. It goes on looking for them.
    fn is_unaware(&self, c: usize) -> bool {
        let told = self.computers[c].told.iter();
        told.filter(|(_, told)| !told.is_removed)
            .any(|(&space, _)| {
                let home = self.home(space);
                // The same for whoever cannot find the home.
                !self.is_member_at(home, c, space) || (c != home && !self.is_connected(c, home))
            })
    }

    /// Whether `at` counts `c` as a member.
    fn is_member_at(&self, at: usize, c: usize, space: u64) -> bool {
        let told = self.computers[at].told.get(&space);
        told.is_some_and(|told| told.has(self.computers[c].device))
    }

    fn is_connected(&self, a: usize, b: usize) -> bool {
        self.open_conns().into_iter().any(|conn| {
            let [one, other] = &self.conns[conn].ends;
            let ends = [one.computer, other.computer];
            // An attempt that has not arrived is no connection.
            let is_open = !one.closed && !other.closed && other.link.is_some();
            is_open && (ends == [a, b] || ends == [b, a])
        })
    }

    /// Joining and leaving are done if anybody can be reached who can help.
    fn check_away(&self, c: usize) -> Result {
        let computer = &self.computers[c];
        for (space, (stage, host, helpers)) in &computer.away {
            // Nobody answers anymore, and nobody says why.
            let expires = self.expires.get(&(c, *space)).copied().unwrap_or(0);
            if *stage == Stage::Asking && expires < self.now {
                continue;
            }
            let devices = host
                .iter()
                .map(|host| host.device)
                .chain(helpers.keys().copied());
            let mut others = devices.filter_map(|device| self.at(device));
            let left = Stage::Leaving { is_deleted: true };
            let is_host = |other: usize| {
                let device = self.computers[other].device;
                host.as_ref().is_some_and(|host| host.device == device)
            };
            let helper = others.find(|&other| {
                let told = self.computers[other].told.get(space);
                self.can_reach(c, other)
                    && told.is_some_and(|told| {
                        !told.is_removed
                            && (*stage != left || self.can_let_go(told, c, is_host(other)))
                    })
            });
            // An owner who is not the home has to reach it first.
            let waits = helper.is_some_and(|helper| {
                let home = self.home(*space);
                helper != home && !self.is_connected(helper, home)
            });
            if let Some(helper) = helper.filter(|_| !waits) {
                return Err(format!(
                    "{c} is still at {stage:?} of {space}, and can reach {helper}"
                ));
            }
        }
        Ok(())
    }

    /// Whether a computer knows who comes to leave, and has an answer.
    fn can_let_go(&self, told: &Told, c: usize, is_host: bool) -> bool {
        let device = self.computers[c].device;
        if told.has(device) {
            // To the one that has invited it, it can show its invitation again.
            told.contacts.contains_key(&device) || is_host
        } else {
            told.notices.contains_key(&device) && told.known.contains(&device)
        }
    }

    fn check_pair(
        &mut self,
        a: usize,
        b: usize,
        contents: &BTreeMap<(usize, u64), crate::net_store::Content>,
    ) -> Result {
        for space in 1..=self.spaces {
            let (one, other) = (
                self.computers[a].told.get(&space),
                self.computers[b].told.get(&space),
            );
            let (Some(one), Some(other)) = (one, other) else {
                continue;
            };
            if other.is_removed {
                continue;
            }
            let (a_counts, b_counts) = (
                self.is_member_at(b, a, space),
                self.is_member_at(a, b, space),
            );
            let can_meet = self.can_meet(a, b);
            if !a_counts {
                let device = self.computers[a].device;
                let by = other
                    .notices
                    .get(&device)
                    .filter(|_| other.known.contains(&device));
                let me = identity(a).person();
                let believes = |by: &PersonKey| {
                    let is_owner = |m: &Member| m.person == *by && m.role.is_owner();
                    *by == me || one.members.iter().any(is_owner)
                };
                if by.is_some_and(|by| !believes(by)) {
                    self.counts.unbelieved += 1;
                } else if !one.is_removed && by.is_some() && self.can_reach(a, b) {
                    return Err(format!(
                        "{a} does not know that it was removed from {space}, and can reach {b}"
                    ));
                }
                continue;
            }
            if one.is_removed || !b_counts || a > b {
                continue;
            }
            if !can_meet {
                self.counts.apart += 1;
                continue;
            }
            if !self.is_connected(a, b) {
                return Err(format!("{a} and {b} could be connected for space {space}"));
            }
            // They can be connected because of another space, and nobody has introduced them in this one.
            let knows = |told: &Told, other: usize| {
                let device = self.computers[other].device;
                let is_host = told.host.as_ref().is_some_and(|host| host.device == device);
                is_host || told.contacts.contains_key(&device)
            };
            if !knows(one, b) || !knows(other, a) {
                self.counts.apart += 1;
                continue;
            }
            self.counts.connected_pairs += 1;
            let (Some(one), Some(other)) = (contents.get(&(a, space)), contents.get(&(b, space)))
            else {
                return Err(format!("{a} or {b} does not have space {space}"));
            };
            let log = |have: &Have| (have.log_number, have.log_hash, have.row_hash, have.epoch);
            if let (Some(one_has), Some(other_has)) = (&one.have, &other.have) {
                if log(one_has) != log(other_has) || one_has.contacts != other_has.contacts {
                    return Err(format!(
                        "{a} and {b} differ in {space}:\n{one_has:?}\n{other_has:?}"
                    ));
                }
            } else if self.counts.store_crashes + self.counts.crashes_inside > 0 {
                // Its store has crashed before it could save what it has heard. Nobody says it again
                // before the next contact or the next change.
                self.counts.unheard += 1;
            } else {
                return Err(format!(
                    "{a} and {b} are connected, but the home does not know that somebody has its \
                     changes in {space}: {one:?} and {other:?}"
                ));
            }
            let home = self.home(space);
            if a == home || b == home {
                for (c, content) in [(a, one), (b, other)] {
                    if content.waiting > 0 || content.own_last != content.confirmed {
                        return Err(format!("changes of {c} still wait in {space}: {content:?}"));
                    }
                }
                if one.rows != other.rows {
                    return Err(format!("{a} and {b} have different rows in {space}"));
                }
            }
        }
        Ok(())
    }
}

/// Whether only members may read it.
fn is_content(wire: &WireMessage) -> bool {
    matches!(
        wire.message,
        Message::Have(_)
            | Message::Changes(_)
            | Message::Entries(_)
            | Message::KeyWrap(_)
            | Message::Contacts(_)
            | Message::Cards(_)
            | Message::SnapshotPart(_)
    )
}

fn short(message: &Message) -> String {
    match message {
        Message::Have(have) => {
            let seen: Vec<u64> = have.seen.values().copied().collect();
            let contacts = have.contacts.len();
            format!(
                "Have {} {:?} epoch {}, {contacts} contacts",
                have.log_number, seen, have.epoch
            )
        }
        Message::Changes(changes) => format!("Changes from {}", changes.envelopes[0].number),
        Message::Entries(entries) => format!("Entries from {}", entries.batches[0].first_number),
        Message::KeyWrap(_) => "KeyWrap".into(),
        Message::JoinRequest(request) if request.is_look => "Look".into(),
        Message::JoinRequest(_) => "JoinRequest".into(),
        Message::JoinResponse(response) => format!("{:?}", response.status),
        Message::RemovedNotice(_) => "RemovedNotice".into(),
        Message::Contacts(contacts) => format!("{} Contacts", contacts.contacts.len()),
        Message::Cards(cards) => format!("{} Cards", cards.cards.len()),
        Message::SnapshotRequest(request) => format!("SnapshotRequest {}", request.from),
        Message::SnapshotPart(part) => format!("SnapshotPart {} of {}", part.from, part.total),
        Message::Preview(_) => "Preview".into(),
        Message::LeaveRequest(_) => "LeaveRequest".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(kind: StoreKind, seeds: u64) -> Counts {
        let mut counts = Counts::default();
        for seed in 1..=seeds {
            run(kind, seed, &mut counts).unwrap_or_else(|err| panic!("seed {seed}: {err}"));
        }
        counts
    }

    #[test]
    fn random_runs_in_memory() {
        let counts = runs(StoreKind::Memory, 40);
        assert!(
            counts.joined > 0 && counts.connected_pairs > 0,
            "{counts:?}"
        );
    }

    #[test]
    fn random_runs_with_real_stores() {
        let counts = runs(StoreKind::Fdb, 5);
        assert!(
            counts.joined > 0 && counts.connected_pairs > 0,
            "{counts:?}"
        );
    }
}
