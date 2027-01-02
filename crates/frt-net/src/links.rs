//! Whom to connect, when, and what to pass on. Events and times go in, and the service does what
//! comes out. No clock, socket or process.
//!
//! **Stores say who belongs to a space.** A connection key speaks only for the devices that a
//! contact names together with it, and only in the spaces where that contact is listed. The store
//! still checks every signature. What is dropped here only never wakes up a store.
//!
//! **A store that sleeps is left alone** as long as nobody has anything else than it. For that, a
//! store hands over its last [`Have`](frt_sync::message::Have) of each space when it ends in order.
//! After a crash there is none, so the next contact starts the store.
//!
//! **A store that may not start yet** gets the message a moment later. Only during the long pauses
//! after crashes, messages are dropped. Nothing is lost by that, because a store that opens is told
//! who is connected. It says what it has, and gets the rest again.
//!
//! **Whoever joins asks one space at a time.** For the device that has invited this one, this one is
//! a stranger that may say one thing only. So the stores that want something from a host take turns,
//! and each has it until the host has answered. A host often ends the connection after a no or a
//! "later", so the next connection goes on with whoever has waited longest. Otherwise one space whose
//! home is away would keep all others of this host away as well.
//!
//! **To save energy,** a connection that nobody needs rests: it is closed, and this side begins it
//! again a few minutes later. The other side knows that it does not have to try.
//!
//! Times are milliseconds of any clock that only goes forward.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::sync::Arc;

use frt_sync::contact::{Address, Contact, MAX_ADDRESSES};
use frt_sync::crypto::{ConnectionKey, CryptoError, DeviceKey, SpaceTag};
use frt_sync::message::{
    Have, JoinResponse, JoinStatus, MAX_MESSAGE_BYTES, Message, Preview, WireMessage,
};

use crate::news::is_news;

const MINUTE_MS: u64 = 60_000;

/// The most addresses that are tried at once. One device has at most [`MAX_ADDRESSES`], but others
/// can claim to use the same connection key, and must not push out the right ones.
const MAX_DIAL_ADDRESSES: usize = 64;

/// What a message costs at least, because there is a record of it too.
const MIN_MESSAGE_COST: usize = 1_024;

#[derive(Debug, Clone, Copy)]
pub struct Rules {
    /// The most connections to partners, and attempts next to them.
    pub connections: usize,
    /// An attempt is given up after so long.
    pub dial_ms: u64,
    /// After the first failure. Then it doubles.
    pub pause_ms: u64,
    /// With its random part.
    pub longest_pause_ms: u64,
    /// The end of a connection that has lasted this long is a first failure again.
    pub healthy_ms: u64,
    /// Two connections that begin within this time have begun at the same time. Longer than an
    /// attempt can take.
    pub together_ms: u64,
    /// So often at most, a new contact or an announcement ends the pause of a partner. Others can
    /// make up both.
    pub refresh_ms: u64,
    /// A partner that was not announced for this long is new when it comes back.
    pub lost_ms: u64,
    /// The most strangers that are connected at the same time.
    pub strangers: usize,
    /// The most bytes that a stranger may send.
    pub stranger_bytes: usize,
    /// Requests to join, of all strangers together. A partner has as many for itself, because it often
    /// asks again after it was accepted, and would wait for the answer.
    pub requests_per_minute: usize,
    /// A stranger has to ask within this time.
    pub silent_ms: u64,
    /// The store has to answer it within this time.
    pub answer_ms: u64,
    /// The most bytes of one partner in memory. A single message always fits.
    pub partner_bytes: usize,
    /// The most bytes of all together.
    pub all_bytes: usize,
    /// A message has to be complete so long after there was room for it.
    pub message_ms: u64,
    /// A device can start the same store so often at most, and a store that has crashed gets at
    /// least this pause.
    pub start_ms: u64,
    /// A host gets the same question again after this time, if it could not say yes yet.
    pub ask_again_ms: u64,
    /// The home often decides at once, and the host has only passed the question on. So the first pauses
    /// after that are as short as this, and each is twice as long as the one before.
    pub first_again_ms: u64,
    /// The longest pause before the next attempt to reach a host, because somebody waits for it.
    pub longest_host_pause_ms: u64,
    /// While saving energy, a connection rests after so long without a message.
    pub idle_ms: u64,
    /// And so long it rests.
    pub rest_ms: u64,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            connections: 32,
            dial_ms: 10_000,
            pause_ms: 1_000,
            longest_pause_ms: 15 * MINUTE_MS,
            healthy_ms: MINUTE_MS,
            together_ms: 15_000,
            refresh_ms: MINUTE_MS,
            lost_ms: 5 * MINUTE_MS,
            strangers: 8,
            stranger_bytes: 4_096,
            requests_per_minute: 10,
            silent_ms: 10_000,
            answer_ms: 30_000,
            partner_bytes: MAX_MESSAGE_BYTES,
            all_bytes: 128_000_000,
            message_ms: 2 * MINUTE_MS,
            start_ms: 10_000,
            ask_again_ms: 30_000,
            first_again_ms: 2_000,
            longest_host_pause_ms: 5 * MINUTE_MS,
            idle_ms: 30_000,
            rest_ms: 5 * MINUTE_MS,
        }
    }
}

impl Rules {
    /// The pause after some failures without its random part, which adds up to a quarter.
    #[must_use]
    pub fn pause_after(&self, first_ms: u64, failures: u32) -> u64 {
        first_ms
            .saturating_mul(1 << failures.saturating_sub(1).min(20))
            .min(self.longest_pause_ms / 5 * 4)
    }

    /// The pause before a host is asked again that waits for the home, if it is one of the short ones.
    fn soon_again(&self, waits: u32) -> Option<u64> {
        let doubled = waits.checked_sub(1)?.min(20);
        let pause = self.first_again_ms.saturating_mul(1 << doubled);
        (pause < self.ask_again_ms).then_some(pause)
    }
}

/// An open database, and its store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DatabaseId(pub u64);

/// A connection or an attempt. Never used twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LinkId(pub u64);

/// A message on its way in. Never used twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MessageId(pub u64);

/// A device that is a member of a space, with a contact that it has signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partner {
    device: DeviceKey,
    connection: ConnectionKey,
    addresses: Vec<Address>,
    number: u64,
}

impl Partner {
    /// Fails if the device has not signed the contact or the connection key in it.
    pub fn new(contact: &Contact) -> Result<Self, CryptoError> {
        contact.verify()?;
        Ok(Self {
            device: contact.device(),
            connection: contact.cert.connection,
            addresses: contact.addresses.clone(),
            number: contact.number,
        })
    }

    /// From an invitation, which nobody has signed. The connection proves that it has the right key,
    /// and the store checks who has signed the answers.
    pub fn host(device: DeviceKey, connection: ConnectionKey, addresses: Vec<Address>) -> Self {
        Self {
            device,
            connection,
            addresses,
            number: 0,
        }
    }

    pub fn device(&self) -> DeviceKey {
        self.device
    }

    pub fn connection(&self) -> ConnectionKey {
        self.connection
    }
}

/// A device that is no longer a member. If it comes, it only gets the notice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    pub device: DeviceKey,
    /// `None` if it never had a contact.
    pub connection: Option<ConnectionKey>,
    pub notice: Arc<WireMessage>,
}

/// What the store says about a space.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Space {
    /// All that a partner may use, also those of earlier epochs.
    pub tags: Vec<SpaceTag>,
    /// All other active devices with a contact.
    pub partners: Vec<Partner>,
    pub removed: Vec<Removed>,
    /// Until when somebody may still come with an invitation. Also with one that was used, as long
    /// as its device has not told its contact.
    pub invited_until: Option<u64>,
    /// Has invited this device, and first has to say yes on each connection.
    pub host: Option<Partner>,
    /// The host has let this device in already, so it may know it without the invitation.
    pub has_joined: bool,
}

/// How a store has ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ending {
    InOrder {
        /// Its last signed `Have` of each space.
        haves: BTreeMap<u64, Arc<WireMessage>>,
        /// The devices that it knew it could reach. It has greeted these, if there was anything to say.
        heard_of: BTreeSet<DeviceKey>,
    },
    /// Also if it could not be started.
    Crashed,
}

/// Who can speak on a connection, and where.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Voice {
    pub database: DatabaseId,
    pub space: u64,
    pub device: DeviceKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Then [`Links::connected`] or [`Links::closed`] follows.
    Dial {
        link: LinkId,
        to: ConnectionKey,
        addresses: Vec<Address>,
    },
    /// End a connection or an attempt, without a reason. Messages on their way in are gone, and
    /// nothing follows. **What was sent before must still arrive,** so whoever does this has to wait
    /// until the other side has read it. It can be the notice of a removal.
    Close(LinkId),
    /// The same, and tell the other side that this one comes back by itself.
    Rest(LinkId),
    Send {
        link: LinkId,
        /// What it is about. Messages about the same space keep their order.
        about: (DatabaseId, u64),
        message: Arc<WireMessage>,
    },
    /// The answer to a request to join. It is always the same, whatever the reason.
    Refuse(LinkId),
    /// There is room for this message now. Then [`Links::arrived`] or [`Links::garbled`] follows.
    Read(MessageId),
    /// Hand the message to the store, from the beginning. Then [`Links::taken`] follows. The
    /// messages of a connection keep their order.
    Deliver {
        message: MessageId,
        database: DatabaseId,
    },
    /// Nobody needs the message.
    Drop(MessageId),
    /// Ask the broker for the store. Then [`Links::opened`] or [`Links::ended`] follows.
    Start(DatabaseId),
    /// Tell the store that a connection exists, so that it says what it has. Also again after the
    /// connection was replaced, because messages may be lost, and if the partner has used a tag
    /// that is not known here.
    Reached(Voice),
    /// Tell the store that it does not exist anymore.
    Lost(Voice),
    /// Tell the store that a host says no to it.
    Refused(Voice),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Store {
    /// Ended, or never opened.
    Asleep,
    Starting,
    Running {
        since: u64,
    },
}

