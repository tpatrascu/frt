//! Spaces that this device does not have: looking at an invitation, joining, and what is left to do
//! after leaving. See [`frt_sync::outside`].
//!
//! Loading a copy and deleting all rows of a space take long, so this has a thread of its own. It
//! runs while there is any such space. Its transactions are about spaces that nobody else writes to.
//!
//! **Joining asks anew on each connection.** For the owner's device, whoever is not a partner yet is
//! a stranger that may say only one thing. So the session of a space that has just arrived waits
//! until the other side has said yes, up to the moment when it knows the contact of this device.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use frt_sync::contact::{Address, Contact};
use frt_sync::crypto::{ConnectionKey, DeviceKey, SpaceTag};
use frt_sync::errors::{Error, Result};
use frt_sync::exchange::Outgoing;
use frt_sync::identity::{Invitation, JoinRequest};
use frt_sync::message::{JoinResponse, JoinStatus, Message, WireMessage};
use frt_sync::outside::{Leaving, Outside};
use frt_sync::snapshot::SnapshotReceiver;

use crate::copies::Open;
use crate::sync::{Delivered, Exchange, SyncEvent};

/// Messages that wait. A donor sends the next part only after a request.
const MAX_MESSAGES: usize = 16;
/// Ask for a part again if nothing has come. The donor may have been busy with another device.
pub(crate) const PART_MS: u64 = 10_000;
/// Longer than one part of a copy takes, but shorter than anybody waits for the store.
const STOP_TIME: Duration = Duration::from_secs(4);
/// Ask again to be removed, as long as nobody has done it.
const LEAVE_MS: u64 = 60_000;
/// The first pause after a problem of this device. Each one is twice as long as the one before.
const PAUSE_MS: u64 = 1_000;
const MAX_PAUSE_MS: u64 = 10 * 60_000;

/// How far this device is with a space that it does not have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Not connected, or no answer yet.
    Asking,
    /// What an invitation is for. Nothing more happens.
    Preview { members: u32, rows: u64 },
    /// The owner agrees, but only the home can confirm it.
    WaitingForHome,
    /// In bytes. The total is 0 before the first part.
    Copying { done: u64, total: u64 },
    /// The space is here.
    Joined,
    /// The invitation is not valid for this device, or not anymore. Nobody says why.
    Refused,
    /// Nobody has removed this device yet. Meanwhile the rows are deleted.
    Leaving { is_deleted: bool },
    /// The rows are being deleted, and that is all.
    Deleting,
    /// Nothing is left of it.
    Gone,
}

/// The device that has sent an invitation, and how to reach it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Host {
    pub device: DeviceKey,
    pub connection: ConnectionKey,
    pub addresses: Vec<Address>,
    /// It has let this device in already.
    pub has_joined: bool,
}

/// What others see of a space here.
#[derive(Debug, Clone)]
pub(crate) struct Seen {
    pub(crate) stage: Stage,
    pub(crate) host: Option<Host>,
    /// Those that can carry out the request to leave.
    pub(crate) helpers: BTreeMap<DeviceKey, Contact>,
    /// Of the copy.
    pub(crate) tag: Option<SpaceTag>,
    /// The space is here, but its host does not know this device yet, and has not said yes on this
    /// connection.
    pub(crate) waits: bool,
}

enum Order {
    /// With those that can be reached at this moment.
    Begin(u64, What, BTreeSet<DeviceKey>),
    /// Forget an invitation, whether it was for looking or joining.
    Stop(u64),
    /// With the space that may ask it now, if only one may.
    Reached(DeviceKey, Option<u64>),
    Lost(DeviceKey),
    Refused(u64),
    Message(u64, Box<WireMessage>),
    /// The time has changed, for tests.
    Look,
}

pub(crate) enum What {
    Look(Box<Invitation>),
    Kept(Outside),
}

#[derive(Default)]
struct Shared {
    orders: VecDeque<(Order, Open)>,
    messages: usize,
    thread: Option<JoinHandle<()>>,
    is_running: bool,
    seen: BTreeMap<u64, Seen>,
    /// How many orders to stop there were, and how many of them are done.
    stops_asked: u64,
    stops_done: u64,
    /// Changes in the same order as `orders`. Whoever is a stranger must not ask twice.
    connected: BTreeSet<DeviceKey>,
}

