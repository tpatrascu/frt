//! The files of one device, with either of the two databases.
//!
//! A crash is a copy of the files from some moment. The device continues with the copy, and nobody
//! ever sees what the original did afterwards.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use frt_sync::apply::Outcome;
use frt_sync::change::Change;
use frt_sync::contact::Contact;
use frt_sync::crypto::{
    ConnectionKey, ConnectionSecret, DeviceKey, DeviceSecret, EpochKey, PersonKey, PersonSecret,
    SpaceTag,
};
use frt_sync::errors::{Error, Result};
use frt_sync::exchange::{Outgoing, Session};
use frt_sync::governance::{DeviceRecord, Role, SignedGovOp};
use frt_sync::identity::{DeviceCert, INVITATION_SECS, JoinRequest, SpaceDatabase};
use frt_sync::join::{
    AdmissionOutcome, JoinHooks, NewInvitation, RemovalOutcome, create_invitation, join_from_donor,
    join_in_memory, redeem_invitation, remove_with_key,
};
use frt_sync::message::{JoinResponse, RemovedNotice, WireMessage};
use frt_sync::names::PersonCard;
use frt_sync::ordered::Member;
use frt_sync::schema::{IndexNo, Schema, TableNo};
use frt_sync::tx::{
    EpochRecord, Hash, InviteRecord, Limit, LogEntry, Meta, OutboxEntry, OutboxState, Records,
    RowChange, Tx,
};
use frt_sync::tx_fdb::{FdbStore, Point};
use frt_sync::tx_mem::MemTx;
use frt_sync::value::{Key, Row, Value};

use crate::crash_copy::crash_copy;
use crate::device::{Content, content};
use crate::store::{self, Faulty, TempDir};

/// The time at which invitations are used in all runs.
pub const NOW_SECS: u64 = 1_700_000_000;

/// Nobody connects to an address in these runs.
pub fn new_invitation(role: Role) -> NewInvitation {
    NewInvitation {
        space_name: "Sim".into(),
        role: Some(role),
        expires: NOW_SECS + INVITATION_SECS,
        database: SpaceDatabase {
            publisher: [1; 32],
            app: "Sim".into(),
            database: "sim".into(),
            schema_hash: [2; 32],
            version: 1,
        },
        connection: ConnectionSecret::from_seed([3; 32]).public(),
        addresses: vec![],
    }
}

/// When a device crashes. If a call writes nothing, it is always [`Moment::Later`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moment {
    /// Before this write of the first transaction, counted from 0. If it has fewer, before its
    /// commit. In memory, both are the same.
    Writing(usize),
    /// Before the commit.
    Commit,
    /// Behind the commit, before the library knows about it.
    Committed,
    /// Everything is done, but the messages are not sent yet.
    Later,
}

/// What can go wrong during a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    Crash(Moment),
    /// The database fails once, after this many calls.
    Failure(usize),
}

