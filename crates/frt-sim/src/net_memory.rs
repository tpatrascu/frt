//! A small store in memory for `--test net`. It has the [`Session`]s and transactions of the real
//! one, and around them the same rules as `sync.rs`, `outside.rs` and `copies.rs` of `frt-store`,
//! but without threads, pauses and files. So hundreds of thousands of runs are possible.
//!
//! A copy of a space is the whole transaction. Its parts only say how far it has come.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use frt_store::outside::{Host, Stage};
use frt_store::own::Identity;
use frt_store::sync::{Member, RemovedDevice, SyncEvent};
use frt_sync::apply::Outcome;
use frt_sync::change::{Change, Step};
use frt_sync::contact::{Address, Contact};
use frt_sync::crypto::{ConnectionKey, DeviceKey, EpochKey, PersonSecret, SpaceTag};
use frt_sync::decide::{Admission, Decided, Draft, Wish, admission};
use frt_sync::errors::{Error, Result as SyncResult};
use frt_sync::exchange::{Outgoing, Session};
use frt_sync::governance::{DeviceRecord, Role};
use frt_sync::identity::{INVITATION_SECS, Invitation, JoinRequest};
use frt_sync::join::{create_invitation, join_in_memory};
use frt_sync::message::{
    CopyId, Have, JoinResponse, JoinStatus, LeaveRequest, Message, Preview, RemovedNotice,
    SnapshotPart, SnapshotRequest, WireMessage,
};
use frt_sync::ordered;
use frt_sync::outside::{Leaving, Outside};
use frt_sync::tx::Tx;
use frt_sync::tx_fdb::Point;
use frt_sync::tx_mem::MemTx;
use frt_sync::value::{Key, Value};

use crate::files::Hooked;
use crate::net_store::{
    Answer, Call, Content, Database, Done, Haves, Result, SCHEMA, Shared, TASKS, Write, identity,
    new_invitation, person, wish_to_let_go,
};

type Space = MemTx<'static>;

/// A copy has so many parts of one byte.
const PARTS: u64 = 3;
const PART_MS: u64 = 10_000;
const LEAVE_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * 60_000;
const MAX_COPIES_PER_HOUR: usize = 5;
/// Somebody else can have the place of a device that has asked for nothing for so long.
const COPY_LEFT_MS: u64 = 60 * 1_000;

/// What donors have copied. In the real store, this is an encrypted file that is sent.
#[derive(Debug, Clone, Default)]
pub struct Copies(Rc<RefCell<BTreeMap<CopyId, Space>>>);

#[derive(Debug, Clone, Default)]
struct Disk {
    spaces: BTreeMap<u64, Space>,
    outside: BTreeMap<u64, Outside>,
}

/// What was told last about a space.
#[derive(Debug, Clone, Default, PartialEq)]
struct Known {
    members: Vec<Member>,
    tags: BTreeSet<SpaceTag>,
    contacts: BTreeMap<DeviceKey, Contact>,
    removed: BTreeMap<DeviceKey, (Option<ConnectionKey>, RemovedNotice)>,
    invited_until: Option<u64>,
    is_removed: bool,
}

impl Known {
    fn has(&self, device: DeviceKey) -> bool {
        self.members
            .iter()
            .any(|member| member.devices.contains(&device))
    }
}

#[derive(Debug)]
struct Receiver {
    response: JoinResponse,
    tag: SpaceTag,
    epoch: u64,
    copy: Option<CopyId>,
    from: u64,
}

/// A space that is not here yet, or not anymore.
#[derive(Debug, Default)]
struct Away {
    look: Option<Invitation>,
    receiver: Option<Receiver>,
    /// On the current connection.
    is_accepted: bool,
    ask_at: Option<u64>,
}

/// The process ends at this write.
#[derive(Debug)]
struct Crash {
    left: usize,
    /// How much was said before, and what is on the disk.
    copy: Option<(usize, Disk)>,
}

/// The copy that somebody is getting.
#[derive(Debug, Clone, Copy)]
struct Gives {
    copy: CopyId,
    tag: SpaceTag,
    space: u64,
    device: DeviceKey,
    asked_ms: u64,
}

#[derive(Debug, Default)]
struct Process {
    sessions: BTreeMap<u64, Session>,
    known: BTreeMap<u64, Known>,
    connected: BTreeSet<DeviceKey>,
    reachable: Option<(ConnectionKey, Vec<Address>)>,
    away: BTreeMap<u64, Away>,
    gives: Option<Gives>,
    /// The last copy that somebody has got.
    finished: Option<CopyId>,
    /// When copies were made, and for whom.
    written: Vec<(u64, DeviceKey)>,
    copies: u64,
    events: Vec<SyncEvent>,
    crash: Option<Crash>,
}

pub struct Memory {
    shared: Shared,
    number: usize,
    identity: Identity,
    person: PersonSecret,
    disk: Disk,
    /// Different for each process.
    starts: u64,
    run: Option<Process>,
}

fn no_space(space: u64) -> Error {
    Error::Device(format!("space {space} does not exist"))
}

fn change(space: u64, writes: &[Write]) -> Option<Change> {
    let steps = writes.iter().map(|write| {
        let (table, op, id, set) = write.parts();
        Step {
            table,
            key: Key(vec![Value::UInt64(space), Value::UInt64(id)]),
            op,
            set,
            add: vec![],
            expect: vec![],
        }
    });
    Change::new(&SCHEMA, steps.collect()).ok()
}

impl Memory {
    fn run(&mut self) -> &mut Process {
        self.run.as_mut().expect("the store is open")
    }

    fn me(&self) -> DeviceKey {
        self.identity.device()
    }

    fn event(&mut self, event: SyncEvent) {
        self.run().events.push(event);
    }

    fn send(&mut self, space: u64, messages: Vec<Outgoing>) {
        for out in messages {
            let out = Box::new(out);
            self.event(SyncEvent::Message { space, out });
        }
    }