pub(crate) struct Outsiders {
    shared: Mutex<Shared>,
    wake: Condvar,
    closing: AtomicBool,
    spaces: Mutex<BTreeMap<u64, Space>>,
}

struct Space {
    state: State,
    /// Those of its devices that can be reached.
    connected: BTreeSet<DeviceKey>,
    /// When to ask again, as long as somebody can be reached.
    ask_at: Option<u64>,
    /// After a problem of this device.
    again_at: Option<u64>,
    pause_ms: u64,
}

enum State {
    Look(Box<Invitation>),
    Join(Box<Join>),
    Leave {
        leaving: Box<Leaving>,
        is_deleted: bool,
        /// On the current connection, by the one that has sent the invitation.
        is_accepted: bool,
    },
    Delete {
        /// Nothing is left. Until then, the record in the store stays.
        is_deleted: bool,
    },
}

struct Join {
    invitation: Invitation,
    receiver: Option<SnapshotReceiver>,
    /// On the current connection.
    is_accepted: bool,
    /// The space is here, and only the other side has to learn how to reach this device.
    is_here: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

fn host_of(invitation: &Invitation, has_joined: bool) -> Host {
    Host {
        device: invitation.owner_device,
        connection: invitation.connection,
        addresses: invitation.addresses.clone(),
        has_joined,
    }
}

// What the exchange calls.
impl Outsiders {
    pub(crate) fn new() -> Self {
        Self {
            shared: Mutex::default(),
            wake: Condvar::new(),
            closing: AtomicBool::new(false),
            spaces: Mutex::default(),
        }
    }

    pub(crate) fn seen(&self, space: u64) -> Option<Seen> {
        lock(&self.shared).seen.get(&space).cloned()
    }

    pub(crate) fn all_seen(&self) -> BTreeMap<u64, Seen> {
        lock(&self.shared).seen.clone()
    }

    /// Whether `device` first has to accept this one, although the space is here.
    pub(crate) fn waits_for(&self, space: u64, device: DeviceKey) -> bool {
        let shared = lock(&self.shared);
        let seen = shared.seen.get(&space).filter(|seen| seen.waits);
        let host = seen.and_then(|seen| seen.host.as_ref());
        host.is_some_and(|host| host.device == device)
    }

    pub(crate) fn begin(&self, sync: &Arc<Exchange>, space: u64, what: What) {
        let mut shared = lock(&self.shared);
        let connected = shared.connected.clone();
        self.push(sync, &mut shared, Order::Begin(space, what, connected));
    }

    /// Give up looking or joining. Returns once nothing of it is left, also in the files. Otherwise it
    /// would go on after a restart, or take a new join with it.
    pub(crate) fn stop(&self, sync: &Arc<Exchange>, space: u64) -> Result<()> {
        let mut shared = lock(&self.shared);
        shared.stops_asked += 1;
        let number = shared.stops_asked;
        self.push(sync, &mut shared, Order::Stop(space));
        let is_open = |shared: &mut Shared| {
            shared.is_running && shared.stops_done < number && !self.closing.load(Ordering::Acquire)
        };
        let waited = self.wake.wait_timeout_while(shared, STOP_TIME, is_open);
        let shared = waited.unwrap_or_else(|err| err.into_inner()).0;
        if shared.stops_done < number {
            return Err(Error::Device("joining has not ended yet".into()));
        }
        Ok(())
    }

    pub(crate) fn reached(&self, sync: &Arc<Exchange>, device: DeviceKey, turn: Option<u64>) {
        self.wait_again(device);
        let mut shared = lock(&self.shared);
        shared.connected.insert(device);
        self.push_if_any(sync, &mut shared, Order::Reached(device, turn));
    }

    pub(crate) fn lost(&self, sync: &Arc<Exchange>, device: DeviceKey) {
        self.wait_again(device);
        let mut shared = lock(&self.shared);
        shared.connected.remove(&device);
        self.push_if_any(sync, &mut shared, Order::Lost(device));
    }