/// Because of whom a store starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Cause {
    /// All requests to join count as one, because everybody can make up a device.
    Join,
    Device(DeviceKey),
    /// The mailbox of one of its spaces has something, see [`crate::mailbox`].
    Server,
}

#[derive(Debug)]
struct Database {
    store: Store,
    spaces: BTreeMap<u64, Space>,
    /// The last ones of a store that has ended in order.
    haves: BTreeMap<u64, Arc<WireMessage>>,
    /// Crashes since it last ran for long or ended in order.
    crashes: u32,
    /// It does not start before, because it has crashed.
    pause_until: u64,
    /// The last start because of each.
    starts: BTreeMap<Cause, u64>,
    /// It has to start for a message or for somebody who is connected, but not before this time.
    owed: Option<(u64, Cause)>,
}

/// When a store gets what is for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wake {
    /// Now, or after a moment for which messages can wait.
    Soon,
    /// Too late for them.
    Later,
}

impl Database {
    fn new() -> Self {
        Self {
            store: Store::Asleep,
            spaces: BTreeMap::new(),
            haves: BTreeMap::new(),
            crashes: 0,
            pause_until: 0,
            starts: BTreeMap::new(),
            owed: None,
        }
    }

    fn is_running(&self) -> bool {
        matches!(self.store, Store::Running { .. })
    }
}

/// Another computer that a space lists.
#[derive(Debug, Default)]
struct Peer {
    listed: BTreeSet<Voice>,
    /// Where it is the host of a space, and may not know this device yet.
    hosts: BTreeSet<Voice>,
    /// When the last turn of each of these was over, on any connection.
    had_turn: BTreeMap<Voice, u64>,
    /// From its contacts.
    addresses: Vec<Address>,
    /// From its last announcement, and when that was.
    announced: Option<(Vec<Address>, u64)>,
    dial: Option<LinkId>,
    failures: u32,
    /// The end of the pause.
    next: u64,
    /// Even without a pause, not before.
    earliest: u64,
    refreshed: Option<u64>,
    last_contact: Option<u64>,
    /// This side has ended the last connection to save energy.
    rests: bool,
}

impl Peer {
    fn dial_addresses(&self) -> Vec<Address> {
        let announced = self.announced.iter().flat_map(|(addresses, _)| addresses);
        let mut all = Vec::new();
        for address in announced.chain(&self.addresses) {
            if !all.contains(address) && all.len() < MAX_DIAL_ADDRESSES {
                all.push(*address);
            }
        }
        all
    }

    fn has_address(&self) -> bool {
        !self.addresses.is_empty()
            || (self.announced.as_ref()).is_some_and(|(addresses, _)| !addresses.is_empty())
    }

    /// Something new is known about it, so an attempt makes sense at once.
    fn refresh(&mut self, rules: &Rules, now: u64) {
        if (self.refreshed).is_none_or(|last| last.saturating_add(rules.refresh_ms) <= now) {
            self.refreshed = Some(now);
            self.forget_failures(now);
        }
    }

    fn forget_failures(&mut self, now: u64) {
        self.failures = 0;
        self.rests = false;
        self.next = self.earliest.max(now);
    }
}

#[derive(Debug)]
struct Link {
    peer: ConnectionKey,
    /// The partner has begun another one since. Only one attempt of it can have been on its way.
    is_doubled: bool,
    /// This side began it.
    dialed: bool,
    state: LinkState,
    /// It has not shown yet that anybody expects it.
    stranger: Option<Stranger>,
    /// A request to join that its store has not answered yet.
    asked: Option<Voice>,
    /// When it has asked in the last minute, since it is no stranger anymore.
    requests: VecDeque<u64>,
    /// Devices that have just joined over this connection. Their contacts are not known yet.
    guests: BTreeSet<Voice>,
    /// What the stores know about it.
    reached: BTreeSet<Voice>,
    /// Those that have said something that their store never got, and that it has said nothing to since.
    /// If it ends before that, nobody would notice that something is missing.
    unheard: BTreeSet<Voice>,
    /// When a device was last told something because its message could not be used: that it was
    /// removed, or what this side has.
    corrected: BTreeMap<Voice, u64>,
    /// Those that have shown again too early that they do not know of their removal. They hear of it as
    /// soon as it is time, because they may have nothing more to say.
    unaware: BTreeSet<Voice>,
    /// The store that is asking the host at the other end, and until when it has its turn.
    asks: Option<(Voice, u64)>,
    /// The others that want to ask, and when their next turn may begin.
    turns: BTreeMap<Voice, u64>,
    /// Whether any turn was over before this connection was.
    had_turns: bool,
    /// How often the host has said that it waits for the home, to all of them together, because it
    /// counts their questions together as well.
    waits: u32,
    /// Those that got a yes over this connection.
    admitted: BTreeSet<Voice>,
    /// Of these, those whose store has ended since then, or was not running. When it opens, it does not
    /// know what the host has said, and asks again. Without a turn for that, it would never hear a no.
    outdated: BTreeSet<Voice>,
    /// Until when only the store that asks may speak, because this side has called a host. The host may
    /// have removed this device from another space, and then it takes it for a stranger, who may say
    /// only one thing. `None` once the host has answered, or has shown that it knows this device.
    quiet: Option<u64>,
    /// When a message was sent or received.
    last_use: u64,
}

#[derive(Debug, Clone, Copy)]
enum LinkState {
    Dialing { until: u64 },
    Open { since: u64 },
}

#[derive(Debug, Clone, Copy)]
struct Stranger {
    until: u64,
    /// It has used its only message.
    spoke: bool,
}

#[derive(Debug)]
struct Incoming {
    link: LinkId,
    peer: ConnectionKey,
    cost: usize,
    progress: Progress,
}

#[derive(Debug)]
enum Progress {
    Waiting,
    Reading { until: u64 },
    Held(Vec<Target>),
}

#[derive(Debug, Clone, Copy)]
struct Target {
    database: DatabaseId,
    cause: Cause,
    delivered: bool,
}

/// All connections of a computer.
#[derive(Debug)]
pub struct Links {
    rules: Rules,
    own: ConnectionKey,
    now: u64,
    /// For the random part of pauses. Nobody has to be unable to guess it.
    random: u64,
    last_id: u64,
    databases: BTreeMap<DatabaseId, Database>,
    peers: BTreeMap<ConnectionKey, Peer>,
    links: BTreeMap<LinkId, Link>,
    /// At most one for each key.
    open: BTreeMap<ConnectionKey, LinkId>,
    messages: BTreeMap<MessageId, Incoming>,
    /// Messages without room, oldest first.
    queue: VecDeque<MessageId>,
    used: BTreeMap<ConnectionKey, usize>,
    used_by_all: usize,
    /// When a stranger has asked to join, in the last minute.
    requests: VecDeque<u64>,
    /// Whether to save energy.
    saves: bool,
}

type Actions = Vec<Action>;

impl Links {
    /// `seed` should be different on each computer and at each start.
    pub fn new(rules: Rules, own: ConnectionKey, seed: u64) -> Self {
        Self {
            rules,
            own,
            now: 0,
            random: seed,
            last_id: 0,
            databases: BTreeMap::new(),
            peers: BTreeMap::new(),
            links: BTreeMap::new(),
            open: BTreeMap::new(),
            messages: BTreeMap::new(),
            queue: VecDeque::new(),
            used: BTreeMap::new(),
            used_by_all: 0,
            requests: VecDeque::new(),
            saves: false,
        }
    }

    // What stores and the broker say.

    /// The store is open. What it says about its spaces follows, unless nothing has changed.
    pub fn opened(&mut self, database: DatabaseId, now: u64) -> Actions {
        let (now, mut out) = self.begin(now);
        let entry = self.databases.entry(database).or_insert_with(Database::new);
        entry.store = Store::Running { since: now };
        entry.haves.clear();
        entry.owed = None;
        for link in self.open_links() {
            let state = self.links.get_mut(&link).expect("it is open");
            let is_its = |voice: &Voice| voice.database == database;
            for voice in state.outdated.extract_if(.., is_its) {
                state.admitted.remove(&voice);
                state.turns.remove(&voice);
            }
            self.tell_stores(link, &mut out);
        }
        for (&message, incoming) in &mut self.messages {
            let Progress::Held(targets) = &mut incoming.progress else {
                continue;
            };
            for target in targets {
                if target.database == database && !target.delivered {
                    target.delivered = true;
                    out.push(Action::Deliver { message, database });
                }
            }
        }
        self.finish(now, out)
    }

