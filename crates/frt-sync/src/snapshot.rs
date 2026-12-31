//! The copy of a space for a device that joins, in two halves that only exchange messages.
//!
//! [`SnapshotDonor`] writes the whole copy into a file first, already encrypted, and sends it in
//! parts afterwards. So the slot in fdb, which holds back the change log there, exists only while
//! the file is written, and not for as long as a slow network takes.
//!
//! [`SnapshotReceiver`] keeps the same bytes in a file of its own. fdb loads them from there while
//! more arrive, so receiving never waits for loading. Whatever is interrupted continues after the
//! last byte that was saved: a connection, and also the process of the joiner. If the donor has
//! begun anew, the joiner notices the other [`CopyId`] and does the same.
//!
//! Each frame in the file is `length (u32) | nonce | ciphertext`, encrypted with the epoch key and
//! bound to its position.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use fdb::Database;
use fdb::ingest::{
    DatabaseSource, Frame, FrameDecoder, ReplicationScope, ReplicationSource, SnapshotEvent,
    SourceEvent, SourceIdentity, SourceSlotState, SubscriptionOptions, encode_snapshot_rows,
};

use crate::change::{Malformed, Reader, Writer};
use crate::crypto::{
    DOMAIN_JOIN_FRAME, DeviceKey, DeviceSecret, EpochKey, Nonce, PersonKey, SpaceTag, aead_open,
    aead_seal, random_bytes, space_tag,
};
use crate::envelope::EpochKeyPackage;
use crate::errors::{Error, Result};
use crate::join::{
    cleanup_partial_join, import_snapshot_tables, join_subscription_name, join_table_prefix,
};
use crate::message::{
    CopyId, JoinResponse, MAX_PART_BYTES, RemovedNotice, SnapshotPart, SnapshotRequest,
};
use crate::schema::{Schema, TableNo};
use crate::tx::Tx;
use crate::tx_fdb::FdbStore;

/// The most bytes of rows in a frame. Only a single longer row makes a longer one.
pub const MAX_SNAPSHOT_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// No frame of an honest donor is longer. The longest row is a change of the outbox together with
/// all rows that it has changed, see [`crate::schema::MAX_CHANGE_ROW_BYTES`].
const MAX_FILE_FRAME_BYTES: usize = 128 * 1024 * 1024;

/// The donor deletes a copy after so much time without a request.
pub const COPY_IDLE_MS: u64 = 60 * 60 * 1_000;
/// The same if somebody else wants one.
pub const COPY_LEFT_MS: u64 = 60 * 1_000;

/// So many copies a device can get from a donor within an hour. Each one reads a whole space, and a
/// member could ask again and again. A connection that breaks needs no new one.
pub const MAX_COPIES_PER_HOUR: usize = 5;

const HOUR_MS: u64 = 60 * 60 * 1_000;

const DONOR_FILE: &str = "frt_copy";
const DONOR_SLOT: &str = "frt_copy";
const JOIN_FILE: &str = "frt_join_";
const JOIN_SUBSCRIPTION: &str = "frt_join_";

const LENGTH: usize = 4;
const NONCE: usize = 24;

fn device_error(what: &str, err: impl std::fmt::Display) -> Error {
    Error::Device(format!("{what}: {err}"))
}

fn fdb_error(err: impl std::fmt::Display) -> fdb::Error {
    fdb::Error::Io(std::io::Error::other(err.to_string()))
}

fn corrupt(what: &str) -> fdb::Error {
    fdb::Error::IngestFrameCorrupt(what.into())
}

fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != ErrorKind::NotFound => {
            Err(device_error("cannot delete a copy", err))
        }
        _ => Ok(()),
    }
}

fn frame_aad(space_tag: SpaceTag, epoch: u64, seq: u64) -> Vec<u8> {
    let mut aad = Vec::with_capacity(DOMAIN_JOIN_FRAME.len() + 32 + 8 + 8);
    aad.extend_from_slice(DOMAIN_JOIN_FRAME.as_bytes());
    aad.extend_from_slice(&space_tag.0);
    aad.extend_from_slice(&epoch.to_le_bytes());
    aad.extend_from_slice(&seq.to_le_bytes());
    aad
}

// The donor.