/// One call of a session.
#[derive(Debug, Clone)]
pub enum Call<'m> {
    Connect(DeviceKey),
    Lost(DeviceKey),
    Local(&'m Change),
    Handle(&'m WireMessage),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Done {
    /// Only for [`Call::Local`].
    pub outcome: Option<Outcome>,
    pub messages: Vec<Outgoing>,
}

fn perform<T: Tx>(session: &mut Session, tx: &mut T, call: &Call) -> Result<Done> {
    let (outcome, messages) = match call {
        Call::Connect(partner) => (None, session.connect(tx, *partner)?),
        Call::Lost(partner) => (None, session.lost(tx, *partner)?),
        Call::Local(change) => {
            let (outcome, messages) = session.local(tx, change)?;
            (Some(outcome), messages)
        }
        Call::Handle(wire) => (None, session.handle(tx, wire)?),
    };
    Ok(Done { outcome, messages })
}

fn perform_with<T: Tx>(
    session: &mut Session,
    tx: &mut T,
    call: &Call,
    trouble: Option<Trouble>,
) -> Result<Done> {
    match trouble {
        Some(Trouble::Failure(calls)) => perform(session, &mut Faulty::new(tx, calls), call),
        _ => perform(session, tx, call),
    }
}

fn crash_of(trouble: Option<Trouble>) -> Option<Moment> {
    match trouble {
        Some(Trouble::Crash(moment)) => Some(moment),
        _ => None,
    }
}

pub trait Files<'a>: Sized {
    /// Files that nobody has opened yet.
    type Copy;

    /// A device that has the space with a roster of members and certified devices.
    fn create(
        member: Member<'a>,
        home: DeviceKey,
        members: BTreeMap<PersonKey, Role>,
        devices: Vec<DeviceRecord>,
        epoch_key: EpochKey,
    ) -> Result<Self>;

    /// A device with an empty store that has not joined the space yet.
    fn create_empty(schema: &'a Schema) -> Result<Self>;

    fn open(schema: &'a Schema, copy: Self::Copy) -> Result<Self>;

    /// What a crash would leave now.
    fn copy(&self) -> Self::Copy;

    /// Returns the result, and after a crash the files with the moment that it really was.
    fn call(
        &mut self,
        session: &mut Session,
        call: &Call,
        trouble: Option<Trouble>,
    ) -> (Result<Done>, Option<(Self::Copy, Moment)>);

    fn local_gov(
        &mut self,
        session: &mut Session,
        op: &SignedGovOp,
    ) -> Result<(bool, Vec<Outgoing>)>;

    /// The request of a device that `owner` has invited.
    fn invite(
        &mut self,
        session: &Session,
        owner: &PersonSecret,
        joiner: &DeviceSecret,
        joiner_person: &PersonSecret,
        role: Role,
    ) -> Result<JoinRequest>;

    fn redeem(
        &mut self,
        session: &mut Session,
        owner: &PersonSecret,
        request: &JoinRequest,
    ) -> Result<AdmissionOutcome>;

    /// The device says that it can be reached in another way. Returns the number of the contact.
    fn new_contact(
        &mut self,
        session: &mut Session,
        secret: &DeviceSecret,
        now_secs: u64,
    ) -> Result<(u64, Vec<Outgoing>)>;

    fn set_card(&mut self, session: &mut Session, card: &PersonCard) -> Result<Vec<Outgoing>>;

    /// See [`Session::proof`].
    fn proof(&self, session: &mut Session) -> Result<Vec<Outgoing>>;

    /// Remove a person, or only one device of it.
    fn remove(
        &mut self,
        session: &mut Session,
        by: &PersonSecret,
        person: PersonKey,
        device: Option<DeviceKey>,
        key: EpochKey,
    ) -> Result<RemovalOutcome>;

    /// Join with a copy of the donor, which makes the change `beside` in the meantime. Returns what
    /// has become of that.
    fn join_from(
        &mut self,
        donor: (&mut Self, &mut Session),
        schema: &'a Schema,
        joiner_secret: &DeviceSecret,
        response: &JoinResponse,
        beside: Option<&Change>,
    ) -> Result<Option<Result<Done>>>;

    fn meta(&self) -> Result<Meta>;
    fn members(&self) -> Result<BTreeMap<PersonKey, Role>>;
    fn devices(&self) -> Result<BTreeMap<DeviceKey, DeviceRecord>>;
    fn epochs(&self) -> Result<BTreeMap<u64, EpochRecord>>;
    /// The number of each contact.
    fn contacts(&self) -> Result<BTreeMap<DeviceKey, u64>>;
    /// The number of each name that a person has chosen.
    fn cards(&self) -> Result<BTreeMap<PersonKey, u64>>;
    /// How many envelopes of others are kept.
    fn carried(&self) -> Result<usize>;
    /// For whom epoch keys wait.
    fn new_keys(&self) -> Result<Vec<SpaceTag>>;
    fn log(&self, from: u64, limit: Limit) -> Result<Vec<LogEntry>>;
    fn blocked(&self) -> Result<Vec<u64>>;
    fn content(&self) -> Result<Content>;
}

fn invite_to<T: Tx>(
    tx: &mut T,
    session: &Session,
    owner: &PersonSecret,
    joiner: &DeviceSecret,
    joiner_person: &PersonSecret,
    role: Role,
) -> Result<JoinRequest> {
    let device = session.member().device;
    let invitation = create_invitation(tx, SPACE, owner.public(), device, new_invitation(role))?;
    let cert = DeviceCert::for_device(joiner_person, joiner);
    JoinRequest::create(&invitation, joiner, cert).map_err(|err| Error::Device(err.to_string()))
}

fn new_contact_in<T: Tx>(
    tx: &mut T,
    session: &mut Session,
    secret: &DeviceSecret,
    now_secs: u64,
) -> Result<(u64, Vec<Outgoing>)> {
    let number = session.next_contact_number(tx, now_secs)?;
    let connection = ConnectionSecret::from_seed([number as u8; 32]).public();
    let contact = Contact::sign(secret, connection, vec![], number)
        .map_err(|err| Error::Device(err.to_string()))?;
    Ok((number, session.set_contact(tx, contact)?))
}

fn contacts_of<T: Tx>(tx: &T) -> Result<BTreeMap<DeviceKey, u64>> {
    let contacts = tx.contacts()?.into_iter();
    Ok(contacts.map(|(device, c)| (device, c.number)).collect())
}

fn cards_of<T: Tx>(tx: &T) -> Result<BTreeMap<PersonKey, u64>> {
    let cards = tx.cards()?.into_iter();
    Ok(cards.map(|(person, card)| (person, card.number)).collect())
}

fn meta_of<T: Tx>(tx: &T) -> Result<Meta> {
    Ok(tx.meta()?.expect("every device has the space"))
}

fn blocked_of<T: Tx>(tx: &T) -> Result<Vec<u64>> {
    let outbox = tx.outbox()?.into_iter();
    Ok(outbox
        .filter(|own| own.state == OutboxState::Blocked)
        .map(|own| own.number)
        .collect())
}

pub struct MemFiles<'a>(MemTx<'a>);

impl MemFiles<'_> {
    pub fn rows(&self) -> &crate::reference::Tables {
        self.0.rows()
    }

    pub fn outbox(&self) -> Vec<OutboxEntry> {
        self.0.outbox().expect("memory does not fail")
    }
}