    /// The store has ended, or could not be started.
    pub fn ended(&mut self, database: DatabaseId, ending: Ending, now: u64) -> Actions {
        let (now, mut out) = self.begin(now);
        let Some(entry) = self.databases.get_mut(&database) else {
            return out;
        };
        let before = std::mem::replace(&mut entry.store, Store::Asleep);
        if before == Store::Asleep {
            return out;
        }
        let crashed = ending == Ending::Crashed;
        match ending {
            Ending::InOrder {
                mut haves,
                heard_of,
            } => {
                // These still have to be greeted, and the store cannot do it anymore.
                for link in self.links.values_mut() {
                    let missed = link.reached.iter().filter(|voice| {
                        voice.database == database && !heard_of.contains(&voice.device)
                    });
                    link.unheard.extend(missed);
                }
                haves.retain(|space, have| {
                    entry.spaces.contains_key(space) && matches!(have.message, Message::Have(_))
                });
                entry.haves = haves;
                entry.crashes = 0;
                entry.pause_until = 0;
            }
            Ending::Crashed => {
                let healthy = matches!(before, Store::Running { since }
                    if now - since >= self.rules.healthy_ms);
                entry.crashes = if healthy { 1 } else { entry.crashes + 1 };
                let crashes = entry.crashes;
                let pause = self.pause(self.rules.start_ms, crashes);
                self.database(database).pause_until = now + pause;
            }
        }
        for link in self.links.values_mut() {
            link.reached.retain(|voice| voice.database != database);
            let admitted = link.admitted.iter();
            for voice in admitted.filter(|voice| voice.database == database) {
                link.outdated.insert(*voice);
                link.turns.insert(*voice, now);
            }
            // If it has ended in order, the answer can still come, and starts it again.
            if crashed
                && let Some((voice, _)) = link.asks.filter(|(voice, _)| voice.database == database)
            {
                link.asks = None;
                link.turns.insert(voice, now);
            }
        }
        self.forget_requests(database, &mut out);
        self.hold_again(database, crashed, now, &mut out);
        if !crashed {
            self.speak_for(database, now, &mut out);
        }
        // It may have lost what somebody has sent, and nobody knows what it has.
        if crashed && let Some(voice) = self.connected_voice(database) {
            let _ = self.want(database, Cause::Device(voice.device), now, &mut out);
        }
        self.finish(now, out)
    }

    /// The store says who belongs to a space, and again after each change.
    pub fn set_space(
        &mut self,
        database: DatabaseId,
        number: u64,
        space: Space,
        now: u64,
    ) -> Actions {
        let (now, mut out) = self.begin(now);
        let entry = self.databases.entry(database).or_insert_with(Database::new);
        // Somebody who is removed while connected still has to hear of it.
        for removed in &space.removed {
            let voice = Voice {
                database,
                space: number,
                device: removed.device,
            };
            for &link in self.open.values() {
                let is_guest = self.links[&link].guests.contains(&voice);
                let listed = self.peers.get(&self.links[&link].peer);
                if is_guest || listed.is_some_and(|peer| peer.listed.contains(&voice)) {
                    out.push(Action::Send {
                        link,
                        about: (database, number),
                        message: Arc::clone(&removed.notice),
                    });
                }
            }
        }
        entry.spaces.insert(number, space);
        self.list_again(now, &mut out);
        self.finish(now, out)
    }

    /// The database has no longer such a space.
    pub fn remove_space(&mut self, database: DatabaseId, number: u64, now: u64) -> Actions {
        let (now, mut out) = self.begin(now);
        if let Some(entry) = self.databases.get_mut(&database) {
            entry.spaces.remove(&number);
            entry.haves.remove(&number);
        }
        self.list_again(now, &mut out);
        self.finish(now, out)
    }

    /// The database has these spaces and no others. It says so when its store opens, because one that
    /// has crashed may not have said which are gone.
    pub fn keep_spaces(&mut self, database: DatabaseId, all: &BTreeSet<u64>, now: u64) -> Actions {
        let (now, mut out) = self.begin(now);
        if let Some(entry) = self.databases.get_mut(&database) {
            entry.spaces.retain(|number, _| all.contains(number));
            entry.haves.retain(|number, _| all.contains(number));
        }
        self.list_again(now, &mut out);
        self.finish(now, out)
    }

    /// The database was deleted.
    pub fn remove_database(&mut self, database: DatabaseId, now: u64) -> Actions {
        let (now, mut out) = self.begin(now);
        self.forget_requests(database, &mut out);
        self.let_go(|target| target.database == database, &mut out);
        self.databases.remove(&database);
        for link in self.links.values_mut() {
            link.reached.retain(|voice| voice.database != database);
        }
        self.list_again(now, &mut out);
        self.finish(now, out)
    }

    /// The store has saved the message or refused it, and does not need its bytes anymore.
    pub fn taken(&mut self, message: MessageId, database: DatabaseId, now: u64) -> Actions {
        let (now, out) = self.begin(now);
        if let Some(incoming) = self.messages.get_mut(&message)
            && let Progress::Held(targets) = &mut incoming.progress
        {
            targets.retain(|target| target.database != database);
            if targets.is_empty() {
                self.release(message);
            }
        }
        self.finish(now, out)
    }

    /// What the store says to a request to join.
    pub fn answered(&mut self, to: Voice, response: Arc<WireMessage>, now: u64) -> Actions {
        let (now, mut out) = self.begin(now);
        let asked = |link: &Link| link.asked == Some(to);
        let link = self.links.iter().find(|(_, link)| asked(link));
        let Some((&id, _)) = link else {
            return out;
        };
        let status = match &response.message {
            Message::JoinResponse(answer) => Some(answer.status),
            Message::Preview(_) => None,
            _ => return out,
        };
        // The space can be gone in the meantime.
        let entry = self.databases.get(&to.database);
        let exists = entry.is_some_and(|entry| entry.spaces.contains_key(&to.space));
        let status = if exists {
            status
        } else {
            Some(JoinStatus::Refused)
        };
        let link = self.links.get_mut(&id).expect("just found");
        link.asked = None;
        if status == Some(JoinStatus::Refused) {
            // Not the message of the store, or its size and signature could tell the reason.
            out.push(Action::Refuse(id));
        } else {
            out.push(Action::Send {
                link: id,
                about: (to.database, to.space),
                message: response,
            });
        }
        if status == Some(JoinStatus::Accepted) {
            link.guests.insert(to);
            link.stranger = None;
            self.tell_stores(id, &mut out);
        } else if link.stranger.is_some() {
            self.close(id, now, &mut out);
        }
        self.finish(now, out)
    }

    /// Whether to save energy: then connections that nobody needs rest.
    pub fn set_saving(&mut self, saves: bool, now: u64) -> Actions {
        let (now, out) = self.begin(now);
        if self.saves && !saves {
            for peer in self.peers.values_mut().filter(|peer| peer.rests) {
                peer.forget_failures(now);
            }
        }
        self.saves = saves;
        self.finish(now, out)
    }

    /// A message of a store goes out here.
    pub fn sent(&mut self, link: LinkId, now: u64) {
        self.now = self.now.max(now);
        if let Some(link) = self.links.get_mut(&link) {
            link.last_use = self.now;
        }
    }

    /// It was a message of this store to this device.
    pub fn said(&mut self, link: LinkId, voice: Voice) {
        if let Some(link) = self.links.get_mut(&link) {
            link.unheard.remove(&voice);
        }
    }

    // What the network says.

    /// This computer has another address, or was asleep.
    pub fn network_changed(&mut self, now: u64) -> Actions {
        let (now, out) = self.begin(now);
        for peer in self.peers.values_mut() {
            // It was in another network.
            peer.announced = None;
            peer.forget_failures(now);
        }
        self.finish(now, out)
    }

    /// Somebody is in the same local network. Everybody can say so, in the name of anybody.
    pub fn announced(
        &mut self,
        key: ConnectionKey,
        mut addresses: Vec<Address>,
        now: u64,
    ) -> Actions {
        let (now, out) = self.begin(now);
        if let Some(peer) = self.peers.get_mut(&key) {
            addresses.truncate(MAX_ADDRESSES);
            let is_new = peer.announced.as_ref().is_none_or(|(known, last)| {
                *known != addresses || last + self.rules.lost_ms <= now
            });
            peer.announced = Some((addresses, now));
            if is_new {
                peer.refresh(&self.rules, now);
            }
        }
        self.finish(now, out)
    }

    /// An attempt has succeeded: whoever answers has the right key.
    pub fn connected(&mut self, link: LinkId, now: u64) -> Actions {
        let (now, mut out) = self.begin(now);
        let state = self.links.get(&link).map(|link| link.state);
        if let Some(LinkState::Dialing { .. }) = state {
            self.open(link, now, &mut out);
        } else {
            // It was given up in the meantime.
            out.push(Action::Close(link));
        }
        self.finish(now, out)
    }

    /// Somebody has connected and has proven to have this key.
    pub fn accepted(&mut self, key: ConnectionKey, now: u64) -> (LinkId, Actions) {
        let (now, mut out) = self.begin(now);
        let id = LinkId(self.new_id());
        if key == self.own {
            out.push(Action::Close(id));
        } else {
            self.links.insert(id, Link::new(key, false, now));
            self.open(id, now, &mut out);
        }
        (id, self.finish(now, out))
    }

    /// A connection has ended, or an attempt has failed.
    pub fn closed(&mut self, link: LinkId, now: u64) -> Actions {
        let (now, mut out) = self.begin(now);
        if self.links.contains_key(&link) {
            self.end(link, now, &mut out);
        }
        self.finish(now, out)
    }

    /// The other side has ended a connection to save energy, and begins it again by itself. This one
    /// tries it only if nothing comes.
    pub fn rested(&mut self, link: LinkId, now: u64) -> Actions {
        let (now, mut out) = self.begin(now);
        if let Some(key) = self.links.get(&link).map(|link| link.peer) {
            self.end(link, now, &mut out);
            let later = now + self.rules.rest_ms + self.rules.rest_ms / 4;
            if let Some(peer) = self.peers.get_mut(&key)
                && peer.hosts.is_empty()
            {
                (peer.failures, peer.next, peer.rests) = (0, later, true);
            }
        }
        self.finish(now, out)
    }