    fn say(&mut self, space: u64, to: DeviceKey, message: Message) {
        let message = WireMessage::sign(self.identity.secret(), message);
        self.send(space, vec![Outgoing { to, message }]);
    }

    fn answer(&mut self, space: u64, to: DeviceKey, message: Message) {
        let message = Box::new(WireMessage::sign(self.identity.secret(), message));
        self.event(SyncEvent::Answer { space, to, message });
    }

    /// Something other than a session writes. `write` changes the disk.
    fn save(&mut self, write: impl FnOnce(&mut Disk)) {
        self.crash_point();
        write(&mut self.disk);
        self.crash_point();
    }

    fn crash_point(&mut self) {
        let run = self.run.as_mut().expect("the store is open");
        let said = run.events.len();
        if let Some(crash) = &mut run.crash {
            crash.passes(said, || self.disk.clone());
        }
    }

    /// Something that a session does, in one transaction or several.
    fn step<T>(
        &mut self,
        space: u64,
        step: impl FnOnce(&mut Session, &mut Hooked<'_, 'static>) -> SyncResult<T>,
    ) -> SyncResult<T> {
        let now = self.shared.now_ms();
        let mut tx = self
            .disk
            .spaces
            .remove(&space)
            .ok_or_else(|| no_space(space))?;
        let run = self.run.as_mut().expect("the store is open");
        let said = run.events.len();
        let session = run.sessions.get_mut(&space).expect("each space has one");
        session.set_now_ms(now);
        let (disk, crash) = (&self.disk, &mut run.crash);
        let mut hook = |tx: &Space, _: Point| {
            if let Some(crash) = crash {
                crash.passes(said, || {
                    let mut disk = disk.clone();
                    disk.spaces.insert(space, tx.clone());
                    disk
                });
            }
        };
        let result = step(
            session,
            &mut Hooked {
                tx: &mut tx,
                hook: &mut hook,
            },
        );
        self.disk.spaces.insert(space, tx);
        result
    }

    /// The same for something that nobody waits for.
    fn attempt<T>(
        &mut self,
        space: u64,
        step: impl FnOnce(&mut Session, &mut Hooked<'_, 'static>) -> SyncResult<T>,
    ) -> Option<T> {
        match self.step(space, step) {
            Ok(done) => Some(done),
            Err(Error::Stop(_)) => {
                self.has_changed(space);
                None
            }
            Err(err) => {
                let reason = err.to_string();
                self.event(SyncEvent::Failed { space, reason });
                None
            }
        }
    }

    fn look_at(&self, space: u64) -> SyncResult<Known> {
        let tx = self
            .disk
            .spaces
            .get(&space)
            .ok_or_else(|| no_space(space))?;
        let session = self.run.as_ref().and_then(|run| run.sessions.get(&space));
        let mut members: Vec<Member> = (tx.members()?.into_iter())
            .map(|(person, role)| Member {
                person,
                role,
                name: None,
                devices: vec![],
            })
            .collect();
        for record in tx.devices()?.into_values().filter(|record| record.active) {
            if let Some(member) = members.iter_mut().find(|m| m.person == record.person) {
                member.devices.push(record.device);
            }
        }
        let contacts = tx.contacts()?;
        let removed_keys = tx.removed_keys()?;
        let is_member =
            |device: &DeviceKey| members.iter().any(|member| member.devices.contains(device));
        let removals = tx.removals()?.into_iter();
        let removals = removals.filter(|(device, _)| !is_member(device));
        let removed = removals.map(|(device, notice)| {
            let connection = (contacts.get(&device).map(|known| known.cert.connection))
                .or_else(|| removed_keys.get(&device).copied());
            (device, (connection, notice))
        });
        let removed = removed.collect();
        let mut known = Known {
            members,
            tags: (tx.epochs()?.into_values())
                .map(|epoch| epoch.space_tag)
                .collect(),
            removed,
            contacts: BTreeMap::new(),
            invited_until: None,
            is_removed: session.is_some_and(|session| session.received_removal().is_some()),
        };
        let invites = tx.invites()?.into_values();
        let invited = invites.filter_map(|invite| match invite.used_by {
            None => Some(invite.expires),
            Some(device) if contacts.contains_key(&device) || !known.has(device) => None,
            Some(_) => Some(invite.expires + INVITATION_SECS),
        });
        known.invited_until = invited.max();
        let mut contacts = contacts;
        contacts.retain(|&device, _| known.has(device));
        known.contacts = contacts;
        Ok(known)
    }

    /// Something was saved in a space. Tell what is different.
    fn has_changed(&mut self, space: u64) {
        let Ok(new) = self.look_at(space) else {
            return;
        };
        let before = self
            .run()
            .known
            .insert(space, new.clone())
            .unwrap_or_default();
        if (&before.members, before.invited_until, before.is_removed)
            != (&new.members, new.invited_until, new.is_removed)
        {
            self.tell_members(space);
        }
        if before.members != new.members {
            // Somebody who is connected can be new here.
            for device in self.run().connected.clone() {
                let session = &self.run().sessions[&space];
                if new.has(device) && !session.partners().contains(&device) {
                    self.connect(space, device);
                }
            }
        }
        if (
            &before.tags,
            &before.contacts,
            &before.removed,
            before.invited_until,
        ) != (&new.tags, &new.contacts, &new.removed, new.invited_until)
        {
            self.tell_partners(space);
        }
    }

    fn tell_members(&mut self, space: u64) {
        let known = &self.run().known[&space];
        let event = SyncEvent::Members {
            space,
            name: None,
            members: known.members.clone(),
            invited_until: known.invited_until,
            has_server: false,
            is_removed: known.is_removed,
        };
        self.event(event);
    }

