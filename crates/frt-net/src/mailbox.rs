//! When to talk to the server of a space, and what to say.
//!
//! The server keeps numbered bytes ([`frt_box`]) and knows nothing about the exchange between devices.
//! The store knows what there is ([`MailStock`]), and can seal and check pieces. In between, this
//! decides who brings what and when, what is fetched, and which position is confirmed. Like
//! [`crate::links`], it has no clock, no socket and no process.
//!
//! - **Mailbox first, then directly.** A device brings its own changes at once, whoever is connected.
//!   The home brings the log. Everybody else brings something only after a random pause, and only if
//!   nobody else has done so. Otherwise 1,000 devices would all bring the same piece.
//! - **A position is confirmed only after everything up to it is saved,** or was refused for good. Then
//!   the server may delete it, and nobody else may have it.
//! - **A new epoch:** the keys go under the old name of the space, then the new list is registered, and
//!   only then is the new name used. Whoever was off finds all of it in this order.
//! - **Nothing that the server says is believed.** It can only cause work, and not much of it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use frt_box::{
    CONFIRM_EVERY_MS, CreateAccountOutcome, CreateAccountRequest, DoneOutcome, DoneRequest,
    GetOutcome, GetRequest, HelloOutcome, HelloRequest, ListOutcome, ListRequest, MAX_GET_BYTES,
    News, PutOutcome, PutRequest, RegisterOutcome, Request, Response, SpaceList, SpaceTag,
    StreamId, StreamKind, StreamRef, first_confirm_ms, reconnect_pause_ms,
};
use frt_sync::crypto;
use frt_sync::mail::{FromMail, Line, MailStock, ToMail, What};
use frt_sync::server::ServerKey;
use frt_sync::tx::Hash;

use crate::links::DatabaseId;

const SECOND_MS: u64 = 1_000;
const MINUTE_MS: u64 = 60 * SECOND_MS;

/// The most news that wait because the answer to `List` is still on its way.
const MAX_EARLY_NEWS: usize = 1_000;
/// If more than this is waiting for the store, the contents of news are fetched later.
const MAX_JOBS_WITH_BYTES: usize = 1_000;
/// And if more than this is waiting, the device asks for a new list when it has done all of it.
const MAX_JOBS: usize = 10_000;
/// So often the last contact is told to the user.
const SHOW_CONTACT_MS: u64 = MINUTE_MS;
/// So much of a stream is fetched at once. A single piece always fits.
const GET_BYTES: u32 = 1_000_000;

/// How long everything takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailRules {
    /// While saving energy, the connection ends after so long without anything new.
    pub idle_ms: u64,
    /// And then begins again after this time.
    pub rest_ms: u64,
    /// Such a connection ends after so long without anything new.
    pub short_ms: u64,
    /// The pause after an attempt that has failed. It doubles, and there is a random part.
    pub pause_ms: u64,
    pub longest_pause_ms: u64,
    /// The shortest and longest time before a device brings what others should bring.
    pub help_ms: (u64, u64),
    /// How often to ask whether the server knows the space by its new name now. The first pauses are
    /// shorter.
    pub probe_ms: u64,
    /// The store could not take a piece, so it gets it again after this time.
    pub later_ms: u64,
    /// Whoever does not know all devices waits so long before it says who may use the server. Others
    /// bring what it lacks long before that.
    pub lacks_ms: u64,
    /// The server had no room, or has refused something that may work later.
    pub full_ms: u64,
    /// After the server was removed, see whether everybody knows it.
    pub look_ms: u64,
    /// Everybody who has lost the server waits up to this long, see [`reconnect_pause_ms`].
    pub spreads: bool,
}

impl MailRules {
    /// The pause after the server has known none of the names so often.
    fn unknown_pause(&self, times: u32) -> u64 {
        ((self.probe_ms / 16).max(1) << times.min(20)).min(self.longest_pause_ms)
    }
}

impl Default for MailRules {
    fn default() -> Self {
        Self {
            idle_ms: 5 * MINUTE_MS,
            rest_ms: 15 * MINUTE_MS,
            short_ms: 10 * SECOND_MS,
            pause_ms: 2 * SECOND_MS,
            longest_pause_ms: 15 * MINUTE_MS,
            help_ms: (5 * SECOND_MS, 60 * SECOND_MS),
            probe_ms: 30 * SECOND_MS,
            later_ms: SECOND_MS,
            lacks_ms: 10 * MINUTE_MS,
            full_ms: 5 * MINUTE_MS,
            look_ms: 10 * MINUTE_MS,
            spreads: true,
        }
    }
}

/// A space in one of the databases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Place {
    pub database: DatabaseId,
    pub space: u64,
}

/// A call to a server that has no answer yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AskId(pub u64);

/// What the user can know about the server of a space.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServerState {
    pub reachable: bool,
    /// The server knows the space.
    pub known: bool,
    /// When it has last answered, on the clock of the caller.
    pub last_contact: Option<u64>,
    pub used_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MailAction {
    /// Connect to this server at any of the addresses. [`Mailbox::connected`] or
    /// [`Mailbox::ended`] follows.
    Connect {
        server: ServerKey,
        addresses: Vec<String>,
    },
    /// End the connection or the attempt. Nothing follows.
    Close(ServerKey),
    /// Everything for the same server goes over one connection. [`Mailbox::answered`] follows, unless
    /// the connection ends.
    Ask {
        server: ServerKey,
        ask: AskId,
        request: Box<Request>,
    },
    /// Say this to the store, which is open.
    Tell { place: Place, said: FromMail },
    /// There is something for the store of this database, which is not open.
    Want(DatabaseId),
    /// Something that the user may see has changed.
    State { place: Place, state: ServerState },
}

/// What this device has to remember about a mailbox, also after a restart. The store keeps it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Memory {
    /// Everything else is about this name.
    tag: Option<SpaceTag>,
    /// The highest position that was seen. A lower one means that the server has lost something.
    position: u64,
    /// When the server has first heard of this name. Another time means that it has lost everything.
    began: u64,
    /// The last members that this device has registered. Only if it has the account.
    registered: Option<Hash>,
    /// The last entry of the log that this device had then. Everybody in that list gets what came
    /// after it.
    registered_log: u64,
    /// A list has been sent, and nobody knows whether the server has it.
    is_unsure: bool,
    /// The log after the first of these numbers and up to the second one has to come again, because a
    /// new device was not in the list when the others confirmed it.
    again: Option<(u64, u64)>,
    /// Whether it has the account, once that is known.
    has_account: Option<bool>,
    /// The number up to which the server has had each stream.
    there: BTreeMap<StreamRef, u64>,
}

impl Memory {
    fn encode(&self) -> Vec<u8> {
        let mut out = vec![1];
        let tag = self.tag.unwrap_or_default();
        out.push(u8::from(self.tag.is_some()));
        out.extend_from_slice(&tag.0);
        out.extend_from_slice(&self.position.to_le_bytes());
        out.extend_from_slice(&self.began.to_le_bytes());
        out.push(u8::from(self.registered.is_some()));
        out.extend_from_slice(&self.registered.map_or([0; 32], |hash| hash.0));
        out.extend_from_slice(&self.registered_log.to_le_bytes());
        out.push(u8::from(self.is_unsure));
        let (from, to) = self.again.unwrap_or_default();
        out.extend_from_slice(&from.to_le_bytes());
        out.extend_from_slice(&to.to_le_bytes());
        out.push(match self.has_account {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        });
        for (stream, number) in &self.there {
            // Pieces for a single device are not kept here.
            let kind = match stream.kind {
                StreamKind::Numbered => 0,
                StreamKind::Latest => 1,
                StreamKind::ForDevice(_) => continue,
            };
            out.push(kind);
            out.extend_from_slice(&stream.id.0);
            out.extend_from_slice(&number.to_le_bytes());
        }
        out
    }

    /// Without it, some things are sent once more than necessary.
    fn decode(bytes: &[u8]) -> Self {
        Self::read(bytes).unwrap_or_default()
    }

    fn read(mut bytes: &[u8]) -> Option<Self> {
        fn take<const N: usize>(bytes: &mut &[u8]) -> Option<[u8; N]> {
            let (first, rest) = bytes.split_first_chunk()?;
            *bytes = rest;
            Some(*first)
        }
        let input = &mut bytes;
        let [1, has_tag] = take(input)? else {
            return None;
        };
        let tag = SpaceTag(take(input)?);
        let position = u64::from_le_bytes(take(input)?);
        let began = u64::from_le_bytes(take(input)?);
        let [is_registered] = take(input)?;
        let registered = Hash(take(input)?);
        let registered_log = u64::from_le_bytes(take(input)?);
        let [is_unsure] = take(input)?;
        let (from, to) = (
            u64::from_le_bytes(take(input)?),
            u64::from_le_bytes(take(input)?),
        );
        let [account] = take(input)?;
        let mut there = BTreeMap::new();
        while !input.is_empty() {
            let [kind] = take(input)?;
            let id = StreamId(take(input)?);
            let stream = match kind {
                0 => StreamRef::numbered(id),
                1 => StreamRef::latest(id),
                _ => return None,
            };
            there.insert(stream, u64::from_le_bytes(take(input)?));
        }
        Some(Self {
            tag: (has_tag == 1).then_some(tag),
            position,
            began,
            registered: (is_registered == 1).then_some(registered),
            registered_log,
            is_unsure: is_unsure == 1,
            again: (from < to).then_some((from, to)),
            has_account: match account {
                1 => Some(false),
                2 => Some(true),
                _ => None,
            },
            there,
        })
    }
}

