//! Exchange with the other devices of each space.
//!
//! There is one [`Session`] for each space, and only the thread that writes uses them. A message is
//! divided into jobs of that thread with one transaction each, so an app never waits for more than
//! one of them.
//!
//! What others are told was saved before: the sessions read it from the database.
//!
//! **Nobody waits for another space.** If the histories of one differ, only this one stops. A problem
//! of this device, such as a full disk, stops none: it tries again after a pause that becomes longer.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use frt_sync::apply::Refusal;
use frt_sync::contact::{Address, Contact};
use frt_sync::crypto::{ConnectionKey, DeviceKey, PersonKey, SpaceTag};
use frt_sync::decide::{Admission, Decided, Draft, Signed, Signer, Wish, admission};
use frt_sync::errors::{Error, Result as SyncResult, Stop};
use frt_sync::exchange::{Handled, Outgoing, Session, Work};
use frt_sync::governance::{DeviceRecord, GovOp, LogPayload};
use frt_sync::identity::{INVITATION_SECS, Invitation, JoinRequest};
use frt_sync::join::{NewInvitation, create_invitation};
use frt_sync::mail::{SignersDue, ToMail};
use frt_sync::message::{
    Have, JoinResponse, LeaveRequest, MESSAGE_LIMIT, Message, RemovedNotice, WireMessage,
};
use frt_sync::names::{Name, PersonCard};
use frt_sync::ordered::MIN_PORTION;
use frt_sync::outside::{CannotLeave, Leaving, Outside};
use frt_sync::schema::Schema;
use frt_sync::server::Server;
use frt_sync::tx::{Limit, OutboxEntry, OutboxState, Tx};

use crate::copies::{Copies, Wanted};
use crate::housekeeping::Housekeeping;
use crate::limits::Deadline;
use crate::outside::{Host, Outsiders, Stage, What};
use crate::own::{ExchangeTx, Own, Role};
use crate::reader::Reader;
use crate::turns::Source;

mod mail;

use mail::Mail;
pub use mail::WantedList;

/// Messages that wait for the thread. The next one gets [`Delivered::Busy`].
const MAX_WAITING: usize = 256;
/// The same for all of them together. A longer one is taken if no other one waits.
const MAX_WAITING_BYTES: usize = 16 << 20;
/// Others hear of own changes at most once in so many milliseconds.
const TELL_MS: u64 = 50;
/// While somebody is looking, so many times come at once, and then again as often as usual. Without
/// an end, others would take this device for one that wants to flood them.
const MAX_AT_ONCE: u64 = 20;
/// With many own changes that wait, a few new entries of others wait so many milliseconds for more.
/// Taking them means undoing and repeating all of the own ones, for one entry as for many.
const COLLECT_MS: u64 = 1_000;
/// The first pause after a problem of this device. Each one is twice as long as the one before.
const PAUSE_MS: u64 = 1_000;
const MAX_PAUSE_MS: u64 = 60_000;
/// Whoever has sent too much hears what this device has after so many milliseconds. What was ignored
/// can be the last thing that it wanted to say.
const IGNORED_MS: u64 = 1_000;
/// How often a transaction is tried again because somebody began to follow a table meanwhile.
const MAX_RACES: usize = 3;
/// How often a decision is signed again because its number was taken.
const MAX_SIGNATURES: usize = 20;

/// Gets everything that the store has to say to the host. Mostly it is called on the thread that
/// writes, so it must not wait for anything.
pub type SyncEvents = Arc<dyn Fn(SyncEvent) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncEvent {
    /// Send this to a device. If it is lost, say that the device was [lost](crate::store::Store::lost)
    /// and [reached](crate::store::Store::reached) again.
    Message { space: u64, out: Box<Outgoing> },
    /// Whom to connect because of a space, and how to recognize messages for it.
    Partners {
        space: u64,
        tags: BTreeSet<SpaceTag>,
        contacts: BTreeMap<DeviceKey, Contact>,
        /// Those that are no longer members. If they come, they only get their notice.
        removed: Vec<RemovedDevice>,
        /// See [`SyncEvent::Members`].
        invited_until: Option<u64>,
        /// Has invited this device, and does not know yet how to reach it. For the host, this device
        /// is a stranger until it has said yes to a request to join. `contacts` can have it too.
        host: Option<Host>,
    },
    /// Nobody has to be connected for this space anymore.
    SpaceGone { space: u64 },
    /// Comes first after [`crate::store::Store::connect_anew`]. There are no others, also if the
    /// store has crashed before it could say that one is gone.
    Spaces { all: BTreeSet<u64> },
    /// Comes when something happens to a space that is not here, see [`crate::outside`].
    Outside { space: u64, stage: Stage },
    /// The answer to a request to join. The device is not a partner yet, or its answer has no other
    /// way.
    Answer {
        space: u64,
        to: DeviceKey,
        message: Box<WireMessage>,
    },
    /// A device wants to join, with an invitation that seems right. Somebody with the key of the
    /// person has to agree, see [`Store::admission`](crate::store::Store::admission).
    Asked {
        space: u64,
        request: Box<JoinRequest>,
    },
    /// A device wants to be removed, and has not been yet. This device may be able to do it.
    LeaveAsked {
        space: u64,
        request: Box<LeaveRequest>,
    },
    /// Comes for each space before [`Store::open`](crate::store::Store::open) returns, and after each
    /// change.
    Members {
        space: u64,
        /// What its owners call it.
        name: Option<Name>,
        members: Vec<Member>,
        /// Until when somebody may still come with an invitation, as Unix time in seconds. Also with
        /// one that was used, as long as its device has not told its contact. It can be in the past.
        invited_until: Option<u64>,
        /// So this device has somebody to talk with, also if there is no other one.
        has_server: bool,
        /// Somebody has told this device that it is no longer a member, although `members` can still
        /// contain it. The store does not remember this when it closes.
        is_removed: bool,
    },
    /// [`Store::space_state`](crate::store::Store::space_state) is different now. If several of these
    /// wait, one is enough.
    State { space: u64 },
    /// For the mailbox of a space, see [`frt_sync::mail`]. Only the sync service needs it.
    Mail { space: u64, said: Box<ToMail> },
    /// The server has to hear who may use it. Somebody with the key of the person signs it, see
    /// [`Store::list_signed`](crate::store::Store::list_signed).
    ListWanted { space: u64, list: Box<WantedList> },
    /// The key that signs for the server of a space has to be changed. Somebody with the key of the person
    /// decides it, with [`Wish::SetSigners`].
    SignersWanted { space: u64, due: Box<SignersDue> },
    /// A problem of this device. The store tries again by itself. The text can contain private data.
    Failed { space: u64, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub person: PersonKey,
    pub role: Role,
    /// What the person wants to be called. Others can have the same name.
    pub name: Option<Name>,
    /// Those that were not removed.
    pub devices: Vec<DeviceKey>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedDevice {
    pub device: DeviceKey,
    /// `None` if it never had a contact.
    pub connection: Option<ConnectionKey>,
    /// Signed by this device, ready to be sent.
    pub notice: WireMessage,
}

/// How far a space has come.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpaceState {
    /// What its owners call it.
    pub name: Option<Name>,
    /// The number of the last own change.
    pub own_last: u64,
    /// The own changes up to this number have their final place.
    pub confirmed_through: u64,
    /// At least one other device has the own changes up to this number. Everywhere but on the home, that
    /// is the same, because the home has them.
    pub arrived_through: u64,
    /// Own changes that do not apply at the moment. Only the home can say whether they will.
    pub blocked: Vec<u64>,
    /// Own changes that did not apply at their final place. This also happens to decisions about
    /// members, for example if somebody else was faster.
    pub refused: Vec<u64>,
    pub stopped: Option<Stop>,
    /// Keeps messages for devices that are off.
    pub server: Option<ServerInUse>,
    /// The device that decides the order.
    pub home: DeviceKey,
    /// Who has removed this device. The rows are here only until the store has saved that they go.
    pub removed_by: Option<PersonKey>,
    /// Devices of the own person that this device has let in, and that the home has not confirmed yet.
    /// They are in no list of members, but get in as soon as the home is there.
    pub joining: Vec<DeviceKey>,
    /// All others. Those of the own person come first.
    pub devices: Vec<DeviceState>,
}

/// The server of a space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInUse {
    pub server: Server,
    /// An owner has removed it. This device still has to tell it or to ask it something.
    pub is_leaving: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceState {
    pub device: DeviceKey,
    /// The computer that it is on, once it has said so.
    pub connection: Option<ConnectionKey>,
    pub connected: bool,
    /// Unix time in milliseconds. `None` if there was no contact since the store was opened.
    pub last_contact_ms: Option<u64>,
}

/// What the store does with a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivered {
    Taken,
    /// Too many are waiting. Offer it again later, and read nothing else from there meanwhile.
    Busy,
    /// It is damaged, or for no space of this store.
    Refused,
}