impl<'a> Files<'a> for MemFiles<'a> {
    type Copy = MemTx<'a>;

    fn create(
        member: Member<'a>,
        home: DeviceKey,
        members: BTreeMap<PersonKey, Role>,
        devices: Vec<DeviceRecord>,
        epoch_key: EpochKey,
    ) -> Result<Self> {
        let mut tx = MemTx::new(member.schema);
        member.create_with_roster(&mut tx, home, members, devices, epoch_key)?;
        Ok(Self(tx))
    }

    fn create_empty(schema: &'a Schema) -> Result<Self> {
        Ok(Self(MemTx::new(schema)))
    }

    fn open(_: &'a Schema, copy: MemTx<'a>) -> Result<Self> {
        Ok(Self(copy))
    }

    fn copy(&self) -> MemTx<'a> {
        self.0.clone()
    }

    fn call(
        &mut self,
        session: &mut Session,
        call: &Call,
        trouble: Option<Trouble>,
    ) -> (Result<Done>, Option<(MemTx<'a>, Moment)>) {
        let Some(moment) = crash_of(trouble) else {
            return (perform_with(session, &mut self.0, call, trouble), None);
        };
        let mut copy = None;
        let mut hook = |tx: &MemTx<'a>, point| {
            let is_now = match point {
                Point::Commit => matches!(moment, Moment::Writing(_) | Moment::Commit),
                _ => moment == Moment::Committed,
            };
            if is_now && copy.is_none() {
                copy = Some((tx.clone(), moment));
            }
        };
        let mut tx = Hooked {
            tx: &mut self.0,
            hook: &mut hook,
        };
        let result = perform(session, &mut tx, call);
        let copy = copy.unwrap_or_else(|| (self.copy(), Moment::Later));
        (result, Some(copy))
    }

    fn local_gov(
        &mut self,
        session: &mut Session,
        op: &SignedGovOp,
    ) -> Result<(bool, Vec<Outgoing>)> {
        session.local_gov(&mut self.0, op)
    }

    fn invite(
        &mut self,
        session: &Session,
        owner: &PersonSecret,
        joiner: &DeviceSecret,
        joiner_person: &PersonSecret,
        role: Role,
    ) -> Result<JoinRequest> {
        invite_to(&mut self.0, session, owner, joiner, joiner_person, role)
    }

    fn redeem(
        &mut self,
        session: &mut Session,
        owner: &PersonSecret,
        request: &JoinRequest,
    ) -> Result<AdmissionOutcome> {
        redeem_invitation(session, &mut self.0, owner, request, NOW_SECS)
    }

    fn new_contact(
        &mut self,
        session: &mut Session,
        secret: &DeviceSecret,
        now_secs: u64,
    ) -> Result<(u64, Vec<Outgoing>)> {
        new_contact_in(&mut self.0, session, secret, now_secs)
    }

    fn set_card(&mut self, session: &mut Session, card: &PersonCard) -> Result<Vec<Outgoing>> {
        session.set_card(&mut self.0, card)
    }

    fn proof(&self, session: &mut Session) -> Result<Vec<Outgoing>> {
        session.proof(&self.0)
    }

    fn contacts(&self) -> Result<BTreeMap<DeviceKey, u64>> {
        contacts_of(&self.0)
    }

    fn cards(&self) -> Result<BTreeMap<PersonKey, u64>> {
        cards_of(&self.0)
    }

    fn carried(&self) -> Result<usize> {
        Ok(self.0.carried()?.len())
    }

    fn new_keys(&self) -> Result<Vec<SpaceTag>> {
        Ok(self.0.new_keys()?.into_keys().collect())
    }

    fn remove(
        &mut self,
        session: &mut Session,
        by: &PersonSecret,
        person: PersonKey,
        device: Option<DeviceKey>,
        key: EpochKey,
    ) -> Result<RemovalOutcome> {
        remove_with_key(session, &mut self.0, by, person, device, key)
    }

    /// The copy is from before the change, as with fdb.
    fn join_from(
        &mut self,
        (donor, session): (&mut Self, &mut Session),
        schema: &'a Schema,
        joiner_secret: &DeviceSecret,
        response: &JoinResponse,
        beside: Option<&Change>,
    ) -> Result<Option<Result<Done>>> {
        join_in_memory(&donor.0, &mut self.0, schema, joiner_secret, response)?;
        Ok(beside.map(|change| perform(session, &mut donor.0, &Call::Local(change))))
    }

    fn meta(&self) -> Result<Meta> {
        meta_of(&self.0)
    }

    fn members(&self) -> Result<BTreeMap<PersonKey, Role>> {
        self.0.members()
    }

    fn devices(&self) -> Result<BTreeMap<DeviceKey, DeviceRecord>> {
        self.0.devices()
    }

    fn epochs(&self) -> Result<BTreeMap<u64, EpochRecord>> {
        self.0.epochs()
    }

    fn log(&self, from: u64, limit: Limit) -> Result<Vec<LogEntry>> {
        self.0.log(from, limit)
    }

    fn blocked(&self) -> Result<Vec<u64>> {
        blocked_of(&self.0)
    }

    fn content(&self) -> Result<Content> {
        content(&self.0)
    }
}