    /// What a device has said counts only for one connection.
    fn wait_again(&self, device: DeviceKey) {
        for seen in lock(&self.shared).seen.values_mut() {
            let is_host = seen.host.as_ref().is_some_and(|host| host.device == device);
            seen.waits |= is_host && seen.stage == Stage::Joined;
        }
    }

    pub(crate) fn refused(&self, sync: &Arc<Exchange>, space: u64) {
        self.push_if_any(sync, &mut lock(&self.shared), Order::Refused(space));
    }

    pub(crate) fn look(&self, sync: &Arc<Exchange>) {
        self.push_if_any(sync, &mut lock(&self.shared), Order::Look);
    }

    /// `None` if the message is not for a space here.
    pub(crate) fn space_of(&self, message: &Message) -> Option<u64> {
        let shared = lock(&self.shared);
        let space = match message {
            Message::JoinResponse(response) => response.space,
            Message::Preview(preview) => preview.space,
            Message::RemovedNotice(notice) => notice.space,
            Message::SnapshotPart(part) => {
                let mut seen = shared.seen.iter();
                *seen.find(|(_, seen)| seen.tag == Some(part.space_tag))?.0
            }
            _ => return None,
        };
        shared.seen.contains_key(&space).then_some(space)
    }

    pub(crate) fn deliver(
        &self,
        sync: &Arc<Exchange>,
        space: u64,
        message: WireMessage,
    ) -> Delivered {
        let mut shared = lock(&self.shared);
        if shared.messages >= MAX_MESSAGES {
            return Delivered::Busy;
        }
        self.push(sync, &mut shared, Order::Message(space, Box::new(message)));
        Delivered::Taken
    }

    /// Finish the current transaction. Everything goes on when the store is opened again.
    pub(crate) fn close(&self) {
        self.closing.store(true, Ordering::Release);
        let thread = {
            let mut shared = lock(&self.shared);
            shared.orders.clear();
            shared.thread.take()
        };
        self.wake.notify_all();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
        lock(&self.spaces).clear();
    }

    fn push_if_any(&self, sync: &Arc<Exchange>, shared: &mut Shared, order: Order) {
        if shared.is_running || !shared.seen.is_empty() {
            self.push(sync, shared, order);
        }
    }