    /// The other side says no to a request to join. Only one can be on its way.
    pub fn refused(&mut self, id: LinkId, now: u64) -> Actions {
        let (now, mut out) = self.begin(now);
        let again = now + self.rules.ask_again_ms;
        if let Some(link) = self.links.get_mut(&id)
            && let Some((voice, _)) = link.asks.take()
        {
            link.turns.insert(voice, again);
            link.turn_is_over(&mut self.peers, voice, now);
            // A host that knows this device already refuses it too, because it needs no invitation.
            // Then the store has to be able to say something else. All others do not listen to it.
            let database = self.databases.get(&voice.database);
            let space = database.and_then(|database| database.spaces.get(&voice.space));
            if space.is_some_and(|space| space.has_joined) {
                link.admitted.insert(voice);
                // Nobody hears this now, so the store asks again when it runs.
                if database.is_none_or(|database| !database.is_running()) {
                    link.outdated.insert(voice);
                }
            }
            out.push(Action::Refused(voice));
            self.tell_stores(id, &mut out);
            self.end_quiet(id, now, &mut out);
        }
        self.finish(now, out)
    }

    /// Somebody wants to send a message with so many bytes. No memory may be reserved for it before
    /// [`Action::Read`]. `None` if nobody wants it.
    pub fn offered(&mut self, id: LinkId, bytes: u64, now: u64) -> (Option<MessageId>, Actions) {
        let (now, mut out) = self.begin(now);
        let Some(link) = self.links.get_mut(&id) else {
            return (None, out);
        };
        let most = match &link.stranger {
            Some(Stranger { spoke: true, .. }) => 0,
            Some(_) => self.rules.stranger_bytes,
            None => self.rules.partner_bytes,
        };
        let cost = match usize::try_from(bytes) {
            Ok(bytes) if (1..=most).contains(&bytes) => bytes.max(MIN_MESSAGE_COST),
            _ => {
                self.close(id, now, &mut out);
                return (None, self.finish(now, out));
            }
        };
        if let Some(stranger) = &mut link.stranger {
            stranger.spoke = true;
        }
        link.last_use = now;
        let peer = link.peer;
        let message = MessageId(self.new_id());
        let incoming = Incoming {
            link: id,
            peer,
            cost,
            progress: Progress::Waiting,
        };
        self.messages.insert(message, incoming);
        self.queue.push_back(message);
        (Some(message), self.finish(now, out))
    }

    /// The message is complete.
    pub fn arrived(&mut self, message: MessageId, wire: &WireMessage, now: u64) -> Actions {
        let (now, mut out) = self.begin(now);
        let Some(link) = self.reading(message) else {
            return out;
        };
        let targets = if let Message::JoinRequest(request) = &wire.message {
            let from = (wire.from == request.cert.device).then_some(wire.from);
            self.on_request(link, from, request.space, now, &mut out)
        } else if self.links[&link].stranger.is_some() {
            self.close(link, now, &mut out);
            vec![]
        } else {
            // Only somebody who takes this device for a partner says something about a space.
            if wire.message.space_tag().is_some() {
                self.end_quiet(link, now, &mut out);
            }
            let targets = self.on_message(link, wire, now, &mut out);
            self.on_answer(link, &wire.message, now, &mut out);
            targets
        };
        // Unless it is gone together with its connection.
        if self.messages.contains_key(&message) {
            self.hold(message, targets, &mut out);
        }
        self.finish(now, out)
    }

    /// The message is not one.
    pub fn garbled(&mut self, message: MessageId, now: u64) -> Actions {
        let (now, mut out) = self.begin(now);
        if let Some(link) = self.reading(message) {
            self.close(link, now, &mut out);
        }
        self.finish(now, out)
    }

    // Time.

    /// Do what is due.
    pub fn tick(&mut self, now: u64) -> Actions {
        let (now, out) = self.begin(now);
        self.finish(now, out)
    }

    /// When to call [`Links::tick`] at the latest. It always has something to do then. `None` if
    /// nothing will happen by itself.
    #[must_use]
    pub fn next_due(&self) -> Option<u64> {
        let links = self.links.values().filter_map(Link::until);
        let turns = (self.open.values()).filter_map(|link| self.next_turn(&self.links[link]));
        let quiet = (self.open.values()).filter_map(|link| self.links[link].quiet);
        let rests = (self.open.values()).filter_map(|link| self.rests_at(*link));
        let notices = (self.open.values()).filter_map(|link| self.next_notice(*link));
        let messages = self.messages.values().filter_map(|m| match m.progress {
            Progress::Reading { until } => Some(until),
            _ => None,
        });
        let starts = (self.databases.values()).filter_map(|database| database.owed);
        let has_slot = self.free_slots() > 0;
        let dials = (self.peers.iter())
            .filter(|(key, peer)| has_slot && self.can_dial(key, peer))
            .map(|(_, peer)| peer.next);
        (links.chain(messages))
            .chain(turns)
            .chain(quiet)
            .chain(rests)
            .chain(notices)
            .chain(starts.map(|(at, _)| at))
            .chain(dials)
            .min()
    }

    // Questions.

    /// Where to send a message of a store. `None` if the device is not connected or not in the
    /// space.
    #[must_use]
    pub fn link_to(&self, voice: Voice) -> Option<LinkId> {
        let speaks = |&&link: &&LinkId| self.speaking(link).contains(&voice);
        self.open.values().find(speaks).copied()
    }

    /// The actions as a store has to hear them. It only knows devices, so whom it has lost in one space
    /// is gone for it in all. If the device can still be reached in another one, it hears that again,
    /// or it would say nothing there until the connection or the store begins anew.
    ///
    /// The end of a turn is no loss while the device is there for somebody else. Otherwise all the
    /// others would ask it again, and it hears only one of them.
    #[must_use]
    pub fn for_stores(&self, actions: Vec<Action>) -> Vec<Action> {
        let mut told = Vec::with_capacity(actions.len());
        let mut again = BTreeMap::new();
        for action in actions {
            match action {
                Action::Lost(lost) => {
                    let whom = (lost.database, lost.device);
                    let reached = self.open.values().flat_map(|id| &self.links[id].reached);
                    let same = reached.filter(|voice| (voice.database, voice.device) == whom);
                    let (hosts, partners): (Vec<_>, Vec<_>) =
                        same.copied().partition(|voice| self.is_host(*voice));
                    let is_there = !hosts.is_empty() || !partners.is_empty();
                    if is_there && self.is_host(lost) {
                        continue;
                    }
                    // A partner stands for all spaces, and a host only for its own.
                    let all = match partners.first() {
                        Some(&partner) => vec![partner],
                        None => hosts,
                    };
                    again.insert(whom, all);
                }
                Action::Reached(voice) if !self.is_host(voice) => {
                    again.remove(&(voice.database, voice.device));
                }
                _ => {}
            }
            told.push(action);
        }
        for voice in again.into_values().flatten() {
            if !told.contains(&Action::Reached(voice)) {
                told.push(Action::Reached(voice));
            }
        }
        told
    }

    /// Whether this is the host of a space, which only one space may ask at a time.
    #[must_use]
    pub fn is_host(&self, voice: Voice) -> bool {
        let mut peers = self.peers.values();
        peers.any(|peer| peer.hosts.contains(&voice))
    }

    /// Whether a store may still need the bytes of a message that is complete.
    #[must_use]
    pub fn holds(&self, message: MessageId) -> bool {
        let incoming = self.messages.get(&message);
        incoming.is_some_and(|incoming| matches!(incoming.progress, Progress::Held(_)))
    }

    /// Whom an announcement can be about.
    #[must_use]
    pub fn known(&self) -> HashSet<ConnectionKey> {
        self.peers.keys().copied().collect()
    }

    /// Received bytes that no store has taken yet, with those that are still on their way.
    #[must_use]
    pub fn used_bytes(&self) -> usize {
        self.used_by_all
    }

    // The rest is not public.

    fn begin(&mut self, now: u64) -> (u64, Actions) {
        self.now = self.now.max(now);
        (self.now, vec![])
    }

    /// Everything that is due, or possible because of what has happened.
    fn finish(&mut self, now: u64, mut out: Actions) -> Actions {
        self.end_what_is_late(now, &mut out);
        self.take_turns(now, &mut out);
        self.remind_late(now, &mut out);
        self.rest(now, &mut out);
        self.forget_debts();
        self.start_stores(now, &mut out);
        self.dial(now, &mut out);
        self.make_room(now, &mut out);
        out
    }

    fn end_what_is_late(&mut self, now: u64, out: &mut Actions) {
        let late = |(&id, link): (&LinkId, &Link)| {
            let is_late = link.until().is_some_and(|until| until <= now);
            is_late.then_some(id)
        };
        let mut links: BTreeSet<LinkId> = self.links.iter().filter_map(late).collect();
        links.extend(self.messages.values().filter_map(|m| match m.progress {
            Progress::Reading { until } if until <= now => Some(m.link),
            _ => None,
        }));
        for link in links {
            self.close(link, now, out);
        }
    }

    /// When something happens to the turns of a connection.
    fn next_turn(&self, link: &Link) -> Option<u64> {
        if let Some((_, until)) = link.asks {
            return Some(until);
        }
        self.waiting_turns(link).map(|(at, _)| at).min()
    }