/// What the donor does with a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Part(SnapshotPart),
    /// The joiner has everything. There is nothing to send.
    Done,
    /// Send nothing, or the notice of the removal if there is one.
    NotAMember,
    /// Send nothing. Somebody else is getting a copy, the device has had too many of them, or it has
    /// the key of another epoch. It asks again later, and if that does not help, it asks the owner
    /// for a new key.
    NotNow,
}

/// Called before each frame is written into the file. For tests.
pub type FrameHook = Box<dyn FnMut(usize) -> Result<()> + Send>;

/// Gives copies of spaces to devices that join, one at a time for a whole database.
pub struct SnapshotDonor {
    path: PathBuf,
    part_bytes: usize,
    on_frame: Option<FrameHook>,
    copy: Option<Spool>,
    /// The last one that was finished, so that a repeated last request does not begin another.
    finished: Option<CopyId>,
    /// The copies of the last hour: when, and for whom.
    written: VecDeque<(u64, DeviceKey)>,
}

struct Spool {
    id: CopyId,
    space: u64,
    space_tag: SpaceTag,
    device: DeviceKey,
    file: File,
    total: u64,
    frames: usize,
    last_request_ms: u64,
}

impl SnapshotDonor {
    /// Call it when the database is opened. It deletes whatever a killed process has left.
    pub fn open(store: &FdbStore, folder: &Path) -> Result<Self> {
        let path = folder.join(DONOR_FILE);
        drop_slot(store.db())?;
        remove(&path)?;
        Ok(Self {
            path,
            part_bytes: MAX_PART_BYTES,
            on_frame: None,
            copy: None,
            finished: None,
            written: VecDeque::new(),
        })
    }

    /// Send smaller parts. For tests, whose spaces are small.
    pub fn with_part_bytes(mut self, bytes: usize) -> Self {
        self.part_bytes = bytes.clamp(1, MAX_PART_BYTES);
        self
    }

    pub fn with_frame_hook(mut self, hook: Option<FrameHook>) -> Self {
        self.on_frame = hook;
        self
    }

    /// The number of frames and bytes of the current copy.
    pub fn size(&self) -> (usize, u64) {
        (self.copy.as_ref()).map_or((0, 0), |copy| (copy.frames, copy.total))
    }

    /// Whom the current copy is for, and of which space.
    pub fn serves(&self) -> Option<(u64, DeviceKey)> {
        self.copy.as_ref().map(|copy| (copy.space, copy.device))
    }

    /// Answer a device that has signed its request.
    ///
    /// The first request takes as long as reading the whole space. `now_ms` only has to go forward.
    pub fn answer(
        &mut self,
        store: &FdbStore,
        space: u64,
        device: DeviceKey,
        request: &SnapshotRequest,
        now_ms: u64,
    ) -> Result<Answer> {
        self.expire(now_ms)?;
        let own = |copy: &Spool| (copy.space, copy.device) == (space, device);
        // Before each part, because the joiner can be removed at any time.
        if !is_member(store, space, device)? {
            if self.copy.as_ref().is_some_and(own) {
                self.close()?;
            }
            return Ok(Answer::NotAMember);
        }
        // A joiner asks again every few seconds, so one that says nothing is gone. If it comes back, it
        // gets another copy.
        let is_left = |copy: &Spool| now_ms.saturating_sub(copy.last_request_ms) >= COPY_LEFT_MS;
        if self
            .copy
            .as_ref()
            .is_some_and(|copy| !own(copy) && is_left(copy))
        {
            self.close()?;
        }
        if self.copy.as_ref().is_some_and(|copy| !own(copy)) {
            return Ok(Answer::NotNow);
        }
        if request.copy.is_some() && request.copy == self.finished {
            return Ok(Answer::Done);
        }
        let usable = (self.copy.as_ref()).is_some_and(|copy| copy.space_tag == request.space_tag);
        if !usable {
            self.close()?;
            if self.had_too_many(device, now_ms) {
                return Ok(Answer::NotNow);
            }
            self.copy = self.write(store, space, device, request.space_tag, now_ms)?;
            if self.copy.is_some() {
                self.written.push_back((now_ms, device));
            }
        }
        let Some(copy) = &mut self.copy else {
            return Ok(Answer::NotNow);
        };
        copy.last_request_ms = now_ms;
        let continues = request.copy == Some(copy.id) && request.from <= copy.total;
        let from = if continues { request.from } else { 0 };
        if from == copy.total {
            self.finished = Some(copy.id);
            self.close()?;
            return Ok(Answer::Done);
        }
        let len = (copy.total - from).min(self.part_bytes as u64);
        let mut bytes = vec![0; len as usize];
        (copy.file.seek(SeekFrom::Start(from)))
            .and_then(|_| copy.file.read_exact(&mut bytes))
            .map_err(|err| device_error("cannot read a copy", err))?;
        Ok(Answer::Part(SnapshotPart {
            space_tag: copy.space_tag,
            copy: copy.id,
            from,
            total: copy.total,
            bytes,
        }))
    }