    fn push(&self, sync: &Arc<Exchange>, shared: &mut Shared, order: Order) {
        if self.closing.load(Ordering::Acquire) {
            return;
        }
        shared.messages += usize::from(matches!(order, Order::Message(..)));
        shared.orders.push_back((order, Open::new(sync)));
        if !shared.is_running {
            if let Some(ended) = shared.thread.take() {
                let _ = ended.join();
            }
            let weak = Arc::downgrade(sync);
            let begun = std::thread::Builder::new()
                .name("frt-outside".into())
                .spawn(move || work(&weak));
            match begun {
                Ok(thread) => (shared.thread, shared.is_running) = (Some(thread), true),
                // The next order tries it again.
                Err(err) => sync.event(SyncEvent::Failed {
                    space: 0,
                    reason: format!("no thread for joining: {err}"),
                }),
            }
        }
        self.wake.notify_all();
    }
}

/// Until nothing is left to do, or the store closes.
fn work(sync: &Weak<Exchange>) {
    loop {
        let Some(sync) = sync.upgrade() else {
            return;
        };
        let outside = sync.outside();
        let mut spaces = lock(&outside.spaces);
        let next = {
            let mut shared = lock(&outside.shared);
            loop {
                if outside.closing.load(Ordering::Acquire) {
                    return;
                }
                if let Some((order, open)) = shared.orders.pop_front() {
                    shared.messages -= usize::from(matches!(order, Order::Message(..)));
                    break Some((order, open));
                }
                if spaces.is_empty() {
                    shared.is_running = false;
                    return;
                }
                let due = spaces.values().filter_map(Space::next).min();
                let now = sync.now_ms();
                match due {
                    Some(due) if due <= now => break None,
                    Some(due) if sync.has_real_time() => {
                        let left = Duration::from_millis(due - now);
                        let waited = outside.wake.wait_timeout(shared, left);
                        shared = waited.unwrap_or_else(|err| err.into_inner()).0;
                    }
                    _ => {
                        let waited = outside.wake.wait(shared);
                        shared = waited.unwrap_or_else(|err| err.into_inner());
                    }
                }
            }
        };
        // Until this is done, the exchange is not quiet.
        let _open = Open::new(&sync);
        let is_stop = matches!(next, Some((Order::Stop(_), _)));
        let done = catch_unwind(AssertUnwindSafe(|| match next {
            Some((order, _open)) => handle(&sync, &mut spaces, order),
            None => do_what_is_due(&sync, &mut spaces),
        }));
        if done.is_err() {
            for (&number, space) in spaces.iter_mut() {
                let err = Error::Bug("panic while joining or leaving a space".into());
                space.has_failed(&sync, number, &err);
            }
        }
        let mut shared = lock(&outside.shared);
        shared.seen = spaces.iter().map(|(&n, s)| (n, s.seen())).collect();
        if is_stop {
            shared.stops_done += 1;
            outside.wake.notify_all();
        }
    }
}

fn handle(sync: &Arc<Exchange>, spaces: &mut BTreeMap<u64, Space>, order: Order) {
    match order {
        Order::Begin(number, what, connected) => {
            let mut space = Space::new(sync, number, what, connected);
            space.show(sync, number);
            space.go_on(sync, number);
            // Instead of only looking at it, for example.
            spaces.insert(number, space);
        }
        Order::Stop(number) => {
            let can_stop = spaces.get(&number).is_some_and(|space| match &space.state {
                State::Look(_) => true,
                State::Join(join) => !join.is_here,
                _ => false,
            });
            if can_stop {
                end(sync, spaces, number, Stage::Gone);
            }
        }
        Order::Reached(device, turn) => {
            for (&number, space) in spaces.iter_mut() {
                if turn.is_some_and(|turn| turn != number) || !space.is_about(device) {
                    continue;
                }
                // Another space that it is in says nothing about this one. If this one asked again each
                // time, the host would not hear the one whose turn it is.
                let is_new = space.connected.insert(device);
                if is_new || turn.is_some() || matches!(space.state, State::Leave { .. }) {
                    space.lose_acceptance();
                    space.ask(sync, number);
                }
            }
        }
        Order::Lost(device) => {
            for space in spaces.values_mut() {
                if space.connected.remove(&device) {
                    space.lose_acceptance();
                }
                if space.connected.is_empty() {
                    space.ask_at = None;
                }
            }
        }
        Order::Refused(number) => match spaces.get(&number).map(|space| &space.state) {
            // It knows this device already, so there is no invitation anymore.
            Some(State::Join(join)) if join.is_here => known_by_host(sync, spaces, number),
            Some(State::Look(_) | State::Join(_)) => end(sync, spaces, number, Stage::Refused),
            Some(State::Leave { .. }) => leave_without_invitation(sync, spaces, number),
            _ => {}
        },
        Order::Message(number, wire) => on_message(sync, spaces, number, &wire),
        Order::Look => {}
    }
    do_what_is_due(sync, spaces);
}

fn do_what_is_due(sync: &Arc<Exchange>, spaces: &mut BTreeMap<u64, Space>) {
    let now = sync.now_ms();
    for (&number, space) in spaces.iter_mut() {
        if space.again_at.is_some_and(|at| at <= now) {
            space.again_at = None;
            space.go_on(sync, number);
        } else if space.ask_at.is_some_and(|at| at <= now) && space.again_at.is_none() {
            space.ask(sync, number);
        }
    }
    let is_deleted = |space: &Space| matches!(space.state, State::Delete { is_deleted: true });
    let done: Vec<_> = (spaces.iter().filter(|(_, s)| is_deleted(s)))
        .map(|(&number, _)| number)
        .collect();
    for number in done {
        end(sync, spaces, number, Stage::Gone);
    }
}

/// Nothing is left to do for a space that is not here.
fn end(sync: &Arc<Exchange>, spaces: &mut BTreeMap<u64, Space>, number: u64, stage: Stage) {
    let Some(mut space) = spaces.remove(&number) else {
        return;
    };
    let is_look = matches!(space.state, State::Look(_));
    let forgotten = match &mut space.state {
        State::Join(join) => sync.own().give_up_join(number, join.receiver.take()),
        _ => Ok(()),
    };
    if !is_look && let Err(err) = forgotten.and_then(|()| sync.own().set_outside(number, None)) {
        space.has_failed(sync, number, &err);
        spaces.insert(number, space);
        return;
    }
    lock(&sync.outside().shared).seen.remove(&number);
    sync.event(SyncEvent::SpaceGone { space: number });
    sync.event(SyncEvent::Outside {
        space: number,
        stage,
    });
}

/// The device that has invited this one can recognize it from now on.
///
/// It stays the host until its own contact is here. Otherwise this device would know nobody in the
/// space, and end every connection that somebody else begins.
fn known_by_host(sync: &Arc<Exchange>, spaces: &mut BTreeMap<u64, Space>, number: u64) {
    if let Some(space) = spaces.get_mut(&number)
        && let State::Join(join) = &mut space.state
        && !sync.has_contact(number, join.invitation.owner_device)
    {
        // It listens to this device, and sends its contact once it hears what is here.
        join.is_accepted = true;
        let host = join.invitation.owner_device;
        space.note(sync, number);
        return sync.meet(number, host);
    }
    if let Some(space) = spaces.get_mut(&number)
        && let Err(err) = sync.own().set_outside(number, None)
    {
        space.has_failed(sync, number, &err);
        return;
    }
    let host = spaces.remove(&number).and_then(|space| match space.state {
        State::Join(join) => Some(join.invitation.owner_device),
        _ => None,
    });
    lock(&sync.outside().shared).seen.remove(&number);
    sync.has_moved_in(number, host);
}

/// The invitation of a device that leaves is not valid anymore. That says nothing about whether it is
/// still a member: the other side refuses it too once it recognizes the device by itself. Only a
/// notice is an answer, so ask for that.
fn leave_without_invitation(sync: &Arc<Exchange>, spaces: &mut BTreeMap<u64, Space>, number: u64) {
    if let Some(space) = spaces.get_mut(&number)
        && let State::Leave { is_accepted, .. } = &mut space.state
        && !*is_accepted
    {
        *is_accepted = true;
        space.ask(sync, number);
    }
}

/// Nobody counts this device as a member anymore.
fn has_left(sync: &Arc<Exchange>, spaces: &mut BTreeMap<u64, Space>, number: u64) {
    let Some(space) = spaces.get_mut(&number) else {
        return;
    };
    if let State::Leave {
        is_deleted: true, ..
    } = space.state
    {
        return end(sync, spaces, number, Stage::Gone);
    }
    // The rows are still there, because of a problem of this device.
    space.state = State::Delete { is_deleted: false };
    space.again_at.get_or_insert(sync.now_ms());
    if let Err(err) = sync.own().set_outside(number, Some(&Outside::Deleting)) {
        space.has_failed(sync, number, &err);
    }
}

fn on_message(
    sync: &Arc<Exchange>,
    spaces: &mut BTreeMap<u64, Space>,
    number: u64,
    wire: &WireMessage,
) {
    let Some(space) = spaces.get_mut(&number) else {
        return;
    };
    if !space.is_about(wire.from) || wire.verify().is_err() {
        return;
    }
    let me = sync.own().identity().device();
    let person = sync.own().identity().person();
    match (&mut space.state, &wire.message) {
        (State::Look(_), Message::Preview(preview)) => {
            let stage = Stage::Preview {
                members: preview.members,
                rows: preview.rows,
            };
            end(sync, spaces, number, stage);
        }
        (State::Look(_), Message::JoinResponse(response)) => {
            if response.status == JoinStatus::Refused {
                end(sync, spaces, number, Stage::Refused);
            }
        }
        (State::Leave { leaving, .. }, Message::RemovedNotice(notice)) => {
            if leaving.is_done_through(wire.from, notice) {
                has_left(sync, spaces, number);
            }
        }
        (
            State::Leave {
                leaving,
                is_accepted,
                ..
            },
            Message::JoinResponse(response),
        ) => {
            let host = leaving.invitation.as_ref().map(|i| i.owner_device);
            match response.status {
                _ if host != Some(wire.from) => {}
                JoinStatus::Refused => leave_without_invitation(sync, spaces, number),
                JoinStatus::Accepted => {
                    *is_accepted = true;
                    space.ask(sync, number);
                }
                JoinStatus::WaitingForHome => {}
            }
        }
        (State::Join(join), Message::RemovedNotice(notice)) => {
            let may = notice.by == person || notice.by == join.invitation.owner_person;
            if may && !join.is_here && notice.device == me && notice.verify().is_ok() {
                end(sync, spaces, number, Stage::Refused);
            }
        }
        (State::Join(join), Message::Have(have)) => {
            if join.is_here && have.contacts.contains_key(&me) {
                known_by_host(sync, spaces, number);
            }
        }
        (State::Join(join), Message::JoinResponse(response)) => match response.status {
            JoinStatus::Refused if join.is_here => known_by_host(sync, spaces, number),
            JoinStatus::Refused => end(sync, spaces, number, Stage::Refused),
            JoinStatus::WaitingForHome => sync.event(SyncEvent::Outside {
                space: number,
                stage: Stage::WaitingForHome,
            }),
            JoinStatus::Accepted => space.is_accepted(sync, number, response),
        },
        (State::Join(join), Message::SnapshotPart(part)) => {
            let Some(receiver) = join.receiver.as_mut().filter(|_| join.is_accepted) else {
                return;
            };
            let before = receiver.progress();
            let taken = receiver.take(part);
            match taken {
                // One that came twice.
                Ok(now) if now == before => {}
                Ok(_) => {
                    space.pause_ms = PAUSE_MS;
                    space.go_on(sync, number);
                }
                Err(err) => space.has_failed(sync, number, &err),
            }
        }
        _ => {}
    }
}

impl Space {
    fn new(sync: &Exchange, number: u64, what: What, mut connected: BTreeSet<DeviceKey>) -> Self {
        let state = match what {
            What::Look(invitation) => State::Look(invitation),
            What::Kept(Outside::Joining(invitation)) => State::Join(Box::new(Join {
                invitation: *invitation,
                receiver: None,
                is_accepted: false,
                is_here: sync.members(number).is_some(),
            })),
            What::Kept(Outside::Leaving(leaving)) => State::Leave {
                leaving,
                is_deleted: false,
                is_accepted: false,
            },
            What::Kept(Outside::Deleting) => State::Delete { is_deleted: false },
        };
        let mut space = Self {
            state,
            connected: BTreeSet::new(),
            ask_at: None,
            again_at: None,
            pause_ms: PAUSE_MS,
        };
        connected.retain(|&device| space.is_about(device));
        space.connected = connected;
        space
    }

