//! A database of sorted maps. It finds mistakes in the rules, and is fast enough to try millions of
//! changes.

use std::collections::{BTreeMap, BTreeSet};

use crate::apply::Refusal;
use crate::contact::Contact;
use crate::crypto::{ConnectionKey, DeviceKey, EpochKey, PersonKey, SpaceTag};
use crate::envelope::Envelope;
use crate::errors::{Error, Result};
use crate::governance::{DeviceRecord, Role};
use crate::message::RemovedNotice;
use crate::names::PersonCard;
use crate::schema::{IndexNo, Schema, TableNo};
use crate::tx::{
    Carried, EpochRecord, Hash, InviteRecord, Limit, LogEntry, MailRecord, Meta, OutboxEntry,
    OutboxWrite, Records, RowChange, Tx,
};
use crate::value::{Key, Row, Value};

fn put_or_delete<K: Ord + Clone, V: Clone>(
    stored: &mut BTreeMap<K, V>,
    written: &BTreeMap<K, Option<V>>,
) {
    for (key, value) in written {
        match value {
            Some(value) => stored.insert(key.clone(), value.clone()),
            None => stored.remove(key),
        };
    }
}

#[derive(Debug, Clone)]
pub struct MemTx<'a> {
    schema: &'a Schema,
    rows: BTreeMap<TableNo, BTreeMap<Key, Row>>,
    owners: BTreeMap<IndexNo, BTreeMap<Vec<Value>, Key>>,
    meta: Option<Meta>,
    outbox: BTreeMap<u64, OutboxEntry>,
    log: BTreeMap<u64, LogEntry>,
    seen: BTreeMap<DeviceKey, u64>,
    members: BTreeMap<PersonKey, Role>,
    devices: BTreeMap<DeviceKey, DeviceRecord>,
    epochs: BTreeMap<u64, EpochRecord>,
    invites: BTreeMap<Hash, InviteRecord>,
    new_keys: BTreeMap<SpaceTag, EpochKey>,
    removals: BTreeMap<DeviceKey, RemovedNotice>,
    removed_keys: BTreeMap<DeviceKey, ConnectionKey>,
    contacts: BTreeMap<DeviceKey, Contact>,
    cards: BTreeMap<PersonKey, PersonCard>,
    carried: BTreeMap<(DeviceKey, u64), Envelope>,
    refused: BTreeMap<u64, Option<Refusal>>,
    mail: Option<MailRecord>,
}

impl<'a> MemTx<'a> {
    pub fn new(schema: &'a Schema) -> Self {
        Self {
            schema,
            rows: schema
                .tables()
                .map(|(no, _)| (no, BTreeMap::new()))
                .collect(),
            owners: schema
                .unique()
                .map(|(no, _)| (no, BTreeMap::new()))
                .collect(),
            meta: None,
            outbox: BTreeMap::new(),
            log: BTreeMap::new(),
            seen: BTreeMap::new(),
            members: BTreeMap::new(),
            devices: BTreeMap::new(),
            epochs: BTreeMap::new(),
            invites: BTreeMap::new(),
            new_keys: BTreeMap::new(),
            removals: BTreeMap::new(),
            removed_keys: BTreeMap::new(),
            contacts: BTreeMap::new(),
            cards: BTreeMap::new(),
            carried: BTreeMap::new(),
            refused: BTreeMap::new(),
            mail: None,
        }
    }

    /// The own changes that did not apply at their place in the log.
    pub fn refused(&self) -> &BTreeMap<u64, Option<Refusal>> {
        &self.refused
    }

    /// All rows of all tables.
    pub fn rows(&self) -> &BTreeMap<TableNo, BTreeMap<Key, Row>> {
        &self.rows
    }

    /// Refuse what a real database would refuse. Until then, nothing has changed.
    fn check(&self, difference: &[RowChange], records: &Records) -> Result<()> {
        let bug = |text: &str, row: &RowChange| Err(Error::Bug(format!("{text}: {row:?}")));
        let mut written = BTreeSet::new();
        for row in difference {
            if self.get(row.table, &row.key)? != row.old {
                return bug("the stored row differs from the old one", row);
            }
            if !written.insert((row.table, &row.key)) {
                return bug("a row is written twice", row);
            }
        }
        let mut taken = BTreeSet::new();
        for row in difference {
            for (no, index) in self.schema.unique_of(row.table) {
                let Some(values) = row.new.as_ref().and_then(|new| index.values_of(new)) else {
                    continue;
                };
                // The old values of a row that is written too become free.
                let owner = self.owners[&no].get(&values);
                if owner.is_some_and(|owner| !written.contains(&(row.table, owner)))
                    || !taken.insert((no, values))
                {
                    return bug("a unique value is taken", row);
                }
            }
        }
        for (number, write) in &records.outbox {
            let is_new = matches!(write, OutboxWrite::Add(..));
            if is_new == self.outbox.contains_key(number) {
                let text = format!("the outbox does not fit {number}: {write:?}");
                return Err(Error::Bug(text));
            }
        }
        let mut numbers = BTreeSet::new();
        for entry in &records.log {
            if self.log.contains_key(&entry.number) || !numbers.insert(entry.number) {
                let text = format!("the log has two entries {}", entry.number);
                return Err(Error::Bug(text));
            }
        }
        Ok(())
    }
}