    fn had_too_many(&mut self, device: DeviceKey, now_ms: u64) -> bool {
        let old = |&(at, _): &(u64, DeviceKey)| now_ms.saturating_sub(at) >= HOUR_MS;
        while self.written.front().is_some_and(old) {
            self.written.pop_front();
        }
        let own = self.written.iter().filter(|(_, other)| *other == device);
        own.count() >= MAX_COPIES_PER_HOUR
    }

    /// Delete the copy if nobody has asked for it for an hour. Call it now and then.
    pub fn expire(&mut self, now_ms: u64) -> Result<()> {
        let old = |copy: &Spool| now_ms.saturating_sub(copy.last_request_ms) >= COPY_IDLE_MS;
        if self.copy.as_ref().is_some_and(old) {
            self.close()?;
        }
        Ok(())
    }

    /// Delete the copy.
    pub fn close(&mut self) -> Result<()> {
        if self.copy.take().is_some() {
            remove(&self.path)?;
        }
        Ok(())
    }

    /// `None` if there cannot be a copy for this epoch now.
    fn write(
        &mut self,
        store: &FdbStore,
        space: u64,
        device: DeviceKey,
        wanted: SpaceTag,
        now_ms: u64,
    ) -> Result<Option<Spool>> {
        let tx = store.space(space);
        let Some(meta) = tx.meta()? else {
            return Ok(None);
        };
        let key = tx.epochs()?.remove(&meta.epoch);
        drop(tx);
        // The joiner would refuse the copy at the end, after all the work.
        let proven = meta.log_number == 0
            || (meta.checkpoint).is_some_and(|proof| proof.log_number == meta.log_number);
        let key = match key {
            Some(key) if key.space_tag == wanted && proven && meta.stopped.is_none() => key,
            _ => return Ok(None),
        };
        let id = random_bytes().map_err(|err| device_error("no random number", err))?;

        let scope = snapshot_scope(store.schema(), space);
        let written = self.write_file(store.db(), &scope, &key.key, wanted, meta.epoch);
        // Whatever has happened, the slot must not hold back the log any longer.
        let dropped = drop_slot(store.db());
        let result = written.and_then(|written| dropped.map(|()| written));
        let (file, total, frames) = match result {
            Ok(written) => written,
            Err(err) => {
                let _ = remove(&self.path);
                return Err(err);
            }
        };
        Ok(Some(Spool {
            id: CopyId(id),
            space,
            space_tag: wanted,
            device,
            file,
            total,
            frames,
            last_request_ms: now_ms,
        }))
    }