    fn next(&self) -> Option<u64> {
        self.again_at.or(self.ask_at)
    }

    fn is_about(&self, device: DeviceKey) -> bool {
        match &self.state {
            State::Look(invitation) => invitation.owner_device == device,
            State::Join(join) => join.invitation.owner_device == device,
            State::Leave { leaving, .. } => {
                let mut helpers = leaving.helpers.iter().map(Contact::device);
                let host = leaving.invitation.as_ref().map(|i| i.owner_device);
                host == Some(device) || helpers.any(|helper| helper == device)
            }
            State::Delete { .. } => false,
        }
    }

    fn seen(&self) -> Seen {
        let (mut host, mut helpers, mut tag) = (None, BTreeMap::new(), None);
        let mut waits = false;
        let stage = match &self.state {
            State::Look(invitation) => {
                host = Some(host_of(invitation, false));
                Stage::Asking
            }
            State::Join(join) => {
                host = Some(host_of(&join.invitation, join.is_here));
                waits = join.is_here && !join.is_accepted;
                tag = join.receiver.as_ref().map(|r| r.request().space_tag);
                match &join.receiver {
                    _ if join.is_here => Stage::Joined,
                    Some(receiver) => {
                        let progress = receiver.progress();
                        Stage::Copying {
                            done: progress.done,
                            total: progress.total,
                        }
                    }
                    None => Stage::Asking,
                }
            }
            State::Leave {
                leaving,
                is_deleted,
                ..
            } => {
                host = leaving.invitation.as_ref().map(|i| host_of(i, true));
                let all = leaving.helpers.iter();
                helpers = all
                    .map(|helper| (helper.device(), helper.clone()))
                    .collect();
                Stage::Leaving {
                    is_deleted: *is_deleted,
                }
            }
            State::Delete { .. } => Stage::Deleting,
        };
        Seen {
            stage,
            host,
            helpers,
            tag,
            waits,
        }
    }