/// The name of a stream. It says nothing about what is in it or whose it is.
fn stream(tag: SpaceTag, what: What) -> StreamRef {
    let name = |purpose, discriminator: &[u8]| StreamId::derive(tag, purpose, discriminator);
    match what {
        What::Log(term) => StreamRef::numbered(name("log", &term.to_le_bytes())),
        What::Changes(device) => StreamRef::numbered(name("changes", &device.0)),
        What::Contact(device) => StreamRef::latest(name("contact", &device.0)),
        What::Card(person) => StreamRef::latest(name("card", &person.0)),
        What::Key(to) => StreamRef::for_device(name("key", &to.0), frt_box::ConnectionKey(to.0)),
        What::Offer(to) => {
            StreamRef::for_device(name("offer", &to.0), frt_box::ConnectionKey(to.0))
        }
    }
}

fn to_box(tag: crypto::SpaceTag) -> SpaceTag {
    SpaceTag(tag.0)
}

fn from_box(tag: SpaceTag) -> crypto::SpaceTag {
    crypto::SpaceTag(tag.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Nobody has asked the server about the space on this connection.
    New,
    /// The server has given answers that do not fit together, so begin again at this time.
    Paused(u64),
    /// Whether it knows the space by the first of `names`.
    Hello,
    /// It does not. Ask again at this time.
    Unknown(u64),
    Listing,
    Open,
    /// The store signs a list.
    Signing(Signing),
    /// The server has to take it.
    Registering(Signing),
    /// There is no account yet.
    Creating(Signing),
}

/// Why a list is signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Signing {
    /// Only to see whether this device can.
    Trial,
    /// The server does not know the space by any of its names. This is the one with this place in the
    /// list.
    First(usize),
    /// Another device belongs to it now.
    Members(Hash),
    /// An epoch has begun.
    Next,
    /// The server was removed.
    Empty,
}

/// Something to fetch or to give to the store.
#[derive(Debug, Clone)]
enum Job {
    /// From this number on, up to the other.
    Get {
        stream: StreamRef,
        from: u64,
        last: u64,
    },
    Take(Vec<u8>),
}

/// What has to be finished before a position can be confirmed.
#[derive(Debug)]
struct Group {
    position: u64,
    left: usize,
}

/// One direction does one thing after the other, and does not wait for the other direction.
#[derive(Debug, Clone)]
enum Busy<T> {
    Idle,
    /// The store has to answer this question.
    Store(u32, T),
    Server(AskId, T),
}

#[derive(Debug)]
struct Space {
    stock: MailStock,
    /// The streams of `stock.lines`, in the same order, under the name `tag`. Empty if the lines are
    /// about another name.
    streams: Vec<StreamRef>,
    index: BTreeMap<StreamRef, usize>,
    memory: Memory,
    /// As the store has it.
    saved: Vec<u8>,
    phase: Phase,
    waits: Busy<()>,
    /// To ask for with `Hello`.
    names: VecDeque<SpaceTag>,
    /// How often in a row the server has known none of them.
    unknowns: u32,
    /// How often this device had to begin again, and when it was the last time.
    restarts: (u32, u64),
    /// The server has taken a first list, but has not said `Welcome` since.
    has_first: bool,
    /// The name by which the server knows the space on this connection.
    tag: Option<SpaceTag>,
    /// See [`Memory::began`], as the server says now.
    began: u64,
    /// What `tag` was when the store was told.
    told: Option<SpaceTag>,
    /// The first one is the answer to `List`, and the others are news.
    groups: VecDeque<Group>,
    /// How many groups are finished and gone.
    gone: u64,
    jobs: VecDeque<(u64, Job)>,
    incoming: Busy<(u64, Job)>,
    /// The store could not take this, so not before this time.
    parked_until: Option<u64>,
    /// So many jobs at the end have to wait for that.
    parked: usize,
    /// How often in a row it could not.
    parkings: u32,
    early: Vec<(u64, Vec<frt_box::NewsPiece>)>,
    /// The server or this device has dropped news. When all else is done, `List` says what is missing.
    missed: bool,

    outgoing: Busy<(What, u64)>,
    /// What others have brought on this connection, and is not worth remembering.
    seen: BTreeMap<StreamRef, u64>,
    /// When this device brings what others should bring.
    help: BTreeMap<What, u64>,
    /// Nothing goes out before this time.
    full_until: u64,
    max_piece: usize,

    /// Everything up to here is finished.
    finished: u64,
    confirmed: u64,
    confirming: Option<(AskId, u64)>,
    confirm_at: u64,
    probe_at: u64,
    /// Newer names, to ask whether the server knows them.
    probes: VecDeque<SpaceTag>,
    probing: Option<(AskId, SpaceTag)>,
    /// How often it has known none of them.
    probed: u32,
    /// No other list before this time, because this device does not know all others.
    knows_at: u64,
    /// No list before this time, because the server has refused one.
    sign_at: u64,
    /// The end of the log when the last list was signed.
    signed_log: u64,
    /// See [`Memory::is_unsure`], before that list.
    was_unsure: bool,
    /// The account of the last list that was signed.
    account: Option<frt_box::AccountKey>,
    /// This device has asked for the account already.
    has_created: bool,
    /// The place of the name for the first list, or the last one if there are not so many. That is the
    /// oldest one: others may have been off while the key has changed several times, and each new key
    /// is under the name before it.
    first_at: usize,
    /// `List` has come after the last own piece.
    has_looked: bool,
    /// After the server was removed: nobody needs the log anymore.
    log_gone: bool,
    state: ServerState,
    /// What the user was told.
    shown: ServerState,
}

impl Space {
    fn new(stock: MailStock) -> Self {
        let memory = Memory::decode(&stock.memory);
        Self {
            saved: stock.memory.clone(),
            stock,
            streams: Vec::new(),
            index: BTreeMap::new(),
            memory,
            phase: Phase::New,
            waits: Busy::Idle,
            names: VecDeque::new(),
            unknowns: 0,
            restarts: (0, 0),
            has_first: false,
            tag: None,
            began: 0,
            told: None,
            groups: VecDeque::new(),
            gone: 0,
            jobs: VecDeque::new(),
            incoming: Busy::Idle,
            parked_until: None,
            parked: 0,
            parkings: 0,
            early: Vec::new(),
            missed: false,
            outgoing: Busy::Idle,
            seen: BTreeMap::new(),
            help: BTreeMap::new(),
            full_until: 0,
            max_piece: usize::MAX,
            finished: 0,
            confirmed: 0,
            confirming: None,
            confirm_at: 0,
            probe_at: 0,
            probes: VecDeque::new(),
            probing: None,
            probed: 0,
            knows_at: 0,
            sign_at: 0,
            signed_log: 0,
            was_unsure: false,
            account: None,
            has_created: false,
            first_at: usize::MAX,
            has_looked: false,
            log_gone: false,
            state: ServerState::default(),
            shown: ServerState::default(),
        }
    }

    /// The connection has ended. Whatever was not confirmed comes again.
    fn reset(&mut self) {
        let old = std::mem::replace(self, Self::new(self.stock.clone()));
        (self.memory, self.saved) = (old.memory, old.saved);
        (self.told, self.shown) = (old.told, old.shown);
        (self.sign_at, self.full_until) = (old.sign_at, old.full_until);
        self.knows_at = old.knows_at;
        self.state = ServerState {
            reachable: false,
            ..old.state
        };
    }

    fn set_stock(&mut self, stock: MailStock, now: u64, later_ms: u64) {
        if stock.tags != self.stock.tags {
            // There may be a new name soon.
            (self.probe_at, self.probed, self.unknowns) = (now, 0, 0);
            self.first_at = usize::MAX;
            self.probes.clear();
            if let Phase::Unknown(_) = self.phase {
                self.phase = Phase::Unknown(now);
            }
        }
        self.log_gone &= stock.is_leaving;
        if stock.lines != self.stock.lines || stock.members != self.stock.members {
            // Maybe it can take now what it could not take before.
            self.parkings = 0;
            self.parked_until = self.parked_until.map(|at| at.min(now + later_ms));
        }
        // What this remembers is newer than what the store has.
        self.stock = stock;
        self.index_lines();
    }

    fn index_lines(&mut self) {
        self.streams.clear();
        self.index.clear();
        let Some(tag) = self.tag.filter(|&tag| tag == to_box(self.stock.at)) else {
            return;
        };
        (self.streams).extend(self.stock.lines.iter().map(|line| stream(tag, line.what)));
        (self.index).extend(
            self.streams
                .iter()
                .enumerate()
                .map(|(at, &name)| (name, at)),
        );
        // Pieces that this device did not have when they came.
        for (stream, number) in std::mem::take(&mut self.seen) {
            self.note(stream, number);
        }
    }