/// What has become of a decision about members or devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// As the own change with this number. On the home it counts now. Everywhere else, the home can
    /// still refuse it, see [`SpaceState::refused`].
    Saved { number: u64 },
    /// Another change has got its number meanwhile. Nothing was saved.
    Again,
    /// The rules do not allow it. Nothing was saved.
    Refused,
}

/// Where the store gets the time from.
#[derive(Debug, Clone, Default)]
pub enum Clock {
    #[default]
    System,
    /// Unix time in milliseconds. For tests, which call
    /// [`Store::sync_now`](crate::store::Store::sync_now) after they have changed it.
    Manual(Arc<AtomicU64>),
}

impl Clock {
    /// Unix time in milliseconds.
    fn unix_ms(&self) -> u64 {
        match self {
            Clock::System => {
                let since = SystemTime::now().duration_since(UNIX_EPOCH);
                since.map_or(0, |since| since.as_millis() as u64)
            }
            Clock::Manual(ms) => ms.load(Ordering::Acquire),
        }
    }
}

/// What others can look at while the thread works. Nobody holds the lock for long.
#[derive(Default)]
struct Shared {
    waiting: VecDeque<(u64, Waiting, usize)>,
    waiting_bytes: usize,
    connected: BTreeSet<DeviceKey>,
    contact_ms: BTreeMap<DeviceKey, u64>,
    spaces: BTreeMap<u64, Known>,
}

/// What another device has said, or what the server had.
enum Waiting {
    Message(Box<WireMessage>),
    Mail {
        id: u32,
        tag: SpaceTag,
        bytes: Vec<u8>,
    },
}

impl Shared {
    fn has_room(&self, bytes: usize) -> bool {
        let full = self.waiting_bytes + bytes > MAX_WAITING_BYTES;
        self.waiting.len() < MAX_WAITING && (!full || self.waiting.is_empty())
    }
}

/// What was told last about a space.
#[derive(Default)]
struct Known {
    /// Without the devices.
    state: SpaceState,
    /// Own changes have their final place at once.
    is_home: bool,
    members: Vec<Member>,
    tags: BTreeSet<SpaceTag>,
    contacts: BTreeMap<DeviceKey, Contact>,
    removed: BTreeMap<DeviceKey, (Option<ConnectionKey>, RemovedNotice)>,
    invited_until: Option<u64>,
}

impl Known {
    fn devices(&self) -> impl Iterator<Item = DeviceKey> {
        self.members
            .iter()
            .flat_map(|member| member.devices.iter().copied())
    }
}

/// Only for the thread that writes.
#[derive(Default)]
struct Working {
    spaces: BTreeMap<u64, Space>,
    /// What it has saved a part of.
    current: Option<Current>,
    /// How this device can be reached.
    reachable: Option<(ConnectionKey, Vec<Address>)>,
    /// When the thread is woken next.
    wakes: Option<(u64, Deadline)>,
}

struct Current {
    space: u64,
    work: Box<Work>,
    /// The number of the piece, if it came from the server.
    mail: Option<u32>,
}

struct Space {
    session: Session,
    mail: Mail,
    /// When others may hear of the next own changes, if nobody is looking.
    free_ms: u64,
    /// Own changes that nobody has heard of.
    tell_at: Option<u64>,
    /// Messages that say that somebody has a few new entries, and until when they wait for more.
    held: BTreeMap<DeviceKey, WireMessage>,
    held_until: Option<u64>,
    /// Whose messages were ignored, and when to speak to them again.
    ignored: BTreeSet<DeviceKey>,
    ignored_until: Option<u64>,
    /// After a problem of this device.
    again_at: Option<u64>,
    pause_ms: u64,
}

impl Space {
    fn new(session: Session) -> Self {
        Self {
            session,
            mail: Mail::default(),
            free_ms: 0,
            tell_at: None,
            held: BTreeMap::new(),
            held_until: None,
            ignored: BTreeSet::new(),
            ignored_until: None,
            again_at: None,
            pause_ms: PAUSE_MS,
        }
    }

    /// When others may hear of own changes.
    fn may_tell_at(&self, visible: bool) -> u64 {
        let earlier = if visible {
            (MAX_AT_ONCE - 1) * TELL_MS
        } else {
            0
        };
        self.free_ms.saturating_sub(earlier)
    }

    fn next(&self) -> Option<u64> {
        let times = [
            self.tell_at,
            self.held_until,
            self.ignored_until,
            self.again_at,
        ];
        times.into_iter().flatten().min()
    }

    /// The same, or when the service has to hear what there is for the mailbox. That changes nothing
    /// for other devices.
    fn next_with_mail(&self) -> Option<u64> {
        self.next().into_iter().chain(self.mail.next()).min()
    }
}