    fn write_file(
        &mut self,
        db: &Arc<Database>,
        scope: &ReplicationScope,
        key: &EpochKey,
        space_tag: SpaceTag,
        epoch: u64,
    ) -> Result<(File, u64, usize)> {
        let file = (OpenOptions::new().read(true).write(true).create(true))
            .truncate(true)
            .open(&self.path)
            .map_err(|err| device_error("cannot create a copy", err))?;
        let mut out = BufWriter::new(file);
        let (mut total, mut frames) = (0, 0);
        let on_frame = &mut self.on_frame;
        let mut add = |raw: &[u8]| -> fdb::Result<()> {
            if let Some(hook) = on_frame {
                hook(frames).map_err(fdb_error)?;
            }
            let aad = frame_aad(space_tag, epoch, frames as u64);
            let (nonce, ciphertext) = aead_seal(key, &aad, raw).map_err(fdb_error)?;
            let len = NONCE + ciphertext.len();
            if len > MAX_FILE_FRAME_BYTES {
                return Err(fdb_error("a row is too long for a copy"));
            }
            out.write_all(&(len as u32).to_le_bytes())?;
            out.write_all(&nonce.0)?;
            out.write_all(&ciphertext)?;
            total += (LENGTH + len) as u64;
            frames += 1;
            Ok(())
        };
        let mut source = DatabaseSource::new(Arc::clone(db));
        source.snapshot(DONOR_SLOT, scope, &mut |event| match event {
            SnapshotEvent::Begin {
                source_id,
                slot_generation,
                cut,
                relations,
            } => add(&Frame::SnapshotBegin {
                source_id,
                slot_generation,
                cut,
                relations,
            }
            .encode()?),
            SnapshotEvent::Rows { relation, rows } => {
                encode_snapshot_rows(relation, &rows, MAX_SNAPSHOT_FRAME_BYTES, |raw| add(&raw))
            }
            SnapshotEvent::End { rows } => add(&Frame::SnapshotEnd { rows }.encode()?),
        })?;
        let file = (out.into_inner()).map_err(|err| device_error("cannot write a copy", err))?;
        Ok((file, total, frames))
    }
}

impl Drop for SnapshotDonor {
    fn drop(&mut self) {
        // If it fails, opening the database again repeats it.
        let _ = self.close();
    }
}

fn is_member(store: &FdbStore, space: u64, device: DeviceKey) -> Result<bool> {
    let tx = store.space(space);
    let person = (tx.devices()?.get(&device))
        .filter(|record| record.active)
        .map(|record| record.person);
    Ok(match person {
        Some(person) => tx.members()?.contains_key(&person),
        None => false,
    })
}

fn drop_slot(db: &Database) -> Result<()> {
    for slot in db.list_cdc_slots() {
        if slot.name == DONOR_SLOT {
            db.drop_cdc_slot(&slot.name, slot.generation)?;
        }
    }
    Ok(())
}

fn snapshot_scope(schema: &Schema, space: u64) -> ReplicationScope {
    let mut tables = Vec::new();
    for (_, table) in schema.tables() {
        let space_col = &table.columns[usize::from(table.key[0].0)].name;
        tables.push((table.name.clone(), Some(format!("{space_col} = {space}"))));
    }
    let own = [
        "frt_space",
        "frt_outbox",
        "frt_seen",
        "frt_members",
        "frt_devices",
    ];
    tables.extend(own.map(|name| (name.to_owned(), Some(format!("space = {space}")))));
    ReplicationScope::Tables(tables)
}

// The joiner.

/// How much of a copy has arrived, in bytes. The total is 0 before the first part.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
}

/// Receives the copy of a space and turns it into the space itself.
///
/// Dropping it keeps the file, so that [`SnapshotReceiver::open`] can continue.
pub struct SnapshotReceiver {
    db: Arc<Database>,
    schema: Arc<Schema>,
    path: PathBuf,
    response: JoinResponse,
    key: EpochKey,
    space_tag: SpaceTag,
    device: DeviceKey,
    copy: Option<Arriving>,
}

struct Arriving {
    id: CopyId,
    total: u64,
    saved: u64,
    /// Where the copy begins in the file.
    start: u64,
    file: File,
    arrived: Arc<Arrived>,
    /// fdb loads the copy into temporary tables, at the same time.
    load: Option<JoinHandle<fdb::Result<()>>>,
}

impl SnapshotReceiver {
    /// Begin to join with the answer of the owner, or continue if a part of the copy is there.
    pub fn open(
        store: &FdbStore,
        folder: &Path,
        secret: &DeviceSecret,
        response: JoinResponse,
    ) -> Result<Self> {
        let package = accepted_package(&response)?;
        let key = open_package(package, secret)?;
        let space = response.space;
        if store.space(space).meta()?.is_some() {
            return Err(Error::Device(format!("joiner already has space {space}")));
        }
        // fdb cannot continue a copy that it has loaded in part, but the file is still there.
        cleanup_partial_join(store, space)?;
        let path = join_file(folder, space);
        let mut receiver = Self {
            db: Arc::clone(store.db()),
            schema: Arc::new(store.schema().clone()),
            path,
            space_tag: space_tag(&key, space),
            device: secret.public(),
            response,
            key,
            copy: None,
        };
        let saved = open_join_file(&receiver.path)?.filter(|saved| {
            let package = accepted_package(&saved.response).ok();
            let key = package.and_then(|package| open_package(package, secret).ok());
            key.as_ref() == Some(&receiver.key)
        });
        match saved {
            Some(saved) => {
                receiver.response = saved.response;
                receiver.load(saved.file, saved.id, saved.start, saved.total, saved.len)?;
            }
            None => remove(&receiver.path)?,
        }
        Ok(receiver)
    }

