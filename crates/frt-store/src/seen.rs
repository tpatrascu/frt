//! The rows as far as an app may see them.

use std::cell::{RefCell, RefMut};
use std::collections::BTreeMap;

use fdb::CancelToken;
use frt_sync::contact::Contact;
use frt_sync::crypto::{ConnectionKey, DeviceKey, EpochKey, PersonKey, SpaceTag};
use frt_sync::errors::{Error, Result};
use frt_sync::governance::{DeviceRecord, Role};
use frt_sync::message::RemovedNotice;
use frt_sync::schema::{IndexNo, TableNo};
use frt_sync::tx::{
    EpochRecord, Hash, InviteRecord, Limit, LogEntry, Meta, OutboxEntry, Records, RowChange, Tx,
};
use frt_sync::value::{Key, Row, Value};

use crate::app::{Checker, Inner};

/// Why the rows could not be read as the app.
pub(crate) enum Unseen {
    Fdb(fdb::Error),
    Timeout,
}

/// The database of the store without the rows that are hidden from an app.
///
/// The rules of `frt-sync` work on it as on any other database, so what they say about a change
/// cannot depend on a hidden row. A row that the app sees is complete here, because other devices
/// apply the change to complete rows.
///
/// Whether a hidden row is in the way of a new one is not noticed here. fdb says that when it
/// checks the effect of the change, and only if the app may insert the new row at all.
pub(crate) struct Seen<'a, T> {
    all: &'a T,
    app: &'a Inner,
    checker: RefCell<&'a mut Checker>,
    token: &'a CancelToken,
    /// The visible columns of all rows that were looked at, or `None` if they are hidden.
    looked_at: RefCell<BTreeMap<(TableNo, Key), Option<Row>>>,
    /// The reason for an error that this has returned.
    failure: RefCell<Option<Unseen>>,
}

impl<'a, T: Tx> Seen<'a, T> {
    pub(crate) fn new(
        all: &'a T,
        app: &'a Inner,
        checker: &'a mut Checker,
        token: &'a CancelToken,
    ) -> Self {
        Self {
            all,
            app,
            checker: RefCell::new(checker),
            token,
            looked_at: RefCell::default(),
            failure: RefCell::default(),
        }
    }

    pub(crate) fn all(&self) -> &'a T {
        self.all
    }

    pub(crate) fn checker(&self) -> RefMut<'_, &'a mut Checker> {
        self.checker.borrow_mut()
    }

    pub(crate) fn take_failure(&self) -> Option<Unseen> {
        self.failure.take()
    }

    /// The columns of a row that the app may read. `None` if there is no such row for it.
    pub(crate) fn visible(&self, table: TableNo, key: &Key) -> Result<Option<Row>> {
        self.get(table, key)?;
        let place = (table, key.clone());
        Ok(self.looked_at.borrow().get(&place).cloned().flatten())
    }

    fn in_time(&self) -> Result<()> {
        if self.token.is_cancelled() {
            return Err(self.fail(Unseen::Timeout));
        }
        Ok(())
    }

    fn fail(&self, failure: Unseen) -> Error {
        *self.failure.borrow_mut() = Some(failure);
        Error::Device("the rows could not be read as the app".into())
    }

    /// Whether the app may see a row that exists.
    fn sees(&self, table: TableNo, key: &Key) -> Result<bool> {
        self.in_time()?;
        let place = (table, key.clone());
        if let Some(row) = self.looked_at.borrow().get(&place) {
            return Ok(row.is_some());
        }
        let read = (self.checker.borrow_mut()).read(self.app, table, key);
        let row = read.map_err(|err| self.fail(Unseen::Fdb(err)))?;
        // What a cancelled query has returned means nothing.
        self.in_time()?;
        let sees = row.is_some();
        self.looked_at.borrow_mut().insert(place, row);
        Ok(sees)
    }
}

impl<T: Tx> Tx for Seen<'_, T> {
    fn get(&self, table: TableNo, key: &Key) -> Result<Option<Row>> {
        self.in_time()?;
        match self.all.get(table, key)? {
            Some(row) if self.sees(table, key)? => Ok(Some(row)),
            _ => Ok(None),
        }
    }

    fn unique_owner(&self, index: IndexNo, values: &[Value]) -> Result<Option<Key>> {
        self.in_time()?;
        let index_table = (self.app.own.schema().tables().index(index))
            .map(|index| index.table)
            .ok_or_else(|| Error::Bug(format!("unknown index {index:?}")))?;
        match self.all.unique_owner(index, values)? {
            Some(owner) if self.sees(index_table, &owner)? => Ok(Some(owner)),
            _ => Ok(None),
        }
    }

    fn meta(&self) -> Result<Option<Meta>> {
        self.all.meta()
    }

    fn outbox(&self) -> Result<Vec<OutboxEntry>> {
        self.all.outbox()
    }

    fn log(&self, from: u64, limit: Limit) -> Result<Vec<LogEntry>> {
        self.all.log(from, limit)
    }

    fn seen(&self) -> Result<BTreeMap<DeviceKey, u64>> {
        self.all.seen()
    }

    fn members(&self) -> Result<BTreeMap<PersonKey, Role>> {
        self.all.members()
    }

    fn devices(&self) -> Result<BTreeMap<DeviceKey, DeviceRecord>> {
        self.all.devices()
    }

    fn epochs(&self) -> Result<BTreeMap<u64, EpochRecord>> {
        self.all.epochs()
    }

    fn invites(&self) -> Result<BTreeMap<Hash, InviteRecord>> {
        self.all.invites()
    }

    fn new_keys(&self) -> Result<BTreeMap<SpaceTag, EpochKey>> {
        self.all.new_keys()
    }

    fn removals(&self) -> Result<BTreeMap<DeviceKey, RemovedNotice>> {
        self.all.removals()
    }

    fn removed_keys(&self) -> Result<BTreeMap<DeviceKey, ConnectionKey>> {
        self.all.removed_keys()
    }

    fn contacts(&self) -> Result<BTreeMap<DeviceKey, Contact>> {
        self.all.contacts()
    }

    fn cards(&self) -> Result<BTreeMap<PersonKey, frt_sync::names::PersonCard>> {
        self.all.cards()
    }

    fn carried(&self) -> Result<BTreeMap<(DeviceKey, u64), frt_sync::tx::Carried>> {
        self.all.carried()
    }

    fn carried_envelope(
        &self,
        author: DeviceKey,
        number: u64,
    ) -> Result<Option<frt_sync::envelope::Envelope>> {
        self.all.carried_envelope(author, number)
    }

    fn mail(&self) -> Result<Option<frt_sync::tx::MailRecord>> {
        self.all.mail()
    }

    fn write(&mut self, _: &[RowChange], _: &Records) -> Result<()> {
        Err(Error::Bug("an app never writes itself".into()))
    }
}