    fn waiting_turns(&self, link: &Link) -> impl Iterator<Item = (u64, Voice)> {
        let hosts = self.peers.get(&link.peer).map(|peer| &peer.hosts);
        let waits = hosts.into_iter().flatten();
        waits.filter_map(|voice| {
            // With a yes, a running store goes on by itself. One that has ended may not have everything
            // yet, for example because the host was busy with somebody else.
            if link.admitted.contains(voice) && !link.outdated.contains(voice) {
                return None;
            }
            let last = link.turns.get(voice).copied();
            match self.databases[&voice.database].store {
                Store::Running { .. } => Some((last.unwrap_or(0), *voice)),
                Store::Starting => None,
                // Starting it only to ask again is not worth it as often.
                Store::Asleep => {
                    let soon = self.rules.soon_again(link.waits);
                    let pause = soon.unwrap_or(self.rules.longest_host_pause_ms);
                    Some((last.map_or(0, |at| at + pause), *voice))
                }
            }
        })
    }

    fn take_turns(&mut self, now: u64, out: &mut Actions) {
        for id in self.open_links() {
            let is_late = self.links[&id].quiet.is_some_and(|until| until <= now);
            let is_due = self.next_turn(&self.links[&id]).is_some_and(|at| at <= now);
            if !is_due {
                if is_late {
                    self.end_quiet(id, now, out);
                }
                continue;
            }
            let again = now + self.rules.ask_again_ms;
            let until = now + self.rules.answer_ms + self.rules.silent_ms;
            let link = self.links.get_mut(&id).expect("it is open");
            if let Some((late, _)) = link.asks.take() {
                link.turns.insert(late, again);
                link.turn_is_over(&mut self.peers, late, now);
            }
            link.quiet = link.quiet.filter(|_| !is_late);
            let turns = (self.peers.get(&self.links[&id].peer)).map(|peer| &peer.had_turn);
            let last = |voice| turns.and_then(|turns| turns.get(&voice)).copied();
            let due = self.waiting_turns(&self.links[&id]);
            let due = due.filter(|(at, _)| *at <= now);
            let due: BTreeSet<_> = due.map(|(at, voice)| (at, last(voice), voice)).collect();
            for (_, _, voice) in due {
                let is_running = self.databases[&voice.database].is_running();
                let link = self.links.get_mut(&id).expect("it is open");
                if is_running {
                    link.asks = Some((voice, until));
                    link.quiet = link.quiet.map(|_| until);
                    // Also if it knows the connection already, because it asks again.
                    link.reached.remove(&voice);
                    break;
                }
                // It gets its turn when it runs.
                link.turns.insert(voice, now);
                let _ = self.want(voice.database, Cause::Device(voice.device), now, out);
            }
            self.tell_stores(id, out);
            if is_late {
                self.greet_partners(id, now, out);
            }
        }
    }

    /// The turn of a store ends with an answer.
    fn on_answer(&mut self, id: LinkId, message: &Message, now: u64, out: &mut Actions) {
        let (space, status) = match message {
            Message::JoinResponse(response) => (response.space, Some(response.status)),
            Message::Preview(preview) => (preview.space, None),
            _ => return,
        };
        let link = self.links.get_mut(&id).expect("it has said something");
        let Some((voice, _)) = link.asks.filter(|(voice, _)| voice.space == space) else {
            return;
        };
        link.asks = None;
        link.turn_is_over(&mut self.peers, voice, now);
        let mut pause = self.rules.ask_again_ms;
        if status == Some(JoinStatus::WaitingForHome) {
            link.waits += 1;
            pause = self.rules.soon_again(link.waits).unwrap_or(pause);
        }
        if status == Some(JoinStatus::Accepted) {
            link.admitted.insert(voice);
            link.outdated.remove(&voice);
        } else {
            link.turns.insert(voice, now + pause);
        }
        self.tell_stores(id, out);
        self.end_quiet(id, now, out);
    }

    /// When a connection can rest. `None` if somebody needs it.
    fn rests_at(&self, id: LinkId) -> Option<u64> {
        let link = &self.links[&id];
        let peer = self.peers.get(&link.peer)?;
        let is_needed = !self.saves
            || !peer.hosts.is_empty()
            || !link.guests.is_empty()
            || link.asked.is_some()
            || self.messages.values().any(|incoming| incoming.link == id);
        (!is_needed).then(|| link.last_use + self.rules.idle_ms)
    }

    fn rest(&mut self, now: u64, out: &mut Actions) {
        for id in self.open_links() {
            if self.rests_at(id).is_none_or(|at| at > now) {
                continue;
            }
            let key = self.links[&id].peer;
            out.push(Action::Rest(id));
            self.end(id, now, out);
            let peer = self.peers.get_mut(&key).expect("only partners rest");
            peer.failures = 0;
            peer.next = now + self.rules.rest_ms;
            peer.rests = true;
        }
    }

    fn start_stores(&mut self, now: u64, out: &mut Actions) {
        let due = |(&id, database): (&DatabaseId, &Database)| {
            let (at, cause) = database.owed?;
            (at <= now).then_some((id, cause))
        };
        let due: Vec<_> = self.databases.iter().filter_map(due).collect();
        for (database, cause) in due {
            self.database(database).owed = None;
            let _ = self.want(database, cause, now, out);
        }
    }

    /// Those with the latest contact first. The others get their turn when an attempt has failed.
    fn dial(&mut self, now: u64, out: &mut Actions) {
        let free = self.free_slots();
        if free == 0 {
            return;
        }
        let mut due: Vec<_> = (self.peers.iter())
            .filter(|(key, peer)| peer.next <= now && self.can_dial(key, peer))
            .map(|(&key, peer)| (std::cmp::Reverse(peer.last_contact), key))
            .collect();
        due.sort_unstable();
        for (_, to) in due.into_iter().take(free) {
            let link = LinkId(self.new_id());
            let until = now + self.rules.dial_ms;
            self.links.insert(link, Link::new(to, true, until));
            let peer = self.peers.get_mut(&to).expect("only listed ones are due");
            peer.dial = Some(link);
            // From here on, it is like all others. Attempts that fail have their pauses.
            peer.rests = false;
            let addresses = peer.dial_addresses();
            out.push(Action::Dial {
                link,
                to,
                addresses,
            });
        }
    }

    /// Give room to messages in their order. One that does not fit holds up all behind it, or small
    /// ones could always overtake it. But if only the room of its partner is full, it holds up only
    /// those of the same partner.
    fn make_room(&mut self, now: u64, out: &mut Actions) {
        let mut full = BTreeSet::new();
        let mut at = 0;
        while let Some(&message) = self.queue.get(at) {
            let incoming = self.messages.get_mut(&message).expect("it is in the queue");
            let used = self.used.entry(incoming.peer).or_default();
            let fits = *used + incoming.cost <= self.rules.partner_bytes.max(incoming.cost);
            if full.contains(&incoming.peer) || !fits {
                full.insert(incoming.peer);
                at += 1;
                continue;
            }
            if self.used_by_all + incoming.cost > self.rules.all_bytes {
                break;
            }
            *used += incoming.cost;
            self.used_by_all += incoming.cost;
            let until = now + self.rules.message_ms;
            incoming.progress = Progress::Reading { until };
            self.queue.remove(at);
            out.push(Action::Read(message));
        }
        self.used.retain(|_, used| *used > 0);
    }

    fn new_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    fn database(&mut self, id: DatabaseId) -> &mut Database {
        self.databases.get_mut(&id).expect("only known ones")
    }

    /// With its random part, so that not everybody comes at the same time.
    fn pause(&mut self, first_ms: u64, failures: u32) -> u64 {
        let pause = self.rules.pause_after(first_ms, failures);
        // SplitMix64.
        self.random = self.random.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.random;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        pause + (z ^ (z >> 31)) % (pause / 4 + 1)
    }

    fn open_links(&self) -> Vec<LinkId> {
        self.open.values().copied().collect()
    }

    /// Connections to partners. Strangers and guests have places of their own.
    fn connected_peers(&self) -> usize {
        let listed = |key: &&ConnectionKey| self.peers.contains_key(key);
        self.open.keys().filter(listed).count()
    }

    fn free_slots(&self) -> usize {
        let attempts = (self.peers.iter())
            .filter(|(key, peer)| peer.dial.is_some() && !self.open.contains_key(key))
            .count();
        (self.rules.connections).saturating_sub(self.connected_peers() + attempts)
    }

    /// Whether only the pause is missing.
    fn can_dial(&self, key: &ConnectionKey, peer: &Peer) -> bool {
        peer.dial.is_none() && !self.open.contains_key(key) && peer.has_address()
    }

    fn voices(&self, link: LinkId) -> BTreeSet<Voice> {
        let link = &self.links[&link];
        let mut voices = link.guests.clone();
        if let Some(peer) = self.peers.get(&link.peer) {
            voices.extend(&peer.listed);
            // The store must say nothing else before it has asked.
            voices.retain(|voice| !peer.hosts.contains(voice));
            let hears = |voice: &&Voice| {
                link.admitted.contains(voice) || link.asks.is_some_and(|(asks, _)| asks == **voice)
            };
            voices.extend(peer.hosts.iter().filter(hears));
        }
        voices
    }

    /// The same without those that have to be quiet. They hear everything.
    fn speaking(&self, link: LinkId) -> BTreeSet<Voice> {
        let mut voices = self.voices(link);
        let link = &self.links[&link];
        if link.quiet.is_some()
            && let Some(peer) = self.peers.get(&link.peer)
        {
            voices.retain(|voice| !peer.listed.contains(voice));
        }
        voices
    }

    /// Everybody for whom a store should run, also if it has to wait for its turn.
    fn all_voices(&self, link: LinkId) -> BTreeSet<Voice> {
        let mut voices = self.voices(link);
        if let Some(peer) = self.peers.get(&self.links[&link].peer) {
            voices.extend(&peer.hosts);
        }
        voices
    }

    fn connected_voice(&self, database: DatabaseId) -> Option<Voice> {
        let voices = |&link| self.all_voices(link);
        (self.open.values().flat_map(voices)).find(|voice| voice.database == database)
    }