    /// The server knows the space by this name. What is there comes next.
    fn use_tag(&mut self, tag: SpaceTag) {
        self.forget_jobs();
        if self.tag != Some(tag) {
            self.tag = Some(tag);
            self.outgoing = Busy::Idle;
            self.help.clear();
            (self.probe_at, self.probed, self.probing) = (0, 0, None);
            self.probes.clear();
            self.index_lines();
        }
        if self.memory.tag != Some(tag) {
            self.memory = Memory {
                tag: Some(tag),
                has_account: self.memory.has_account,
                began: self.began,
                ..Memory::default()
            };
        }
        if self.memory.began != self.began {
            // It has lost everything, so everybody brings again what they have.
            let memory = &mut self.memory;
            (memory.began, memory.position) = (self.began, 0);
            (memory.registered, memory.registered_log) = (None, 0);
            memory.again = None;
            memory.there.clear();
        }
        self.seen.clear();
        self.phase = Phase::Listing;
    }

    fn welcome(&mut self, limits: frt_box::SpaceLimits, used_bytes: u64, began: u64) {
        (self.unknowns, self.began) = (0, began);
        if std::mem::take(&mut self.has_first) {
            self.sign_at = 0;
        }
        self.state.known = true;
        self.state.used_bytes = Some(used_bytes);
        self.max_piece = limits.max_piece_bytes as usize;
    }

    /// What is there, as the server says.
    fn listed(&mut self, position: u64, streams: Vec<frt_box::StreamRange>) {
        if position < self.memory.position {
            // An older copy of its disk has come back.
            self.memory.there.clear();
        }
        self.memory.position = position;
        for range in &streams {
            self.note(range.stream, range.last);
        }
        self.has_looked = true;
        if self.stock.is_leaving {
            let mut lines = self.stock.lines.iter().enumerate();
            let log = lines.find(|(_, line)| matches!(line.what, What::Log(_)));
            self.log_gone = log.is_none_or(|(at, line)| {
                let stream = self.streams[at];
                self.there(at) >= line.last && streams.iter().all(|range| range.stream != stream)
            });
        }
        let mut wanted: Vec<_> = (streams.into_iter())
            .filter_map(|range| {
                let line = self.line(range.stream);
                // A key has to be there before the changes that need it.
                let order = match (range.stream.kind, line.map(|line| line.what)) {
                    (StreamKind::ForDevice(_), _) => 0,
                    (StreamKind::Numbered, Some(What::Log(_))) => 1,
                    // It may be a log too, if there is a new home.
                    (StreamKind::Numbered, None) => 2,
                    (StreamKind::Numbered, Some(_)) => 3,
                    (StreamKind::Latest, _) => 4,
                };
                let has = line.map_or(0, |line| line.last);
                let (from, last) = (range.first.max(has.saturating_add(1)), range.last);
                let stream = range.stream;
                (from <= last).then_some((order, Job::Get { stream, from, last }))
            })
            .collect();
        wanted.sort_by_key(|(order, _)| *order);
        self.phase = Phase::Open;
        self.add_group(position, wanted.into_iter().map(|(_, job)| job).collect());
        for (position, pieces) in std::mem::take(&mut self.early) {
            self.add_news(position, pieces);
        }
    }

    /// The server has this piece of this device, or will never take it.
    fn put(&mut self, stream: StreamRef, number: u64) {
        self.has_looked = false;
        let seen = self.seen.entry(stream).or_default();
        *seen = number.max(*seen);
        let there = self.memory.there.entry(stream).or_default();
        *there = number.max(*there);
    }

    /// The server does not know the space by this name anymore, or answers something else than was
    /// asked. The first is rare, and the second would otherwise go on without an end.
    fn begin_again(&mut self, now: u64, rules: MailRules) {
        let (times, last) = self.restarts;
        let times = match now.saturating_sub(last) < rules.longest_pause_ms {
            true => times,
            false => 0,
        };
        self.restarts = (times.saturating_add(1), now);
        self.phase = match times.checked_sub(1) {
            None => Phase::New,
            Some(times) => Phase::Paused(now + rules.unknown_pause(times)),
        };
    }

    /// No list for now, because the server does not take it.
    fn cannot_sign(&mut self, until: u64, unknown: Phase) {
        self.sign_at = until;
        self.phase = match self.tag {
            Some(_) => Phase::Open,
            None => unknown,
        };
    }

    /// The name after the one that the server knows.
    fn next_tag(&self) -> Option<SpaceTag> {
        let at = (self.stock.tags.iter()).position(|&tag| Some(to_box(tag)) == self.tag)?;
        Some(to_box(self.stock.tags[at.checked_sub(1)?]))
    }

    /// Whether to connect although the connection rests.
    fn has_news_while_resting(&self, now: u64) -> bool {
        let Some(tag) = self.memory.tag else {
            return true;
        };
        if self.memory.has_account == Some(true) && now >= self.sign_at.max(self.knows_at) {
            let is_other = self.memory.registered != Some(self.stock.members);
            if tag != self.newest() || is_other {
                return true;
            }
        }
        if tag != to_box(self.stock.at) || now < self.full_until {
            return false;
        }
        let mut own = self.stock.lines.iter().filter(|line| line.is_own);
        own.any(|line| {
            let there = self.memory.there.get(&stream(tag, line.what));
            there.copied().unwrap_or(0).max(line.after) < line.last
        })
    }

    /// Forget what was to be fetched under the last name, or before the last `List`.
    fn forget_jobs(&mut self) {
        self.groups.clear();
        self.jobs.clear();
        self.early.clear();
        self.missed = false;
        // The answers still come, and mean nothing anymore.
        self.incoming = Busy::Idle;
        (self.parked_until, self.parked) = (None, 0);
        self.gone = 0;
        self.finished = 0;
        self.confirmed = 0;
        self.confirming = None;
    }

    fn newest(&self) -> SpaceTag {
        to_box(self.stock.tags[0])
    }

    fn may_have_account(&self) -> bool {
        self.memory.has_account != Some(false)
    }

    /// Whether the server knows the space by an older name only.
    fn is_behind(&self) -> bool {
        self.tag.is_some_and(|tag| tag != self.newest()) && !self.stock.is_leaving
    }

    /// The lines are about the name that the server knows.
    fn has_lines(&self) -> bool {
        self.tag == Some(to_box(self.stock.at))
    }

    fn line(&self, stream: StreamRef) -> Option<&Line> {
        self.index.get(&stream).map(|&at| &self.stock.lines[at])
    }

    /// Whether this device has to bring it, whatever the others do.
    fn is_own(&self, line: &Line) -> bool {
        // Nobody can bring anything under the old name after the new list, so whoever registers that
        // one sees to it that nothing is missing.
        let registers = self.is_behind() && self.memory.has_account == Some(true);
        line.is_own || registers && matches!(line.what, What::Log(_) | What::Key(_))
    }

    /// Up to which number the server has what is in the line at this place.
    fn there(&self, at: usize) -> u64 {
        let (line, stream) = (&self.stock.lines[at], self.streams[at]);
        let remembered = self.memory.there.get(&stream).copied().unwrap_or(0);
        let seen = self.seen.get(&stream).copied().unwrap_or(0);
        // Another member can have put something there that only looks like a piece of this stream.
        let believed = if seen <= line.last { seen } else { 0 };
        match (line.what, line.is_own) {
            // If nobody needs them anymore although they are not in the log, they were lost.
            (What::Changes(_), true) => remembered.min(seen),
            (What::Changes(_), false) => believed,
            (_, true) => remembered,
            (_, false) => remembered.max(believed),
        }
    }

    /// Whether something of this line has to go out.
    fn is_missing(&self, at: usize) -> bool {
        let line = &self.stock.lines[at];
        self.there(at).max(line.after) < line.last
    }

    /// The server has this piece. A member can have put anything there, so only what this device has
    /// itself is remembered of others.
    fn note(&mut self, stream: StreamRef, number: u64) {
        let seen = self.seen.entry(stream).or_default();
        *seen = number.max(*seen);
        let Some(line) = self.line(stream).copied() else {
            return;
        };
        if !line.is_own
            && number <= line.last
            && matches!(stream.kind, StreamKind::Latest | StreamKind::Numbered)
            && !matches!(line.what, What::Changes(_))
        {
            let there = self.memory.there.entry(stream).or_default();
            *there = number.max(*there);
        }
    }

    /// One thing of a group is finished.
    fn finish(&mut self, group: u64) {
        let Some(at) = group.checked_sub(self.gone) else {
            return;
        };
        if let Some(group) = self.groups.get_mut(at as usize) {
            group.left -= 1;
        }
        self.drop_finished();
    }

    fn drop_finished(&mut self) {
        while self.groups.front().is_some_and(|group| group.left == 0) {
            let group = self.groups.pop_front().expect("just seen");
            self.gone += 1;
            self.finished = self.finished.max(group.position);
        }
    }

    fn add_group(&mut self, position: u64, jobs: Vec<Job>) {
        let number = self.gone + self.groups.len() as u64;
        self.groups.push_back(Group {
            position,
            left: jobs.len(),
        });
        // In front of what the store could not take yet.
        let at = self.jobs.len() - self.parked;
        let behind = self.jobs.split_off(at);
        self.jobs.extend(jobs.into_iter().map(|job| (number, job)));
        self.jobs.extend(behind);
        self.drop_finished();
    }