/// Lets somebody look at the maps before and after each transaction.
pub struct Hooked<'t, 'a> {
    pub tx: &'t mut MemTx<'a>,
    /// With [`Point::Commit`] and [`Point::Committed`].
    pub hook: &'t mut dyn FnMut(&MemTx<'a>, Point),
}

impl Tx for Hooked<'_, '_> {
    fn get(&self, table: TableNo, key: &Key) -> Result<Option<Row>> {
        self.tx.get(table, key)
    }

    fn unique_owner(&self, index: IndexNo, values: &[Value]) -> Result<Option<Key>> {
        self.tx.unique_owner(index, values)
    }

    fn meta(&self) -> Result<Option<Meta>> {
        self.tx.meta()
    }

    fn outbox(&self) -> Result<Vec<OutboxEntry>> {
        self.tx.outbox()
    }

    fn log(&self, from: u64, limit: Limit) -> Result<Vec<LogEntry>> {
        self.tx.log(from, limit)
    }

    fn seen(&self) -> Result<std::collections::BTreeMap<DeviceKey, u64>> {
        self.tx.seen()
    }

    fn members(&self) -> Result<std::collections::BTreeMap<PersonKey, Role>> {
        self.tx.members()
    }

    fn devices(&self) -> Result<std::collections::BTreeMap<DeviceKey, DeviceRecord>> {
        self.tx.devices()
    }

    fn epochs(&self) -> Result<std::collections::BTreeMap<u64, EpochRecord>> {
        self.tx.epochs()
    }

    fn invites(&self) -> Result<std::collections::BTreeMap<Hash, InviteRecord>> {
        self.tx.invites()
    }

    fn new_keys(&self) -> Result<std::collections::BTreeMap<SpaceTag, EpochKey>> {
        self.tx.new_keys()
    }

    fn removals(&self) -> Result<std::collections::BTreeMap<DeviceKey, RemovedNotice>> {
        self.tx.removals()
    }