    fn tell_partners(&mut self, space: u64) {
        let has_left = matches!(self.disk.outside.get(&space), Some(Outside::Leaving(_)));
        let has_joined = has_left || self.disk.spaces.contains_key(&space);
        let host = self.invitation(space).map(|invitation| Host {
            device: invitation.owner_device,
            connection: invitation.connection,
            addresses: invitation.addresses.clone(),
            has_joined,
        });
        let secret = self.identity.secret().clone();
        let event = if let Some(known) = self.run().known.get(&space) {
            let removed = known.removed.iter().map(|(&device, (connection, notice))| {
                let notice = Message::RemovedNotice(notice.clone());
                RemovedDevice {
                    device,
                    connection: *connection,
                    notice: WireMessage::sign(&secret, notice),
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
        } else {
            let Some(away) = self.run().away.get(&space) else {
                return;
            };
            let tags = away.receiver.iter().map(|receiver| receiver.tag).collect();
            let contacts = match self.disk.outside.get(&space) {
                Some(Outside::Leaving(leaving)) => leaving.helpers.iter(),
                _ => [].iter(),
            };
            SyncEvent::Partners {
                space,
                tags,
                contacts: contacts.map(|c| (c.device(), c.clone())).collect(),
                removed: vec![],
                invited_until: None,
                host,
            }
        };
        self.event(event);
    }

    /// With which this device looks, joins, or has joined.
    fn invitation(&self, space: u64) -> Option<Invitation> {
        match self.disk.outside.get(&space) {
            Some(Outside::Joining(invitation)) => Some(Invitation::clone(invitation)),
            Some(Outside::Leaving(leaving)) => leaving.invitation.clone(),
            Some(Outside::Deleting) => None,
            None => {
                let run = self.run.as_ref()?;
                run.away.get(&space)?.look.clone()
            }
        }
    }

    // Connections.

    /// Whether `device` first has to accept this one, although the space is here.
    fn waits_for(&self, space: u64, device: DeviceKey) -> bool {
        let run = self.run.as_ref().expect("the store is open");
        let is_open = run.away.get(&space).is_some_and(|away| !away.is_accepted);
        is_open
            && self
                .invitation(space)
                .is_some_and(|i| i.owner_device == device)
    }

    fn connect(&mut self, space: u64, device: DeviceKey) {
        if self.waits_for(space, device) {
            return;
        }
        let messages = self.attempt(space, |session, tx| {
            if tx.meta()?.is_none_or(|meta| meta.stopped.is_some())
                || device == session.member().device
                || !tx.devices()?.contains_key(&device)
            {
                return Ok(vec![]);
            }
            session.connect(tx, device)
        });
        self.send(space, messages.unwrap_or_default());
    }

    fn connect_all(&mut self, space: u64) {
        for device in self.run().connected.clone() {
            self.connect(space, device);
        }
    }

    fn here(&self) -> Vec<u64> {
        self.disk.spaces.keys().copied().collect()
    }

    /// Whether this is the home, and nobody else has said yet that they have its last changes. Like a
    /// store, it gives no last word then, so the next contact has to start it.
    fn is_only_here(&self, space: u64) -> bool {
        let Some(tx) = self.disk.spaces.get(&space) else {
            return false;
        };
        let (Ok(Some(meta)), Ok(devices)) = (tx.meta(), tx.devices()) else {
            return false;
        };
        let has_others = (devices.values()).any(|one| one.active && one.device != self.me());
        meta.home == self.me() && meta.arrived < meta.next_number - 1 && has_others
    }

    fn reached(&mut self, device: DeviceKey, turn: Option<u64>) {
        let is_new = self.run().connected.insert(device);
        for space in self.run().away.keys().copied().collect::<Vec<_>>() {
            // Another space that it is in says nothing about this one.
            let leaves = matches!(self.disk.outside.get(&space), Some(Outside::Leaving(_)));
            let may_ask = turn.map_or(is_new || leaves, |turn| turn == space);
            if may_ask && self.is_about(space, device) {
                let away = self.run().away.get_mut(&space).expect("just seen");
                away.is_accepted = false;
                self.ask(space);
            }
        }
        for space in self.here() {
            self.connect(space, device);
        }
    }

    fn lost(&mut self, device: DeviceKey) {
        self.run().connected.remove(&device);
        for space in self.run().away.keys().copied().collect::<Vec<_>>() {
            if self.is_about(space, device) {
                self.run()
                    .away
                    .get_mut(&space)
                    .expect("just seen")
                    .is_accepted = false;
            }
        }
        for space in self.here() {
            let messages = self.attempt(space, |session, tx| session.lost(tx, device));
            self.send(space, messages.unwrap_or_default());
        }
    }

    fn renew_contact(&mut self, space: u64) {
        let Some((key, addresses)) = self.run().reachable.clone() else {
            return;
        };
        let now_secs = self.shared.now_ms() / 1_000;
        let messages = self.attempt(space, |session, tx| {
            if tx.meta()?.is_none_or(|meta| meta.stopped.is_some()) {
                return Ok(vec![]);
            }
            let known = tx.contacts()?.remove(&session.member().device);
            if known.is_some_and(|c| c.cert.connection == key && c.addresses == addresses) {
                return Ok(vec![]);
            }
            let number = session.next_contact_number(tx, now_secs)?;
            let contact = Contact::sign(session.secret(), key, addresses, number)
                .map_err(|err| Error::Device(err.to_string()))?;
            session.set_contact(tx, contact)
        });
        self.send(space, messages.unwrap_or_default());
        self.has_changed(space);
    }

    // Messages.

    fn deliver(&mut self, bytes: &[u8]) -> Answer {
        let Ok(wire) = WireMessage::decode(bytes) else {
            return Answer::No;
        };
        let here = |space: u64| Some(space).filter(|space| self.disk.spaces.contains_key(space));
        let space = match &wire.message {
            Message::RemovedNotice(notice) => here(notice.space),
            Message::JoinRequest(request) => here(request.space),
            Message::LeaveRequest(request) => here(request.space),
            Message::JoinResponse(_) | Message::Preview(_) | Message::SnapshotPart(_) => None,
            message => message.space_tag().and_then(|tag| {
                let run = self.run.as_ref().expect("the store is open");
                let mut known = run.known.iter();
                known
                    .find(|(_, known)| known.tags.contains(&tag))
                    .map(|(&space, _)| space)
            }),
        };
        let Some(space) = space else {
            return self.deliver_outside(&wire);
        };
        match &wire.message {
            Message::SnapshotRequest(_) | Message::JoinRequest(_) | Message::LeaveRequest(_)
                if wire.verify().is_err() =>
            {
                return Answer::No;
            }
            Message::SnapshotRequest(request) => self.give(space, wire.from, request),
            Message::JoinRequest(request) if wire.from == request.cert.device => {
                self.on_join_request(request);
            }
            Message::LeaveRequest(request) if wire.from == request.device => {
                self.on_leave_request(request);
            }
            Message::JoinRequest(_) | Message::LeaveRequest(_) => return Answer::No,
            message => {
                let me = self.me();
                if let Message::Have(have) = message
                    && have.contacts.contains_key(&me)
                    && self.run().away.contains_key(&space)
                    && self.is_about(space, wire.from)
                    && wire.verify().is_ok()
                {
                    self.is_known_by_host(space);
                }
                let messages = self.attempt(space, |session, tx| session.handle(tx, &wire));
                self.send(space, messages.unwrap_or_default());
                self.has_changed(space);
                if self.run().known[&space].is_removed {
                    self.forgets(space, None);
                    self.ends(space, Stage::Gone);
                }
            }
        }
        Answer::Done
    }

    fn on_join_request(&mut self, request: &JoinRequest) {
        let (space, device) = (request.space, request.cert.device);
        let now_secs = self.shared.now_ms() / 1_000;
        let owner = self.identity.person();
        let step = self.attempt(space, |session, tx| {
            admission(session, tx, owner, request, now_secs)
        });
        match step {
            Some(Admission::Answer(response)) => {
                self.answer(space, device, Message::JoinResponse(*response));
            }
            Some(Admission::Look { members }) => {
                let rows = self.disk.spaces[&space].rows().values();
                let preview = Preview {
                    space,
                    members,
                    rows: rows.map(|rows| rows.len() as u64).sum(),
                };
                self.answer(space, device, Message::Preview(preview));
            }
            Some(Admission::Admit(_) | Admission::Key(_)) => {
                let request = Box::new(request.clone());
                self.event(SyncEvent::Asked { space, request });
            }
            None => {}
        }
    }

    fn admit(&mut self, request: &JoinRequest) -> SyncResult<Option<JoinResponse>> {
        let (space, person) = (request.space, self.person.clone());
        let now_secs = self.shared.now_ms() / 1_000;
        for _ in 0..2 {
            let owner = person.public();
            let step = self.step(space, |session, tx| {
                admission(session, tx, owner, request, now_secs)
            })?;
            match step {
                Admission::Answer(response) => return Ok(Some(*response)),
                Admission::Key(key) => return key.answer(&person).map(Some),
                Admission::Look { .. } => return Ok(None),
                Admission::Admit(draft) => {
                    if !self.decide(*draft)? {
                        return Ok(None);
                    }
                }
            }
        }
        Ok(None)
    }

    fn decide(&mut self, draft: Draft) -> SyncResult<bool> {
        let space = draft.space;
        let signed = draft.sign(&self.person);
        let decided = self.step(space, |session, tx| draft.save(session, tx, signed))?;
        let Decided::Saved(messages) = decided else {
            return Ok(false);
        };
        self.send(space, messages);
        self.has_changed(space);
        Ok(true)
    }

    fn govern(&mut self, space: u64, wish: &Wish) -> SyncResult<bool> {
        let draft = self.step(space, |session, tx| Draft::new(session, tx, wish))?;
        self.decide(draft)
    }

    fn on_leave_request(&mut self, request: &LeaveRequest) {
        let (space, device) = (request.space, request.device);
        let members = &self.run().known[&space].members;
        let is_member =
            (members.iter()).any(|m| m.person == request.person && m.devices.contains(&device));
        if !is_member {
            self.answer_stranger(space, device);
        } else if request.verify().is_ok() {
            let request = Box::new(request.clone());
            self.event(SyncEvent::LeaveAsked { space, request });
        }
    }

    /// Tell a device that it was removed, if it was.
    fn answer_stranger(&mut self, space: u64, device: DeviceKey) {
        if !self.run().known[&space].has(device) {
            self.connect(space, device);
        }
    }

    fn give(&mut self, space: u64, device: DeviceKey, request: &SnapshotRequest) {
        if !self.run().known[&space].has(device) {
            (self.run().gives).take_if(|gives| (gives.space, gives.device) == (space, device));
            self.answer_stranger(space, device);
            return;
        }
        let now = self.shared.now_ms();
        let is_other = |gives: &mut Gives| (gives.space, gives.device) != (space, device);
        let is_left = |gives: &Gives| now - gives.asked_ms >= COPY_LEFT_MS;
        (self.run().gives).take_if(|gives| is_other(gives) && is_left(gives));
        if self.run().gives.as_mut().is_some_and(is_other) {
            return;
        }
        if let Some(gives) = &mut self.run().gives {
            gives.asked_ms = now;
        }
        let gives = self.run().gives;
        if request.copy.is_some() && request.copy == self.run().finished {
            return;
        }
        let meta = self.disk.spaces[&space].meta().ok().flatten();
        let Some(meta) = meta.filter(|meta| meta.epoch_tag == request.space_tag) else {
            return;
        };
        // One that has begun goes on, also if the device has never heard of it.
        let usable = gives.filter(|gives| gives.tag == request.space_tag);
        let copy = match usable {
            Some(gives) => gives.copy,
            None => {
                let run = self.run();
                run.gives = None;
                run.written.retain(|(at, _)| now - at < HOUR_MS);
                let own = run.written.iter().filter(|(_, other)| *other == device);
                if own.count() >= MAX_COPIES_PER_HOUR {
                    return;
                }
                run.written.push((now, device));
                run.copies += 1;
                let copies = run.copies;
                let mut id = [self.number as u8; 16];
                id[1..8].copy_from_slice(&self.starts.to_le_bytes()[..7]);
                id[8..].copy_from_slice(&copies.to_le_bytes());
                let content = self.disk.spaces[&space].clone();
                self.shared
                    .copies
                    .0
                    .borrow_mut()
                    .insert(CopyId(id), content);
                self.run().gives = Some(Gives {
                    copy: CopyId(id),
                    tag: request.space_tag,
                    space,
                    device,
                    asked_ms: now,
                });
                CopyId(id)
            }
        };
        if request.copy == Some(copy) && request.from == PARTS {
            self.run().gives = None;
            self.run().finished = Some(copy);
            return;
        }
        let is_same = request.copy == Some(copy);
        let part = SnapshotPart {
            space_tag: meta.epoch_tag,
            copy,
            from: if is_same { request.from } else { 0 },
            total: PARTS,
            bytes: vec![1],
        };
        self.say(space, device, Message::SnapshotPart(part));
    }

    // Spaces that are not here.

    fn is_about(&self, space: u64, device: DeviceKey) -> bool {
        let is_helper = match self.disk.outside.get(&space) {
            Some(Outside::Leaving(leaving)) => leaving
                .helpers
                .iter()
                .any(|helper| helper.device() == device),
            _ => false,
        };
        is_helper
            || self
                .invitation(space)
                .is_some_and(|i| i.owner_device == device)
    }

    /// Say to those that can be reached what this device wants from them.
    fn ask(&mut self, space: u64) {
        let connected = self.run().connected.clone();
        let mut to = connected
            .into_iter()
            .filter(|&device| self.is_about(space, device));
        let to: Vec<DeviceKey> = to.by_ref().collect();
        let now = self.shared.now_ms();
        let away = self
            .run()
            .away
            .get_mut(&space)
            .expect("somebody asks for it");
        away.ask_at = None;
        let Some(&first) = to.first() else {
            return;
        };
        let is_accepted = away.is_accepted;
        let part = away.receiver.as_ref().map(|receiver| SnapshotRequest {
            space_tag: receiver.tag,
            copy: receiver.copy,
            from: receiver.from,
        });
        let is_look = away.look.is_some();
        let (secret, cert) = (self.identity.secret().clone(), self.identity.cert().clone());
        let invitation = self.invitation(space);
        if let Some(Outside::Leaving(leaving)) = self.disk.outside.get(&space) {
            let leave = Message::LeaveRequest(leaving.request.clone());
            for to in to {
                let host = invitation
                    .as_ref()
                    .filter(|i| i.owner_device == to && !is_accepted);
                let join = host.and_then(|i| JoinRequest::create(i, &secret, cert.clone()).ok());
                self.say(space, to, join.map_or(leave.clone(), Message::JoinRequest));
            }
            self.run().away.get_mut(&space).expect("still there").ask_at = Some(now + LEAVE_MS);
            return;
        }
        let Some(invitation) = invitation else {
            return;
        };
        if is_accepted {
            if let Some(part) = part {
                self.say(space, first, Message::SnapshotRequest(part));
                let away = self.run().away.get_mut(&space).expect("still there");
                away.ask_at = Some(now + PART_MS);
            }
            return;
        }
        let request = if is_look {
            JoinRequest::look(&invitation, &secret, cert)
        } else {
            JoinRequest::create(&invitation, &secret, cert)
        };
        if let Ok(request) = request {
            self.say(space, first, Message::JoinRequest(request));
        }
    }

    fn tell_stage(&mut self, space: u64, stage: Stage) {
        self.event(SyncEvent::Outside { space, stage });
    }

    /// Nothing is left to do for a space that is not here.
    /// The space is not here anymore.
    fn forgets(&mut self, space: u64, record: Option<Outside>) {
        self.save(|disk| {
            disk.spaces.remove(&space);
            match record {
                Some(record) => disk.outside.insert(space, record),
                None => disk.outside.remove(&space),
            };
        });
        self.run().sessions.remove(&space);
        self.run().known.remove(&space);
    }

    fn ends(&mut self, space: u64, stage: Stage) {
        self.run().away.remove(&space);
        if self.disk.outside.contains_key(&space) {
            self.save(|disk| drop(disk.outside.remove(&space)));
        }
        self.event(SyncEvent::SpaceGone { space });
        self.tell_stage(space, stage);
    }

    fn is_known_by_host(&mut self, space: u64) {
        let host = self
            .invitation(space)
            .map(|invitation| invitation.owner_device);
        let contacts = self
            .disk
            .spaces
            .get(&space)
            .and_then(|tx| tx.contacts().ok());
        let is_known = |host: &DeviceKey| {
            contacts
                .as_ref()
                .is_some_and(|known| known.contains_key(host))
        };
        if let Some(host) = host.filter(|host| !is_known(host)) {
            if let Some(away) = self.run().away.get_mut(&space) {
                away.is_accepted = true;
            }
            if self.run().connected.contains(&host) {
                self.connect(space, host);
            }
            return;
        }
        self.save(|disk| drop(disk.outside.remove(&space)));
        self.run().away.remove(&space);
        self.tell_partners(space);
        if let Some(host) = host.filter(|host| self.run().connected.contains(host)) {
            self.connect(space, host);
        }
    }

    fn refused(&mut self, space: u64) {
        if !self.run().away.contains_key(&space) {
            return;
        }
        if matches!(self.disk.outside.get(&space), Some(Outside::Leaving(_))) {
            // It is refused too where it is known without an invitation.
            let away = self.run().away.get_mut(&space).expect("just seen");
            if !std::mem::replace(&mut away.is_accepted, true) {
                self.ask(space);
            }
        } else if self.disk.spaces.contains_key(&space) {
            self.is_known_by_host(space);
        } else {
            self.ends(space, Stage::Refused);
        }
    }

    fn deliver_outside(&mut self, wire: &WireMessage) -> Answer {
        let run = self.run.as_ref().expect("the store is open");
        let space = match &wire.message {
            Message::JoinResponse(response) => Some(response.space),
            Message::Preview(preview) => Some(preview.space),
            Message::RemovedNotice(notice) => Some(notice.space),
            Message::SnapshotPart(part) => {
                let is_meant = |away: &Away| {
                    away.receiver
                        .as_ref()
                        .is_some_and(|r| r.tag == part.space_tag)
                };
                let mut away = run.away.iter();
                away.find(|(_, away)| is_meant(away))
                    .map(|(&space, _)| space)
            }
            _ => None,
        };
        let Some(space) = space.filter(|space| run.away.contains_key(space)) else {
            return Answer::No;
        };
        if !self.is_about(space, wire.from) || wire.verify().is_err() {
            return Answer::Done;
        }
        let is_here = self.disk.spaces.contains_key(&space);
        let is_look = self.run().away[&space].look.is_some();
        let leaving = match self.disk.outside.get(&space) {
            Some(Outside::Leaving(leaving)) => Some(leaving.clone()),
            _ => None,
        };
        match &wire.message {
            Message::Preview(preview) if is_look => {
                let stage = Stage::Preview {
                    members: preview.members,
                    rows: preview.rows,
                };
                self.ends(space, stage);
            }
            Message::JoinResponse(response) if leaving.is_some() || is_look => {
                match response.status {
                    JoinStatus::Refused => self.refused(space),
                    JoinStatus::Accepted if leaving.is_some() => {
                        self.run()
                            .away
                            .get_mut(&space)
                            .expect("just seen")
                            .is_accepted = true;
                        self.ask(space);
                    }
                    _ => {}
                }
            }
            Message::JoinResponse(response) => match response.status {
                JoinStatus::Refused => self.refused(space),
                JoinStatus::WaitingForHome => self.tell_stage(space, Stage::WaitingForHome),
                JoinStatus::Accepted => self.is_accepted(space, response),
            },
            Message::RemovedNotice(notice) => {
                if let Some(leaving) = leaving {
                    if leaving.is_done_through(wire.from, notice) {
                        self.ends(space, Stage::Gone);
                    }
                } else if !is_here && !is_look && notice.verify().is_ok() {
                    self.ends(space, Stage::Refused);
                }
            }
            Message::SnapshotPart(part) => self.take(space, part),
            _ => {}
        }
        Answer::Done
    }

    fn is_accepted(&mut self, space: u64, response: &JoinResponse) {
        let is_here = self.disk.spaces.contains_key(&space);
        let host = self
            .invitation(space)
            .map(|invitation| invitation.owner_device);
        let away = self.run().away.get_mut(&space).expect("it has asked");
        away.is_accepted = true;
        if is_here {
            if let Some(host) = host.filter(|host| self.run().connected.contains(host)) {
                self.connect(space, host);
            }
            return;
        }
        let Some(package) = &response.key_package else {
            away.is_accepted = false;
            return;
        };
        let epoch = package.epoch;
        if away
            .receiver
            .as_ref()
            .is_none_or(|receiver| receiver.epoch != epoch)
        {
            let Ok(key) = package.open(self.identity.secret()) else {
                return;
            };
            let away = self.run().away.get_mut(&space).expect("just seen");
            away.receiver = Some(Receiver {
                response: response.clone(),
                tag: frt_sync::crypto::space_tag(&key, space),
                epoch,
                copy: None,
                from: 0,
            });
        }
        self.tell_partners(space);
        self.ask(space);
    }

    fn take(&mut self, space: u64, part: &SnapshotPart) {
        let away = self.run().away.get_mut(&space).expect("just seen");
        let is_accepted = away.is_accepted;
        let Some(receiver) = away.receiver.as_mut().filter(|_| is_accepted) else {
            return;
        };
        if receiver.copy != Some(part.copy) {
            if part.from != 0 {
                return;
            }
            (receiver.copy, receiver.from) = (Some(part.copy), 0);
        }
        if receiver.from != part.from {
            return;
        }
        receiver.from += part.bytes.len() as u64;
        let (done, total) = (receiver.from, part.total);
        self.ask(space);
        self.tell_stage(space, Stage::Copying { done, total });
        if done < total {
            return;
        }
        let away = self.run().away.get_mut(&space).expect("just seen");
        away.ask_at = None;
        let receiver = away.receiver.take().expect("just seen");
        let copy = self.shared.copies.0.borrow()[&part.copy].clone();
        let mut tx = Space::new(&SCHEMA);
        let secret = self.identity.secret();
        if let Err(err) = join_in_memory(&copy, &mut tx, &SCHEMA, secret, &receiver.response) {
            let reason = format!("cannot use the copy: {err}");
            self.event(SyncEvent::Failed { space, reason });
            return;
        }
        self.save(|disk| drop(disk.spaces.insert(space, tx)));
        self.begins(space);
        self.tell_members(space);
        self.tell_stage(space, Stage::Joined);
        self.tell_partners(space);
        self.renew_contact(space);
        self.connect_all(space);
    }

    fn begins(&mut self, space: u64) {
        let secret = self.identity.secret().clone();
        let session = Session::new(Arc::clone(&SCHEMA), space, secret);
        self.run().sessions.insert(space, session);
        let known = self.look_at(space).unwrap_or_default();
        self.run().known.insert(space, known);
    }

    // What users do.

    fn create(&mut self, space: u64) -> SyncResult<()> {
        let mut tx = Space::new(&SCHEMA);
        let member = ordered::Member {
            schema: &SCHEMA,
            space,
            device: self.me(),
        };
        let members = BTreeMap::from([(self.identity.person(), Role::Owner)]);
        let devices = vec![DeviceRecord::from_cert(self.identity.cert().clone())];
        let key = EpochKey::from_bytes([space as u8; 32]);
        member.create_with_roster(&mut tx, self.me(), members, devices, key)?;
        self.save(|disk| drop(disk.spaces.insert(space, tx)));
        self.begins(space);
        self.tell_members(space);
        self.tell_partners(space);
        self.renew_contact(space);
        Ok(())
    }

    fn write(&mut self, space: u64, writes: &[Write]) -> SyncResult<Answer> {
        let me = self.identity.person();
        let may = self.disk.spaces.get(&space).map(Tx::members).transpose()?;
        let role = may.and_then(|mut members| members.remove(&me));
        let is_removed = self
            .run()
            .known
            .get(&space)
            .is_some_and(|known| known.is_removed);
        let Some(change) = change(space, writes) else {
            return Ok(Answer::No);
        };
        if is_removed || !matches!(role, Some(Role::Owner | Role::Writer)) {
            return Ok(Answer::No);
        }
        let (outcome, messages) = self.step(space, |session, tx| session.local(tx, &change))?;
        self.send(space, messages);
        self.has_changed(space);
        Ok(match outcome {
            Outcome::Applied(_) => Answer::Done,
            Outcome::DoesNotApply(_) => Answer::No,
        })
    }

    fn joins(&mut self, invitation: Invitation, looks: bool) -> Answer {
        let space = invitation.space;
        let is_leaving = matches!(
            self.disk.outside.get(&space),
            Some(Outside::Leaving(_) | Outside::Deleting)
        );
        if self.disk.spaces.contains_key(&space) || is_leaving {
            return Answer::No;
        }
        let mut away = Away::default();
        if looks {
            if self.run().away.contains_key(&space) {
                return Answer::Done;
            }
            away.look = Some(invitation);
        } else {
            let record = Outside::Joining(Box::new(invitation));
            self.save(|disk| drop(disk.outside.insert(space, record)));
        }
        self.run().away.insert(space, away);
        self.tell_partners(space);
        self.tell_stage(space, Stage::Asking);
        self.ask(space);
        Answer::Done
    }

    fn leave(&mut self, space: u64) -> SyncResult<Answer> {
        if !self.disk.spaces.contains_key(&space) {
            let is_joining = !matches!(self.disk.outside.get(&space), Some(Outside::Leaving(_)));
            if is_joining && self.run().away.contains_key(&space) {
                self.ends(space, Stage::Gone);
            }
            return Ok(Answer::Done);
        }
        let request = LeaveRequest::sign(&self.person, space, self.me());
        let invitation = match self.disk.outside.get(&space) {
            Some(Outside::Joining(invitation)) => Some(Invitation::clone(invitation)),
            _ => None,
        };
        let leaving = self.step(space, |session, tx| {
            let members = session.expected_members(tx)?;
            let contacts = tx.contacts()?.into_values();
            Ok(Leaving::new(request, &members, contacts, invitation))
        })?;
        let Ok(leaving) = leaving else {
            return Ok(Answer::No);
        };
        self.forgets(space, Some(Outside::Leaving(Box::new(leaving))));
        self.run().away.insert(space, Away::default());
        self.tell_partners(space);
        self.tell_stage(space, Stage::Leaving { is_deleted: true });
        self.ask(space);
        Ok(Answer::Done)
    }

    fn perform(&mut self, call: Call) -> SyncResult<Answer> {
        match call {
            Call::ConnectAnew => {
                for device in self.run().connected.clone() {
                    self.lost(device);
                }
                let mut spaces: BTreeSet<u64> = self.here().into_iter().collect();
                spaces.extend(self.run().away.keys());
                self.event(SyncEvent::Spaces {
                    all: spaces.clone(),
                });
                for space in spaces {
                    self.tell_partners(space);
                }
            }
            Call::Reachable(key, addresses) => {
                self.run().reachable = Some((key, addresses));
                for space in self.here() {
                    self.renew_contact(space);
                }
            }
            Call::Reached(device, turn) => self.reached(device, turn),
            Call::Lost(device) => self.lost(device),
            Call::Refused(space) => self.refused(space),
            Call::Deliver(bytes) => return Ok(self.deliver(&bytes)),
            Call::Tick => {
                let now = self.shared.now_ms();
                let due = |away: &Away| away.ask_at.is_some_and(|at| at <= now);
                let away = self.run().away.iter();
                let due: Vec<u64> = away.filter(|(_, a)| due(a)).map(|(&s, _)| s).collect();
                for space in due {
                    self.ask(space);
                }
            }
            Call::CreateSpace(space) => self.create(space)?,
            Call::Write(space, writes) => return self.write(space, &writes),
            Call::Invite(space, role, key, addresses) => {
                let new = new_invitation(role, key, addresses, self.shared.now_ms());
                let (person, device) = (self.identity.person(), self.me());
                let invitation = self.step(space, |_, tx| {
                    create_invitation(tx, space, person, device, new)
                })?;
                self.has_changed(space);
                return Ok(Answer::Invitation(Box::new(invitation)));
            }
            Call::Look(invitation) => return Ok(self.joins(invitation, true)),
            Call::Join(invitation) => return Ok(self.joins(invitation, false)),
            Call::Leave(space) => return self.leave(space),
            Call::Admit(request) => {
                let Some(response) = self.admit(&request)? else {
                    return Ok(Answer::No);
                };
                let to = request.cert.device;
                self.answer(request.space, to, Message::JoinResponse(response));
            }
            Call::LetGo(request) => {
                let known = self.run().known.get(&request.space);
                let mut members = known.into_iter().flat_map(|known| &known.members);
                let member = members.find(|m| m.person == request.person);
                let Some(devices) = member.map(|member| member.devices.len()) else {
                    return Ok(Answer::No);
                };
                let wish = wish_to_let_go(&request, devices);
                self.govern(request.space, &wish)?;
            }
            Call::Remove(space, person) => {
                self.govern(space, &Wish::RemoveMember { person })?;
            }
        }
        Ok(Answer::Done)
    }
}

impl Crash {
    fn passes(&mut self, said: usize, copy: impl FnOnce() -> Disk) {
        if self.copy.is_some() {
            return;
        }
        match self.left.checked_sub(1) {
            Some(left) => self.left = left,
            None => self.copy = Some((said, copy())),
        }
    }
}

impl Database for Memory {
    fn new(shared: &Shared, number: usize) -> Self {
        Self {
            shared: shared.clone(),
            number,
            identity: identity(number),
            person: person(number),
            disk: Disk::default(),
            starts: 0,
            run: None,
        }
    }

    fn open(&mut self) -> Result<Vec<SyncEvent>> {
        self.starts += 1;
        self.run = Some(Process::default());
        for space in self.here() {
            self.begins(space);
            self.tell_members(space);
        }
        for (space, record) in self.disk.outside.clone() {
            self.run().away.insert(space, Away::default());
            self.tell_partners(space);
            let stage = match record {
                Outside::Joining(_) if self.disk.spaces.contains_key(&space) => Stage::Joined,
                Outside::Joining(_) => Stage::Asking,
                Outside::Leaving(_) => Stage::Leaving { is_deleted: true },
                Outside::Deleting => Stage::Deleting,
            };
            self.tell_stage(space, stage);
        }
        Ok(std::mem::take(&mut self.run().events))
    }

    fn close(&mut self) -> Result<(Vec<SyncEvent>, Haves)> {
        let mut haves = Haves::new();
        for space in self.here() {
            if let Ok(have) = self.step(space, |session, tx| session.last_have(tx)) {
                haves.insert(space, Arc::new(have));
            }
        }
        let events = std::mem::take(&mut self.run().events);
        self.run = None;
        Ok((events, haves))
    }

    fn crash(&mut self) -> Result {
        self.run = None;
        Ok(())
    }

    fn call(&mut self, call: Call, crash_at: Option<usize>) -> Result<Done> {
        self.run().crash = crash_at.map(|left| Crash { left, copy: None });
        // Only what cannot be done now. A mistake shows in the end, because something is missing.
        let answer = self.perform(call).unwrap_or(Answer::No);
        let mut events = std::mem::take(&mut self.run().events);
        let Some(crash) = self.run().crash.take() else {
            return Ok(Done {
                answer,
                events,
                crashed: false,
            });
        };
        self.run = None;
        let mut done = answer;
        if let Some((said, disk)) = crash.copy {
            events.truncate(said);
            self.disk = disk;
            done = Answer::No;
        }
        Ok(Done {
            answer: done,
            events,
            crashed: true,
        })
    }

    fn next_due(&self) -> Option<u64> {
        let run = self.run.as_ref().expect("the store is open");
        run.away.values().filter_map(|away| away.ask_at).min()
    }

    fn outside(&self) -> BTreeMap<u64, Stage> {
        let run = self.run.as_ref().expect("the store is open");
        let stage = |(&space, away): (&u64, &Away)| {
            let stage = match (self.disk.outside.get(&space), &away.receiver) {
                (Some(Outside::Leaving(_)), _) => Stage::Leaving { is_deleted: true },
                (Some(Outside::Deleting), _) => Stage::Deleting,
                (_, Some(receiver)) => Stage::Copying {
                    done: receiver.from,
                    total: PARTS,
                },
                _ if self.disk.spaces.contains_key(&space) => Stage::Joined,
                _ => Stage::Asking,
            };
            (space, stage)
        };
        run.away.iter().map(stage).collect()
    }

    fn haves(&mut self) -> Result<BTreeMap<u64, Have>> {
        let mut haves = BTreeMap::new();
        for space in self.here() {
            if self.is_only_here(space) {
                continue;
            }
            let have = self.step(space, |session, tx| session.last_have(tx));
            if let Ok(WireMessage {
                message: Message::Have(have),
                ..
            }) = have
            {
                haves.insert(space, have);
            }
        }
        Ok(haves)
    }

    fn content(&mut self, space: u64) -> Result<Option<Content>> {
        let Some(tx) = self.disk.spaces.get(&space).cloned() else {
            return Ok(None);
        };
        let have = self.haves()?.remove(&space);
        if have.is_none() && !self.is_only_here(space) {
            return Err("it has stopped".into());
        }
        let tables = tx.rows().values().flatten();
        let ids = tx.rows()[&TASKS].keys().filter_map(|key| match key.0[1] {
            Value::UInt64(id) => Some(id),
            _ => None,
        });
        let text = |err: Error| err.to_string();
        let meta = tx.meta().map_err(text)?.ok_or("no space")?;
        let outbox = tx.outbox().map_err(text)?;
        Ok(Some(Content {
            have,
            ids: ids.collect(),
            rows: tables.map(|(_, row)| format!("{row:?}")).collect(),
            stopped: meta.stopped,
            own_last: meta.next_number - 1,
            confirmed: tx
                .seen()
                .map_err(text)?
                .get(&self.me())
                .copied()
                .unwrap_or(0),
            waiting: outbox.len() as u64,
        }))
    }

    fn leftovers(&mut self) -> Result<Vec<String>> {
        let records = self.disk.outside.iter();
        Ok(records
            .map(|(space, record)| format!("space {space}: {record:?}"))
            .collect())
    }
}