    // Connections.

    fn open(&mut self, id: LinkId, now: u64, out: &mut Actions) {
        let (key, dialed) = (self.links[&id].peer, self.links[&id].dialed);
        if dialed && let Some(peer) = self.peers.get_mut(&key) {
            peer.dial = None;
        }
        if let Some(peer) = self.peers.get_mut(&key) {
            peer.rests = false;
        }
        let mut replaced = BTreeSet::new();
        if let Some(&old) = self.open.get(&key) {
            // Nobody dials while it is connected. So if they did not begin at the same time, the
            // other side has already lost the old one. The same if it comes a second time: then it
            // may have crashed directly after it had connected.
            let other = self.links.get_mut(&old).expect("it is open");
            let is_first = !std::mem::replace(&mut other.is_doubled, true);
            let together = matches!(other.state, LinkState::Open { since }
                if now - since <= self.rules.together_ms);
            let by_smaller = dialed == (self.own < key);
            if together && is_first && other.dialed != dialed && !by_smaller {
                self.links.remove(&id);
                out.push(Action::Close(id));
                return;
            }
            replaced = self.remove_link(old).reached;
            out.push(Action::Close(old));
        } else if self.peers.contains_key(&key) && self.connected_peers() >= self.rules.connections
        {
            self.close(id, now, out);
            return;
        }
        let link = self.links.get_mut(&id).expect("it is about this one");
        link.state = LinkState::Open { since: now };
        link.last_use = now;
        self.open.insert(key, id);

        // Whoever is asked as the host of another space may not know this device, and then it accepts
        // nothing but the request. If it still takes itself for a member, it says something first, and
        // hears of the removal then.
        let is_host = dialed && self.peers.get(&key).is_some_and(|p| !p.hosts.is_empty());
        if is_host {
            let until = now + self.rules.answer_ms + self.rules.silent_ms;
            self.links.get_mut(&id).expect("still open").quiet = Some(until);
        }
        for (&database, entry) in self.databases.iter().filter(|_| !is_host) {
            for (&space, content) in &entry.spaces {
                let removed = content.removed.iter();
                for removed in removed.filter(|removed| removed.connection == Some(key)) {
                    out.push(Action::Send {
                        link: id,
                        about: (database, space),
                        message: Arc::clone(&removed.notice),
                    });
                }
            }
        }
        if let Some(peer) = self.peers.get_mut(&key) {
            peer.last_contact = Some(now);
            // The attempt of this side would only be closed.
            if key < self.own
                && let Some(attempt) = peer.dial.take()
            {
                self.links.remove(&attempt);
                out.push(Action::Close(attempt));
            }
        } else {
            let strangers = (self.open.keys())
                .filter(|key| !self.peers.contains_key(key))
                .count();
            if !self.is_invited(now) || strangers > self.rules.strangers {
                self.close(id, now, out);
            } else {
                let until = now + self.rules.silent_ms;
                self.links.get_mut(&id).expect("still open").stranger = Some(Stranger {
                    until,
                    spoke: false,
                });
            }
        }
        if self.links.contains_key(&id) {
            self.tell_stores(id, out);
            let voices = if is_host {
                self.peers[&key].hosts.clone()
            } else {
                self.all_voices(id)
            };
            self.greet(id, voices, now, out);
        }
        for voice in replaced {
            if !(self.links.get(&id)).is_some_and(|link| link.reached.contains(&voice)) {
                out.push(Action::Lost(voice));
            }
        }
    }

    /// Speak for the stores that sleep, and start those that nobody can speak for.
    fn greet(&mut self, id: LinkId, voices: BTreeSet<Voice>, now: u64, out: &mut Actions) {
        let mut said = BTreeSet::new();
        for voice in voices {
            let database = &self.databases[&voice.database];
            if database.store != Store::Asleep {
                continue;
            }
            let is_host = !self.voices(id).contains(&voice);
            if let Some(have) = database.haves.get(&voice.space).filter(|_| !is_host) {
                if said.insert((voice.database, voice.space)) {
                    out.push(Action::Send {
                        link: id,
                        about: (voice.database, voice.space),
                        message: Arc::clone(have),
                    });
                }
            } else {
                let _ = self.want(voice.database, Cause::Device(voice.device), now, out);
            }
        }
    }

    /// From now on, everybody may speak to the host.
    fn end_quiet(&mut self, id: LinkId, now: u64, out: &mut Actions) {
        let Some(link) = self.links.get_mut(&id) else {
            return;
        };
        if link.quiet.take().is_some() {
            self.tell_stores(id, out);
            self.greet_partners(id, now, out);
        }
    }

    fn greet_partners(&mut self, id: LinkId, now: u64, out: &mut Actions) {
        let peer = self.peers.get(&self.links[&id].peer);
        let listed = peer.map(|peer| peer.listed.clone()).unwrap_or_default();
        self.greet(id, listed, now, out);
    }

    /// Tell the running stores what they do not know about a connection.
    fn tell_stores(&mut self, id: LinkId, out: &mut Actions) {
        let mut voices = self.speaking(id);
        voices.retain(|voice| self.databases[&voice.database].is_running());
        let link = self.links.get_mut(&id).expect("it is open");
        let reached = std::mem::replace(&mut link.reached, voices.clone());
        out.extend(reached.difference(&voices).copied().map(Action::Lost));
        out.extend(voices.difference(&reached).copied().map(Action::Reached));
    }

    fn close(&mut self, id: LinkId, now: u64, out: &mut Actions) {
        out.push(Action::Close(id));
        self.end(id, now, out);
    }

    /// The connection or attempt is gone, and its peer gets a pause.
    fn end(&mut self, id: LinkId, now: u64, out: &mut Actions) {
        let link = self.remove_link(id);
        out.extend(link.reached.into_iter().map(Action::Lost));
        // A host that ends the connection after an answer has not heard the next question anymore. But
        // if it never answers the first one, the others come first next time.
        if let Some((voice, _)) = link.asks.filter(|_| !link.had_turns)
            && let Some(peer) = self.peers.get_mut(&link.peer)
        {
            peer.had_turn.insert(voice, now);
        }
        if self.peers.contains_key(&link.peer) && !self.open.contains_key(&link.peer) {
            let healthy = matches!(link.state, LinkState::Open { since }
                if now - since >= self.rules.healthy_ms);
            let failures = if healthy {
                1
            } else {
                self.peers[&link.peer].failures.saturating_add(1)
            };
            let mut pause = self.pause(self.rules.pause_ms, failures);
            let earliest = now + self.rules.pause_ms;
            let peer = self.peers.get_mut(&link.peer).expect("just seen");
            if !peer.hosts.is_empty() {
                pause = pause.min(self.rules.longest_host_pause_ms);
            }
            peer.failures = failures;
            peer.next = now + pause;
            peer.earliest = earliest;
            if matches!(link.state, LinkState::Open { .. }) {
                peer.last_contact = Some(now);
            }
        }
    }

    /// Nobody has to know that it is gone.
    fn remove_link(&mut self, id: LinkId) -> Link {
        let link = self.links.remove(&id).expect("each one ends once");
        if self.open.get(&link.peer) == Some(&id) {
            self.open.remove(&link.peer);
        }
        if let Some(peer) = self.peers.get_mut(&link.peer)
            && peer.dial == Some(id)
        {
            peer.dial = None;
        }
        // What is complete can still be used.
        let unfinished = |(&message, incoming): (&MessageId, &Incoming)| {
            let held = matches!(incoming.progress, Progress::Held(_));
            (incoming.link == id && !held).then_some(message)
        };
        let unfinished: Vec<_> = self.messages.iter().filter_map(unfinished).collect();
        for message in unfinished {
            self.release(message);
        }
        link
    }

    /// Nobody waits for these stores anymore. With the next contact, what they have is compared.
    fn forget_debts(&mut self) {
        let owed = |(&id, database): (&DatabaseId, &Database)| database.owed.map(|_| id);
        let owed: Vec<_> = self.databases.iter().filter_map(owed).collect();
        for database in owed {
            let is_for = |target: &Target| target.database == database;
            let mut messages = self.messages.values();
            let holds = messages.any(|incoming| incoming.targets().iter().any(is_for));
            if !holds && self.connected_voice(database).is_none() {
                self.database(database).owed = None;
            }
        }
    }

    /// The spaces have changed: who is a partner, and where.
    fn list_again(&mut self, now: u64, out: &mut Actions) {
        let mut listed: BTreeMap<ConnectionKey, Vec<(&Partner, Voice)>> = BTreeMap::new();
        for (&database, entry) in &self.databases {
            for (&space, content) in &entry.spaces {
                for partner in content.partners.iter().chain(&content.host) {
                    // Not another database on this computer.
                    if partner.connection != self.own {
                        let voice = Voice {
                            database,
                            space,
                            device: partner.device,
                        };
                        let all = listed.entry(partner.connection).or_default();
                        all.push((partner, voice));
                    }
                }
            }
        }
        let mut attempts = Vec::new();
        self.peers.retain(|key, peer| {
            let stays = listed.contains_key(key);
            attempts.extend(peer.dial.filter(|_| !stays));
            stays
        });
        for (key, mut all) in listed {
            // The newest contact first, since the numbers are times. Then one address of each in
            // turn, so that nobody can push out those of the others.
            all.sort_by_key(|(partner, _)| std::cmp::Reverse(partner.number));
            let nth = |n| all.iter().filter_map(move |(p, _)| p.addresses.get(n));
            let mut addresses: Vec<Address> = Vec::new();
            for address in (0..MAX_ADDRESSES).flat_map(nth) {
                if !addresses.contains(address) && addresses.len() < MAX_DIAL_ADDRESSES {
                    addresses.push(*address);
                }
            }
            let peer = self.peers.entry(key).or_default();
            let is_new = addresses.iter().any(|a| !peer.addresses.contains(a));
            let is_host = |voice: &Voice| {
                let space = &self.databases[&voice.database].spaces[&voice.space];
                let host = space.host.as_ref();
                host.is_some_and(|host| host.device == voice.device && host.connection == key)
            };
            peer.listed = all.into_iter().map(|(_, voice)| voice).collect();
            peer.hosts = peer.listed.iter().copied().filter(is_host).collect();
            peer.listed.retain(|voice| !peer.hosts.contains(voice));
            peer.had_turn.retain(|voice, _| peer.hosts.contains(voice));
            peer.addresses = addresses;
            if is_new {
                peer.refresh(&self.rules, now);
            }
        }
        for attempt in attempts {
            self.links.remove(&attempt);
            out.push(Action::Close(attempt));
        }
        for id in self.open_links() {
            self.check_link(id, now, out);
        }
    }