    fn add_news(&mut self, position: u64, pieces: Vec<frt_box::NewsPiece>) {
        // Its position is not confirmed, so the next list has it again.
        self.missed |= self.jobs.len() > MAX_JOBS;
        if self.missed {
            return;
        }
        let has_room = self.jobs.len() < MAX_JOBS_WITH_BYTES;
        let mut jobs = Vec::new();
        for piece in pieces {
            self.note(piece.stream, piece.number);
            jobs.push(match piece.bytes {
                Some(bytes) if has_room => Job::Take(bytes),
                _ => Job::Get {
                    stream: piece.stream,
                    from: piece.number,
                    last: piece.number,
                },
            });
        }
        self.add_group(position, jobs);
    }

    /// Whether everything that was announced is fetched and saved.
    fn has_fetched_all(&self) -> bool {
        !self.missed && self.groups.is_empty() && matches!(self.incoming, Busy::Idle)
    }

    /// Whether the store has had everything that it can take. What it could not take may need something
    /// that is there only under the next name.
    fn can_leave_tag(&self) -> bool {
        self.has_fetched_all()
            || matches!(self.incoming, Busy::Idle)
                && !self.missed
                && self.parked > 0
                && self.jobs.len() == self.parked
    }

    /// What has to go out next, and after which number.
    fn next_out(&mut self, now: u64, pause: impl Fn() -> u64) -> Option<(What, u64)> {
        if !self.has_lines() || now < self.full_until {
            return None;
        }
        // A key has to be there before the change that needs it.
        let order = |what: What| match what {
            What::Key(_) | What::Offer(_) => 0,
            What::Log(_) => 1,
            What::Changes(_) => 2,
            What::Contact(_) | What::Card(_) => 3,
        };
        let mut next: Option<(What, u64)> = None;
        let mut help = BTreeMap::new();
        if let Some((from, to)) = self.memory.again {
            // Perhaps nobody has brought what is before that yet, if the server had lost it. If this
            // began later, it would look as if all of it was there.
            let mut lines = self.stock.lines.iter().enumerate();
            let log = lines
                .find(|(_, line)| matches!(line.what, What::Log(_)))
                .map(|(at, line)| (line.what, from.min(self.there(at)).max(line.after)));
            match log.filter(|&(_, from)| from < to) {
                Some(log) => next = Some(log),
                None => self.memory.again = None,
            }
        }
        for (at, line) in self.stock.lines.iter().enumerate() {
            if !self.is_missing(at) {
                continue;
            }
            if !self.is_own(line) {
                // Only the home and whoever has the account know that somebody lacks a key.
                if let What::Key(_) = line.what {
                    continue;
                }
                let when = self.help.get(&line.what).copied();
                let when = when.unwrap_or_else(|| now + pause());
                help.insert(line.what, when);
                if now < when {
                    continue;
                }
            }
            if next.is_none_or(|(what, _)| order(line.what) < order(what)) {
                next = Some((line.what, self.there(at).max(line.after)));
            }
        }
        self.help = help;
        next
    }

    fn log_line(&self) -> Option<&Line> {
        let mut lines = self.stock.lines.iter();
        lines.find(|line| matches!(line.what, What::Log(_)))
    }

    /// The server has taken a list for the name that it knows.
    fn members_registered(&mut self, members: Hash, has_new: bool) {
        let (memory, log) = (&mut self.memory, self.signed_log);
        if has_new || self.was_unsure {
            let before = memory.again.map_or(memory.registered_log, |(from, _)| from);
            let from = before.min(memory.registered_log);
            memory.again = (from < log).then_some((from, log));
            // The server has refused keys for devices that it did not know.
            let is_key = |stream: &StreamRef| matches!(stream.kind, StreamKind::ForDevice(_));
            memory.there.retain(|stream, _| !is_key(stream));
            self.seen.retain(|stream, _| !is_key(stream));
            // The refusal may still be on its way.
            if let Busy::Server(_, (What::Key(_), _)) = self.outgoing {
                self.outgoing = Busy::Idle;
            }
        }
        memory.registered = Some(members);
        memory.registered_log = log;
        memory.is_unsure = false;
    }

    fn has_own_out(&self) -> bool {
        let mut lines = self.stock.lines.iter().enumerate();
        !self.has_lines()
            || self.memory.again.is_some()
            || lines.any(|(at, line)| self.is_own(line) && self.is_missing(at))
    }

    /// Whether all is said for now, so the connection may end.
    fn is_quiet(&self, now: u64) -> bool {
        let waits = matches!(self.waits, Busy::Idle) && matches!(self.outgoing, Busy::Idle);
        match self.phase {
            Phase::Unknown(_) | Phase::Paused(_) => true,
            Phase::Open => {
                let has_out = self.has_own_out() && now >= self.full_until;
                waits && self.can_leave_tag() && !has_out
            }
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Link {
    /// Connect again at this time.
    Away(u64),
    Connecting,
    Open,
}

#[derive(Debug)]
struct Server {
    addresses: Vec<String>,
    line: Link,
    /// How often in a row the connection could not be made.
    failures: u32,
    /// Something new has last happened then.
    busy_at: u64,
    /// The connection was only made to look whether there is something.
    is_short: bool,
    /// All is confirmed, and the connection ends when that is answered.
    is_closing: bool,
    last_contact: Option<u64>,
}

/// What the answer to a question belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Phase,
    Incoming,
    Outgoing,
    Done,
    Probe,
}

/// The mailboxes of all spaces of this computer.
#[derive(Debug)]
pub struct Mailbox {
    rules: MailRules,
    random: blake3::OutputReader,
    saves: bool,
    servers: BTreeMap<ServerKey, Server>,
    spaces: BTreeMap<Place, Space>,
    open: BTreeSet<DatabaseId>,
    /// These were asked to open at this time.
    wanted: BTreeMap<DatabaseId, u64>,
    asks: BTreeMap<AskId, (ServerKey, Place, Kind)>,
    questions: BTreeMap<u32, (Place, Kind)>,
    next_ask: u64,
    next_question: u32,
    out: Vec<MailAction>,
}

impl Mailbox {
    /// `seed` is random, or chosen for a run that can be repeated.
    pub fn new(rules: MailRules, seed: u64) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(&seed.to_le_bytes());
        Self {
            rules,
            random: hasher.finalize_xof(),
            saves: false,
            servers: BTreeMap::new(),
            spaces: BTreeMap::new(),
            open: BTreeSet::new(),
            wanted: BTreeMap::new(),
            asks: BTreeMap::new(),
            questions: BTreeMap::new(),
            next_ask: 1,
            next_question: 1,
            out: Vec::new(),
        }
    }

    fn random(&mut self) -> u32 {
        let mut bytes = [0; 4];
        self.random.fill(&mut bytes);
        u32::from_le_bytes(bytes)
    }

    /// The servers that this computer talks to, or wants to.
    pub fn servers(&self) -> impl Iterator<Item = ServerKey> + '_ {
        self.servers.keys().copied()
    }

    pub fn state(&self, place: Place) -> Option<ServerState> {
        self.spaces.get(&place).map(|space| space.state)
    }

    /// The store of this database can be asked now.
    pub fn opened(&mut self, database: DatabaseId, now: u64) -> Vec<MailAction> {
        self.open.insert(database);
        self.wanted.remove(&database);
        for (place, space) in &mut self.spaces {
            if place.database == database {
                // The new store does not know it.
                space.told = None;
            }
        }
        self.go_on(now)
    }

    /// It cannot be asked anymore, and gives no more answers.
    pub fn closed(&mut self, database: DatabaseId, now: u64) -> Vec<MailAction> {
        self.open.remove(&database);
        self.questions
            .retain(|_, (place, _)| place.database != database);
        for (place, space) in &mut self.spaces {
            if place.database != database {
                continue;
            }
            if let Busy::Store(_, job) = &space.incoming {
                space.jobs.push_front(job.clone());
                space.incoming = Busy::Idle;
            }
            if let Busy::Store(..) = space.outgoing {
                space.outgoing = Busy::Idle;
            }
            if let (Busy::Store(..), Phase::Signing(_)) = (&space.waits, space.phase) {
                space.waits = Busy::Idle;
                space.phase = match space.tag {
                    Some(_) => Phase::Open,
                    None => Phase::New,
                };
            }
        }
        self.go_on(now)
    }

    /// Only these spaces are left in this database.
    pub fn keep_spaces(
        &mut self,
        database: DatabaseId,
        all: &BTreeSet<u64>,
        now: u64,
    ) -> Vec<MailAction> {
        (self.spaces).retain(|place, _| place.database != database || all.contains(&place.space));
        self.go_on(now)
    }

    pub fn remove_space(&mut self, place: Place, now: u64) -> Vec<MailAction> {
        self.spaces.remove(&place);
        self.go_on(now)
    }

    /// Whether to save energy, as in [`crate::links::Links::set_saving`].
    pub fn set_saving(&mut self, saves: bool, now: u64) -> Vec<MailAction> {
        self.saves = saves;
        if !saves {
            for server in self.servers.values_mut() {
                server.is_short = false;
                if let Link::Away(_) = server.line
                    && server.failures == 0
                {
                    server.line = Link::Away(now);
                }
            }
        }
        self.go_on(now)
    }