    pub fn space(&self) -> u64 {
        self.response.space
    }

    /// Of the key with which the copy is encrypted.
    pub fn epoch(&self) -> u64 {
        (self.response.key_package.as_ref()).map_or(0, |package| package.epoch)
    }

    pub fn progress(&self) -> Progress {
        (self.copy.as_ref()).map_or(Progress::default(), |copy| Progress {
            done: copy.saved,
            total: copy.total,
        })
    }

    /// Whether everything has arrived. Then [`SnapshotReceiver::request`] tells the donor so, and
    /// [`SnapshotReceiver::finish`] does the rest.
    pub fn is_complete(&self) -> bool {
        self.copy.as_ref().is_some_and(|c| c.saved == c.total)
    }

    /// What to ask the donor for. Ask again if no answer comes.
    pub fn request(&self) -> SnapshotRequest {
        SnapshotRequest {
            space_tag: self.space_tag,
            copy: self.copy.as_ref().map(|copy| copy.id),
            from: self.copy.as_ref().map_or(0, |copy| copy.saved),
        }
    }

    /// Save a part. One that does not continue what is here changes nothing.
    pub fn take(&mut self, part: &SnapshotPart) -> Result<Progress> {
        if part.space_tag != self.space_tag || part.bytes.is_empty() {
            return Ok(self.progress());
        }
        let known = self.copy.as_ref().is_some_and(|copy| copy.id == part.copy);
        if !known {
            if part.from != 0 {
                return Ok(self.progress());
            }
            self.begin(part.copy, part.total)?;
        }
        let copy = self.copy.as_mut().expect("begun above");
        let end = part.from.saturating_add(part.bytes.len() as u64);
        if part.from != copy.saved || part.total != copy.total || end > copy.total {
            return Ok(self.progress());
        }
        // After an error, the same bytes are written to the same place again.
        (copy.file.seek(SeekFrom::Start(copy.start + copy.saved)))
            .and_then(|_| copy.file.write_all(&part.bytes))
            .map_err(|err| device_error("cannot save a part of the copy", err))?;
        copy.saved = end;
        copy.arrived.set(end);
        Ok(self.progress())
    }

    /// Whether this notice ends the join. Only the person who has invited and the one
    /// of this device can be checked here, since the members are not known yet. If somebody else has removed the joiner, the owner
    /// refuses the next request to join.
    pub fn is_removed_by(&self, notice: &RemovedNotice, person: PersonKey) -> bool {
        let owner = self.response.key_package.as_ref().map(|p| p.owner);
        notice.space == self.response.space
            && (Some(notice.by) == owner || notice.by == person)
            && notice.device == self.device
            && notice.verify().is_ok()
    }

    /// Turn the complete copy into the space. Returns the number of rows and transactions.
    ///
    /// If that fails, nothing remains, and joining begins anew. If the process ends in the middle or
    /// `on_portion` returns [`Error::Stopped`], [`unfinished_joins`] finds the file again.
    pub fn finish(
        mut self,
        store: &FdbStore,
        on_portion: Option<&mut dyn FnMut(TableNo, usize) -> Result<()>>,
    ) -> Result<(u64, usize)> {
        if !self.is_complete() {
            return Err(Error::Bug("the copy is not complete".into()));
        }
        let load = self.copy.as_mut().and_then(|copy| copy.load.take());
        let loaded = match load.map(JoinHandle::join) {
            Some(Ok(loaded)) => loaded.map_err(Error::from),
            _ => Err(Error::Bug("loading the copy has panicked".into())),
        };
        let imported = loaded.and_then(|()| {
            let package = accepted_package(&self.response)?;
            let prefix = join_table_prefix(self.response.space);
            import_snapshot_tables(
                store,
                &prefix,
                &self.response,
                package,
                &self.key,
                self.device,
                on_portion,
            )
        });
        // The space is there or not, whatever happens now. [`unfinished_joins`] deletes the rest.
        if !matches!(imported, Err(Error::Stopped)) {
            let _ = self.give_up(store);
        }
        imported
    }