    /// Tell the host of the store about this space. Whom to connect comes before any message.
    fn show(&self, sync: &Arc<Exchange>, number: u64) {
        let stage = self.note(sync, number);
        if matches!(self.state, State::Delete { .. }) {
            sync.event(SyncEvent::SpaceGone { space: number });
        } else {
            sync.tell_partners(number);
        }
        sync.event(SyncEvent::Outside {
            space: number,
            stage,
        });
    }

    fn lose_acceptance(&mut self) {
        match &mut self.state {
            State::Join(join) => join.is_accepted = false,
            State::Leave { is_accepted, .. } => *is_accepted = false,
            State::Look(_) | State::Delete { .. } => {}
        }
    }

    fn has_failed(&mut self, sync: &Arc<Exchange>, number: u64, err: &Error) {
        if let State::Join(join) = &mut self.state {
            // Its file is still there, and is read again.
            (join.receiver, join.is_accepted) = (None, false);
        }
        self.ask_at = None;
        self.again_at = Some(sync.now_ms() + self.pause_ms);
        self.pause_ms = (self.pause_ms * 2).min(MAX_PAUSE_MS);
        sync.has_failed(number, err);
    }

    fn send(&mut self, sync: &Arc<Exchange>, number: u64, to: DeviceKey, message: Message) {
        let message = WireMessage::sign(sync.own().identity().secret(), message);
        sync.send(number, vec![Outgoing { to, message }]);
    }