    /// After a change of the spaces: is anybody left who can speak here?
    fn check_link(&mut self, id: LinkId, now: u64, out: &mut Actions) {
        let link = self.links.get_mut(&id).expect("it is open");
        let hosts = self.peers.get(&link.peer).map(|peer| &peer.hosts);
        let is_host = |voice: &Voice| hosts.is_some_and(|hosts| hosts.contains(voice));
        link.asks = link.asks.filter(|(voice, _)| is_host(voice));
        link.turns.retain(|voice, _| is_host(voice));
        link.admitted.retain(is_host);
        let hosts_nobody = hosts.is_none_or(BTreeSet::is_empty);
        let had_own_place = link.stranger.is_some() || !link.guests.is_empty();
        let listed = self.peers.get(&link.peer).map(|peer| &peer.listed);
        link.guests.retain(|guest| {
            let database = self.databases.get(&guest.database);
            let space = database.and_then(|database| database.spaces.get(&guest.space));
            let is_removed = |space: &Space| space.removed.iter().any(|r| r.device == guest.device);
            // Once it is listed, only the list counts.
            space.is_some_and(|space| !is_removed(space))
                && !listed.is_some_and(|listed| listed.contains(guest))
        });
        let is_listed = listed.is_some();
        if is_listed {
            link.stranger = None;
        }
        let expected = is_listed || link.stranger.is_some() || !link.guests.is_empty();
        let too_many = is_listed && had_own_place;
        let too_many = too_many && self.connected_peers() > self.rules.connections;
        self.tell_stores(id, out);
        if !expected || too_many {
            self.close(id, now, out);
        } else if hosts_nobody {
            self.end_quiet(id, now, out);
        }
    }

    // Strangers.

    fn is_invited(&self, now: u64) -> bool {
        let spaces = self.databases.values().flat_map(|d| d.spaces.values());
        spaces
            .filter_map(|space| space.invited_until)
            .any(|until| until > now)
    }

    /// `from` is `None` if the request is not of its sender. Returns who gets the message.
    ///
    /// The answer must not depend on what is wrong with a request.
    fn on_request(
        &mut self,
        id: LinkId,
        from: Option<DeviceKey>,
        space: u64,
        now: u64,
        out: &mut Actions,
    ) -> Vec<Target> {
        let invited = self.is_invited(now);
        let link = self.links.get_mut(&id).expect("it is open");
        let is_stranger = link.stranger.is_some();
        let requests = if is_stranger {
            &mut self.requests
        } else {
            &mut link.requests
        };
        while requests.front().is_some_and(|&at| at + MINUTE_MS <= now) {
            requests.pop_front();
        }
        let too_many = requests.len() >= self.rules.requests_per_minute;
        // One after the other.
        if !invited || too_many || link.asked.is_some() {
            if is_stranger {
                self.close(id, now, out);
            } else if !invited {
                out.push(Action::Refuse(id));
            }
            return vec![];
        }
        requests.push_back(now);

        let is_open = |(_, database): &(&DatabaseId, &Database)| {
            let space = database.spaces.get(&space);
            (space.and_then(|space| space.invited_until)).is_some_and(|until| until > now)
        };
        let database = self.databases.iter().find(is_open).map(|(&id, _)| id);
        let (Some(database), Some(device)) = (database, from) else {
            out.push(Action::Refuse(id));
            if is_stranger {
                self.close(id, now, out);
            }
            return vec![];
        };
        if self.want(database, Cause::Join, now, out) == Wake::Later {
            if is_stranger {
                self.close(id, now, out);
            }
            return vec![];
        }
        let link = self.links.get_mut(&id).expect("still open");
        link.asked = Some(Voice {
            database,
            space,
            device,
        });
        if let Some(stranger) = &mut link.stranger {
            stranger.until = now + self.rules.answer_ms;
        }
        vec![Target {
            database,
            cause: Cause::Join,
            delivered: false,
        }]
    }

    /// The store will not answer them anymore.
    fn forget_requests(&mut self, database: DatabaseId, out: &mut Actions) {
        let is_join = |t: &Target| t.database == database && t.cause == Cause::Join;
        self.let_go(is_join, out);
        let mut strangers = Vec::new();
        for (&id, link) in &mut self.links {
            if link.asked.is_some_and(|voice| voice.database == database) {
                link.asked = None;
                strangers.extend(link.stranger.map(|_| id));
            }
        }
        for id in strangers {
            self.close(id, self.now, out);
        }
    }

    // Messages.

    /// The connection of a message that is being read.
    fn reading(&self, message: MessageId) -> Option<LinkId> {
        let incoming = self.messages.get(&message)?;
        matches!(incoming.progress, Progress::Reading { .. }).then_some(incoming.link)
    }

    /// Who gets the message of a partner. Only the stores that can do something with it, and only
    /// if its author is a device that this connection speaks for.
    fn on_message(
        &mut self,
        id: LinkId,
        wire: &WireMessage,
        now: u64,
        out: &mut Actions,
    ) -> Vec<Target> {
        let mut targets: Vec<Target> = Vec::new();
        let voices = self.voices(id);
        if let Message::LeaveRequest(request) = &wire.message {
            let number = request.space;
            self.remind_removed(id, wire.from, |space, _| space == number, now, out);
        }
        if let Some(tag) = wire.message.space_tag() {
            let is_meant = |_, space: &Space| space.tags.contains(&tag);
            self.remind_removed(id, wire.from, is_meant, now, out);
            let knows = |voice: &Voice| {
                let space = &self.databases[&voice.database].spaces[&voice.space];
                space.tags.contains(&tag)
            };
            let mut own = voices.iter().filter(|voice| voice.device == wire.from);
            if !own.any(knows) {
                self.on_unknown_tag(id, wire.from, now, out);
                return vec![];
            }
        }
        for voice in voices {
            let database = &self.databases[&voice.database];
            let space = &database.spaces[&voice.space];
            let is_meant = match (&wire.message, wire.message.space_tag()) {
                (_, Some(tag)) => space.tags.contains(&tag),
                (Message::RemovedNotice(notice), _) => notice.space == voice.space,
                (Message::LeaveRequest(request), _) => request.space == voice.space,
                // Whoever has asked is waiting for it, also asleep.
                (Message::JoinResponse(JoinResponse { space, .. }), _)
                | (Message::Preview(Preview { space, .. }), _) => {
                    let asks = self.links[&id].asks.is_some_and(|(asks, _)| asks == voice);
                    *space == voice.space && (asks || database.is_running())
                }
                _ => false,
            };
            let is_news = || match database.haves.get(&voice.space).map(|have| &have.message) {
                Some(Message::Have(last)) => is_news(last, &wire.message),
                _ => true,
            };
            let known = targets.iter().any(|t| t.database == voice.database);
            if voice.device != wire.from || !is_meant || known {
                continue;
            }
            if database.store == Store::Asleep && !is_news() {
                if let Message::Have(Have { asks: true, .. }) = &wire.message
                    && let Some(last) = database.haves.get(&voice.space)
                {
                    out.push(Action::Send {
                        link: id,
                        about: (voice.database, voice.space),
                        message: Arc::clone(last),
                    });
                }
                continue;
            }
            let cause = Cause::Device(voice.device);
            if self.want(voice.database, cause, now, out) == Wake::Soon {
                targets.push(Target {
                    database: voice.database,
                    cause,
                    delivered: false,
                });
            } else {
                let link = self.links.get_mut(&id).expect("it has sent something");
                link.unheard.insert(voice);
            }
        }
        targets
    }

    /// A partner has the key of a later epoch, and does not know that this device lacks it. So the
    /// stores say again what they have. Without this, both would wait until the connection ends,
    /// which can take weeks.
    ///
    /// A host takes one question at a time and does not hear the others. So whoever wants to ask it
    /// again waits for its turn. This happens often: the host speaks about a space as soon as it has
    /// said yes, and the store may not have read that yet.
    fn on_unknown_tag(&mut self, id: LinkId, from: DeviceKey, now: u64, out: &mut Actions) {
        for voice in self.voices(id).into_iter().filter(|v| v.device == from) {
            let link = self.links.get_mut(&id).expect("it has sent something");
            link.unheard.insert(voice);
            if self.databases[&voice.database].store == Store::Asleep {
                // It says it to everybody when it opens.
                let _ = self.want(voice.database, Cause::Device(from), now, out);
                continue;
            }
            if self.links[&id].reached.contains(&voice) && self.corrects(id, voice, now) {
                if !self.is_host(voice) {
                    out.push(Action::Reached(voice));
                    continue;
                }
                let link = self.links.get_mut(&id).expect("it has sent something");
                if link.admitted.contains(&voice) {
                    link.outdated.insert(voice);
                }
            }
        }
    }