    /// The network is another one, or the computer has slept.
    pub fn try_again(&mut self, now: u64) -> Vec<MailAction> {
        for server in self.servers.values_mut() {
            if let Link::Away(_) = server.line {
                (server.line, server.failures) = (Link::Away(now), 0);
            }
        }
        self.go_on(now)
    }

    pub fn connected(&mut self, server: ServerKey, now: u64) -> Vec<MailAction> {
        if let Some(server) = self.servers.get_mut(&server) {
            (server.line, server.failures) = (Link::Open, 0);
            (server.busy_at, server.last_contact) = (now, Some(now));
            server.is_closing = false;
        }
        self.each_of(server, |space| {
            space.state.reachable = true;
            space.state.last_contact = Some(now);
        });
        self.go_on(now)
    }

    /// The connection has ended, or there was none.
    pub fn ended(&mut self, key: ServerKey, now: u64) -> Vec<MailAction> {
        let random = self.random();
        let rules = self.rules;
        let Some(server) = self.servers.get_mut(&key) else {
            return self.go_on(now);
        };
        let pause = if server.line == Link::Open {
            // The server does this after each change of a list, too.
            match rules.spreads {
                true => reconnect_pause_ms(random),
                false => 0,
            }
        } else {
            let doubled = rules.pause_ms << server.failures.min(16);
            server.failures += 1;
            let most = doubled.min(rules.longest_pause_ms);
            most / 2 + most * u64::from(random) / (1 << 33)
        };
        server.line = Link::Away(now + pause);
        self.drop_line(key);
        self.go_on(now)
    }

    fn drop_line(&mut self, server: ServerKey) {
        self.asks.retain(|_, (of, ..)| *of != server);
        let mut places = BTreeSet::new();
        for (&place, space) in &mut self.spaces {
            if space.stock.server.key == server {
                space.reset();
                places.insert(place);
            }
        }
        self.questions
            .retain(|_, (place, _)| !places.contains(place));
    }

    fn each_of(&mut self, server: ServerKey, mut change: impl FnMut(&mut Space)) {
        let spaces = self.spaces.values_mut();
        let of = spaces.filter(|space| space.stock.server.key == server);
        of.for_each(&mut change);
    }

    /// What a store has said.
    pub fn on_store(&mut self, place: Place, said: ToMail, now: u64) -> Vec<MailAction> {
        match said {
            ToMail::Stock(stock) => self.on_stock(place, *stock, now),
            ToMail::Nothing => {
                self.spaces.remove(&place);
            }
            ToMail::Piece { id, piece } => self.on_piece(place, id, piece, now),
            ToMail::Taken { id, later } => self.on_taken(place, id, later, now),
            ToMail::List { id, list } => self.on_list_signed(place, id, list, now),
        }
        self.go_on(now)
    }

    fn on_stock(&mut self, place: Place, stock: MailStock, now: u64) {
        match self.spaces.get_mut(&place) {
            Some(space) if space.stock.server.is_same(&stock.server) => {
                if stock.lacks > space.stock.lacks {
                    space.knows_at = now + self.rules.lacks_ms;
                } else if stock.lacks == 0 {
                    space.knows_at = 0;
                }
                space.set_stock(stock, now, self.rules.later_ms);
            }
            _ => {
                self.questions.retain(|_, (of, _)| *of != place);
                self.asks.retain(|_, (_, of, _)| *of != place);
                let mut space = Space::new(stock);
                if space.stock.lacks > 0 {
                    space.knows_at = now + self.rules.lacks_ms;
                }
                self.spaces.insert(place, space);
            }
        }
    }

    /// Whether the store has answered the question that this space waits for.
    fn is_answer(&mut self, place: Place, id: u32, kind: Kind) -> bool {
        self.questions.remove(&id) == Some((place, kind))
    }

    fn on_piece(&mut self, place: Place, id: u32, piece: Option<(u64, Vec<u8>)>, now: u64) {
        if !self.is_answer(place, id, Kind::Outgoing) {
            return;
        }
        let Some(space) = self.spaces.get_mut(&place) else {
            return;
        };
        let Busy::Store(waiting, (what, after)) = space.outgoing else {
            return;
        };
        if waiting != id {
            return;
        }
        space.outgoing = Busy::Idle;
        let Some(tag) = space.tag else {
            return;
        };
        let stream = stream(tag, what);
        match piece {
            Some((number, bytes)) if number > after && bytes.len() <= space.max_piece => {
                let request = Request::Put(PutRequest {
                    tag,
                    stream,
                    number,
                    bytes,
                });
                let server = space.stock.server.key;
                let ask = self.ask(server, place, Kind::Outgoing, request);
                let space = self.spaces.get_mut(&place).expect("just seen");
                space.outgoing = Busy::Server(ask, (what, number));
                self.is_busy(server, now);
            }
            // There is nothing, or nobody could take it. Without this, it would be asked forever.
            other => {
                let last = (space.stock.lines.iter().find(|line| line.what == what))
                    .map_or(after, |line| line.last);
                space.put(
                    stream,
                    other.map_or(last, |(number, _)| number.max(after + 1)),
                );
            }
        }
    }

    fn on_taken(&mut self, place: Place, id: u32, later: bool, now: u64) {
        if !self.is_answer(place, id, Kind::Incoming) {
            return;
        }
        let rules = self.rules;
        let Some(space) = self.spaces.get_mut(&place) else {
            return;
        };
        if let Busy::Store(waiting, (group, job)) = &space.incoming
            && *waiting == id
        {
            let (group, job) = (*group, job.clone());
            space.incoming = Busy::Idle;
            if later {
                // Something that comes behind it may help.
                space.jobs.push_back((group, job));
                space.parked += 1;
                if space.parked_until.is_none() {
                    let pause = rules.later_ms << space.parkings.min(20);
                    space.parked_until = Some(now + pause.min(rules.longest_pause_ms));
                    space.parkings += 1;
                }
            } else {
                space.parkings = 0;
                space.finish(group);
            }
        }
    }

    fn on_list_signed(&mut self, place: Place, id: u32, list: Option<Vec<u8>>, now: u64) {
        if !self.is_answer(place, id, Kind::Phase) {
            return;
        }
        let Some(space) = self.spaces.get_mut(&place) else {
            return;
        };
        let Phase::Signing(why) = space.phase else {
            return;
        };
        space.waits = Busy::Idle;
        let back = match space.tag {
            Some(_) => Phase::Open,
            None => Phase::Unknown(now + self.rules.unknown_pause(space.unknowns)),
        };
        let list = list.and_then(|bytes| match Request::decode(&bytes) {
            Ok(Request::Register(list)) => Some(list),
            _ => None,
        });
        space.memory.has_account = Some(list.is_some());
        let Some(list) = list.filter(|_| why != Signing::Trial) else {
            space.phase = back;
            return;
        };
        if let Signing::Members(_) = why {
            space.was_unsure = space.memory.is_unsure;
            space.memory.is_unsure = true;
        }
        space.account = Some(list.account);
        space.phase = Phase::Registering(why);
        self.register(place, list);
    }

    fn register(&mut self, place: Place, list: SpaceList) {
        let space = &self.spaces[&place];
        let server = space.stock.server.key;
        let ask = self.ask(server, place, Kind::Phase, Request::Register(list));
        let space = self.spaces.get_mut(&place).expect("just seen");
        space.waits = Busy::Server(ask, ());
    }

    fn ask(&mut self, server: ServerKey, place: Place, kind: Kind, request: Request) -> AskId {
        let ask = AskId(self.next_ask);
        self.next_ask += 1;
        self.asks.insert(ask, (server, place, kind));
        self.out.push(MailAction::Ask {
            server,
            ask,
            request: Box::new(request),
        });
        ask
    }

    fn question(&mut self, place: Place, kind: Kind, said: impl FnOnce(u32) -> FromMail) -> u32 {
        let id = self.next_question;
        self.next_question = self.next_question.wrapping_add(1).max(1);
        self.questions.insert(id, (place, kind));
        self.out.push(MailAction::Tell {
            place,
            said: said(id),
        });
        id
    }

    /// Something has happened that is a reason to keep the connection.
    fn is_busy(&mut self, server: ServerKey, now: u64) {
        if let Some(server) = self.servers.get_mut(&server) {
            server.busy_at = now;
        }
    }

    /// What the server has answered.
    pub fn answered(&mut self, ask: AskId, response: Response, now: u64) -> Vec<MailAction> {
        let Some((server, place, kind)) = self.asks.remove(&ask) else {
            return self.go_on(now);
        };
        if let Some(server) = self.servers.get_mut(&server) {
            server.last_contact = Some(now);
        }
        if let Some(space) = self.spaces.get_mut(&place) {
            space.state.last_contact = Some(now);
        }
        match kind {
            Kind::Phase => self.on_phase(place, ask, response, now),
            Kind::Incoming => self.on_got(place, ask, response, now),
            Kind::Outgoing => self.on_put(place, ask, response, now),
            Kind::Done => self.on_done(place, ask, response, now),
            Kind::Probe => self.on_probe(place, ask, response),
        }
        self.go_on(now)
    }