    /// Say to everybody who can be reached what this device wants from them.
    fn ask(&mut self, sync: &Arc<Exchange>, number: u64) {
        self.ask_at = None;
        let Some(&first) = self.connected.first() else {
            return;
        };
        let identity = sync.own().identity();
        let (secret, cert) = (identity.secret(), identity.cert().clone());
        let named = |request: JoinRequest| request.with_card(secret, sync.card());
        let request = match &self.state {
            State::Look(invitation) => JoinRequest::look(invitation, secret, cert).map(named),
            State::Join(join) if !join.is_accepted => {
                JoinRequest::create(&join.invitation, secret, cert).map(named)
            }
            State::Join(join) => {
                if let Some(receiver) = &join.receiver {
                    let request = Message::SnapshotRequest(receiver.request());
                    self.send(sync, number, first, request);
                    self.ask_at = Some(sync.now_ms() + PART_MS);
                }
                return;
            }
            State::Leave {
                leaving,
                is_accepted,
                ..
            } => {
                let leave = Message::LeaveRequest(leaving.request.clone());
                let invitation = leaving.invitation.as_ref().filter(|_| !is_accepted);
                let host = invitation.map(|invitation| invitation.owner_device);
                let join = invitation.map(|i| JoinRequest::create(i, secret, cert).map(named));
                for to in self.connected.clone() {
                    let message = match &join {
                        // It would not listen to anything else.
                        Some(Ok(join)) if host == Some(to) => Message::JoinRequest(join.clone()),
                        _ => leave.clone(),
                    };
                    self.send(sync, number, to, message);
                }
                self.ask_at = Some(sync.now_ms() + LEAVE_MS);
                return;
            }
            State::Delete { .. } => return,
        };
        match request {
            Ok(request) => self.send(sync, number, first, Message::JoinRequest(request)),
            Err(err) => {
                let err = Error::Device(format!("cannot ask with this invitation: {err}"));
                self.has_failed(sync, number, &err);
            }
        }
    }