    /// Somebody who is still a partner in another space does not know that it was removed from this
    /// one. When it connected, its store may not have been open.
    fn remind_removed(
        &mut self,
        id: LinkId,
        from: DeviceKey,
        is_meant: impl Fn(u64, &Space) -> bool,
        now: u64,
        out: &mut Actions,
    ) {
        for (voice, message) in self.notices_for(from, is_meant) {
            let is_time = self.corrects(id, voice, now);
            let link = self.links.get_mut(&id).expect("it has sent something");
            if !is_time {
                link.unaware.insert(voice);
                continue;
            }
            link.unaware.remove(&voice);
            out.push(Action::Send {
                link: id,
                about: (voice.database, voice.space),
                message,
            });
        }
    }

    /// When the next notice is due that came too early before. `None` while the device is saying
    /// something, because it may hear the notice as the answer to that.
    fn next_notice(&self, id: LinkId) -> Option<u64> {
        let link = &self.links[&id];
        let is_coming = |m: &Incoming| m.link == id && !matches!(m.progress, Progress::Held(_));
        if link.unaware.is_empty() || self.messages.values().any(is_coming) {
            return None;
        }
        let last = |voice| link.corrected.get(voice).copied();
        let due = |voice| last(voice).map_or(0, |at| at + self.rules.start_ms);
        link.unaware.iter().map(due).min()
    }

    fn remind_late(&mut self, now: u64, out: &mut Actions) {
        for id in self.open_links() {
            if self.next_notice(id).is_none_or(|at| at > now) {
                continue;
            }
            // Those that are not due yet are only put back.
            let link = self.links.get_mut(&id).expect("it is open");
            for voice in std::mem::take(&mut link.unaware) {
                let is_meant = |space, _: &Space| space == voice.space;
                self.remind_removed(id, voice.device, is_meant, now, out);
            }
        }
    }

    /// The notices about this device.
    fn notices_for(
        &self,
        from: DeviceKey,
        is_meant: impl Fn(u64, &Space) -> bool,
    ) -> Vec<(Voice, Arc<WireMessage>)> {
        let mut notices = Vec::new();
        for (&database, entry) in &self.databases {
            for (&space, content) in entry.spaces.iter().filter(|(n, s)| is_meant(**n, s)) {
                let voice = Voice {
                    database,
                    space,
                    device: from,
                };
                let removed = content
                    .removed
                    .iter()
                    .find(|removed| removed.device == from);
                notices.extend(removed.map(|removed| (voice, Arc::clone(&removed.notice))));
            }
        }
        notices
    }

    /// Whether to say something to a device whose message could not be used. Not too often, because
    /// two devices could go on with it forever.
    fn corrects(&mut self, id: LinkId, voice: Voice, now: u64) -> bool {
        let start_ms = self.rules.start_ms;
        let link = self.links.get_mut(&id).expect("it has sent something");
        link.corrected.retain(|_, at| *at + start_ms > now);
        let is_new = !link.corrected.contains_key(&voice);
        if is_new {
            link.corrected.insert(voice, now);
        }
        is_new
    }

    /// The message waits for these stores.
    fn hold(&mut self, message: MessageId, mut targets: Vec<Target>, out: &mut Actions) {
        if targets.is_empty() {
            self.release(message);
            out.push(Action::Drop(message));
            return;
        }
        for target in &mut targets {
            if self.databases[&target.database].is_running() {
                target.delivered = true;
                let database = target.database;
                out.push(Action::Deliver { message, database });
            }
        }
        let incoming = self.messages.get_mut(&message).expect("it has arrived");
        incoming.progress = Progress::Held(targets);
    }

    /// The store sleeps now, and some partners do not know what it has. One of them may know more.
    ///
    /// A store that has heard of a partner and said nothing has nothing new, and stays silent.
    fn speak_for(&mut self, database: DatabaseId, now: u64, out: &mut Actions) {
        for id in self.open_links() {
            let mut voices = self.voices(id);
            // Hosts are asked in turn, and only by a store.
            if let Some(peer) = self.peers.get(&self.links[&id].peer) {
                voices.retain(|voice| !peer.hosts.contains(voice));
            }
            let link = self.links.get_mut(&id).expect("it is open");
            voices.retain(|voice| voice.database == database && link.unheard.remove(voice));
            self.greet(id, voices, now, out);
        }
    }

    /// The store has ended before it took these messages. After a crash, they are not tried again,
    /// because one of them may be the reason.
    fn hold_again(&mut self, database: DatabaseId, crashed: bool, now: u64, out: &mut Actions) {
        if crashed {
            for incoming in self.messages.values() {
                let targets = incoming.targets().iter();
                for target in targets.filter(|target| target.database == database) {
                    if let (Cause::Device(device), Some(&id)) =
                        (target.cause, self.open.get(&incoming.peer))
                    {
                        let mut voices = self.voices(id);
                        voices.retain(|v| v.database == database && v.device == device);
                        let link = self.links.get_mut(&id).expect("it is open");
                        link.unheard.extend(voices);
                    }
                }
            }
            self.let_go(|target| target.database == database, out);
            return;
        }
        let causes: BTreeSet<Cause> = (self.messages.values())
            .flat_map(|incoming| incoming.targets())
            .filter(|target| target.database == database)
            .map(|target| target.cause)
            .collect();
        for cause in causes {
            // Always soon, since it has not crashed.
            let _ = self.want(database, cause, now, out);
        }
        for incoming in self.messages.values_mut() {
            if let Progress::Held(targets) = &mut incoming.progress {
                for target in targets.iter_mut().filter(|t| t.database == database) {
                    target.delivered = false;
                }
            }
        }
    }

    /// Stores do not get what `which` names.
    fn let_go(&mut self, which: impl Fn(&Target) -> bool, out: &mut Actions) {
        let mut done = Vec::new();
        for (&message, incoming) in &mut self.messages {
            if let Progress::Held(targets) = &mut incoming.progress {
                targets.retain(|target| !which(target));
                if targets.is_empty() {
                    done.push(message);
                }
            }
        }
        for message in done {
            self.release(message);
            out.push(Action::Drop(message));
        }
    }

    fn release(&mut self, message: MessageId) {
        let incoming = self.messages.remove(&message).expect("each one ends once");
        if matches!(incoming.progress, Progress::Waiting) {
            self.queue.retain(|&other| other != message);
            return;
        }
        self.used_by_all -= incoming.cost;
        let used = self.used.get_mut(&incoming.peer).expect("it has room");
        *used -= incoming.cost;
        if *used == 0 {
            self.used.remove(&incoming.peer);
        }
    }

    // Stores.

    /// A server has something for the store.
    pub fn needs_store(&mut self, database: DatabaseId, now: u64) -> Actions {
        let (now, mut out) = self.begin(now);
        let _ = self.want(database, Cause::Server, now, &mut out);
        out
    }

    /// Somebody needs the store. If it may not start yet, it does so later, as long as there is a
    /// message for it or anybody is connected.
    fn want(&mut self, id: DatabaseId, cause: Cause, now: u64, out: &mut Actions) -> Wake {
        let start_ms = self.rules.start_ms;
        let database = self.database(id);
        if database.store != Store::Asleep {
            return Wake::Soon;
        }
        database.starts.retain(|_, at| *at + start_ms > now);
        let own = database.starts.get(&cause).map_or(0, |at| at + start_ms);
        let at = own.max(database.pause_until);
        if at <= now {
            database.starts.insert(cause, now);
            database.store = Store::Starting;
            database.owed = None;
            out.push(Action::Start(id));
            return Wake::Soon;
        }
        let wake = if at - now <= start_ms {
            Wake::Soon
        } else {
            Wake::Later
        };
        // A request to join that has to wait for too long is not kept.
        let is_kept = wake == Wake::Soon || cause != Cause::Join;
        if is_kept && database.owed.is_none_or(|(other, _)| at < other) {
            database.owed = Some((at, cause));
        }
        wake
    }
}

impl Link {
    /// `at` is the end of an attempt, or the beginning of a connection.
    fn new(peer: ConnectionKey, dialed: bool, at: u64) -> Self {
        Self {
            peer,
            dialed,
            state: if dialed {
                LinkState::Dialing { until: at }
            } else {
                LinkState::Open { since: at }
            },
            stranger: None,
            asked: None,
            requests: VecDeque::new(),
            guests: BTreeSet::new(),
            reached: BTreeSet::new(),
            unheard: BTreeSet::new(),
            corrected: BTreeMap::new(),
            unaware: BTreeSet::new(),
            asks: None,
            is_doubled: false,
            turns: BTreeMap::new(),
            had_turns: false,
            waits: 0,
            admitted: BTreeSet::new(),
            outdated: BTreeSet::new(),
            quiet: None,
            last_use: 0,
        }
    }

    /// The host has answered a question, or had enough time for it.
    fn turn_is_over(&mut self, peers: &mut BTreeMap<ConnectionKey, Peer>, voice: Voice, now: u64) {
        self.had_turns = true;
        if let Some(peer) = peers.get_mut(&self.peer) {
            peer.had_turn.insert(voice, now);
        }
    }

    fn until(&self) -> Option<u64> {
        match self.state {
            LinkState::Dialing { until } => Some(until),
            LinkState::Open { .. } => self.stranger.map(|stranger| stranger.until),
        }
    }
}

impl Incoming {
    fn targets(&self) -> &[Target] {
        match &self.progress {
            Progress::Held(targets) => targets,
            _ => &[],
        }
    }
}