    /// Delete everything that has arrived. If the space was finished, only the temporary things.
    pub fn give_up(mut self, store: &FdbStore) -> Result<()> {
        self.stop_loading();
        let space = self.response.space;
        cleanup_partial_join(store, space)?;
        remove(&self.path)
    }

    fn begin(&mut self, id: CopyId, total: u64) -> Result<()> {
        if self.stop_loading() {
            drop_loaded(&self.db, self.response.space)?;
        }
        self.copy = None;
        let mut header = Writer(Vec::new());
        header.bytes(&id.0);
        header.long(total);
        self.response.write_to(&mut header);
        let mut bytes = Writer(Vec::new());
        bytes.blob(&header.0);
        let start = bytes.0.len() as u64;
        let created = (OpenOptions::new().read(true).write(true).create(true))
            .truncate(true)
            .open(&self.path)
            .and_then(|mut file| file.write_all(&bytes.0).map(|()| file));
        let file = created.map_err(|err| device_error("cannot save the copy", err))?;
        self.load(file, id, start, total, 0)
    }

    fn load(&mut self, file: File, id: CopyId, start: u64, total: u64, saved: u64) -> Result<()> {
        let space = self.response.space;
        let epoch = accepted_package(&self.response)?.epoch;
        let arrived = Arc::new(Arrived::new(saved));
        let reading =
            File::open(&self.path).map_err(|e| device_error("cannot read the copy", e))?;
        let source = FileSource {
            file: reading,
            next: 0,
            start,
            total,
            seq: 0,
            key: self.key.clone(),
            space_tag: self.space_tag,
            epoch,
            arrived: Arc::clone(&arrived),
            decoder: FrameDecoder::new(self.db.memory_manager()),
            first: None,
            identity: None,
            slot: None,
        };
        let options = SubscriptionOptions {
            scope: snapshot_scope(&self.schema, space),
            name_prefix: join_table_prefix(space),
        };
        let db = Arc::clone(&self.db);
        let load = std::thread::Builder::new()
            .name("frt-join".into())
            .spawn(move || {
                let name = join_subscription_name(space);
                // The copy is all that is needed. Changes after it come from the log.
                db.create_subscription(&name, Box::new(source), options)
                    .map(drop)
            })
            .map_err(|err| device_error("no thread for joining", err))?;
        self.copy = Some(Arriving {
            id,
            total,
            saved,
            start,
            file,
            arrived,
            load: Some(load),
        });
        Ok(())
    }

    /// End the thread. Returns whether there was one.
    fn stop_loading(&mut self) -> bool {
        let Some(copy) = &mut self.copy else {
            return false;
        };
        copy.arrived.end();
        match copy.load.take() {
            Some(load) => {
                // fdb deletes what it has loaded if the source fails.
                let _ = load.join();
                true
            }
            None => false,
        }
    }
}

impl Drop for SnapshotReceiver {
    fn drop(&mut self) {
        self.stop_loading();
    }
}

/// Call it when a database is opened: finish cleaning up after joins that were interrupted, and
/// return the answers with which [`SnapshotReceiver::open`] can continue the others.
pub fn unfinished_joins(store: &FdbStore, folder: &Path) -> Result<Vec<JoinResponse>> {
    for subscription in store.db().list_subscriptions()? {
        let space = subscription.name.strip_prefix(JOIN_SUBSCRIPTION);
        if let Some(space) = space.and_then(|space| space.parse().ok()) {
            cleanup_partial_join(store, space)?;
        }
    }
    let mut responses = Vec::new();
    let files = fs::read_dir(folder).map_err(|err| device_error("cannot read the folder", err))?;
    for file in files {
        let file = file.map_err(|err| device_error("cannot read the folder", err))?;
        let name = file.file_name();
        let space = (name.to_str()).and_then(|name| name.strip_prefix(JOIN_FILE)?.parse().ok());
        let Some(space) = space else {
            continue;
        };
        match open_join_file(&file.path())? {
            Some(saved)
                if saved.response.space == space && store.space(space).meta()?.is_none() =>
            {
                responses.push(saved.response);
            }
            _ => {
                // Portions of the import were committed one by one.
                cleanup_partial_join(store, space)?;
                remove(&file.path())?;
            }
        }
    }
    responses.sort_by_key(|response| response.space);
    Ok(responses)
}