    fn is_accepted(&mut self, sync: &Arc<Exchange>, number: u64, response: &JoinResponse) {
        let State::Join(join) = &mut self.state else {
            return;
        };
        join.is_accepted = true;
        if join.is_here {
            // The other side listens now.
            let host = join.invitation.owner_device;
            self.note(sync, number);
            sync.meet(number, host);
            return;
        }
        let package = response.key_package.as_ref();
        if package.is_none_or(|package| package.owner != join.invitation.owner_person) {
            join.is_accepted = false;
            return;
        }
        // The key can be a new one since the last connection.
        let has_key = join
            .receiver
            .as_ref()
            .is_some_and(|receiver| Some(receiver.epoch()) == package.map(|package| package.epoch));
        if !has_key {
            join.receiver = None;
            match sync.own().receive_copy(response.clone()) {
                Ok(receiver) => join.receiver = Some(receiver),
                Err(err) => return self.has_failed(sync, number, &err),
            }
        }
        // With the tag, so that the parts find the way to this store.
        self.show(sync, number);
        self.go_on(sync, number);
    }

    /// Do the next step.
    fn go_on(&mut self, sync: &Arc<Exchange>, number: u64) {
        let done = match &mut self.state {
            State::Join(join) if !join.is_here => {
                let is_complete = join.receiver.as_ref().is_some_and(|r| r.is_complete());
                if !is_complete {
                    self.progress(sync, number);
                    self.ask(sync, number);
                    return;
                }
                // The donor can delete its copy.
                self.ask(sync, number);
                self.ask_at = None;
                self.progress(sync, number);
                return self.move_in(sync, number);
            }
            State::Leave {
                is_deleted: false, ..
            } => {
                // Nobody has to wait for the rows.
                self.ask(sync, number);
                let deleted = sync.own().delete_space(number, &sync.outside().closing);
                if let State::Leave { is_deleted, .. } = &mut self.state {
                    *is_deleted = deleted.is_ok();
                }
                if deleted.is_ok() {
                    let stage = self.note(sync, number);
                    sync.event(SyncEvent::Outside {
                        space: number,
                        stage,
                    });
                }
                deleted
            }
            State::Delete { is_deleted } => {
                // If the store closes before, the record stays, and the next start goes on.
                let deleted = sync.own().delete_space(number, &sync.outside().closing);
                *is_deleted = deleted.is_ok();
                deleted
            }
            _ => return self.ask(sync, number),
        };
        if let Err(err) = done
            && err != Error::Stopped
        {
            self.has_failed(sync, number, &err);
        }
    }

    fn note(&self, sync: &Exchange, number: u64) -> Stage {
        let seen = self.seen();
        let stage = seen.stage;
        lock(&sync.outside().shared).seen.insert(number, seen);
        stage
    }

    fn progress(&self, sync: &Arc<Exchange>, number: u64) {
        let stage = self.note(sync, number);
        if matches!(stage, Stage::Copying { .. }) {
            sync.event(SyncEvent::Outside {
                space: number,
                stage,
            });
        }
    }

    /// Everything has arrived.
    fn move_in(&mut self, sync: &Arc<Exchange>, number: u64) {
        let State::Join(join) = &mut self.state else {
            return;
        };
        let Some(receiver) = join.receiver.take() else {
            return;
        };
        match sync.own().finish_copy(receiver, &sync.outside().closing) {
            Ok(()) => {}
            Err(Error::Stopped) => return,
            Err(err) => return self.has_failed(sync, number, &err),
        }
        join.is_here = true;
        self.note(sync, number);
        if let Err(err) = sync.move_in(number) {
            // It is there when the store is opened again.
            sync.has_failed(number, &err);
        }
        sync.event(SyncEvent::Outside {
            space: number,
            stage: Stage::Joined,
        });
    }
}
