//! The files of one device, with either of the two databases.
//!
//! A crash is a copy of the files from some moment. The device continues with the copy, and nobody
//! ever sees what the original did afterwards.

use std::cell::{Cell, RefCell};

use frt_sync::apply::Outcome;
use frt_sync::change::Change;
use frt_sync::crypto::{DeviceKey, EpochKey, PersonKey};
use frt_sync::errors::Result;
use frt_sync::exchange::{Outgoing, Session};
use frt_sync::governance::{DeviceRecord, Role};
use frt_sync::message::Message;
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
    Local(&'m Change),
    Handle(DeviceKey, &'m Message),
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
        Call::Local(change) => {
            let (outcome, messages) = session.local(tx, change)?;
            (Some(outcome), messages)
        }
        Call::Handle(from, message) => (None, session.handle(tx, *from, message)?),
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
        members: std::collections::BTreeMap<PersonKey, Role>,
        devices: Vec<DeviceRecord>,
        epoch_key: EpochKey,
    ) -> Result<Self>;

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

    fn meta(&self) -> Result<Meta>;
    fn log(&self, from: u64, limit: Limit) -> Result<Vec<LogEntry>>;
    fn blocked(&self) -> Result<Vec<u64>>;
    fn content(&self) -> Result<Content>;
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
        members: std::collections::BTreeMap<PersonKey, Role>,
        devices: Vec<DeviceRecord>,
        epoch_key: EpochKey,
    ) -> Result<Self> {
        let mut tx = MemTx::new(member.schema);
        member.create_with_roster(&mut tx, home, members, devices, epoch_key)?;
        Ok(Self(tx))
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
        let mut tx = Crashing {
            tx: &mut self.0,
            moment,
            copy: None,
        };
        let result = perform(session, &mut tx, call);
        let copy = tx.copy.take();
        let copy = copy.unwrap_or_else(|| (self.copy(), Moment::Later));
        (result, Some(copy))
    }

    fn meta(&self) -> Result<Meta> {
        meta_of(&self.0)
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

/// Copies the maps before or after the first transaction.
struct Crashing<'t, 'a> {
    tx: &'t mut MemTx<'a>,
    moment: Moment,
    copy: Option<(MemTx<'a>, Moment)>,
}

impl Tx for Crashing<'_, '_> {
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

    fn write(&mut self, difference: &[RowChange], records: &Records) -> Result<()> {
        let before = matches!(self.moment, Moment::Writing(_) | Moment::Commit);
        if before && self.copy.is_none() {
            self.copy = Some((self.tx.clone(), self.moment));
        }
        self.tx.write(difference, records)?;
        if self.moment == Moment::Committed && self.copy.is_none() {
            self.copy = Some((self.tx.clone(), self.moment));
        }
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
        members: std::collections::BTreeMap<PersonKey, Role>,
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

    fn meta(&self) -> Result<Meta> {
        meta_of(&self.store.space(SPACE))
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