/// Delete what has arrived of a space, if nobody receives it at the moment.
pub fn forget_join(store: &FdbStore, folder: &Path, space: u64) -> Result<()> {
    cleanup_partial_join(store, space)?;
    remove(&join_file(folder, space))
}

pub(crate) fn accepted_package(response: &JoinResponse) -> Result<&EpochKeyPackage> {
    let refused = |text: &str| Error::Device(text.into());
    if !response.accepted() {
        return Err(refused("join request was not accepted"));
    }
    let package = (response.key_package.as_ref())
        .ok_or_else(|| refused("accepted JoinResponse is missing EpochKeyPackage"))?;
    if package.space != response.space {
        return Err(refused("JoinResponse key package space mismatch"));
    }
    Ok(package)
}

pub(crate) fn open_package(package: &EpochKeyPackage, secret: &DeviceSecret) -> Result<EpochKey> {
    (package.open(secret)).map_err(|err| device_error("failed to unwrap join epoch key", err))
}

fn drop_loaded(db: &Database, space: u64) -> Result<()> {
    let name = join_subscription_name(space);
    if db.subscription(&name).is_some() {
        db.drop_subscription(&name, fdb::ingest::OnDrop::Drop)?;
    }
    Ok(())
}

fn join_file(folder: &Path, space: u64) -> PathBuf {
    folder.join(format!("{JOIN_FILE}{space}"))
}

struct SavedJoin {
    file: File,
    id: CopyId,
    response: JoinResponse,
    total: u64,
    start: u64,
    /// How much of the copy is there.
    len: u64,
}

/// `None` if there is no such file or its beginning is damaged. Damage in the copy itself is
/// noticed when it is decrypted.
fn open_join_file(path: &Path) -> Result<Option<SavedJoin>> {
    let failed = |err| device_error("cannot read the copy", err);
    let mut file = match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(failed(err)),
    };
    let file_len = file.metadata().map_err(failed)?.len();
    // A header is far shorter.
    let mut bytes = Vec::new();
    (Read::by_ref(&mut file).take(4_096))
        .read_to_end(&mut bytes)
        .map_err(failed)?;
    let mut input = Reader(&bytes);
    let header = |input: &mut Reader<'_>| -> std::result::Result<_, Malformed> {
        let mut header = input.record()?;
        let id = CopyId(header.array()?);
        let total = header.long()?;
        let response = JoinResponse::decode(&mut header)?;
        header.end()?;
        Ok((id, total, response))
    };
    let Ok((id, total, response)) = header(&mut input) else {
        return Ok(None);
    };
    let start = (bytes.len() - input.0.len()) as u64;
    Ok(Some(SavedJoin {
        file,
        id,
        response,
        total,
        start,
        len: (file_len - start).min(total),
    }))
}

/// Tells the thread that loads how far it can read.
struct Arrived {
    /// The bytes that are saved, and whether no more will come.
    state: Mutex<(u64, bool)>,
    changed: Condvar,
}

impl Arrived {
    fn new(saved: u64) -> Self {
        Self {
            state: Mutex::new((saved, false)),
            changed: Condvar::new(),
        }
    }

    fn set(&self, saved: u64) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).0 = saved;
        self.changed.notify_all();
    }

    fn end(&self) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).1 = true;
        self.changed.notify_all();
    }

    fn wait_for(&self, bytes: u64) -> fdb::Result<()> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if state.1 {
                return Err(fdb_error("joining was interrupted"));
            }
            if state.0 >= bytes {
                return Ok(());
            }
            state = (self.changed.wait(state)).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// The file of the joiner as fdb sees it: another database that has nothing but this copy.
struct FileSource {
    file: File,
    /// The position of the next frame in the copy.
    next: u64,
    start: u64,
    total: u64,
    seq: u64,
    key: EpochKey,
    space_tag: SpaceTag,
    epoch: u64,
    arrived: Arc<Arrived>,
    decoder: FrameDecoder,
    /// Read already, because it says which database this is.
    first: Option<SnapshotEvent>,
    identity: Option<SourceIdentity>,
    slot: Option<SourceSlotState>,
}