    fn removed_keys(&self) -> Result<std::collections::BTreeMap<DeviceKey, ConnectionKey>> {
        self.tx.removed_keys()
    }

    fn contacts(&self) -> Result<std::collections::BTreeMap<DeviceKey, Contact>> {
        self.tx.contacts()
    }

    fn cards(
        &self,
    ) -> Result<std::collections::BTreeMap<frt_sync::crypto::PersonKey, frt_sync::names::PersonCard>>
    {
        self.tx.cards()
    }

    fn carried(
        &self,
    ) -> Result<std::collections::BTreeMap<(DeviceKey, u64), frt_sync::tx::Carried>> {
        self.tx.carried()
    }

    fn carried_envelope(
        &self,
        author: DeviceKey,
        number: u64,
    ) -> Result<Option<frt_sync::envelope::Envelope>> {
        self.tx.carried_envelope(author, number)
    }

    fn mail(&self) -> Result<Option<frt_sync::tx::MailRecord>> {
        self.tx.mail()
    }

    fn write(&mut self, difference: &[RowChange], records: &Records) -> Result<()> {
        (self.hook)(self.tx, Point::Commit);
        self.tx.write(difference, records)?;
        (self.hook)(self.tx, Point::Committed);
        Ok(())
    }
}

pub struct FdbFiles {
    // Closed before its directory is deleted.
    store: FdbStore,
    dir: TempDir,
}

/// The same space in every run.
pub const SPACE: u64 = 1;

impl<'a> Files<'a> for FdbFiles {
    type Copy = TempDir;

    fn create(
        member: Member<'a>,
        home: DeviceKey,
        members: BTreeMap<PersonKey, Role>,
        devices: Vec<DeviceRecord>,
        epoch_key: EpochKey,
    ) -> Result<Self> {
        let files = Self::open(member.schema, TempDir::new())?;
        member.create_with_roster(
            &mut files.store.space(SPACE),
            home,
            members,
            devices,
            epoch_key,
        )?;
        Ok(files)
    }

    fn create_empty(schema: &'a Schema) -> Result<Self> {
        Self::open(schema, TempDir::new())
    }

    fn open(schema: &'a Schema, dir: TempDir) -> Result<Self> {
        let store = store::open(dir.path(), schema)?;
        Ok(Self { store, dir })
    }

    fn copy(&self) -> TempDir {
        let copy = TempDir::new();
        crash_copy(self.dir.path(), copy.path());
        copy
    }

    fn call(
        &mut self,
        session: &mut Session,
        call: &Call,
        trouble: Option<Trouble>,
    ) -> (Result<Done>, Option<(TempDir, Moment)>) {
        let Some(moment) = crash_of(trouble) else {
            let mut tx = self.store.space(SPACE);
            return (perform_with(session, &mut tx, call, trouble), None);
        };
        let copy = RefCell::new(None);
        let writes = Cell::new(0);
        let hook = |point| {
            let is_now = match (point, moment) {
                (Point::Write, Moment::Writing(at)) => writes.replace(writes.get() + 1) == at,
                (Point::Commit, Moment::Writing(_) | Moment::Commit) => true,
                (Point::Committed, Moment::Committed) => true,
                _ => false,
            };
            if is_now && copy.borrow().is_none() {
                let moment = match point {
                    Point::Commit => Moment::Commit,
                    _ => moment,
                };
                *copy.borrow_mut() = Some((Files::copy(self), moment));
            }
            Ok(())
        };
        let result = {
            let mut tx = self.store.space(SPACE);
            tx.set_hook(Some(Box::new(&hook)));
            perform(session, &mut tx, call)
        };
        let copy = copy.take();
        let copy = copy.unwrap_or_else(|| (Files::copy(self), Moment::Later));
        (result, Some(copy))
    }

    fn local_gov(
        &mut self,
        session: &mut Session,
        op: &SignedGovOp,
    ) -> Result<(bool, Vec<Outgoing>)> {
        session.local_gov(&mut self.store.space(SPACE), op)
    }

    fn invite(
        &mut self,
        session: &Session,
        owner: &PersonSecret,
        joiner: &DeviceSecret,
        joiner_person: &PersonSecret,
        role: Role,
    ) -> Result<JoinRequest> {
        invite_to(
            &mut self.store.space(SPACE),
            session,
            owner,
            joiner,
            joiner_person,
            role,
        )
    }