    fn on_phase(&mut self, place: Place, ask: AskId, response: Response, now: u64) {
        let (rules, random) = (self.rules, self.random());
        let Some(space) = self.spaces.get_mut(&place) else {
            return;
        };
        if !matches!(space.waits, Busy::Server(waiting, ()) if waiting == ask) {
            return;
        }
        space.waits = Busy::Idle;
        let unknown = Phase::Unknown(now + rules.unknown_pause(space.unknowns));
        match (space.phase, response) {
            (Phase::Hello, Response::Hello(HelloOutcome::Unknown)) => {
                space.names.pop_front();
                if space.names.is_empty() {
                    (space.tag, space.state.known) = (None, false);
                    space.index_lines();
                    space.unknowns += 1;
                    space.phase = unknown;
                }
            }
            (
                Phase::Hello,
                Response::Hello(HelloOutcome::Welcome {
                    limits,
                    used_bytes,
                    began_ms,
                    ..
                }),
            ) => {
                let Some(tag) = space.names.pop_front() else {
                    space.phase = Phase::New;
                    return;
                };
                space.welcome(limits, used_bytes, began_ms);
                space.use_tag(tag);
            }
            (Phase::Listing, Response::List(ListOutcome::Streams { position, streams })) => {
                space.confirm_at = now + first_confirm_ms(random);
                space.listed(position, streams);
                let server = space.stock.server.key;
                self.is_busy(server, now);
            }
            (Phase::Registering(why), Response::Register(outcome)) => match outcome {
                RegisterOutcome::Ok | RegisterOutcome::Added => {
                    let has_new = outcome == RegisterOutcome::Added;
                    self.registered(place, why, has_new, now);
                }
                RegisterOutcome::LimitReached => space.cannot_sign(now + rules.full_ms, unknown),
                RegisterOutcome::Unlisted => {
                    // Another computer of the account did not know of a device yet, and has taken it
                    // off the list. So its key was refused, and nobody would bring it anymore.
                    (space.memory.registered, space.memory.is_unsure) = (None, true);
                    space.begin_again(now, rules);
                }
                // Whoever has an account from the operator has it already.
                RegisterOutcome::Refused => match why {
                    Signing::First(_) if !space.has_created => {
                        space.has_created = true;
                        space.phase = Phase::Creating(why);
                    }
                    // Another device was faster, or the server knows the next name already, but not
                    // this device.
                    Signing::First(at) if at > 0 => {
                        space.first_at = at - 1;
                        space.phase = Phase::New;
                    }
                    _ => space.cannot_sign(now + rules.full_ms, unknown),
                },
            },
            (Phase::Creating(why), Response::CreateAccount(outcome)) => match outcome {
                // Sign the same again. The next refusal has another reason. An epoch may have begun
                // meanwhile, and then its place is another one.
                CreateAccountOutcome::Ok | CreateAccountOutcome::Refused => {
                    space.phase = match why {
                        Signing::First(_) => Phase::Unknown(now),
                        _ => Phase::Signing(why),
                    };
                }
                CreateAccountOutcome::LimitReached => {
                    space.cannot_sign(now + rules.full_ms, unknown);
                }
            },
            _ => space.begin_again(now, rules),
        }
    }

    fn registered(&mut self, place: Place, why: Signing, has_new: bool, now: u64) {
        let pause = self.rules.probe_ms;
        let Some(space) = self.spaces.get_mut(&place) else {
            return;
        };
        space.sign_at = 0;
        match why {
            Signing::Trial => {}
            Signing::Members(members) => {
                space.members_registered(members, has_new);
                space.phase = Phase::Open;
            }
            Signing::First(_) => {
                // If it still does not know the space, another list would not help.
                (space.has_first, space.sign_at) = (true, now + pause);
                space.phase = Phase::New;
            }
            Signing::Next => {
                space.names = space.next_tag().into_iter().collect();
                space.phase = match space.names.is_empty() {
                    true => Phase::New,
                    false => Phase::Hello,
                };
            }
            Signing::Empty => self.forget(place),
        }
    }

    /// Nobody needs the server anymore.
    fn forget(&mut self, place: Place) {
        self.spaces.remove(&place);
        self.out.push(MailAction::Tell {
            place,
            said: FromMail::Forget,
        });
    }

    fn on_got(&mut self, place: Place, ask: AskId, response: Response, now: u64) {
        let rules = self.rules;
        let Some(space) = self.spaces.get_mut(&place) else {
            return;
        };
        let Busy::Server(waiting, (group, job)) = &space.incoming else {
            return;
        };
        if *waiting != ask {
            return;
        }
        let (group, job) = (*group, job.clone());
        space.incoming = Busy::Idle;
        let (Job::Get { stream, from, last }, Response::Get(outcome)) = (job, response) else {
            return;
        };
        let GetOutcome::Pieces(pieces) = outcome else {
            // Something has to confirm this group.
            space.begin_again(now, rules);
            return;
        };
        // A server could send something else, or the same forever.
        let wanted = |number| (from..=last).contains(&number);
        let pieces: Vec<_> = (pieces.into_iter())
            .filter(|piece| wanted(piece.number))
            .collect();
        let end = pieces.iter().map(|piece| piece.number).max();
        let mut jobs: Vec<_> = (pieces.into_iter())
            .map(|piece| (group, Job::Take(piece.bytes)))
            .collect();
        if let Some(end) = end.filter(|&end| end < last) {
            let from = end + 1;
            jobs.push((group, Job::Get { stream, from, last }));
        }
        if let Some(at) = group.checked_sub(space.gone)
            && let Some(group) = space.groups.get_mut(at as usize)
        {
            group.left += jobs.len();
        }
        // In front of everything else, because what follows may build on it.
        for job in jobs.into_iter().rev() {
            space.jobs.push_front(job);
        }
        space.finish(group);
        let server = space.stock.server.key;
        self.is_busy(server, now);
    }

    fn on_put(&mut self, place: Place, ask: AskId, response: Response, now: u64) {
        let rules = self.rules;
        let Some(space) = self.spaces.get_mut(&place) else {
            return;
        };
        let Busy::Server(waiting, (what, number)) = space.outgoing else {
            return;
        };
        if waiting != ask {
            return;
        }
        space.outgoing = Busy::Idle;
        let Some(tag) = space.tag else {
            return;
        };
        match response {
            // It is refused if this device has put something else there, which says the same, or if
            // a new list has come. Then nothing more can be done under the old name.
            Response::Put(PutOutcome::Ok | PutOutcome::Refused | PutOutcome::TooLarge) => {
                space.put(stream(tag, what), number);
                if let (What::Log(_), Some((_, to))) = (what, space.memory.again) {
                    space.memory.again = (number < to).then_some((number, to));
                }
            }
            Response::Put(PutOutcome::Full | PutOutcome::RateLimited) => {
                space.full_until = now + rules.full_ms;
            }
            _ => space.begin_again(now, rules),
        }
    }

    fn on_done(&mut self, place: Place, ask: AskId, response: Response, now: u64) {
        let rules = self.rules;
        let Some(space) = self.spaces.get_mut(&place) else {
            return;
        };
        let Some((waiting, position)) = space.confirming else {
            return;
        };
        if waiting != ask {
            return;
        }
        space.confirming = None;
        match response {
            Response::Done(DoneOutcome::Ok) => {
                space.confirmed = space.confirmed.max(position);
                space.memory.position = space.memory.position.max(position);
            }
            // It is another server than the one that has said this position.
            _ => space.begin_again(now, rules),
        }
    }

    fn on_probe(&mut self, place: Place, ask: AskId, response: Response) {
        let Some(space) = self.spaces.get_mut(&place) else {
            return;
        };
        let Some((_, tag)) = space.probing.take_if(|(waiting, _)| *waiting == ask) else {
            return;
        };
        match response {
            Response::Hello(HelloOutcome::Welcome {
                limits,
                used_bytes,
                began_ms,
                ..
            }) => {
                space.welcome(limits, used_bytes, began_ms);
                // The store may be signing a list for the old name.
                space.waits = Busy::Idle;
                space.use_tag(tag);
            }
            _ if space.probes.is_empty() => space.probed += 1,
            _ => {}
        }
    }

    /// What the server says by itself.
    pub fn news(&mut self, server: ServerKey, news: News, now: u64) -> Vec<MailAction> {
        let (News::Pieces { tag, .. } | News::Behind { tag }) = &news;
        let tag = *tag;
        let mut is_new = false;
        self.each_of(server, |space| {
            if space.tag != Some(tag) {
                return;
            }
            is_new = true;
            match &news {
                News::Behind { .. } => space.missed = true,
                News::Pieces {
                    position, pieces, ..
                } => match space.phase {
                    Phase::New | Phase::Paused(_) | Phase::Hello | Phase::Unknown(_) => {}
                    // The answer is still on its way, or overtaken.
                    Phase::Listing if space.early.len() < MAX_EARLY_NEWS => {
                        space.early.push((*position, pieces.clone()));
                    }
                    Phase::Listing => space.missed = true,
                    _ => space.add_news(*position, pieces.clone()),
                },
            }
        });
        if is_new {
            self.is_busy(server, now);
        }
        self.go_on(now)
    }

    /// Time has passed.
    pub fn tick(&mut self, now: u64) -> Vec<MailAction> {
        self.go_on(now)
    }