impl FileSource {
    fn event(&mut self) -> fdb::Result<SnapshotEvent> {
        let body = self.next + LENGTH as u64;
        if body > self.total {
            return Err(corrupt("the copy ends too early"));
        }
        self.arrived.wait_for(body)?;
        self.file.seek(SeekFrom::Start(self.start + self.next))?;
        let mut len = [0; LENGTH];
        self.file.read_exact(&mut len)?;
        let len = u32::from_le_bytes(len) as usize;
        // Only now, or a donor could make this device reserve any amount of memory.
        let end = body + len as u64;
        if !(NONCE..=MAX_FILE_FRAME_BYTES).contains(&len) || end > self.total {
            return Err(corrupt("wrong length in the copy"));
        }
        self.arrived.wait_for(end)?;
        let mut bytes = vec![0; len];
        self.file.read_exact(&mut bytes)?;
        let (nonce, ciphertext) = bytes.split_at(NONCE);
        let nonce = Nonce(nonce.try_into().expect("split there"));
        let aad = frame_aad(self.space_tag, self.epoch, self.seq);
        let raw = (aead_open(&self.key, nonce, &aad, ciphertext))
            .map_err(|_| corrupt("a frame of the copy cannot be decrypted"))?;
        self.next = end;
        self.seq += 1;
        match self.decoder.decode(&raw)? {
            Frame::SnapshotBegin {
                source_id,
                slot_generation,
                cut,
                relations,
            } => Ok(SnapshotEvent::Begin {
                source_id,
                slot_generation,
                cut,
                relations,
            }),
            Frame::SnapshotRows { relation, rows } => Ok(SnapshotEvent::Rows { relation, rows }),
            Frame::SnapshotEnd { rows } => Ok(SnapshotEvent::End { rows }),
            _ => Err(corrupt("a frame that does not belong into a copy")),
        }
    }
}

impl ReplicationSource for FileSource {
    fn identity(&mut self) -> fdb::Result<SourceIdentity> {
        if self.identity.is_none() {
            let first = self.event()?;
            let SnapshotEvent::Begin { source_id, cut, .. } = &first else {
                return Err(corrupt("the copy does not begin with its tables"));
            };
            self.identity = Some(SourceIdentity {
                database_id: *source_id,
                latest_commit_ts: *cut,
                upstream_ids: Vec::new(),
            });
            self.first = Some(first);
        }
        Ok(self.identity.clone().expect("set above"))
    }

    fn slot_state(&mut self, _: &str) -> fdb::Result<Option<SourceSlotState>> {
        Ok(self.slot)
    }

    fn snapshot(
        &mut self,
        _: &str,
        _: &ReplicationScope,
        sink: &mut dyn FnMut(SnapshotEvent) -> fdb::Result<()>,
    ) -> fdb::Result<()> {
        self.identity()?;
        let first = self.first.take();
        let first = first.ok_or_else(|| corrupt("the copy was read already"))?;
        if let SnapshotEvent::Begin {
            slot_generation,
            cut,
            ..
        } = &first
        {
            self.slot = Some(SourceSlotState {
                generation: *slot_generation,
                acked_commit_ts: *cut,
                bootstrap_pending: true,
                expired: false,
            });
        }
        sink(first)?;
        loop {
            let event = self.event()?;
            let last = matches!(event, SnapshotEvent::End { .. });
            sink(event)?;
            if last {
                return Ok(());
            }
        }
    }

    fn complete_snapshot(&mut self, _: &str, _: u64) -> fdb::Result<()> {
        if let Some(slot) = &mut self.slot {
            slot.bootstrap_pending = false;
        }
        Ok(())
    }

    fn resume(&mut self, _: &str, _: u64) -> fdb::Result<()> {
        Ok(())
    }

    fn next(&mut self, _: Duration) -> fdb::Result<Option<SourceEvent>> {
        Ok(None)
    }

    fn ack(&mut self, _: u64) -> fdb::Result<()> {
        Ok(())
    }

    fn drop_slot(&mut self, _: &str, _: u64) -> fdb::Result<()> {
        self.slot = None;
        Ok(())
    }
}