    fn redeem(
        &mut self,
        session: &mut Session,
        owner: &PersonSecret,
        request: &JoinRequest,
    ) -> Result<AdmissionOutcome> {
        redeem_invitation(
            session,
            &mut self.store.space(SPACE),
            owner,
            request,
            NOW_SECS,
        )
    }

    fn new_contact(
        &mut self,
        session: &mut Session,
        secret: &DeviceSecret,
        now_secs: u64,
    ) -> Result<(u64, Vec<Outgoing>)> {
        new_contact_in(&mut self.store.space(SPACE), session, secret, now_secs)
    }

    fn set_card(&mut self, session: &mut Session, card: &PersonCard) -> Result<Vec<Outgoing>> {
        session.set_card(&mut self.store.space(SPACE), card)
    }

    fn proof(&self, session: &mut Session) -> Result<Vec<Outgoing>> {
        session.proof(&self.store.space(SPACE))
    }

    fn contacts(&self) -> Result<BTreeMap<DeviceKey, u64>> {
        contacts_of(&self.store.space(SPACE))
    }

    fn cards(&self) -> Result<BTreeMap<PersonKey, u64>> {
        cards_of(&self.store.space(SPACE))
    }

    fn carried(&self) -> Result<usize> {
        Ok(self.store.space(SPACE).carried()?.len())
    }

    fn new_keys(&self) -> Result<Vec<SpaceTag>> {
        Ok(self.store.space(SPACE).new_keys()?.into_keys().collect())
    }

    fn remove(
        &mut self,
        session: &mut Session,
        by: &PersonSecret,
        person: PersonKey,
        device: Option<DeviceKey>,
        key: EpochKey,
    ) -> Result<RemovalOutcome> {
        let tx = &mut self.store.space(SPACE);
        remove_with_key(session, tx, by, person, device, key)
    }

    fn join_from(
        &mut self,
        (donor, session): (&mut Self, &mut Session),
        _schema: &'a Schema,
        joiner_secret: &DeviceSecret,
        response: &JoinResponse,
        beside: Option<&Change>,
    ) -> Result<Option<Result<Done>>> {
        let mut written = None;
        let mut write = || {
            let tx = &mut donor.store.space(SPACE);
            beside.map(|change| perform(session, tx, &Call::Local(change)))
        };
        join_from_donor(
            (&donor.store, donor.dir.path()),
            (&self.store, self.dir.path()),
            joiner_secret,
            response,
            JoinHooks {
                // The donor has made the copy when the first part is here, and gives the others.
                on_part: Some(&mut |part| {
                    if part == 1 {
                        written = write();
                    }
                    Ok(())
                }),
                part_bytes: Some(1_000),
                ..JoinHooks::default()
            },
        )?;
        if beside.is_some() && written.is_none() {
            return Err(Error::Bug("the copy had only one part".into()));
        }
        if !donor.store.db().list_cdc_slots().is_empty() {
            return Err(Error::Bug("donor CDC slot leaked after join".into()));
        }
        if !self.store.db().list_subscriptions()?.is_empty() {
            return Err(Error::Bug("joiner subscription leaked after join".into()));
        }
        for dir in [&donor.dir, &self.dir] {
            for name in ["frt_copy".to_string(), format!("frt_join_{SPACE}")] {
                if dir.path().join(&name).exists() {
                    return Err(Error::Bug(format!("{name} is left after the join")));
                }
            }
        }
        Ok(written)
    }

    fn meta(&self) -> Result<Meta> {
        meta_of(&self.store.space(SPACE))
    }

    fn members(&self) -> Result<BTreeMap<PersonKey, Role>> {
        self.store.space(SPACE).members()
    }

    fn devices(&self) -> Result<BTreeMap<DeviceKey, DeviceRecord>> {
        self.store.space(SPACE).devices()
    }

    fn epochs(&self) -> Result<BTreeMap<u64, EpochRecord>> {
        self.store.space(SPACE).epochs()
    }

    fn log(&self, from: u64, limit: Limit) -> Result<Vec<LogEntry>> {
        self.store.space(SPACE).log(from, limit)
    }

    fn blocked(&self) -> Result<Vec<u64>> {
        blocked_of(&self.store.space(SPACE))
    }

    fn content(&self) -> Result<Content> {
        content(&self.store.space(SPACE))
    }
}