    /// When [`Mailbox::tick`] has something to do, if nothing else happens. Whatever was due before
    /// `now` is done, or waits for something else.
    pub fn next_tick(&self, now: u64) -> Option<u64> {
        let mut times = Vec::new();
        for (key, server) in &self.servers {
            match server.line {
                Link::Away(at) => times.push(at),
                Link::Connecting => {}
                Link::Open => {
                    if self.saves && !server.is_closing {
                        times.push(server.busy_at + self.quiet_ms(server));
                    }
                    let spaces = self.spaces.values();
                    for space in spaces.filter(|space| space.stock.server.key == *key) {
                        self.times_of(space, &mut times);
                    }
                }
            }
        }
        times.extend(self.wanted.values().map(|at| at + MINUTE_MS));
        times.into_iter().filter(|&at| at > now).min()
    }

    fn times_of(&self, space: &Space, times: &mut Vec<u64>) {
        match space.phase {
            Phase::Paused(at) => times.push(at),
            Phase::Unknown(at) => times.extend([at, space.sign_at]),
            Phase::Open => {
                times.extend([space.confirm_at, space.sign_at, space.probe_at]);
                times.push(space.knows_at);
                times.push(space.full_until);
                times.extend(space.parked_until);
                times.extend(space.help.values().copied());
            }
            _ => {}
        }
    }

    fn quiet_ms(&self, server: &Server) -> u64 {
        match server.is_short {
            true => self.rules.short_ms,
            false => self.rules.idle_ms,
        }
    }

    /// Everything that can be done now.
    fn go_on(&mut self, now: u64) -> Vec<MailAction> {
        self.wanted.retain(|_, at| now < *at + MINUTE_MS);
        self.sync_servers(now);
        let places: Vec<_> = self.spaces.keys().copied().collect();
        for place in places {
            self.step(place, now);
        }
        self.end_quiet(now);
        for (&place, space) in &mut self.spaces {
            let (state, shown) = (space.state, space.shown);
            let same = ServerState {
                last_contact: shown.last_contact,
                ..state
            };
            let is_old = state.last_contact >= shown.last_contact.map(|at| at + SHOW_CONTACT_MS);
            if same != shown || is_old && state.last_contact.is_some() {
                space.shown = state;
                self.out.push(MailAction::State { place, state });
            }
        }
        std::mem::take(&mut self.out)
    }

    /// One connection for each server that any space needs.
    fn sync_servers(&mut self, now: u64) {
        let mut needed: BTreeMap<ServerKey, Vec<String>> = BTreeMap::new();
        for space in self.spaces.values() {
            let addresses = needed.entry(space.stock.server.key).or_default();
            for address in &space.stock.server.addresses {
                if !addresses.contains(address) {
                    addresses.push(address.clone());
                }
            }
        }
        let gone: Vec<_> = (self.servers.keys().copied())
            .filter(|key| !needed.contains_key(key))
            .collect();
        for key in gone {
            let server = self.servers.remove(&key).expect("just seen");
            self.asks.retain(|_, (of, ..)| *of != key);
            if !matches!(server.line, Link::Away(_)) {
                self.out.push(MailAction::Close(key));
            }
        }
        for (key, addresses) in needed {
            let server = self.servers.entry(key).or_insert(Server {
                addresses: Vec::new(),
                line: Link::Away(now),
                failures: 0,
                busy_at: now,
                is_short: false,
                is_closing: false,
                last_contact: None,
            });
            if server.addresses != addresses {
                server.addresses = addresses;
                if let Link::Away(_) = server.line {
                    server.line = Link::Away(now);
                }
            }
            let has_news = server.failures == 0 && {
                let mut spaces = self.spaces.values();
                // Another server would not help, and this one was there the last time.
                spaces.any(|space| {
                    space.stock.server.key == key && self.saves && space.has_news_while_resting(now)
                })
            };
            let server = self.servers.get_mut(&key).expect("just added");
            if let Link::Away(at) = server.line
                && (at <= now || has_news)
            {
                server.line = Link::Connecting;
                self.out.push(MailAction::Connect {
                    server: key,
                    addresses: server.addresses.clone(),
                });
            }
        }
        let on: BTreeMap<_, _> = (self.servers.iter())
            .map(|(&key, server)| (key, (server.line == Link::Open, server.last_contact)))
            .collect();
        for space in self.spaces.values_mut() {
            let (is_open, contact) = on[&space.stock.server.key];
            space.state.reachable = is_open;
            space.state.last_contact = space.state.last_contact.max(contact);
        }
    }

    fn step(&mut self, place: Place, now: u64) {
        let Some(space) = self.spaces.get(&place) else {
            return;
        };
        let key = space.stock.server.key;
        self.remember(place, now);
        let server = &self.servers[&key];
        if server.line != Link::Open || server.is_closing {
            return;
        }
        // Each step leads to the next one, until something has to be waited for.
        while self.step_phase(place, key, now) {}
        self.remember(place, now);
        if (self.spaces.get(&place)).is_none_or(|space| {
            !matches!(
                space.phase,
                Phase::Open | Phase::Signing(_) | Phase::Registering(_)
            )
        }) {
            return;
        }
        self.step_incoming(place, key, now);
        self.step_outgoing(place, now);
        self.step_confirm(place, key, now, false);
        self.remember(place, now);
    }

    /// Returns whether the next phase can begin at once.
    fn step_phase(&mut self, place: Place, server: ServerKey, now: u64) -> bool {
        let Some(space) = self.spaces.get_mut(&place) else {
            return false;
        };
        if !matches!(space.waits, Busy::Idle) {
            return false;
        }
        match space.phase {
            Phase::New => {
                space.forget_jobs();
                // Something may still be there under the last name, and is out of reach as soon as this
                // device has used a newer one.
                let last = space.memory.tag;
                let tags = space.stock.tags.iter().map(|&tag| to_box(tag));
                let (first, others): (Vec<_>, Vec<_>) = tags.partition(|&tag| Some(tag) == last);
                space.names = first.into_iter().chain(others).collect();
                space.phase = Phase::Hello;
                true
            }
            Phase::Paused(at) => {
                if now >= at {
                    space.phase = Phase::New;
                }
                now >= at
            }
            Phase::Hello => {
                let tag = space.names[0];
                self.ask_phase(place, server, Request::Hello(HelloRequest { tag }))
            }
            Phase::Unknown(at) => {
                if space.stock.is_leaving {
                    // It has deleted everything.
                    self.forget_if_open(place, now);
                    return false;
                }
                if space.may_have_account() && now >= space.sign_at {
                    let at = (space.stock.tags.len() - 1).min(space.first_at);
                    return self.sign(place, Signing::First(at), now);
                }
                if now >= at {
                    space.phase = Phase::New;
                    return true;
                }
                false
            }
            // Without the lines, all of it would be fetched.
            Phase::Listing if !space.has_lines() => false,
            Phase::Listing => {
                let tag = space.tag.expect("it has said Welcome");
                let have = Vec::new();
                self.ask_phase(place, server, Request::List(ListRequest { tag, have }))
            }
            // The store has to answer. If it is asked already, `waits` says so.
            Phase::Signing(why) => self.sign(place, why, now),
            Phase::Registering(_) => {
                space.phase = Phase::New;
                true
            }
            Phase::Creating(_) => {
                let Some(account) = space.account else {
                    space.phase = Phase::New;
                    return true;
                };
                let request = Request::CreateAccount(CreateAccountRequest {
                    account_key: account,
                    contact: None,
                });
                self.ask_phase(place, server, request)
            }
            Phase::Open => self.step_open(place, server, now),
        }
    }

    fn ask_phase(&mut self, place: Place, server: ServerKey, request: Request) -> bool {
        let ask = self.ask(server, place, Kind::Phase, request);
        let space = self.spaces.get_mut(&place).expect("just seen");
        space.waits = Busy::Server(ask, ());
        false
    }