pub(crate) struct Exchange {
    own: Arc<Own>,
    schema: Arc<Schema>,
    clock: Clock,
    /// The limits of a session need a time that never goes back.
    opened: (Instant, u64),
    events: Option<SyncEvents>,
    housekeeping: Arc<Housekeeping>,
    reader: Arc<Reader>,
    visible: AtomicBool,
    shared: Mutex<Shared>,
    working: Mutex<Working>,
    /// What the person of this device wants to be called.
    card: Mutex<Option<PersonCard>>,
    copies: Copies,
    outside: Outsiders,
    /// Those that can continue, from when the store was opened.
    joins: Vec<JoinResponse>,
    /// Jobs and answers that were begun and are not done.
    open: AtomicUsize,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

/// See [`SpaceState::joining`].
fn let_in(
    outbox: &[OutboxEntry],
    person: PersonKey,
    known: &BTreeMap<DeviceKey, DeviceRecord>,
) -> Vec<DeviceKey> {
    let mut joining = BTreeSet::new();
    for own in outbox {
        let LogPayload::Governance(signed) = &own.payload else {
            continue;
        };
        match &signed.op {
            GovOp::AddDevice { cert } if cert.person == person => {
                joining.insert(cert.device);
            }
            GovOp::RemoveDevice { device, .. } => {
                joining.remove(device);
            }
            _ => {}
        }
    }
    joining.retain(|device| !known.contains_key(device));
    joining.into_iter().collect()
}

fn no_space(space: u64) -> Error {
    Error::Device(format!("space {space} does not exist"))
}

/// Work with the session of a space.
type Step<'a, T> = &'a mut dyn FnMut(&mut Session, &mut ExchangeTx<'_>) -> SyncResult<T>;

// What anybody can call.
impl Exchange {
    pub(crate) fn new(
        own: Arc<Own>,
        clock: Clock,
        events: Option<SyncEvents>,
        housekeeping: Arc<Housekeeping>,
        reader: Arc<Reader>,
    ) -> SyncResult<Arc<Self>> {
        let copies = Copies::new(own.open_donor()?);
        let opened = (Instant::now(), clock.unix_ms());
        let sync = Arc::new(Self {
            schema: Arc::new(own.schema().tables().clone()),
            clock,
            opened,
            events,
            housekeeping,
            reader,
            visible: AtomicBool::new(false),
            shared: Mutex::default(),
            working: Mutex::default(),
            card: Mutex::default(),
            copies,
            outside: Outsiders::new(),
            joins: own.unfinished_joins()?,
            open: AtomicUsize::new(0),
            own,
        });
        for space in sync.own.spaces()? {
            sync.add_space(&mut lock(&sync.working), space);
            sync.look_at(space)?;
        }
        Ok(sync)
    }

    /// Tell the host about everything that was here before. When this returns, it knows the members of
    /// each space.
    pub(crate) fn start(self: &Arc<Self>) {
        let spaces: Vec<_> = lock(&self.shared).spaces.keys().copied().collect();
        for &space in &spaces {
            self.tell_members(space);
        }
        match self.own.outside() {
            Ok(outside) => {
                for (space, record) in outside {
                    self.outside.begin(self, space, What::Kept(record));
                }
            }
            Err(err) => self.has_failed(0, &err),
        }
        self.job(move |sync| {
            for &space in &spaces {
                sync.tell_partners(space);
            }
            let working = &mut *lock(&sync.working);
            for space in spaces {
                sync.delete_if_removed(working, space);
            }
            sync.wake_later(working);
        });
    }

    /// Whoever makes the connections is new, and knows nothing. No device is connected anymore.
    pub(crate) fn connect_anew(self: &Arc<Self>) {
        let connected = lock(&self.shared).connected.clone();
        for device in connected {
            self.lost(device);
        }
        self.job(|sync| {
            sync.event(SyncEvent::Spaces { all: sync.all() });
            // Collected again, because another thread can have begun with one before the list was out.
            for space in sync.all() {
                sync.tell_partners(space);
            }
            let working = &mut *lock(&sync.working);
            sync.mail_anew(working);
            sync.wake_later(working);
        });
    }

    /// The spaces that are here, and those that are on their way in or out.
    fn all(&self) -> BTreeSet<u64> {
        let mut spaces: BTreeSet<_> = lock(&self.shared).spaces.keys().copied().collect();
        let outside = self.outside.all_seen().into_iter();
        let outside = outside.filter(|(_, seen)| seen.stage != Stage::Deleting);
        spaces.extend(outside.map(|(space, _)| space));
        spaces
    }

    /// Do at once what waits for a better moment, because the store is about to end.
    pub(crate) fn hurry(self: &Arc<Self>) {
        self.job(|sync| {
            {
                let now = sync.now_ms();
                let working = &mut *lock(&sync.working);
                for space in working.spaces.values_mut() {
                    space.held_until = space.held_until.map(|_| now);
                    space.ignored_until = space.ignored_until.map(|_| now);
                    space.mail.due = space.mail.due.map(|_| now);
                    if space.tell_at.is_some() {
                        space.free_ms = 0;
                    }
                }
            }
            sync.tick();
        });
    }

    /// What this device has of each space, signed, for whoever asks while the store does not run. A
    /// space is missing if something in it still waits.
    pub(crate) fn last_haves(self: &Arc<Self>) -> SyncResult<BTreeMap<u64, WireMessage>> {
        self.run(|sync| {
            let working = &mut *lock(&sync.working);
            let mut busy: BTreeSet<u64> = {
                let shared = lock(&sync.shared);
                let waiting = shared.waiting.iter().map(|(space, ..)| *space);
                let me = sync.own.identity().device();
                // Somebody may have them already, and only a store that runs can hear of it.
                let only_here = shared.spaces.iter().filter(|(_, known)| {
                    known.is_home
                        && known.state.arrived_through < known.state.own_last
                        && known.devices().any(|device| device != me)
                });
                waiting.chain(only_here.map(|(space, _)| *space)).collect()
            };
            busy.extend(working.current.iter().map(|current| current.space));
            let mut haves = BTreeMap::new();
            for (&number, space) in &working.spaces {
                if busy.contains(&number) || space.next().is_some() {
                    continue;
                }
                // The next contact starts the store if there is none.
                if let Ok(have) = space.session.last_have(&sync.own.exchange(number)) {
                    haves.insert(number, have);
                }
            }
            Ok(haves)
        })
    }

    pub(crate) fn close(&self) {
        self.outside.close();
        self.copies.close();
        lock(&self.working).wakes = None;
    }

    pub(crate) fn unix_ms(&self) -> u64 {
        self.clock.unix_ms()
    }

    /// Goes only forward.
    pub(crate) fn now_ms(&self) -> u64 {
        match self.clock {
            Clock::System => self.opened.1 + self.opened.0.elapsed().as_millis() as u64,
            Clock::Manual(_) => self.unix_ms(),
        }
    }

    /// Without it, somebody calls [`Exchange::sync_now`] when the time has changed.
    pub(crate) fn has_real_time(&self) -> bool {
        matches!(self.clock, Clock::System)
    }

    pub(crate) fn outside(&self) -> &Outsiders {
        &self.outside
    }

    /// Something that is no work of a session has failed.
    pub(crate) fn has_failed(&self, space: u64, err: &Error) {
        if matches!(err, Error::Full(_)) {
            self.housekeeping.needs_room();
        }
        let reason = err.to_string();
        self.event(SyncEvent::Failed { space, reason });
    }

    pub(crate) fn unfinished_joins(&self) -> &[JoinResponse] {
        &self.joins
    }

    pub(crate) fn own(&self) -> &Own {
        &self.own
    }

    /// Let the thread that writes do something, once it is the turn of the exchange.
    fn job(self: &Arc<Self>, job: impl FnOnce(&Arc<Self>) + Send + 'static) {
        let Some(writer) = self.own.writer() else {
            return;
        };
        let sync = Arc::clone(self);
        self.work_begins();
        // It fails only if the store closes.
        let _ = writer.start(Source::Sync, move |_| {
            if catch_unwind(AssertUnwindSafe(|| job(&sync))).is_err() {
                sync.recover();
            }
            sync.work_ends();
        });
    }

    pub(crate) fn work_begins(&self) {
        self.open.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn work_ends(&self) {
        self.open.fetch_sub(1, Ordering::AcqRel);
    }

    /// Whether nothing happens until the next message, call, or moment that something waits for.
    pub(crate) fn is_quiet(&self) -> bool {
        self.open.load(Ordering::Acquire) == 0
    }

    pub(crate) fn deliver(self: &Arc<Self>, bytes: &[u8]) -> Delivered {
        let Ok(wire) = WireMessage::decode(bytes) else {
            return Delivered::Refused;
        };
        let mut shared = lock(&self.shared);
        let here = |space: u64| Some(space).filter(|space| shared.spaces.contains_key(space));
        let space = match &wire.message {
            Message::RemovedNotice(notice) => here(notice.space),
            Message::JoinRequest(request) => here(request.space),
            Message::LeaveRequest(request) => here(request.space),
            // Only for spaces that are not here.
            Message::JoinResponse(_) | Message::Preview(_) | Message::SnapshotPart(_) => None,
            message => message.space_tag().and_then(|tag| {
                let mut spaces = shared.spaces.iter();
                spaces
                    .find(|(_, known)| known.tags.contains(&tag))
                    .map(|(&space, _)| space)
            }),
        };
        let Some(space) = space else {
            drop(shared);
            return match self.outside.space_of(&wire.message) {
                Some(space) => self.outside.deliver(self, space, wire),
                None => Delivered::Refused,
            };
        };
        match &wire.message {
            Message::SnapshotRequest(request) => {
                drop(shared);
                if wire.verify().is_err() {
                    return Delivered::Refused;
                }
                let wanted = Wanted::Part(*request);
                return self.copies.ask(self, space, wire.from, wanted);
            }
            Message::JoinRequest(request) => {
                drop(shared);
                if wire.verify().is_err() || wire.from != request.cert.device {
                    return Delivered::Refused;
                }
                let request = request.clone();
                self.job(move |sync| sync.on_join_request(request));
                return Delivered::Taken;
            }
            Message::LeaveRequest(request) => {
                drop(shared);
                if wire.verify().is_err() || wire.from != request.device {
                    return Delivered::Refused;
                }
                let request = request.clone();
                self.job(move |sync| sync.on_leave_request(request));
                return Delivered::Taken;
            }
            _ => {}
        }
        if let Message::Have(have) = &wire.message
            && have.contacts.contains_key(&self.own.identity().device())
            && self.outside.seen(space).is_some()
        {
            // It ends the record of the join, which is only about the connection.
            let _ = self.outside.deliver(self, space, wire.clone());
        }
        if !shared.has_room(bytes.len()) {
            return Delivered::Busy;
        }
        shared.waiting_bytes += bytes.len();
        let message = Waiting::Message(Box::new(wire));
        shared.waiting.push_back((space, message, bytes.len()));
        drop(shared);
        // As many jobs wait as messages. A message with several parts adds one for each other part.
        self.job(|sync| sync.take());
        Delivered::Taken
    }

    pub(crate) fn reached(self: &Arc<Self>, device: DeviceKey, turn: Option<u64>) {
        self.job(move |sync| {
            let spaces = {
                let mut shared = lock(&sync.shared);
                shared.connected.insert(device);
                shared.contact_ms.insert(device, sync.unix_ms());
                shared.spaces.keys().copied().collect::<Vec<_>>()
            };
            sync.outside.reached(sync, device, turn);
            let working = &mut *lock(&sync.working);
            for space in spaces {
                sync.connect(working, space, device);
                sync.tell_contact(space, device);
            }
            sync.wake_later(working);
        });
    }

    pub(crate) fn lost(self: &Arc<Self>, device: DeviceKey) {
        self.job(move |sync| {
            {
                let mut shared = lock(&sync.shared);
                if shared.connected.remove(&device) {
                    shared.contact_ms.insert(device, sync.unix_ms());
                }
            }
            sync.outside.lost(sync, device);
            let working = &mut *lock(&sync.working);
            let spaces: Vec<_> = working.spaces.keys().copied().collect();
            for number in spaces {
                // If this was the home, others can carry what it does not have yet.
                let messages =
                    sync.attempt(working, number, &mut |session, tx| session.lost(tx, device));
                sync.send(number, messages.unwrap_or_default());
                if let Some(space) = working.spaces.get_mut(&number) {
                    space.held.remove(&device);
                }
                sync.tell_contact(number, device);
            }
            sync.wake_later(working);
        });
    }

    /// Whether somebody looks at an app of this store. Then others hear of changes at once.
    pub(crate) fn set_visible(self: &Arc<Self>, visible: bool) {
        self.visible.store(visible, Ordering::Release);
        if visible {
            self.job(|sync| sync.tick());
        }
    }

    pub(crate) fn set_reachable(self: &Arc<Self>, key: ConnectionKey, addresses: Vec<Address>) {
        self.job(move |sync| {
            let working = &mut *lock(&sync.working);
            working.reachable = Some((key, addresses));
            let spaces: Vec<_> = working.spaces.keys().copied().collect();
            for space in spaces {
                sync.renew_contact(working, space);
            }
            sync.wake_later(working);
        });
    }

    pub(crate) fn set_card(self: &Arc<Self>, card: PersonCard) -> SyncResult<()> {
        if card.person != self.own.identity().person() || card.verify().is_err() {
            return Err(Error::Device("this is not the name of this person".into()));
        }
        {
            let mut known = lock(&self.card);
            if !card.replaces(known.as_ref()) {
                return Ok(());
            }
            *known = Some(card);
        }
        self.job(move |sync| {
            let working = &mut *lock(&sync.working);
            let spaces: Vec<_> = working.spaces.keys().copied().collect();
            for space in spaces {
                sync.renew_card(working, space);
            }
            sync.wake_later(working);
        });
        Ok(())
    }

    /// What the person of this device wants to be called, if they have said it.
    pub(crate) fn card(&self) -> Option<PersonCard> {
        lock(&self.card).clone()
    }

    /// Do what was waiting for this time.
    pub(crate) fn sync_now(self: &Arc<Self>) {
        self.job(|sync| sync.tick());
        if !self.has_real_time() {
            self.outside.look(self);
        }
    }

    pub(crate) fn state(&self, space: u64) -> Option<SpaceState> {
        let shared = lock(&self.shared);
        let known = shared.spaces.get(&space)?;
        let mut state = known.state.clone();
        let (me, person) = (self.own.identity().device(), self.own.identity().person());
        let (own, others): (Vec<_>, Vec<_>) =
            (known.members.iter()).partition(|member| member.person == person);
        let devices = own.into_iter().chain(others);
        let devices = devices.flat_map(|member| member.devices.iter().copied());
        state.devices = (devices.filter(|&device| device != me))
            .map(|device| DeviceState {
                device,
                connection: known.contacts.get(&device).map(|it| it.cert.connection),
                connected: shared.connected.contains(&device),
                last_contact_ms: shared.contact_ms.get(&device).copied(),
            })
            .collect();
        Some(state)
    }

    /// Why each own change in [`SpaceState::refused`] did not apply.
    pub(crate) fn refusals(
        self: &Arc<Self>,
        space: u64,
    ) -> SyncResult<BTreeMap<u64, Option<Refusal>>> {
        self.run(move |sync| sync.own.exchange(space).refused())
    }

    /// Unix time in milliseconds of this device at which something is due, if anything is. With a
    /// [`Clock::Manual`], somebody has to call [`Exchange::sync_now`] then.
    pub(crate) fn next_ms(&self) -> Option<u64> {
        let working = lock(&self.working);
        working
            .spaces
            .values()
            .filter_map(Space::next_with_mail)
            .min()
    }

    pub(crate) fn members(&self, space: u64) -> Option<Vec<Member>> {
        let shared = lock(&self.shared);
        shared.spaces.get(&space).map(|known| known.members.clone())
    }
}

// Decisions. Whoever makes them waits here for the thread, and never the other way round.
impl Exchange {
    /// Run something on the thread that writes and wait for it.
    pub(crate) fn run<T: Send + 'static>(
        self: &Arc<Self>,
        job: impl FnOnce(&Arc<Self>) -> SyncResult<T> + Send + 'static,
    ) -> SyncResult<T> {
        let sync = Arc::clone(self);
        let writer = self.own.writer();
        let result = writer.and_then(|writer| {
            writer.run(Source::Sync, move |_| {
                let result = catch_unwind(AssertUnwindSafe(|| job(&sync)));
                result.unwrap_or_else(|_| {
                    sync.recover();
                    Err(Error::Bug("panic while saving a decision".into()))
                })
            })
        });
        result.unwrap_or_else(|| {
            let text = "the store is closed, or must be opened again";
            Err(Error::Unknown(text.into()))
        })
    }

    /// Do something that was added to the database, such as a new space.
    pub(crate) fn create(
        self: &Arc<Self>,
        space: u64,
        create: impl FnOnce(&Own) -> crate::errors::Result<()> + Send + 'static,
    ) -> crate::errors::Result<()> {
        let created = self.run(move |sync| {
            let created = create(&sync.own);
            if created.is_ok() {
                let working = &mut *lock(&sync.working);
                sync.add_space(working, space);
                sync.look_at(space)?;
                sync.tell_members(space);
                sync.tell_partners(space);
                sync.renew_contact(working, space);
                sync.renew_card(working, space);
                sync.connect_all(working, space);
                sync.wake_later(working);
            }
            Ok(created)
        });
        created?
    }

    pub(crate) fn draft(self: &Arc<Self>, space: u64, wish: Wish) -> SyncResult<Draft> {
        self.run(move |sync| {
            let working = &mut *lock(&sync.working);
            let draft = sync.with(working, space, &mut |session, tx| {
                Draft::new(session, tx, &wish)
            })?;
            sync.signing_begins();
            Ok(draft)
        })
    }

    pub(crate) fn decide(self: &Arc<Self>, draft: Draft, signed: Signed) -> SyncResult<Decision> {
        self.run(move |sync| {
            let (space, number) = (draft.space, draft.number);
            // The apps wait until this job is done anyway.
            if let Some(writer) = sync.own.writer() {
                writer.signing_ends();
            }
            let working = &mut *lock(&sync.working);
            let decided = sync.with(working, space, &mut |session, tx| {
                draft.clone().save(session, tx, signed.clone())
            })?;
            Ok(match decided {
                Decided::Saved(messages) => {
                    sync.send(space, messages);
                    sync.has_changed(working, space);
                    sync.wake_later(working);
                    Decision::Saved { number }
                }
                Decided::Again => Decision::Again,
                Decided::Refused => Decision::Refused,
            })
        })
    }

    pub(crate) fn govern(
        self: &Arc<Self>,
        space: u64,
        wish: &Wish,
        signer: &dyn Signer,
    ) -> SyncResult<Decision> {
        for _ in 0..MAX_SIGNATURES {
            let draft = self.draft(space, wish.clone())?;
            let signed = draft.sign(signer);
            match self.decide(draft, signed)? {
                Decision::Again => {}
                decision => return Ok(decision),
            }
        }
        Ok(Decision::Again)
    }

    pub(crate) fn invite(
        self: &Arc<Self>,
        space: u64,
        new: NewInvitation,
    ) -> SyncResult<Invitation> {
        self.run(move |sync| {
            let me = sync.own.identity();
            let (person, device) = (me.person(), me.device());
            let working = &mut *lock(&sync.working);
            let invitation = sync.with(working, space, &mut |_, tx| {
                create_invitation(tx, space, person, device, new.clone())
            })?;
            // Somebody who is not a member yet can come from now on.
            sync.has_changed(working, space);
            sync.wake_later(working);
            Ok(invitation)
        })
    }

    pub(crate) fn admit(
        self: &Arc<Self>,
        request: &JoinRequest,
        signer: &dyn Signer,
    ) -> SyncResult<Option<JoinResponse>> {
        for _ in 0..MAX_SIGNATURES {
            let (space, owner, asked) = (request.space, signer.person(), request.clone());
            if self.members(space).is_none() {
                return Ok(None);
            }
            let step = self.run(move |sync| {
                let now_secs = sync.unix_ms() / 1_000;
                let working = &mut *lock(&sync.working);
                let step = sync.with(working, space, &mut |session, tx| {
                    admission(session, tx, owner, &asked, now_secs)
                })?;
                sync.wait_for_signature(&step);
                Ok(step)
            })?;
            match step {
                Admission::Answer(response) => return Ok(Some(*response)),
                Admission::Key(key) => return key.answer(signer).map(Some),
                Admission::Look { .. } => return Ok(None),
                Admission::Admit(draft) => {
                    let signed = draft.sign(signer);
                    if self.decide(*draft, signed)? == Decision::Refused {
                        return Ok(None);
                    }
                }
            }
        }
        Err(Error::Device("own changes were always faster".into()))
    }

    /// What to do with a request, without a signer. `None` if there is no such space.
    pub(crate) fn admission(
        self: &Arc<Self>,
        request: JoinRequest,
    ) -> SyncResult<Option<Admission>> {
        let space = request.space;
        if self.members(space).is_none() {
            return Ok(None);
        }
        let step = self.run(move |sync| {
            let now_secs = sync.unix_ms() / 1_000;
            let owner = sync.own.identity().person();
            let working = &mut *lock(&sync.working);
            let step = sync.with(working, space, &mut |session, tx| {
                admission(session, tx, owner, &request, now_secs)
            })?;
            sync.wait_for_signature(&step);
            Ok(step)
        });
        step.map(Some)
    }

    fn wait_for_signature(&self, step: &Admission) {
        if matches!(step, Admission::Admit(_)) {
            self.signing_begins();
        }
    }

    /// An app that writes all the time would otherwise always be faster than the signature.
    fn signing_begins(&self) {
        if let Some(writer) = self.own.writer() {
            writer.signing_begins();
        }
    }

    /// Say something to a device that has asked to join.
    pub(crate) fn answer(&self, space: u64, to: DeviceKey, answer: Message) {
        let message = WireMessage::sign(self.own.identity().secret(), answer);
        let message = Box::new(message);
        self.event(SyncEvent::Answer { space, to, message });
    }

    /// Whether anything can begin for an invitation here.
    fn is_free(&self, space: u64) -> SyncResult<()> {
        if self.members(space).is_some() {
            return Err(Error::Device("this space is here already".into()));
        }
        let seen = self.outside.seen(space);
        match seen.map(|seen| seen.stage) {
            Some(Stage::Leaving { .. } | Stage::Deleting) => {
                Err(Error::Device("this device is leaving the space".into()))
            }
            _ => Ok(()),
        }
    }

    /// Ask what a space is. The answer comes as an event.
    pub(crate) fn look_at_invitation(self: &Arc<Self>, invitation: Invitation) -> SyncResult<()> {
        let space = invitation.space;
        self.is_free(space)?;
        if self.outside.seen(space).is_none() {
            let what = What::Look(Box::new(invitation));
            self.outside.begin(self, space, what);
        }
        Ok(())
    }

    /// Returns once the invitation is saved.
    pub(crate) fn join(self: &Arc<Self>, invitation: Invitation) -> SyncResult<()> {
        let space = invitation.space;
        self.is_free(space)?;
        self.run(move |sync| {
            let record = Outside::Joining(Box::new(invitation));
            sync.own.set_outside(space, Some(&record))?;
            sync.outside.begin(sync, space, What::Kept(record));
            Ok(())
        })
    }

    /// Returns once the space is not here anymore. Its rows are deleted after that.
    pub(crate) fn leave(
        self: &Arc<Self>,
        request: LeaveRequest,
    ) -> SyncResult<Result<(), CannotLeave>> {
        let space = request.space;
        if self.members(space).is_none() {
            // Not in the job, which has to wait for it.
            self.outside.stop(self, space)?;
            // Otherwise the copy was complete just before.
            if self.members(space).is_none() {
                return Ok(Ok(()));
            }
        }
        self.run(move |sync| {
            let me = sync.own.identity();
            if request.device != me.device() || request.person != me.person() {
                return Err(Error::Bug("the request is not about this device".into()));
            }
            let was_removed = (lock(&sync.shared).spaces.get(&space))
                .is_some_and(|known| known.state.removed_by.is_some());
            let invitation = match sync.own.outside()?.remove(&space) {
                Some(Outside::Joining(invitation)) => Some(*invitation),
                _ => None,
            };
            let working = &mut *lock(&sync.working);
            let leaving = sync.with(working, space, &mut |session, tx| {
                if was_removed {
                    return Ok(Ok(Outside::Deleting));
                }
                let members = session.expected_members(tx)?;
                let contacts = tx.contacts()?.into_values();
                let leaving = Leaving::new(request.clone(), &members, contacts, invitation.clone());
                Ok(leaving.map(|leaving| Outside::Leaving(Box::new(leaving))))
            })?;
            let record = match leaving {
                Ok(record) => record,
                Err(cannot) => return Ok(Err(cannot)),
            };
            sync.let_go(working, space, record)?;
            Ok(Ok(()))
        })
    }
}

// Everything from here on runs on the thread that writes.
impl Exchange {
    /// This device is no longer in a space. First it saves that, so that the rows also go after a crash.
    fn let_go(
        self: &Arc<Self>,
        working: &mut Working,
        space: u64,
        record: Outside,
    ) -> SyncResult<()> {
        self.own.leave_space(space, &record)?;
        let known = working.spaces.remove(&space);
        if known.is_some_and(|known| known.mail.has_server()) {
            // The service must not ask the server for it anymore.
            self.say_mail(space, ToMail::Nothing);
        }
        if (working.current.as_ref()).is_some_and(|current| current.space == space) {
            working.current = None;
        }
        {
            let mut shared = lock(&self.shared);
            shared.spaces.remove(&space);
            let mut left = 0;
            shared.waiting.retain(|(about, _, bytes)| {
                let stays = *about != space;
                left += if stays { *bytes } else { 0 };
                stays
            });
            shared.waiting_bytes = left;
        }
        self.outside.begin(self, space, What::Kept(record));
        Ok(())
    }

    /// Somebody who may do that has removed this device. So its copy goes, without asking anybody. The
    /// device knows it from a notice, or from the entry of the log, which the mailbox can have.
    fn delete_if_removed(self: &Arc<Self>, working: &mut Working, space: u64) {
        let known = working.spaces.get(&space);
        let has_notice = known.is_some_and(|known| known.session.received_removal().is_some());
        let has_entry = (lock(&self.shared).spaces.get(&space))
            .is_some_and(|known| known.state.removed_by.is_some());
        if (has_notice || has_entry)
            && let Err(err) = self.let_go(working, space, Outside::Deleting)
        {
            // It tries it again after the pause.
            self.failed(working, space, &err);
        }
    }

    /// Whether this device is the home and first has to learn again what it has decided before.
    pub(crate) fn has_lost_entries(&self, space: u64, tx: &impl Tx) -> SyncResult<bool> {
        let meta = tx.meta()?.ok_or_else(|| no_space(space))?;
        let working = lock(&self.working);
        let space = working.spaces.get(&space).ok_or_else(|| no_space(space))?;
        Ok(meta.home == self.own.identity().device() && space.session.has_lost_entries(&meta))
    }

    /// An app has saved a change. The others hear of it, and also of those that follow soon.
    pub(crate) fn saved(self: &Arc<Self>, number: u64, change: u64) {
        {
            let mut shared = lock(&self.shared);
            let Some(known) = shared.spaces.get_mut(&number) else {
                return;
            };
            known.state.own_last = change;
            if known.is_home {
                known.state.confirmed_through = change;
            }
        }
        let working = &mut *lock(&self.working);
        let Some(space) = working.spaces.get_mut(&number) else {
            return;
        };
        if !space.session.partners().is_empty() && space.tell_at.is_none() {
            let now = self.now_ms();
            let next = space.may_tell_at(self.visible.load(Ordering::Acquire));
            space.tell_at = Some(next.max(now));
        }
        if space.mail.has_server() {
            self.mail_changes(working, number);
        }
        self.event(SyncEvent::State { space: number });
        self.wake_later(working);
    }

    pub(crate) fn event(&self, event: SyncEvent) {
        if let Some(events) = &self.events {
            events(event);
        }
    }

    pub(crate) fn send(&self, space: u64, messages: Vec<Outgoing>) {
        for out in messages {
            let out = Box::new(out);
            self.event(SyncEvent::Message { space, out });
        }
    }

    /// A job has ended in a panic. Sessions can be in any state then, but they hold nothing that
    /// cannot be asked for again.
    fn recover(self: &Arc<Self>) {
        if self.own.is_doubtful() {
            self.own
                .request_reopen("panic while saving changes of others".into());
            return;
        }
        let working = &mut *lock(&self.working);
        working.current = None;
        let spaces: Vec<_> = working.spaces.keys().copied().collect();
        for space in spaces {
            self.add_space(working, space);
            self.failed(working, space, &Error::Bug("panic in the exchange".into()));
        }
        self.wake_later(working);
    }

    fn add_space(&self, working: &mut Working, space: u64) {
        let secret = self.own.identity().secret().clone();
        let session = Session::new(Arc::clone(&self.schema), space, secret);
        let mut new = Space::new(session);
        if let Some(old) = working.spaces.get(&space) {
            new.pause_ms = old.pause_ms;
        }
        working.spaces.insert(space, new);
        lock(&self.shared).spaces.entry(space).or_default();
    }

    /// Run a step of a session, again if only a race was in the way.
    fn with<T>(&self, working: &mut Working, space: u64, step: Step<'_, T>) -> SyncResult<T> {
        let session = working
            .spaces
            .get_mut(&space)
            .map(|space| &mut space.session);
        let session = session.ok_or_else(|| no_space(space))?;
        session.set_now_ms(self.now_ms());
        let mut left = MAX_RACES;
        loop {
            match step(session, &mut self.own.exchange(space)) {
                Err(Error::Raced) if left > 0 => left -= 1,
                result => return result,
            }
        }
    }

    /// The same for something that nobody waits for.
    fn attempt<T>(&self, working: &mut Working, space: u64, step: Step<'_, T>) -> Option<T> {
        match self.with(working, space, step) {
            Ok(done) => Some(done),
            Err(Error::Stop(_)) => {
                // The session has saved it.
                self.has_changed(working, space);
                self.tell_why(working, space);
                None
            }
            Err(err) => {
                self.failed(working, space, &err);
                None
            }
        }
    }

    /// Show the home why this space has stopped, if the home is connected.
    fn tell_why(&self, working: &mut Working, space: u64) {
        let proof = self.with(working, space, &mut |session, tx| {
            let home = tx.meta()?.map(|meta| meta.home);
            if !home.is_some_and(|home| lock(&self.shared).connected.contains(&home)) {
                return Ok(Vec::new());
            }
            session.proof(tx)
        });
        match proof {
            Ok(proof) => self.send(space, proof),
            Err(err) => self.event(SyncEvent::Failed {
                space,
                reason: err.to_string(),
            }),
        }
    }

    /// Messages may be missing now. Beginning again with everybody who is connected replaces them.
    fn failed(&self, working: &mut Working, number: u64, err: &Error) {
        if matches!(err, Error::Full(_)) {
            self.housekeeping.needs_room();
        }
        if let Some(space) = working.spaces.get_mut(&number) {
            space.again_at = Some(self.now_ms() + space.pause_ms);
            space.pause_ms = (space.pause_ms * 2).min(MAX_PAUSE_MS);
        }
        let reason = err.to_string();
        self.event(SyncEvent::Failed {
            space: number,
            reason,
        });
    }

    /// The next part of a message, or of a piece that the server had.
    fn take(self: &Arc<Self>) {
        let working = &mut *lock(&self.working);
        let current = working.current.take().or_else(|| self.next(working));
        let Some(mut current) = current else {
            self.wake_later(working);
            return;
        };
        let (space, mail) = (current.space, current.mail);
        let step = self.attempt(working, space, &mut |session, tx| {
            session.go_on(tx, &mut current.work)
        });
        let is_done = match step {
            Some(None) => {
                working.current = Some(current);
                self.job(|sync| sync.take());
                self.wake_later(working);
                return;
            }
            Some(Some(messages)) => {
                self.finished(working, space, messages);
                true
            }
            None => false,
        };
        if let Some(id) = mail {
            let later = !is_done;
            self.say_mail(space, ToMail::Taken { id, later });
        }
        if is_done {
            self.delete_if_removed(working, space);
        }
        self.wake_later(working);
    }

    /// Begin with what waits next. Returns what is left to do of it.
    fn next(self: &Arc<Self>, working: &mut Working) -> Option<Current> {
        let (space, next) = {
            let mut shared = lock(&self.shared);
            let (space, next, bytes) = shared.waiting.pop_front()?;
            shared.waiting_bytes -= bytes;
            if let Waiting::Message(wire) = &next
                && shared.connected.contains(&wire.from)
            {
                shared.contact_ms.insert(wire.from, self.unix_ms());
            }
            (space, next)
        };
        let (work, mail) = match next {
            Waiting::Message(wire) => {
                if self.hold(working, space, &wire) {
                    return None;
                }
                (self.begin(working, space, &wire)?, None)
            }
            Waiting::Mail { id, tag, bytes } => {
                let work = self.take_mail(working, space, id, tag, &bytes)?;
                (work, Some(id))
            }
        };
        Some(Current { space, work, mail })
    }

    /// Returns what is left to do of a message.
    fn begin(
        self: &Arc<Self>,
        working: &mut Working,
        space: u64,
        wire: &WireMessage,
    ) -> Option<Box<Work>> {
        let handled = self.attempt(working, space, &mut |session, tx| session.begin(tx, wire));
        self.remember_ignored(working, space);
        match handled? {
            Handled::More(work) => Some(work),
            Handled::Done(messages) => {
                self.send(space, messages);
                // Most of these change nothing that others can see.
                let says_nothing = match &wire.message {
                    Message::Have(have) => !self.is_first_copy(space, have),
                    _ => false,
                };
                if !says_nothing {
                    self.has_changed(working, space);
                }
                if matches!(wire.message, Message::RemovedNotice(_)) {
                    self.delete_if_removed(working, space);
                }
                None
            }
        }
    }

    /// Whether this is the home, and somebody else has more of its changes than it knew before.
    fn is_first_copy(&self, space: u64, have: &Have) -> bool {
        let theirs = have.seen.get(&self.own.identity().device()).copied();
        let shared = lock(&self.shared);
        let known = shared.spaces.get(&space).filter(|known| known.is_home);
        known.is_some_and(|known| {
            theirs.unwrap_or(0).min(known.state.own_last) > known.state.arrived_through
        })
    }

    fn remember_ignored(&self, working: &mut Working, number: u64) {
        let Some(space) = working.spaces.get_mut(&number) else {
            return;
        };
        let ignored = space.session.take_ignored();
        if !ignored.is_empty() {
            space.ignored.extend(ignored);
            let until = self.now_ms() + IGNORED_MS;
            space.ignored_until.get_or_insert(until);
        }
    }

    fn finished(&self, working: &mut Working, number: u64, messages: Vec<Outgoing>) {
        if let Some(space) = working.spaces.get_mut(&number) {
            space.pause_ms = PAUSE_MS;
        }
        self.send(number, messages);
        self.has_changed(working, number);
    }

    /// Whether to wait before asking for the entries that a message offers, because there will
    /// soon be more of them.
    fn hold(&self, working: &mut Working, number: u64, wire: &WireMessage) -> bool {
        let Message::Have(have) = &wire.message else {
            return false;
        };
        let Some(space) = working.spaces.get_mut(&number) else {
            return false;
        };
        let own = {
            let shared = lock(&self.shared);
            let Some(known) = shared.spaces.get(&number) else {
                return false;
            };
            if !known.devices().any(|device| device == wire.from) {
                return false;
            }
            // Taking entries that confirm own changes leaves fewer to repeat.
            let me = self.own.identity().device();
            if have
                .seen
                .get(&me)
                .is_some_and(|&seen| seen > known.state.confirmed_through)
            {
                return false;
            }
            (known.state.own_last).saturating_sub(known.state.confirmed_through)
        };
        if own <= MIN_PORTION as u64 {
            return false;
        }
        let end = self.own.exchange(number).meta();
        let Ok(Some(meta)) = end else {
            return false;
        };
        let new = have.log_number.saturating_sub(meta.log_number);
        if new == 0 || new >= own.min(MESSAGE_LIMIT.count as u64) || wire.verify().is_err() {
            return false;
        }
        // Messages can overtake each other.
        let end = |wire: &WireMessage| match &wire.message {
            Message::Have(have) => have.log_number,
            _ => 0,
        };
        let held = space.held.entry(wire.from).or_insert_with(|| wire.clone());
        if end(held) <= end(wire) {
            *held = wire.clone();
        }
        let until = self.now_ms() + COLLECT_MS;
        space.held_until.get_or_insert(until);
        true
    }

    /// Do everything whose time has come.
    fn tick(self: &Arc<Self>) {
        let working = &mut *lock(&self.working);
        let now = self.now_ms();
        let visible = self.visible.load(Ordering::Acquire);
        let is_due = |at: Option<u64>| at.is_some_and(|at| at <= now);
        let spaces: Vec<_> = working.spaces.keys().copied().collect();
        for number in spaces {
            let Some(space) = working.spaces.get_mut(&number) else {
                continue;
            };
            let tells = space.tell_at.is_some() && space.may_tell_at(visible) <= now;
            let (asks, again) = (is_due(space.held_until), is_due(space.again_at));
            let ignored = if is_due(space.ignored_until) {
                space.ignored_until = None;
                std::mem::take(&mut space.ignored)
            } else {
                BTreeSet::new()
            };
            if tells {
                space.tell_at = None;
                space.free_ms = space.free_ms.max(now) + TELL_MS;
            } else if space.tell_at.is_some() {
                // This is later than before if nobody is looking anymore.
                space.tell_at = Some(space.may_tell_at(visible));
            }
            let held = if asks || again {
                space.held_until = None;
                std::mem::take(&mut space.held)
            } else {
                BTreeMap::new()
            };
            if is_due(space.mail.next()) {
                self.tell_mail(working, number);
            }
            let Some(space) = working.spaces.get_mut(&number) else {
                continue;
            };
            if again {
                space.again_at = None;
                self.delete_if_removed(working, number);
                if working.spaces.contains_key(&number) {
                    self.connect_all(working, number);
                }
                continue;
            }
            for wire in held.into_values() {
                self.begin(working, number, &wire);
            }
            for device in ignored {
                if lock(&self.shared).connected.contains(&device) {
                    self.connect(working, number, device);
                }
            }
            if tells
                && let Some(messages) =
                    self.attempt(working, number, &mut |session, tx| session.announce(tx))
            {
                self.send(number, messages);
            }
        }
        self.wake_later(working);
    }

    /// Make sure that [`Exchange::tick`] is called when the next thing is due.
    fn wake_later(self: &Arc<Self>, working: &mut Working) {
        let now = self.now_ms();
        if working.wakes.as_ref().is_some_and(|(at, _)| *at <= now) {
            working.wakes = None;
        }
        let Some(next) = working
            .spaces
            .values()
            .filter_map(Space::next_with_mail)
            .min()
        else {
            return;
        };
        if next <= now {
            // A job of its own, so that whoever has this turn does not pay for it.
            self.job(|sync| sync.tick());
            return;
        }
        let earlier = working.wakes.as_ref().is_none_or(|(at, _)| next < *at);
        if matches!(self.clock, Clock::System) && earlier {
            let at = Instant::now() + Duration::from_millis(next - now);
            let sync = Arc::downgrade(self);
            let wake = move || {
                if let Some(sync) = sync.upgrade() {
                    sync.sync_now();
                }
            };
            working.wakes = Some((next, self.reader.deadlines().at(at, wake)));
        }
    }

    fn on_join_request(self: &Arc<Self>, request: JoinRequest) {
        let (space, device) = (request.space, request.cert.device);
        let now_secs = self.unix_ms() / 1_000;
        let owner = self.own.identity().person();
        let working = &mut *lock(&self.working);
        let step = self.attempt(working, space, &mut |session, tx| {
            admission(session, tx, owner, &request, now_secs)
        });
        match step {
            Some(Admission::Answer(response)) => {
                self.answer(space, device, Message::JoinResponse(*response));
            }
            Some(Admission::Look { members }) => {
                let wanted = Wanted::Preview { members };
                // If too many wait, it asks again.
                let _ = self.copies.ask(self, space, device, wanted);
            }
            Some(Admission::Admit(_) | Admission::Key(_)) => {
                let request = Box::new(request);
                self.event(SyncEvent::Asked { space, request });
            }
            None => {}
        }
        self.wake_later(working);
    }

    fn on_leave_request(self: &Arc<Self>, request: LeaveRequest) {
        let (space, device) = (request.space, request.device);
        let is_member = (lock(&self.shared).spaces.get(&space)).is_some_and(|known| {
            let mut members = known.members.iter();
            members.any(|m| m.person == request.person && m.devices.contains(&device))
        });
        if is_member && request.verify().is_ok() {
            let request = Box::new(request);
            self.event(SyncEvent::LeaveAsked { space, request });
        } else if !is_member {
            self.answer_stranger(space, device);
        }
    }

    /// The copy of a space has become the space itself.
    pub(crate) fn move_in(self: &Arc<Self>, space: u64) -> SyncResult<()> {
        self.run(move |sync| {
            let working = &mut *lock(&sync.working);
            sync.add_space(working, space);
            sync.look_at(space)?;
            sync.tell_members(space);
            sync.tell_partners(space);
            sync.renew_contact(working, space);
            sync.renew_card(working, space);
            sync.connect_all(working, space);
            sync.wake_later(working);
            Ok(())
        })
    }

    /// `host` has said yes, so it listens to this device now.
    pub(crate) fn meet(self: &Arc<Self>, space: u64, host: DeviceKey) {
        self.job(move |sync| {
            let working = &mut *lock(&sync.working);
            if lock(&sync.shared).connected.contains(&host) {
                sync.connect(working, space, host);
            }
            sync.wake_later(working);
        });
    }

    /// Whether this device knows how to reach a member.
    pub(crate) fn has_contact(&self, space: u64, device: DeviceKey) -> bool {
        let shared = lock(&self.shared);
        (shared.spaces.get(&space)).is_some_and(|known| known.contacts.contains_key(&device))
    }

    /// `host` knows how to reach this device, so it is a partner like all others.
    pub(crate) fn has_moved_in(self: &Arc<Self>, space: u64, host: Option<DeviceKey>) {
        self.tell_partners(space);
        if let Some(host) = host {
            self.meet(space, host);
        }
    }

    fn connect(&self, working: &mut Working, space: u64, device: DeviceKey) {
        if self.outside.waits_for(space, device) {
            return;
        }
        let messages = self.attempt(working, space, &mut |session, tx| {
            let Some(meta) = tx.meta()? else {
                return Ok(Vec::new());
            };
            if device == session.member().device || !tx.devices()?.contains_key(&device) {
                return Ok(Vec::new());
            }
            // It says nothing anymore, except to its home.
            if meta.stopped.is_some() && device != meta.home {
                return Ok(Vec::new());
            }
            session.connect(tx, device)
        });
        self.send(space, messages.unwrap_or_default());
    }

    fn connect_all(&self, working: &mut Working, space: u64) {
        let connected = lock(&self.shared).connected.clone();
        for device in connected {
            self.connect(working, space, device);
        }
    }

    /// Tell a device that it was removed, if it was.
    pub(crate) fn answer_stranger(self: &Arc<Self>, space: u64, device: DeviceKey) {
        self.job(move |sync| {
            let active = (lock(&sync.shared).spaces.get(&space))
                .is_some_and(|known| known.devices().any(|known| known == device));
            if !active {
                sync.connect(&mut lock(&sync.working), space, device);
            }
        });
    }

    /// Sign how this device can be reached now, if that is known.
    fn renew_contact(&self, working: &mut Working, space: u64) {
        let Some((key, addresses)) = working.reachable.clone() else {
            return;
        };
        let now_secs = self.unix_ms() / 1_000;
        let messages = self.attempt(working, space, &mut |session, tx| {
            if tx.meta()?.is_none_or(|meta| meta.stopped.is_some()) {
                return Ok(Vec::new());
            }
            let me = session.member().device;
            let known = tx.contacts()?.remove(&me);
            if known.is_some_and(|c| c.cert.connection == key && c.addresses == addresses) {
                return Ok(Vec::new());
            }
            let number = session.next_contact_number(tx, now_secs)?;
            let contact = Contact::sign(session.secret(), key, addresses.clone(), number)
                .map_err(|err| Error::Device(format!("these addresses cannot be sent: {err:?}")))?;
            session.set_contact(tx, contact)
        });
        self.send(space, messages.unwrap_or_default());
        self.has_changed(working, space);
    }

    /// Tell the others what the person wants to be called, if they have not heard it from here yet.
    fn renew_card(&self, working: &mut Working, space: u64) {
        let Some(card) = self.card() else {
            return;
        };
        let messages = self.attempt(working, space, &mut |session, tx| {
            let is_open = tx.meta()?.is_some_and(|meta| meta.stopped.is_none());
            if !is_open || !card.replaces(tx.cards()?.get(&card.person)) {
                return Ok(Vec::new());
            }
            session.set_card(tx, &card)
        });
        self.send(space, messages.unwrap_or_default());
        self.has_changed(working, space);
    }

    /// Something was saved in a space. Tell the host what is different.
    fn has_changed(&self, working: &mut Working, space: u64) {
        let told = {
            let shared = lock(&self.shared);
            shared.spaces.get(&space).map(|known| {
                (
                    known.state.clone(),
                    known.members.clone(),
                    known.tags.clone(),
                    known.contacts.clone(),
                    known.removed.clone(),
                    known.invited_until,
                )
            })
        };
        let Some((state, members, tags, contacts, removed, invited)) = told else {
            return;
        };
        if let Err(err) = self.look_at(space) {
            self.failed(working, space, &err);
            return;
        }
        // `state` is from before.
        let has_server = (lock(&self.shared).spaces.get(&space))
            .is_some_and(|known| known.state.server.is_some());
        let had_server = (working.spaces.get(&space)).is_some_and(|it| it.mail.has_server());
        if has_server || had_server {
            self.mail_changes(working, space);
        }
        let removed_by = (working.spaces.get(&space))
            .and_then(|space| space.session.received_removal())
            .map(|notice| notice.by);
        let changed = {
            let mut shared = lock(&self.shared);
            let known = shared.spaces.entry(space).or_default();
            known.state.removed_by = removed_by.or(known.state.removed_by);
            let is_removed = known.state.removed_by.is_some();
            [
                known.state != state,
                known.members != members
                    || known.state.name != state.name
                    || known.state.server.is_some() != state.server.is_some(),
                known.tags != tags || known.contacts != contacts || known.removed != removed,
                known.invited_until != invited,
                is_removed != state.removed_by.is_some(),
            ]
        };
        if changed[1] || changed[3] || changed[4] {
            self.tell_members(space);
        }
        if changed[1] {
            // Somebody who is connected can be new here.
            let connected = lock(&self.shared).connected.clone();
            let partners = working
                .spaces
                .get(&space)
                .map(|space| space.session.partners().clone());
            let partners = partners.unwrap_or_default();
            for device in connected.difference(&partners) {
                let is_member = (lock(&self.shared).spaces.get(&space))
                    .is_some_and(|known| known.devices().any(|known| known == *device));
                if is_member {
                    self.connect(working, space, *device);
                }
            }
        }
        if changed[2] || changed[3] {
            self.tell_partners(space);
        }
        if changed[0] {
            self.event(SyncEvent::State { space });
        }
    }

    /// Read what the host can know about a space.
    fn look_at(&self, space: u64) -> SyncResult<()> {
        let me = self.own.identity().device();
        let tx = self.own.exchange(space);
        let meta = tx.meta()?.ok_or_else(|| no_space(space))?;
        let devices = tx.devices()?;
        // From the mailbox, a device can get the entry that removes it before it meets anybody. That
        // is the last one that it can read.
        let removed_by = match devices.get(&me) {
            Some(own) if !own.active => {
                let last = tx.log(meta.log_number, Limit::count(1))?;
                let by = last.first().and_then(|entry| devices.get(&entry.device));
                by.map(|by| by.person)
            }
            _ => None,
        };
        let confirmed_through = tx.seen()?.get(&me).copied().unwrap_or(0);
        let outbox = tx.outbox()?;
        let joining = let_in(&outbox, self.own.identity().person(), &devices);
        let blocked = outbox.into_iter();
        let blocked = blocked.filter(|own| own.state == OutboxState::Blocked);
        let state = SpaceState {
            name: meta.name,
            own_last: meta.next_number - 1,
            confirmed_through,
            arrived_through: match meta.home == me {
                true => meta.arrived,
                false => confirmed_through,
            },
            blocked: blocked.map(|own| own.number).collect(),
            refused: tx.refused()?.into_keys().collect(),
            stopped: meta.stopped,
            server: match (meta.server, tx.mail()?) {
                (Some(server), _) => Some(ServerInUse {
                    server,
                    is_leaving: false,
                }),
                (None, Some(record)) => Some(ServerInUse {
                    server: record.server,
                    is_leaving: true,
                }),
                (None, None) => None,
            },
            home: meta.home,
            removed_by,
            joining,
            devices: Vec::new(),
        };
        let mut names = tx.cards()?;
        let mut members: Vec<_> = (tx.members()?.into_iter())
            .map(|(person, role)| Member {
                person,
                role,
                name: names.remove(&person).map(|card| card.name),
                devices: Vec::new(),
            })
            .collect();
        for record in devices.into_values().filter(|record| record.active) {
            if let Ok(at) = members.binary_search_by_key(&record.person, |member| member.person) {
                members[at].devices.push(record.device);
            }
        }
        let tags = tx
            .epochs()?
            .into_values()
            .map(|epoch| epoch.space_tag)
            .collect();
        let contacts = tx.contacts()?;
        let removed_keys = tx.removed_keys()?;
        let is_member =
            |device: &DeviceKey| members.iter().any(|member| member.devices.contains(device));
        // Before the home has confirmed a removal, it can still refuse it. Whoever has heard of it
        // would believe it forever.
        let removals = tx.removals()?.into_iter();
        let removals = removals.filter(|(device, _)| !is_member(device));
        let removed = removals.map(|(device, notice)| {
            let connection = (contacts.get(&device).map(|known| known.cert.connection))
                .or_else(|| removed_keys.get(&device).copied());
            (device, (connection, notice))
        });
        let removed = removed.collect();
        let invites = tx.invites()?.into_values();
        let invited = invites.filter_map(|invite| match invite.used_by {
            None => Some(invite.expires),
            Some(device) if contacts.contains_key(&device) || !is_member(&device) => None,
            // It may still have to come as a stranger.
            Some(_) => Some(invite.expires.saturating_add(INVITATION_SECS)),
        });
        let invited_until = invited.max();
        let mut shared = lock(&self.shared);
        let known = shared.spaces.entry(space).or_default();
        known.removed = removed;
        known.invited_until = invited_until;
        known.contacts = contacts;
        known.contacts.retain(|device, _| {
            let mut devices = members.iter().flat_map(|member| &member.devices);
            devices.any(|known| known == device)
        });
        let removed_by = known.state.removed_by;
        known.state = SpaceState {
            removed_by: removed_by.or(state.removed_by),
            ..state
        };
        known.is_home = meta.home == me;
        known.members = members;
        known.tags = tags;
        Ok(())
    }

    fn tell_members(&self, space: u64) {
        let event = (lock(&self.shared).spaces.get(&space)).map(|known| SyncEvent::Members {
            space,
            name: known.state.name.clone(),
            members: known.members.clone(),
            invited_until: known.invited_until,
            has_server: known.state.server.is_some(),
            is_removed: known.state.removed_by.is_some(),
        });
        if let Some(event) = event {
            self.event(event);
        }
    }

    pub(crate) fn tell_partners(&self, space: u64) {
        let outside = self.outside.seen(space);
        let host = outside.as_ref().and_then(|seen| seen.host.clone());
        let event = {
            let shared = lock(&self.shared);
            let Some(known) = shared.spaces.get(&space) else {
                if let Some(seen) = outside.filter(|seen| seen.stage != Stage::Deleting) {
                    drop(shared);
                    self.event(SyncEvent::Partners {
                        space,
                        tags: seen.tag.into_iter().collect(),
                        contacts: seen.helpers,
                        removed: Vec::new(),
                        invited_until: None,
                        host,
                    });
                }
                return;
            };
            let secret = self.own.identity().secret();
            let removed = (known.removed.iter()).map(|(&device, (connection, notice))| {
                let notice = Message::RemovedNotice(notice.clone());
                RemovedDevice {
                    device,
                    connection: *connection,
                    notice: WireMessage::sign(secret, notice),
                }
            });
            SyncEvent::Partners {
                space,
                tags: known.tags.clone(),
                contacts: known.contacts.clone(),
                removed: removed.collect(),
                invited_until: known.invited_until,
                host,
            }
        };
        self.event(event);
    }

    fn tell_contact(&self, space: u64, device: DeviceKey) {
        let is_member = (lock(&self.shared).spaces.get(&space))
            .is_some_and(|known| known.devices().any(|known| known == device));
        if is_member {
            self.event(SyncEvent::State { space });
        }
    }
}