impl Tx for MemTx<'_> {
    fn get(&self, table: TableNo, key: &Key) -> Result<Option<Row>> {
        Ok(self.rows[&table].get(key).cloned())
    }

    fn unique_owner(&self, index: IndexNo, values: &[Value]) -> Result<Option<Key>> {
        Ok(self.owners[&index].get(values).cloned())
    }

    fn meta(&self) -> Result<Option<Meta>> {
        Ok(self.meta.clone())
    }

    fn outbox(&self) -> Result<Vec<OutboxEntry>> {
        Ok(self.outbox.values().cloned().collect())
    }

    fn log(&self, from: u64, limit: Limit) -> Result<Vec<LogEntry>> {
        let mut entries = Vec::new();
        let mut bytes = 0;
        for entry in self.log.range(from..).map(|(_, entry)| entry) {
            let proof = entry.order_sig.as_ref().map_or(0, Vec::len);
            let len = entry.payload.encoded_len() + proof;
            if !limit.fits(entries.len(), bytes, len) {
                break;
            }
            bytes += len;
            entries.push(entry.clone());
        }
        Ok(entries)
    }

    fn seen(&self) -> Result<BTreeMap<DeviceKey, u64>> {
        Ok(self.seen.clone())
    }

    fn members(&self) -> Result<BTreeMap<PersonKey, Role>> {
        Ok(self.members.clone())
    }

    fn devices(&self) -> Result<BTreeMap<DeviceKey, DeviceRecord>> {
        Ok(self.devices.clone())
    }

    fn epochs(&self) -> Result<BTreeMap<u64, EpochRecord>> {
        Ok(self.epochs.clone())
    }

    fn invites(&self) -> Result<BTreeMap<Hash, InviteRecord>> {
        Ok(self.invites.clone())
    }

    fn new_keys(&self) -> Result<BTreeMap<SpaceTag, EpochKey>> {
        Ok(self.new_keys.clone())
    }

    fn removals(&self) -> Result<BTreeMap<DeviceKey, RemovedNotice>> {
        Ok(self.removals.clone())
    }

    fn removed_keys(&self) -> Result<BTreeMap<DeviceKey, ConnectionKey>> {
        Ok(self.removed_keys.clone())
    }

    fn contacts(&self) -> Result<BTreeMap<DeviceKey, Contact>> {
        Ok(self.contacts.clone())
    }

    fn cards(&self) -> Result<BTreeMap<PersonKey, PersonCard>> {
        Ok(self.cards.clone())
    }

    fn carried(&self) -> Result<BTreeMap<(DeviceKey, u64), Carried>> {
        let about = |envelope: &Envelope| Carried {
            last: envelope.last_number(),
            bytes: envelope.encoded_len() as u64,
        };
        let carried = self.carried.iter();
        Ok(carried.map(|(&key, e)| (key, about(e))).collect())
    }

    fn carried_envelope(&self, author: DeviceKey, number: u64) -> Result<Option<Envelope>> {
        Ok(self.carried.get(&(author, number)).cloned())
    }

    fn mail(&self) -> Result<Option<MailRecord>> {
        Ok(self.mail.clone())
    }

    fn write(&mut self, difference: &[RowChange], records: &Records) -> Result<()> {
        self.check(difference, records)?;
        // All old values go first, because another row of the same difference may take them.
        for row in difference {
            for (no, index) in self.schema.unique_of(row.table) {
                if let Some(values) = row.old.as_ref().and_then(|old| index.values_of(old)) {
                    self.owners.entry(no).or_default().remove(&values);
                }
            }
        }
        for row in difference {
            let rows = self.rows.entry(row.table).or_default();
            let Some(new) = &row.new else {
                rows.remove(&row.key);
                continue;
            };
            rows.insert(row.key.clone(), new.clone());
            for (no, index) in self.schema.unique_of(row.table) {
                if let Some(values) = index.values_of(new) {
                    let owners = self.owners.entry(no).or_default();
                    owners.insert(values, row.key.clone());
                }
            }
        }
        if let Some(meta) = &records.meta {
            self.meta = Some(meta.clone());
        }
        for (&number, write) in &records.outbox {
            match write {
                OutboxWrite::Add(payload, state) => {
                    let entry = OutboxEntry {
                        number,
                        payload: payload.clone(),
                        state: state.clone(),
                    };
                    self.outbox.insert(number, entry);
                }
                OutboxWrite::SetState(state) => {
                    let entry = self.outbox.get_mut(&number).expect("checked above");
                    entry.state = state.clone();
                }
                OutboxWrite::Remove => {
                    self.outbox.remove(&number);
                }
            }
        }
        for entry in &records.log {
            self.log.insert(entry.number, entry.clone());
        }
        self.seen.extend(&records.seen);
        for (&person, role) in &records.members {
            match role {
                Some(role) => {
                    self.members.insert(person, *role);
                }
                None => {
                    self.members.remove(&person);
                }
            }
        }
        for (&device, record) in &records.devices {
            self.devices.insert(device, record.clone());
        }
        for (&epoch, record) in &records.epochs {
            self.epochs.insert(epoch, record.clone());
        }
        for (&secret_hash, record) in &records.invites {
            self.invites.insert(secret_hash, *record);
        }
        put_or_delete(&mut self.new_keys, &records.new_keys);
        if let Some(mail) = &records.mail {
            self.mail.clone_from(mail);
        }
        self.removals.extend(records.removals.clone());
        self.removed_keys.extend(&records.removed_keys);
        put_or_delete(&mut self.contacts, &records.contacts);
        put_or_delete(&mut self.cards, &records.cards);
        put_or_delete(&mut self.carried, &records.carried);
        self.refused.extend(&records.refused);
        Ok(())
    }
}