    /// Whether the list has to be another one, or the name.
    fn step_open(&mut self, place: Place, server: ServerKey, now: u64) -> bool {
        let rules = self.rules;
        let space = self.spaces.get_mut(&place).expect("just seen");
        if !space.has_lines() {
            return false;
        }
        if space.missed && matches!(space.incoming, Busy::Idle) && space.groups.is_empty() {
            let tag = space.tag.expect("the phase is open");
            space.use_tag(tag);
            return true;
        }
        let can_sign = space.may_have_account() && now >= space.sign_at;
        let is_done = !space.has_own_out() && matches!(space.outgoing, Busy::Idle);
        if space.stock.is_leaving {
            // Everything was fetched and confirmed, and the entry that removes the server is there.
            let has_all = space.has_fetched_all() && space.finished <= space.confirmed;
            if !has_all || !is_done {
                return false;
            }
            return match space.memory.has_account {
                // The last own piece has to be confirmed too, or it stays there.
                Some(false) if !space.has_looked => {
                    let tag = space.tag.expect("the phase is open");
                    space.use_tag(tag);
                    true
                }
                Some(false) => self.forget_if_open(place, now),
                None => can_sign && self.sign(place, Signing::Trial, now),
                Some(true) if space.log_gone => can_sign && self.sign(place, Signing::Empty, now),
                Some(true) if now >= space.probe_at => {
                    space.probe_at = now + rules.look_ms;
                    let tag = space.tag.expect("the phase is open");
                    space.use_tag(tag);
                    true
                }
                Some(true) => false,
            };
        }
        if space.is_behind() {
            if space.memory.has_account.is_none() && can_sign {
                return self.sign(place, Signing::Trial, now);
            }
            // From then on, nothing more can be fetched under this name.
            if !space.can_leave_tag() || space.probing.is_some() {
                return false;
            }
            if space.probes.is_empty() && now >= space.probe_at {
                let pause = (rules.probe_ms >> 4) << space.probed.min(4);
                space.probe_at = now + pause.max(1);
                let tags = space.stock.tags.iter().map(|&tag| to_box(tag));
                space.probes = tags.take_while(|&tag| Some(tag) != space.tag).collect();
            }
            if let Some(tag) = space.probes.pop_front() {
                let request = Request::Hello(HelloRequest { tag });
                let ask = self.ask(server, place, Kind::Probe, request);
                let space = self.spaces.get_mut(&place).expect("just seen");
                space.probing = Some((ask, tag));
                return false;
            }
            let has_account = space.memory.has_account == Some(true);
            // Another device has not done it yet.
            let knows_all = now >= space.knows_at;
            // Who is not in the list for this name would never hear of the next one.
            let members = space.stock.members;
            if has_account && can_sign && knows_all && space.memory.registered != Some(members) {
                return self.sign(place, Signing::Members(members), now);
            }
            if has_account && can_sign && is_done && space.probed > 0 && knows_all {
                return self.sign(place, Signing::Next, now);
            }
            return false;
        }
        let members = space.stock.members;
        // Something that is still to be fetched can have another member in it.
        let is_new = space.memory.registered != Some(members) && now >= space.knows_at;
        if can_sign && is_new && space.can_leave_tag() {
            return self.sign(place, Signing::Members(members), now);
        }
        false
    }

    fn forget_if_open(&mut self, place: Place, now: u64) -> bool {
        match self.open.contains(&place.database) {
            true => self.forget(place),
            false => self.want(place.database, now),
        }
        false
    }

    /// Returns false, because the store has to answer first.
    fn sign(&mut self, place: Place, why: Signing, now: u64) -> bool {
        if !self.open.contains(&place.database) {
            self.want(place.database, now);
            return false;
        }
        let space = self.spaces.get_mut(&place).expect("just seen");
        let current = space.tag;
        let (tag, replaces) = match why {
            Signing::First(at) => {
                let tags = &space.stock.tags;
                (to_box(tags[at.min(tags.len() - 1)]), None)
            }
            Signing::Next => match space.next_tag() {
                Some(next) => (next, current),
                None => {
                    space.phase = Phase::Open;
                    return false;
                }
            },
            Signing::Trial | Signing::Members(_) | Signing::Empty => {
                (current.unwrap_or(space.newest()), None)
            }
        };
        space.phase = Phase::Signing(why);
        // Whoever is not in this list although it is a member may lack any part of the log.
        space.signed_log = match space.stock.lacks {
            0 => space.log_line().map_or(0, |line| line.last),
            _ => 0,
        };
        let id = self.question(place, Kind::Phase, |id| FromMail::Sign {
            id,
            tag: from_box(tag),
            replaces: replaces.map(from_box),
            is_empty: why == Signing::Empty,
        });
        let space = self.spaces.get_mut(&place).expect("just seen");
        space.waits = Busy::Store(id, ());
        false
    }

    fn want(&mut self, database: DatabaseId, now: u64) {
        if !self.open.contains(&database) && !self.wanted.contains_key(&database) {
            self.wanted.insert(database, now);
            self.out.push(MailAction::Want(database));
        }
    }

    fn step_incoming(&mut self, place: Place, server: ServerKey, now: u64) {
        let space = self.spaces.get_mut(&place).expect("just seen");
        if !matches!(space.incoming, Busy::Idle) {
            return;
        }
        if space.parked_until.is_some_and(|at| at <= now) {
            (space.parked_until, space.parked) = (None, 0);
        }
        // What the store could not take is at the end.
        if space.jobs.len() <= space.parked {
            return;
        }
        let Some(tag) = space.tag else {
            return;
        };
        let is_open = self.open.contains(&place.database);
        let space = self.spaces.get_mut(&place).expect("just seen");
        match &space.jobs[0] {
            (_, Job::Take(_)) if !is_open => self.want(place.database, now),
            (_, Job::Take(bytes)) => {
                let bytes = bytes.clone();
                let id = self.question(place, Kind::Incoming, |id| FromMail::Take {
                    id,
                    tag: from_box(tag),
                    bytes,
                });
                let space = self.spaces.get_mut(&place).expect("just seen");
                let job = space.jobs.pop_front().expect("just seen");
                space.incoming = Busy::Store(id, job);
            }
            &(_, Job::Get { stream, from, last }) => {
                // A single number can have several contents, and all of them have to come at once.
                let max_bytes = match from == last {
                    true => MAX_GET_BYTES as u32,
                    false => GET_BYTES,
                };
                let request = Request::Get(GetRequest {
                    tag,
                    stream,
                    from,
                    max_bytes,
                });
                let ask = self.ask(server, place, Kind::Incoming, request);
                let space = self.spaces.get_mut(&place).expect("just seen");
                let job = space.jobs.pop_front().expect("just seen");
                space.incoming = Busy::Server(ask, job);
            }
        }
    }

    fn step_outgoing(&mut self, place: Place, now: u64) {
        let (from, to) = self.rules.help_ms;
        let random = self.random();
        let space = self.spaces.get_mut(&place).expect("just seen");
        if !matches!(space.outgoing, Busy::Idle) {
            return;
        }
        let pause = || from + (((to - from) * u64::from(random)) >> 32);
        let Some((what, after)) = space.next_out(now, pause) else {
            return;
        };
        if !self.open.contains(&place.database) {
            return self.want(place.database, now);
        }
        let id = self.question(place, Kind::Outgoing, |id| FromMail::Load {
            id,
            what,
            after,
        });
        let space = self.spaces.get_mut(&place).expect("just seen");
        space.outgoing = Busy::Store(id, (what, after));
    }

    fn step_confirm(&mut self, place: Place, server: ServerKey, now: u64, at_once: bool) {
        let space = self.spaces.get_mut(&place).expect("just seen");
        let (Some(tag), position) = (space.tag, space.finished) else {
            return;
        };
        let is_time = at_once || now >= space.confirm_at || space.stock.is_leaving;
        if position <= space.confirmed || space.confirming.is_some() || !is_time {
            return;
        }
        space.confirm_at = now + CONFIRM_EVERY_MS;
        let request = Request::Done(DoneRequest { tag, position });
        let ask = self.ask(server, place, Kind::Done, request);
        let space = self.spaces.get_mut(&place).expect("just seen");
        space.confirming = Some((ask, position));
    }

    /// Tell the store what it has to know, if it is open.
    fn remember(&mut self, place: Place, now: u64) {
        if !self.open.contains(&place.database) {
            if (self.spaces.get(&place))
                .is_some_and(|space| space.tag.is_some() && !space.has_lines())
            {
                self.want(place.database, now);
            }
            return;
        }
        let Some(space) = self.spaces.get_mut(&place) else {
            return;
        };
        if let Some(tag) = space.tag
            && space.told != Some(tag)
        {
            space.told = Some(tag);
            let said = FromMail::At { tag: from_box(tag) };
            self.out.push(MailAction::Tell { place, said });
        }
        // Writing it costs more than sending something twice, so only when all is quiet or confirmed.
        let space = self.spaces.get_mut(&place).expect("just seen");
        let is_time = space.finished == space.confirmed && space.confirming.is_none();
        if !is_time || !matches!(space.outgoing, Busy::Idle) {
            return;
        }
        let memory = space.memory.encode();
        if memory != space.saved {
            space.saved.clone_from(&memory);
            let said = FromMail::Remember { memory };
            self.out.push(MailAction::Tell { place, said });
        }
    }

    /// While saving energy, end connections on which nothing happens.
    fn end_quiet(&mut self, now: u64) {
        if !self.saves {
            return;
        }
        let keys: Vec<_> = self.servers.keys().copied().collect();
        for key in keys {
            let server = &self.servers[&key];
            if server.line != Link::Open {
                continue;
            }
            let places: Vec<_> = (self.spaces.iter())
                .filter(|(_, space)| space.stock.server.key == key)
                .map(|(&place, _)| place)
                .collect();
            if !server.is_closing {
                let is_over = now >= server.busy_at + self.quiet_ms(server);
                if !is_over || !places.iter().all(|place| self.spaces[place].is_quiet(now)) {
                    continue;
                }
                for &place in &places {
                    if self.spaces[&place].phase == Phase::Open {
                        self.step_confirm(place, key, now, true);
                    }
                }
                self.servers.get_mut(&key).expect("just seen").is_closing = true;
            }
            if self.asks.values().any(|(of, ..)| *of == key) {
                continue;
            }
            for &place in &places {
                self.remember(place, now);
            }
            self.out.push(MailAction::Close(key));
            let server = self.servers.get_mut(&key).expect("just seen");
            server.line = Link::Away(now + self.rules.rest_ms);
            (server.is_closing, server.is_short) = (false, true);
            self.drop_line(key);
            self.each_of(key, |space| space.state.reachable = false);
        }
    }
}

#[cfg(test)]
#[path = "mailbox_tests.rs"]
mod tests;
