//! Joining a space via encrypted `fdb` `Subscription` snapshots and removing members/devices.
//!
//! # Joining flow
//! 1. An active owner calls [`create_invitation`] to store `BLAKE3(secret)` in `frt_invites`.
//! 2. The joiner previews the space ([`preview_space`]) and submits a signed [`JoinRequest`] bound
//!    to the invitation secret and its [`DeviceCert`].
//! 3. The owner calls [`redeem_invitation`], which atomically marks the invitation `used = true`
//!    and appends `AddMember` + `AddDevice` in one transaction, then wraps the current epoch key
//!    to the joiner's certified X25519 key in a [`JoinResponse`].
//! 4. [`join_from_donor`] transfers a space-filtered `fdb` `Subscription` snapshot (`space = X`)
//!    over AEAD-encrypted `fdb::Frame`s:
//!    - Donor verifies the joiner is an active certified member before opening the CDC slot AND
//!      before every frame chunk (aborting immediately and dropping the CDC slot if removed).
//!    - Joiner loads the snapshot into temporary `join_<space>_*` tables, immediately drops the
//!      donor's CDC slot, reverses the donor's unconfirmed `frt_outbox` rows, imports real shared
//!      tables in **5,000-row portions** (smallest tables first so the space becomes readable
//!      while large tables finish; writing stays locked until metadata is installed), verifies
//!      `LtHash16` against the donor's confirmed `row_hash` at `log_number`, installs `frt_space`,
//!      `frt_members`, `frt_devices`, `frt_epochs` and `frt_seen`, and drops the temporary
//!      subscription (`OnDrop::Drop`).
//!
//! # Member & device removal
//! [`remove_member`] and [`remove_device`] append the governance op, rotate to a fresh
//! [`EpochKey`], wrap it via HPKE ONLY for remaining active devices, and produce an owner-signed
//! [`RemovedNotice`]. [`purge_removed_space`] deletes the removed device's rows for that space in
//! 5,000-row portions without disturbing other spaces on the device.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fdb::ingest::{
    DatabaseSource, Frame, FrameDecoder, OnDrop, ReplicationScope, ReplicationSource,
    SnapshotEvent, SourceEvent, SourceIdentity, SourceSlotState, SubscriptionOptions,
    encode_snapshot_rows,
};
use fdb::{Database, ExecBatch, RowId};

use crate::contact::Address;
use crate::crypto::{
    ConnectionKey, DOMAIN_JOIN_FRAME, DeviceKey, DeviceSecret, EpochKey, InviteSecret, PersonKey,
    PersonSecret, SpaceTag, aead_open, aead_seal, space_tag,
};
use crate::envelope::{EpochKeyPackage, wrap_epoch_key_for_devices};
use crate::errors::{Error, Result};
use crate::exchange::{Outgoing, Session};
use crate::governance::{DeviceRecord, GovOp, Role, SignedGovOp, SpaceMembers};
use crate::hash::LtHash16;
use crate::identity::{Invitation, JoinRequest, SpaceDatabase, invite_secret_hash};
use crate::message::{JoinResponse, RemovedNotice};
use crate::schema::{Schema, TableNo};
use crate::tx::{EpochRecord, InviteRecord, Meta, Origin, OutboxEntry, OutboxState, Records, Tx};
use crate::tx_fdb::{
    FdbStore, decode_device_row, decode_member_row, decode_meta_row, decode_outbox_row,
    decode_seen_row, row_from_fdb,
};
use crate::value::{Key, Row, Value};

/// Number of rows imported or deleted per transaction during join and removal cleanup.
pub const JOIN_PORTION_ROWS: usize = 5_000;

/// Maximum plaintext byte size of each `fdb::Frame` sent over the encrypted snapshot channel.
pub const MAX_SNAPSHOT_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Summary shown to a user before accepting an invitation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinPreview {
    pub space: u64,
    pub space_name: String,
    pub members: BTreeMap<PersonKey, Role>,
    pub approx_rows: u64,
}

/// Result of redeeming an invitation on an owner device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmissionOutcome {
    pub response: JoinResponse,
    pub outgoing: Vec<Outgoing>,
}

/// Result of removing a member or device and rotating the epoch key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalOutcome {
    pub new_epoch: u64,
    pub new_epoch_key: EpochKey,
    pub key_wraps: Vec<EpochKeyPackage>,
    pub removed_notice: RemovedNotice,
    pub outgoing: Vec<Outgoing>,
}

/// Optional test/benchmark hooks called during [`join_from_donor`].
#[derive(Default)]
pub struct JoinHooks<'a> {
    /// Called on the donor before encrypting and sending each `fdb::Frame` chunk (0-indexed).
    /// Returning `Err` aborts the transfer and triggers immediate donor CDC slot cleanup.
    pub on_donor_chunk: Option<Box<dyn FnMut(usize) -> Result<()> + Send>>,
    /// Called on the joiner right after each 5,000-row portion commits (`(table, portion_index)`).
    /// Returning `Err` simulates an interrupted/crashed join mid-import.
    pub on_import_portion: Option<&'a mut dyn FnMut(TableNo, usize) -> Result<()>>,
}

/// Metrics returned by [`join_from_donor`] (used in tests and Phase G benchmarks).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JoinStats {
    pub frames_sent: usize,
    pub encrypted_bytes: u64,
    pub rows_imported: u64,
    pub portions_committed: usize,
    pub snapshot_time: Duration,
    pub import_time: Duration,
}

/// Build a [`JoinPreview`] describing active members and approximate row count in `space`.
pub fn preview_space(store: &FdbStore, space: u64, space_name: &str) -> Result<JoinPreview> {
    let tx = store.space(space);
    if tx.meta()?.is_none() {
        return Err(Error::Device(format!("space {space} does not exist")));
    }
    let members = tx.members()?;
    drop(tx);
    let mut approx_rows = 0u64;
    for (no, _) in store.schema().tables() {
        approx_rows = approx_rows.saturating_add(store.count_shared_space_rows(space, no)?);
    }
    Ok(JoinPreview {
        space,
        space_name: space_name.to_owned(),
        members,
        approx_rows,
    })
}

/// What an owner decides about a new invitation, and where the owner's device is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewInvitation {
    pub space_name: String,
    pub role: Role,
    /// Unix time in seconds, usually [`INVITATION_SECS`](crate::identity::INVITATION_SECS) from now.
    pub expires: u64,
    pub database: SpaceDatabase,
    pub connection: ConnectionKey,
    pub addresses: Vec<Address>,
}

/// Create a one-time invitation for `space`, storing `BLAKE3(secret)` and its end in `frt_invites`.
///
/// Refuses if `owner_person` is not currently an active `Role::Owner` of `space`, and if the
/// invitation could not be sent because something in it is too long.
pub fn create_invitation<T: Tx>(
    tx: &mut T,
    space: u64,
    owner_person: PersonKey,
    owner_device: DeviceKey,
    new: NewInvitation,
) -> Result<Invitation> {
    let Some(meta) = tx.meta()? else {
        return Err(Error::Device(format!("space {space} does not exist")));
    };
    if let Some(stop) = meta.stopped {
        return Err(Error::Stop(stop));
    }
    let members = tx.members()?;
    if !members.get(&owner_person).is_some_and(|r| r.is_owner()) {
        return Err(Error::Device(
            "only an active owner can create an invitation".into(),
        ));
    }
    let secret = InviteSecret::generate()
        .map_err(|err| Error::Device(format!("failed to generate invite secret: {err}")))?;
    let secret_hash = invite_secret_hash(&secret);
    let invitation = Invitation {
        space,
        space_name: new.space_name,
        owner_person,
        owner_device,
        connection: new.connection,
        addresses: new.addresses,
        database: new.database,
        expires: new.expires,
        secret,
    };
    (invitation.encode())
        .map_err(|err| Error::Device(format!("this invitation cannot be sent: {err}")))?;
    let mut records = Records::default();
    records.invites.insert(
        secret_hash,
        InviteRecord {
            secret_hash,
            role: new.role,
            expires: new.expires,
            used: false,
        },
    );
    tx.write(&[], &records)?;
    Ok(invitation)
}

/// Verify and atomically redeem a one-time [`JoinRequest`] on an owner device.
///
/// Marks the matching unused invite `used = true` in the same transaction as appending
/// `AddMember` + `AddDevice`, so an invitation can be redeemed at most once even across crashes.
/// `now_secs` is the Unix time of this device, which alone decides whether it is too late. The
/// answer never says why a request was refused.
pub fn redeem_invitation<T: Tx>(
    session: &mut Session<'_>,
    tx: &mut T,
    owner_secret: &PersonSecret,
    request: &JoinRequest,
    now_secs: u64,
) -> Result<AdmissionOutcome> {
    let space = session.member().space;
    let Some(meta) = tx.meta()? else {
        return Err(Error::Device(format!("space {space} does not exist")));
    };
    if let Some(stop) = meta.stopped {
        return Err(Error::Stop(stop));
    }
    let reject = || AdmissionOutcome {
        response: JoinResponse {
            space,
            accepted: false,
            home: meta.home,
            key_package: None,
            checkpoint: None,
        },
        outgoing: Vec::new(),
    };

    if request.space != space {
        return Ok(reject());
    }
    let owner_pub = owner_secret.public();
    let members = tx.members()?;
    if !members.get(&owner_pub).is_some_and(|r| r.is_owner()) {
        return Ok(reject());
    }
    // Find an open invite whose secret hash authenticates `request` (verifies DeviceCert,
    // device signature, and constant-time BLAKE3 MAC in one call).
    let invites = tx.invites()?;
    let matched = invites
        .values()
        .find(|inv| inv.is_open(now_secs) && request.verify(&inv.secret_hash).is_ok())
        .copied();
    let Some(mut invite) = matched else {
        return Ok(reject());
    };

    let devices = tx.devices()?;
    if devices.contains_key(&request.cert.device) {
        return Ok(reject());
    }

    // Build governance ops (`AddMember` if person is new, plus `AddDevice`) bound to our next
    // device sequence numbers.
    let my_device = session.member().device;
    let mut ops = Vec::with_capacity(2);
    let mut next_num = meta.next_number;
    if !members.contains_key(&request.cert.person) {
        ops.push(SignedGovOp::sign(
            space,
            owner_secret,
            my_device,
            next_num,
            GovOp::AddMember {
                person: request.cert.person,
                role: invite.role,
            },
        ));
        next_num += 1;
    }
    ops.push(SignedGovOp::sign(
        space,
        owner_secret,
        my_device,
        next_num,
        GovOp::AddDevice {
            cert: request.cert.clone(),
        },
    ));

    invite.used = true;
    let invite_updates = BTreeMap::from([(invite.secret_hash, invite)]);
    let (applied, after_meta, outgoing) =
        session.local_gov_batch_with_invites(tx, &ops, invite_updates)?;
    if !applied {
        return Ok(reject());
    }

    let epoch_rec = tx
        .epochs()?
        .remove(&after_meta.epoch)
        .ok_or_else(|| Error::Bug(format!("missing epoch {} key", after_meta.epoch)))?;
    let pkg = EpochKeyPackage::seal(
        space,
        after_meta.epoch,
        &epoch_rec.key,
        owner_secret,
        request.cert.device,
        request.cert.x25519,
    )
    .map_err(|err| Error::Device(format!("failed to wrap epoch key for joiner: {err}")))?;

    Ok(AdmissionOutcome {
        response: JoinResponse {
            space,
            accepted: true,
            home: after_meta.home,
            key_package: Some(pkg),
            checkpoint: after_meta.checkpoint,
        },
        outgoing,
    })
}

/// Remove `target_person` (and all of their devices), rotate the space to a fresh `EpochKey`,
/// HPKE-wrap the new key ONLY for remaining active devices, and emit an owner-signed
/// [`RemovedNotice`].
pub fn remove_member<T: Tx>(
    session: &mut Session<'_>,
    tx: &mut T,
    owner_secret: &PersonSecret,
    target_person: PersonKey,
) -> Result<RemovalOutcome> {
    let space = session.member().space;
    let meta = tx
        .meta()?
        .ok_or_else(|| Error::Device(format!("space {space} does not exist")))?;
    if let Some(stop) = meta.stopped {
        return Err(Error::Stop(stop));
    }
    let old_tag = tx
        .epochs()?
        .get(&meta.epoch)
        .ok_or_else(|| Error::Bug(format!("missing epoch {} key", meta.epoch)))?
        .space_tag;
    let new_epoch = meta.epoch + 1;
    let new_epoch_key = EpochKey::generate()
        .map_err(|err| Error::Device(format!("failed to generate new epoch key: {err}")))?;

    let op = SignedGovOp::sign(
        space,
        owner_secret,
        session.member().device,
        meta.next_number,
        GovOp::RemoveMember {
            person: target_person,
            new_epoch,
        },
    );

    // Compute remaining active devices and removed devices from deterministic `SpaceMembers`
    // state after removal (works identically whether this owner is home or non-home).
    let devices_before = tx.devices()?;
    let removed_devices: Vec<DeviceKey> = devices_before
        .values()
        .filter(|d| d.person == target_person && d.active)
        .map(|d| d.device)
        .collect();
    let mut after_members = SpaceMembers::new(space, meta.epoch, tx.members()?, devices_before);
    if after_members
        .apply_gov(session.member().device, meta.next_number, &op)
        .is_err()
    {
        return Err(Error::Device(
            "member removal refused by governance rules".into(),
        ));
    }

    let recipients = after_members.active_devices();
    let key_wraps =
        wrap_epoch_key_for_devices(space, new_epoch, &new_epoch_key, owner_secret, &recipients)
            .map_err(|err| Error::Device(format!("failed to wrap rotated epoch key: {err}")))?;
    let removed_notice = RemovedNotice::sign(
        owner_secret,
        space,
        old_tag,
        new_epoch,
        Some(target_person),
        None,
    )
    .map_err(|err| Error::Device(format!("failed to sign RemovedNotice: {err}")))?;

    session.queue_key_wraps(key_wraps.clone());
    for dev in &removed_devices {
        session.queue_removed_notice(*dev, removed_notice.clone());
        session.flood_guard_mut().forget(*dev);
    }

    let (applied, outgoing) =
        session.local_gov_with_epoch_key(tx, &op, Some(new_epoch_key.clone()))?;
    if !applied {
        return Err(Error::Device("member removal did not apply".into()));
    }

    Ok(RemovalOutcome {
        new_epoch,
        new_epoch_key,
        key_wraps,
        removed_notice,
        outgoing,
    })
}

/// Remove one device `target_device` belonging to `target_person`, rotate the epoch key, wrap
/// the new key ONLY for remaining active devices, and emit an owner-signed [`RemovedNotice`].
pub fn remove_device<T: Tx>(
    session: &mut Session<'_>,
    tx: &mut T,
    owner_secret: &PersonSecret,
    target_person: PersonKey,
    target_device: DeviceKey,
) -> Result<RemovalOutcome> {
    let space = session.member().space;
    let meta = tx
        .meta()?
        .ok_or_else(|| Error::Device(format!("space {space} does not exist")))?;
    if let Some(stop) = meta.stopped {
        return Err(Error::Stop(stop));
    }
    let old_tag = tx
        .epochs()?
        .get(&meta.epoch)
        .ok_or_else(|| Error::Bug(format!("missing epoch {} key", meta.epoch)))?
        .space_tag;
    let new_epoch = meta.epoch + 1;
    let new_epoch_key = EpochKey::generate()
        .map_err(|err| Error::Device(format!("failed to generate new epoch key: {err}")))?;

    let op = SignedGovOp::sign(
        space,
        owner_secret,
        session.member().device,
        meta.next_number,
        GovOp::RemoveDevice {
            person: target_person,
            device: target_device,
            new_epoch,
        },
    );

    let mut after_members = SpaceMembers::new(space, meta.epoch, tx.members()?, tx.devices()?);
    if after_members
        .apply_gov(session.member().device, meta.next_number, &op)
        .is_err()
    {
        return Err(Error::Device(
            "device removal refused by governance rules".into(),
        ));
    }

    let recipients = after_members.active_devices();
    let key_wraps =
        wrap_epoch_key_for_devices(space, new_epoch, &new_epoch_key, owner_secret, &recipients)
            .map_err(|err| Error::Device(format!("failed to wrap rotated epoch key: {err}")))?;
    let removed_notice = RemovedNotice::sign(
        owner_secret,
        space,
        old_tag,
        new_epoch,
        None,
        Some(target_device),
    )
    .map_err(|err| Error::Device(format!("failed to sign RemovedNotice: {err}")))?;

    session.queue_key_wraps(key_wraps.clone());
    session.queue_removed_notice(target_device, removed_notice.clone());
    session.flood_guard_mut().forget(target_device);

    let (applied, outgoing) =
        session.local_gov_with_epoch_key(tx, &op, Some(new_epoch_key.clone()))?;
    if !applied {
        return Err(Error::Device("device removal did not apply".into()));
    }

    Ok(RemovalOutcome {
        new_epoch,
        new_epoch_key,
        key_wraps,
        removed_notice,
        outgoing,
    })
}

/// Delete all rows and `frt_*` metadata of a removed space in [`JOIN_PORTION_ROWS`] (5,000-row)
/// portions, leaving all other spaces in `store` completely intact.
///
/// Returns the total number of shared table rows deleted.
pub fn purge_removed_space(store: &FdbStore, space: u64) -> Result<u64> {
    let mut deleted = 0u64;
    for (no, _) in store.schema().tables() {
        loop {
            let n = store.delete_shared_portion(space, no, JOIN_PORTION_ROWS)?;
            deleted += n as u64;
            if n == 0 {
                break;
            }
        }
    }
    store.purge_space_metadata(space, JOIN_PORTION_ROWS)?;
    Ok(deleted)
}

/// Clean up any leftover temporary subscription and partial shared rows from a crashed/aborted
/// join for `space` without affecting any other space or an already-installed space.
pub fn cleanup_partial_join(store: &FdbStore, space: u64) -> Result<u64> {
    drop_join_subscription(store, space)?;
    delete_partial_rows(store, space)
}

/// Drop the temporary subscription of a join with its tables, if there is one. Others can read, and
/// write to all other tables, meanwhile. Returns the slot that has to be dropped on the donor.
fn drop_join_subscription(store: &FdbStore, space: u64) -> Result<Option<(String, u64)>> {
    let sub_name = join_subscription_name(space);
    if store.db().subscription(&sub_name).is_none() {
        return Ok(None);
    }
    let slot = store.db().drop_subscription(&sub_name, OnDrop::Drop)?;
    Ok(slot.map(|slot| (slot.slot_name, slot.generation)))
}

fn delete_partial_rows(store: &FdbStore, space: u64) -> Result<u64> {
    // Only delete shared rows if the space has NOT finished installing `frt_space`.
    if store.space(space).meta()?.is_some() {
        return Ok(0);
    }
    let mut deleted = 0u64;
    for (no, _) in store.schema().tables() {
        loop {
            let n = store.delete_shared_portion(space, no, JOIN_PORTION_ROWS)?;
            deleted += n as u64;
            if n == 0 {
                break;
            }
        }
    }
    Ok(deleted)
}

/// Join `space` on `joiner_store` by transferring an encrypted `fdb` `Subscription` snapshot from
/// `donor_store`, reversing the donor's unconfirmed `frt_outbox`, importing into real tables in
/// 5,000-row portions (smallest tables first), verifying `LtHash16`, installing space metadata,
/// and cleaning up both temporary join tables and the donor's CDC slot.
pub fn join_from_donor(
    donor_store: &FdbStore,
    joiner_store: &FdbStore,
    joiner_secret: &DeviceSecret,
    response: &JoinResponse,
    mut hooks: JoinHooks<'_>,
) -> Result<JoinStats> {
    let space = response.space;
    if !response.accepted {
        return Err(Error::Device("join request was not accepted".into()));
    }
    let Some(pkg) = &response.key_package else {
        return Err(Error::Device(
            "accepted JoinResponse is missing EpochKeyPackage".into(),
        ));
    };
    if pkg.space != space {
        return Err(Error::Device(
            "JoinResponse key package space mismatch".into(),
        ));
    }
    let epoch_key = pkg
        .open(joiner_secret)
        .map_err(|err| Error::Device(format!("failed to unwrap join epoch key: {err}")))?;
    let expected_epoch = pkg.epoch;
    let joiner_device = joiner_secret.public();

    if joiner_store.space(space).meta()?.is_some() {
        return Err(Error::Device(format!("joiner already has space {space}")));
    }
    // Recover cleanly if a previous join attempt for this space crashed mid-way. Then the donor can
    // still have its slot, whose name belongs to the joiner's database alone.
    if let Some((slot_name, generation)) = drop_join_subscription(joiner_store, space)? {
        drop_donor_slot(donor_store.db(), &slot_name, generation);
    }
    delete_partial_rows(joiner_store, space)?;

    let sub_name = join_subscription_name(space);
    let prefix = join_table_prefix(space);
    let scope = snapshot_scope(donor_store.schema(), space);
    let options = SubscriptionOptions {
        scope,
        name_prefix: prefix.clone(),
    };

    let slot_tracker = Arc::new(Mutex::new(None::<(String, u64)>));
    let wire_stats = Arc::new(Mutex::new((0usize, 0u64)));
    let source = EncryptedSnapshotSource {
        inner: DatabaseSource::new(Arc::clone(donor_store.db())),
        donor_db: Arc::clone(donor_store.db()),
        joiner_db: Arc::clone(joiner_store.db()),
        space,
        epoch: expected_epoch,
        space_tag: space_tag(&epoch_key, space),
        epoch_key: epoch_key.clone(),
        joiner_device,
        slot_tracker: Arc::clone(&slot_tracker),
        wire_stats: Arc::clone(&wire_stats),
        on_donor_chunk: hooks.on_donor_chunk.take(),
    };

    // 1. Stream encrypted fdb::Frame snapshot into temporary `join_<space>_*` tables.
    let snap_start = Instant::now();
    let sub_result = joiner_store
        .db()
        .create_subscription(&sub_name, Box::new(source), options);
    let snapshot_time = snap_start.elapsed();

    // Immediately drop the Subscription handle and the donor's CDC slot regardless of success or
    // error, so the donor NEVER keeps a leaked CDC slot.
    let subscription = match sub_result {
        Ok(sub) => sub,
        Err(err) => {
            cleanup_donor_slot(donor_store.db(), &slot_tracker);
            let _ = cleanup_partial_join(joiner_store, space);
            return Err(Error::from(err));
        }
    };
    drop(subscription);
    cleanup_donor_slot(donor_store.db(), &slot_tracker);

    let (frames_sent, encrypted_bytes) = *wire_stats.lock().unwrap();

    // 2. Import from temporary tables into real tables, verify LtHash16, install metadata, and
    //    always drop the temporary subscription afterwards.
    let import_start = Instant::now();
    let import_result = import_snapshot_tables(
        joiner_store,
        space,
        &prefix,
        response,
        pkg,
        &epoch_key,
        joiner_device,
        hooks.on_import_portion,
    );
    let import_time = import_start.elapsed();

    match import_result {
        Ok((rows_imported, portions_committed)) => {
            if let Some((slot_name, generation)) = drop_join_subscription(joiner_store, space)? {
                drop_donor_slot(donor_store.db(), &slot_name, generation);
            }
            Ok(JoinStats {
                frames_sent,
                encrypted_bytes,
                rows_imported,
                portions_committed,
                snapshot_time,
                import_time,
            })
        }
        Err(err) => {
            let _ = cleanup_partial_join(joiner_store, space);
            Err(err)
        }
    }
}

/// Complete an in-memory join (for `frt-sim` in-memory runs) using the exact same authorization,
/// outbox reversal, and `LtHash16` verification rules as [`join_from_donor`].
pub fn join_in_memory(
    donor_tx: &crate::tx_mem::MemTx<'_>,
    joiner_tx: &mut crate::tx_mem::MemTx<'_>,
    schema: &Schema,
    joiner_secret: &DeviceSecret,
    response: &JoinResponse,
) -> Result<()> {
    let space = response.space;
    if !response.accepted {
        return Err(Error::Device("join request was not accepted".into()));
    }
    let Some(pkg) = &response.key_package else {
        return Err(Error::Device(
            "accepted JoinResponse is missing EpochKeyPackage".into(),
        ));
    };
    if pkg.space != space {
        return Err(Error::Device(
            "JoinResponse key package space mismatch".into(),
        ));
    }
    let epoch_key = pkg
        .open(joiner_secret)
        .map_err(|err| Error::Device(format!("failed to unwrap join epoch key: {err}")))?;
    let joiner_device = joiner_secret.public();

    if joiner_tx.meta()?.is_some() {
        return Err(Error::Device(format!("joiner already has space {space}")));
    }
    let donor_meta = donor_tx
        .meta()?
        .ok_or_else(|| Error::Device(format!("donor does not have space {space}")))?;
    let donor_members = donor_tx.members()?;
    let donor_devices = donor_tx.devices()?;
    let donor_seen = donor_tx.seen()?;
    let donor_outbox = donor_tx.outbox()?;

    validate_donor_snapshot(
        space,
        &donor_meta,
        &donor_members,
        &donor_devices,
        response,
        pkg,
        joiner_device,
    )?;

    let mut reversed = reverse_outbox(&donor_outbox);
    let mut row_changes = Vec::new();
    let mut computed_lthash = LtHash16::new();
    let space_val = Value::UInt64(space);

    for (no, table) in schema.tables() {
        if let Some(table_rows) = donor_tx.rows().get(&no) {
            for (key, row) in table_rows {
                if key.0.first() != Some(&space_val) {
                    continue;
                }
                let final_row = match reversed.remove(&(no, key.clone())) {
                    Some(None) => None,
                    Some(Some(old_row)) => Some(old_row),
                    None => Some(row.clone()),
                };
                if let Some(r) = final_row {
                    computed_lthash.add_row(no, &r);
                    row_changes.push(crate::tx::RowChange {
                        table: no,
                        key: table.key_of(&r),
                        old: None,
                        new: Some(r),
                    });
                }
            }
        }
        // Rows deleted only in donor's unconfirmed outbox.
        let extra_keys: Vec<Key> = reversed
            .range((no, Key(Vec::new()))..)
            .take_while(|((t, _), _)| *t == no)
            .map(|((_, k), _)| k.clone())
            .collect();
        for key in extra_keys {
            if let Some(Some(r)) = reversed.remove(&(no, key)) {
                computed_lthash.add_row(no, &r);
                row_changes.push(crate::tx::RowChange {
                    table: no,
                    key: table.key_of(&r),
                    old: None,
                    new: Some(r),
                });
            }
        }
    }

    if computed_lthash != donor_meta.row_lthash || computed_lthash.digest() != donor_meta.row_hash()
    {
        return Err(Error::Device(
            "joined snapshot LtHash16 does not match donor confirmed row_hash".into(),
        ));
    }

    let records = build_installed_records(
        space,
        &donor_meta,
        donor_members,
        donor_devices,
        donor_seen,
        epoch_key,
        computed_lthash,
    );
    joiner_tx.write(&row_changes, &records)
}

#[allow(clippy::too_many_arguments)]
fn import_snapshot_tables(
    joiner_store: &FdbStore,
    space: u64,
    prefix: &str,
    response: &JoinResponse,
    pkg: &EpochKeyPackage,
    epoch_key: &EpochKey,
    joiner_device: DeviceKey,
    mut on_import_portion: Option<&mut dyn FnMut(TableNo, usize) -> Result<()>>,
) -> Result<(u64, usize)> {
    let db = joiner_store.db();
    let schema = joiner_store.schema();

    // Read donor metadata tables from the temporary `join_<space>_frt_*` tables.
    let space_rows = scan_all_temp_rows(db, &format!("{prefix}frt_space"))?;
    let [meta_row] = space_rows.as_slice() else {
        return Err(Error::Device(
            "donor snapshot missing frt_space row for space".into(),
        ));
    };
    let donor_meta = decode_meta_row(meta_row)?;

    let mut donor_outbox: Vec<OutboxEntry> =
        scan_all_temp_rows(db, &format!("{prefix}frt_outbox"))?
            .iter()
            .map(|row| decode_outbox_row(schema, row))
            .collect::<Result<_>>()?;
    donor_outbox.sort_by_key(|e| e.number);

    let donor_seen: BTreeMap<DeviceKey, u64> =
        scan_all_temp_rows(db, &format!("{prefix}frt_seen"))?
            .iter()
            .map(|row| decode_seen_row(row))
            .collect::<Result<_>>()?;

    let donor_members: BTreeMap<PersonKey, Role> =
        scan_all_temp_rows(db, &format!("{prefix}frt_members"))?
            .iter()
            .map(|row| decode_member_row(row))
            .collect::<Result<_>>()?;

    let donor_devices: BTreeMap<DeviceKey, DeviceRecord> =
        scan_all_temp_rows(db, &format!("{prefix}frt_devices"))?
            .iter()
            .map(|row| decode_device_row(row))
            .collect::<Result<_>>()?;

    validate_donor_snapshot(
        space,
        &donor_meta,
        &donor_members,
        &donor_devices,
        response,
        pkg,
        joiner_device,
    )?;

    // Reverse donor's unconfirmed outbox entries so only confirmed rows remain.
    let mut reversed = reverse_outbox(&donor_outbox);

    // Order shared tables smallest-first so small tables become readable while large tables finish.
    let mut table_order: Vec<(u64, TableNo)> = Vec::new();
    for (no, table) in schema.tables() {
        let temp_name = format!("{prefix}{}", table.name);
        let count = count_temp_rows(db, &temp_name)?;
        table_order.push((count, no));
    }
    table_order.sort_by_key(|&(count, no)| (count, no.0));

    let mut computed_lthash = LtHash16::new();
    let mut rows_imported = 0u64;
    let mut portions_committed = 0usize;

    for (_, no) in table_order {
        let table = schema
            .table(no)
            .ok_or_else(|| Error::Bug(format!("unknown table {no:?}")))?;
        let temp_name = format!("{prefix}{}", table.name);
        let temp_id = db.table_id(&temp_name)?;

        let mut next_row_id = RowId(0);
        let mut portion_buf: Vec<Row> = Vec::with_capacity(JOIN_PORTION_ROWS);

        loop {
            // Read bounded batch of rows from temp table in a short-lived read-only transaction so
            // concurrent writers to other spaces never wait on a long MVCC snapshot.
            let (batch_rows, last_id) =
                read_temp_window(db, temp_id, next_row_id, JOIN_PORTION_ROWS)?;
            let exhausted = batch_rows.len() < JOIN_PORTION_ROWS;
            if let Some(id) = last_id {
                next_row_id = RowId(id.0.saturating_add(1));
            }

            for fdb_row in batch_rows {
                let row = row_from_fdb(fdb_row)?;
                let key = table.key_of(&row);
                let final_row = match reversed.remove(&(no, key)) {
                    Some(None) => None,
                    Some(Some(old_row)) => Some(old_row),
                    None => Some(row),
                };
                if let Some(r) = final_row {
                    computed_lthash.add_row(no, &r);
                    portion_buf.push(r);
                    if portion_buf.len() >= JOIN_PORTION_ROWS {
                        joiner_store.insert_shared_portion(no, &portion_buf)?;
                        rows_imported += portion_buf.len() as u64;
                        portion_buf.clear();
                        if let Some(hook) = on_import_portion.as_deref_mut() {
                            hook(no, portions_committed)?;
                        }
                        portions_committed += 1;
                    }
                }
            }

            if exhausted {
                break;
            }
        }

        // Emit rows deleted only in the donor's unconfirmed outbox for this table.
        let extra_keys: Vec<Key> = reversed
            .range((no, Key(Vec::new()))..)
            .take_while(|((t, _), _)| *t == no)
            .map(|((_, k), _)| k.clone())
            .collect();
        for key in extra_keys {
            if let Some(Some(r)) = reversed.remove(&(no, key)) {
                computed_lthash.add_row(no, &r);
                portion_buf.push(r);
                if portion_buf.len() >= JOIN_PORTION_ROWS {
                    joiner_store.insert_shared_portion(no, &portion_buf)?;
                    rows_imported += portion_buf.len() as u64;
                    portion_buf.clear();
                    if let Some(hook) = on_import_portion.as_deref_mut() {
                        hook(no, portions_committed)?;
                    }
                    portions_committed += 1;
                }
            }
        }

        if !portion_buf.is_empty() {
            joiner_store.insert_shared_portion(no, &portion_buf)?;
            rows_imported += portion_buf.len() as u64;
            portion_buf.clear();
            if let Some(hook) = on_import_portion.as_deref_mut() {
                hook(no, portions_committed)?;
            }
            portions_committed += 1;
        }
    }

    // Verify LtHash16 matches the donor's confirmed row hash at `log_number`.
    if computed_lthash != donor_meta.row_lthash || computed_lthash.digest() != donor_meta.row_hash()
    {
        return Err(Error::Device(
            "joined snapshot LtHash16 does not match donor confirmed row_hash".into(),
        ));
    }

    // Atomically install space metadata (`frt_space`, `frt_members`, `frt_devices`, `frt_epochs`,
    // `frt_seen`), unlocking local writes and normal exchange from `log_number + 1`.
    let records = build_installed_records(
        space,
        &donor_meta,
        donor_members,
        donor_devices,
        donor_seen,
        epoch_key.clone(),
        computed_lthash,
    );
    let mut tx = joiner_store.space(space);
    tx.write(&[], &records)?;

    Ok((rows_imported, portions_committed))
}

fn validate_donor_snapshot(
    space: u64,
    donor_meta: &Meta,
    donor_members: &BTreeMap<PersonKey, Role>,
    donor_devices: &BTreeMap<DeviceKey, DeviceRecord>,
    response: &JoinResponse,
    pkg: &EpochKeyPackage,
    joiner_device: DeviceKey,
) -> Result<()> {
    if donor_meta.stopped.is_some() {
        return Err(Error::Device("donor space is stopped".into()));
    }
    if donor_meta.home != response.home {
        return Err(Error::Device(
            "donor home does not match JoinResponse".into(),
        ));
    }
    if donor_meta.epoch != pkg.epoch {
        return Err(Error::Device(
            "donor epoch does not match JoinResponse epoch key".into(),
        ));
    }
    if donor_meta.log_number > 0 {
        let Some(cp) = donor_meta.checkpoint else {
            return Err(Error::Device(
                "donor snapshot missing HomeCheckpoint for non-empty log".into(),
            ));
        };
        if cp.verify(donor_meta.home).is_err()
            || cp.term != donor_meta.term
            || cp.log_number != donor_meta.log_number
            || cp.log_hash != donor_meta.log_hash
        {
            return Err(Error::Device(
                "donor snapshot HomeCheckpoint failed verification".into(),
            ));
        }
    }
    let space_members = SpaceMembers::new(
        space,
        donor_meta.epoch,
        donor_members.clone(),
        donor_devices.clone(),
    );
    if !space_members.is_owner_person(pkg.owner) {
        return Err(Error::Device(
            "JoinResponse key package owner is not an active Owner in snapshot".into(),
        ));
    }
    if !space_members.is_active_device(joiner_device) {
        return Err(Error::Device(
            "joiner device is not active in donor snapshot".into(),
        ));
    }
    Ok(())
}

/// Build the confirmed-row override map by reversing all applied entries in `donor_outbox` from
/// newest down to oldest.
fn reverse_outbox(donor_outbox: &[OutboxEntry]) -> BTreeMap<(TableNo, Key), Option<Row>> {
    let mut reversed = BTreeMap::new();
    for entry in donor_outbox.iter().rev() {
        if let OutboxState::Applied(effect) = &entry.state {
            for change in effect.iter().rev() {
                reversed.insert((change.table, change.key.clone()), change.old.clone());
            }
        }
    }
    reversed
}

fn build_installed_records(
    space: u64,
    donor_meta: &Meta,
    donor_members: BTreeMap<PersonKey, Role>,
    donor_devices: BTreeMap<DeviceKey, DeviceRecord>,
    donor_seen: BTreeMap<DeviceKey, u64>,
    epoch_key: EpochKey,
    row_lthash: LtHash16,
) -> Records {
    let tag = space_tag(&epoch_key, space);
    let meta = Meta {
        home: donor_meta.home,
        term: donor_meta.term,
        epoch: donor_meta.epoch,
        next_number: 1,
        log_number: donor_meta.log_number,
        log_hash: donor_meta.log_hash,
        checkpoint: donor_meta.checkpoint,
        row_lthash,
        stopped: None,
    };
    Records {
        origin: Origin::Others,
        meta: Some(meta),
        seen: donor_seen,
        members: donor_members
            .into_iter()
            .map(|(p, r)| (p, Some(r)))
            .collect(),
        devices: donor_devices,
        epochs: BTreeMap::from([(
            donor_meta.epoch,
            EpochRecord {
                epoch: donor_meta.epoch,
                key: epoch_key,
                space_tag: tag,
            },
        )]),
        ..Records::default()
    }
}

fn join_subscription_name(space: u64) -> String {
    format!("frt_join_{space}")
}

fn join_table_prefix(space: u64) -> String {
    format!("join_{space}_")
}

fn snapshot_scope(schema: &Schema, space: u64) -> ReplicationScope {
    let mut tables = Vec::new();
    for (_, table) in schema.tables() {
        let space_col = &table.columns[usize::from(table.key[0].0)].name;
        tables.push((table.name.clone(), Some(format!("{space_col} = {space}"))));
    }
    let pred = Some(format!("space = {space}"));
    for meta_table in [
        "frt_space",
        "frt_outbox",
        "frt_seen",
        "frt_members",
        "frt_devices",
    ] {
        tables.push((meta_table.to_owned(), pred.clone()));
    }
    ReplicationScope::Tables(tables)
}

fn scan_all_temp_rows(db: &Database, table_name: &str) -> Result<Vec<Vec<fdb::Value>>> {
    let table_id = db.table_id(table_name)?;
    let txn = db.begin_txn();
    let mut rows = Vec::new();
    for batch in txn.scan_all_arrow(table_id, None)? {
        ExecBatch::new(batch.into_record_batch()).append_rows(&mut rows)?;
    }
    Ok(rows)
}

fn count_temp_rows(db: &Database, table_name: &str) -> Result<u64> {
    let table_id = db.table_id(table_name)?;
    let txn = db.begin_txn();
    let mut cursor = txn.pax_cursor(table_id, RowId(0)..RowId(u64::MAX), None, false)?;
    let mut count = 0u64;
    while let Some(batch) = cursor.next_batch()? {
        count += batch.num_rows() as u64;
    }
    Ok(count)
}

fn read_temp_window(
    db: &Database,
    table_id: fdb::TableId,
    start: RowId,
    limit: usize,
) -> Result<(Vec<Vec<fdb::Value>>, Option<RowId>)> {
    let txn = db.begin_txn();
    let mut cursor = txn.pax_cursor(table_id, start..RowId(u64::MAX), None, true)?;
    let mut out = Vec::with_capacity(limit.min(1_024));
    let mut last_id = None;
    let mut tmp = Vec::new();
    while out.len() < limit
        && let Some(batch) = cursor.next_batch()?
    {
        tmp.clear();
        ExecBatch::new(batch).append_rows(&mut tmp)?;
        for mut row in tmp.drain(..) {
            let Some(&fdb::Value::UInt64(rid)) = row.first() else {
                return Err(Error::Bug("missing _row_id in pax_cursor batch".into()));
            };
            row.remove(0);
            last_id = Some(RowId(rid));
            out.push(row);
            if out.len() >= limit {
                break;
            }
        }
    }
    Ok((out, last_id))
}

/// Check directly against `donor_db` (latest committed MVCC state) whether `joiner_device` is
/// currently an active device of an active member in `space`.
fn is_joiner_active_on_donor(
    donor_db: &Database,
    space: u64,
    joiner_device: DeviceKey,
) -> fdb::Result<bool> {
    let dev_table = donor_db.table_id("frt_devices")?;
    let mem_table = donor_db.table_id("frt_members")?;
    let dev_idx = donor_db
        .list_indexes(dev_table)?
        .into_iter()
        .find(|i| i.name == "frt_devices_key")
        .ok_or_else(|| fdb::Error::InvalidSchema("missing frt_devices_key".into()))?
        .index_id;
    let mem_idx = donor_db
        .list_indexes(mem_table)?
        .into_iter()
        .find(|i| i.name == "frt_members_key")
        .ok_or_else(|| fdb::Error::InvalidSchema("missing frt_members_key".into()))?
        .index_id;

    let txn = donor_db.begin_txn();
    let dev_key = [
        fdb::Value::UInt64(space),
        fdb::Value::VarBytes(joiner_device.0.into()),
    ];
    let mut person_bytes: Option<Vec<u8>> = None;
    for id in txn.index_get(dev_idx, &dev_key)? {
        if let Some(row) = txn.get(dev_table, id)?
            && row.values.starts_with(&dev_key)
        {
            if let [
                _,
                _,
                fdb::Value::VarBytes(person),
                _,
                _,
                fdb::Value::Bool(true),
            ] = &row.values[..]
            {
                person_bytes = Some(person.clone());
            }
            break;
        }
    }
    let Some(person_bytes) = person_bytes else {
        return Ok(false);
    };

    let mem_key = [
        fdb::Value::UInt64(space),
        fdb::Value::VarBytes(person_bytes),
    ];
    let mut active_member = false;
    for id in txn.index_get(mem_idx, &mem_key)? {
        if let Some(row) = txn.get(mem_table, id)?
            && row.values.starts_with(&mem_key)
        {
            active_member = true;
            break;
        }
    }
    Ok(active_member)
}

fn frame_aad(space_tag: SpaceTag, epoch: u64, seq: u64) -> Vec<u8> {
    let mut aad = Vec::with_capacity(DOMAIN_JOIN_FRAME.len() + 32 + 8 + 8);
    aad.extend_from_slice(DOMAIN_JOIN_FRAME.as_bytes());
    aad.extend_from_slice(&space_tag.0);
    aad.extend_from_slice(&epoch.to_le_bytes());
    aad.extend_from_slice(&seq.to_le_bytes());
    aad
}

fn cleanup_donor_slot(donor_db: &Database, tracker: &Arc<Mutex<Option<(String, u64)>>>) {
    let tracked = tracker.lock().unwrap().take();
    if let Some((slot_name, generation)) = tracked {
        drop_donor_slot(donor_db, &slot_name, generation);
    }
}

/// Does nothing if the slot is gone already. `generation` is 0 if the snapshot was not complete.
fn drop_donor_slot(donor_db: &Database, slot_name: &str, generation: u64) {
    for slot in donor_db.list_cdc_slots() {
        if slot.name == slot_name && [0, slot.generation].contains(&generation) {
            let _ = donor_db.drop_cdc_slot(&slot.name, slot.generation);
        }
    }
}

/// Encrypted, donor-authorized `ReplicationSource` wrapping `DatabaseSource` over AEAD-sealed
/// `fdb::Frame` chunks.
struct EncryptedSnapshotSource {
    inner: DatabaseSource,
    donor_db: Arc<Database>,
    joiner_db: Arc<Database>,
    space: u64,
    epoch: u64,
    space_tag: SpaceTag,
    epoch_key: EpochKey,
    joiner_device: DeviceKey,
    slot_tracker: Arc<Mutex<Option<(String, u64)>>>,
    wire_stats: Arc<Mutex<(usize, u64)>>,
    on_donor_chunk: Option<Box<dyn FnMut(usize) -> Result<()> + Send>>,
}

impl EncryptedSnapshotSource {
    fn verify_authorized(&mut self, chunk_idx: usize) -> fdb::Result<()> {
        if let Some(hook) = self.on_donor_chunk.as_mut()
            && let Err(err) = hook(chunk_idx)
        {
            return Err(fdb::Error::Io(std::io::Error::other(err.to_string())));
        }
        if !is_joiner_active_on_donor(&self.donor_db, self.space, self.joiner_device)? {
            return Err(fdb::Error::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "joiner is no longer an active member of this space",
            )));
        }
        Ok(())
    }

    fn send_encrypted_frame(
        &mut self,
        decoder: &mut FrameDecoder,
        seq: &mut u64,
        raw_frame: &[u8],
    ) -> fdb::Result<Frame> {
        let chunk_idx = *seq as usize;
        self.verify_authorized(chunk_idx)?;
        let aad = frame_aad(self.space_tag, self.epoch, *seq);
        let (nonce, ciphertext) = aead_seal(&self.epoch_key, &aad, raw_frame)
            .map_err(|err| fdb::Error::Io(std::io::Error::other(err.to_string())))?;
        *seq += 1;

        {
            let mut stats = self.wire_stats.lock().unwrap();
            stats.0 += 1;
            stats.1 += (nonce.0.len() + ciphertext.len()) as u64;
        }

        // Receiver decrypts and authenticates under the unwrapped epoch key, then feeds FrameDecoder.
        let plaintext = aead_open(&self.epoch_key, nonce, &aad, &ciphertext)
            .map_err(|err| fdb::Error::IngestFrameCorrupt(err.to_string()))?;
        decoder.decode(&plaintext)
    }
}

impl ReplicationSource for EncryptedSnapshotSource {
    fn identity(&mut self) -> fdb::Result<SourceIdentity> {
        self.inner.identity()
    }

    fn slot_state(&mut self, slot: &str) -> fdb::Result<Option<SourceSlotState>> {
        self.inner.slot_state(slot)
    }

    fn snapshot(
        &mut self,
        slot: &str,
        scope: &ReplicationScope,
        sink: &mut dyn FnMut(SnapshotEvent) -> fdb::Result<()>,
    ) -> fdb::Result<()> {
        // Verify joiner authorization BEFORE opening any CDC slot on the donor.
        if !is_joiner_active_on_donor(&self.donor_db, self.space, self.joiner_device)? {
            return Err(fdb::Error::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "joiner is not an active member of this space",
            )));
        }
        *self.slot_tracker.lock().unwrap() = Some((slot.to_owned(), 0));

        // Capture inner source separately so `self` can encrypt/verify inside the callback.
        let mut inner_source = DatabaseSource::new(Arc::clone(&self.donor_db));
        let mut decoder = FrameDecoder::new(self.joiner_db.memory_manager());
        let mut seq = 0u64;

        let result = inner_source.snapshot(slot, scope, &mut |event| match event {
            SnapshotEvent::Begin {
                source_id,
                slot_generation,
                cut,
                relations,
            } => {
                *self.slot_tracker.lock().unwrap() = Some((slot.to_owned(), slot_generation));
                let raw = Frame::SnapshotBegin {
                    source_id,
                    slot_generation,
                    cut,
                    relations,
                }
                .encode()?;
                let Frame::SnapshotBegin {
                    source_id,
                    slot_generation,
                    cut,
                    relations,
                } = self.send_encrypted_frame(&mut decoder, &mut seq, &raw)?
                else {
                    return Err(fdb::Error::IngestFrameCorrupt(
                        "expected SnapshotBegin frame".into(),
                    ));
                };
                sink(SnapshotEvent::Begin {
                    source_id,
                    slot_generation,
                    cut,
                    relations,
                })
            }
            SnapshotEvent::Rows { relation, rows } => {
                encode_snapshot_rows(relation, &rows, MAX_SNAPSHOT_FRAME_BYTES, |raw| {
                    let Frame::SnapshotRows { relation, rows } =
                        self.send_encrypted_frame(&mut decoder, &mut seq, &raw)?
                    else {
                        return Err(fdb::Error::IngestFrameCorrupt(
                            "expected SnapshotRows frame".into(),
                        ));
                    };
                    sink(SnapshotEvent::Rows { relation, rows })
                })
            }
            SnapshotEvent::End { rows } => {
                let raw = Frame::SnapshotEnd { rows }.encode()?;
                let Frame::SnapshotEnd { rows } =
                    self.send_encrypted_frame(&mut decoder, &mut seq, &raw)?
                else {
                    return Err(fdb::Error::IngestFrameCorrupt(
                        "expected SnapshotEnd frame".into(),
                    ));
                };
                sink(SnapshotEvent::End { rows })
            }
        });

        if result.is_err() {
            cleanup_donor_slot(&self.donor_db, &self.slot_tracker);
        }
        result
    }

    fn complete_snapshot(&mut self, slot: &str, generation: u64) -> fdb::Result<()> {
        self.inner.complete_snapshot(slot, generation)
    }

    fn resume(&mut self, slot: &str, generation: u64) -> fdb::Result<()> {
        self.inner.resume(slot, generation)
    }

    fn next(&mut self, timeout: Duration) -> fdb::Result<Option<SourceEvent>> {
        self.inner.next(timeout)
    }

    fn ack(&mut self, through_commit_ts: u64) -> fdb::Result<()> {
        self.inner.ack(through_commit_ts)
    }

    fn drop_slot(&mut self, slot: &str, generation: u64) -> fdb::Result<()> {
        *self.slot_tracker.lock().unwrap() = None;
        self.inner.drop_slot(slot, generation)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::change::Change;
    use crate::exchange::Session;
    use crate::identity::{DeviceCert, invitation};
    use crate::message::WireMessage;
    use crate::ordered::Member;
    use crate::test_tables::{TASKS, TITLE, delete, insert, schema, task, task_key, text, update};
    use crate::tx::Limit;
    use crate::tx_tests::{TempDir, crash_copy, open};

    /// The time at which the tests use their invitations.
    const NOW: u64 = 1_700_000_000;

    fn new_invitation(space_name: &str) -> NewInvitation {
        let sample = invitation();
        NewInvitation {
            space_name: space_name.into(),
            role: Role::Writer,
            expires: NOW + crate::identity::INVITATION_SECS,
            database: sample.database,
            connection: sample.connection,
            addresses: sample.addresses,
        }
    }

    /// Nothing of a join may be left on either side.
    fn check_no_leftovers(donor: &FdbStore, joiner: &FdbStore) {
        assert!(donor.db().list_cdc_slots().is_empty());
        assert!(joiner.db().list_subscriptions().unwrap().is_empty());
        let tables = joiner.db().list_tables();
        assert!(
            !tables.iter().any(|name| name.starts_with("join_")),
            "{tables:?}"
        );
    }

    fn make_change(steps: Vec<crate::change::Step>) -> Change {
        Change::new(&schema(), steps).unwrap()
    }

    fn settle_pair(
        a_store: &FdbStore,
        a_sess: &mut Session<'_>,
        b_store: &FdbStore,
        b_sess: &mut Session<'_>,
        space: u64,
    ) {
        let a_id = a_sess.member().device;
        let b_id = b_sess.member().device;
        let mut q: VecDeque<(DeviceKey, Vec<u8>)> = VecDeque::new();
        for o in a_sess.connect(&a_store.space(space), b_id).unwrap() {
            q.push_back((o.to, o.message.encode()));
        }
        for o in b_sess.connect(&b_store.space(space), a_id).unwrap() {
            q.push_back((o.to, o.message.encode()));
        }
        let mut steps = 0;
        while let Some((to, bytes)) = q.pop_front() {
            steps += 1;
            assert!(steps < 500, "exchange did not settle");
            let wire = WireMessage::decode(&bytes).unwrap();
            let answers = if to == a_id {
                a_sess.handle(&mut a_store.space(space), &wire).unwrap()
            } else {
                b_sess.handle(&mut b_store.space(space), &wire).unwrap()
            };
            for o in answers {
                q.push_back((o.to, o.message.encode()));
            }
        }
    }

    #[test]
    fn join_with_donor_outbox_other_spaces_and_catchup_converges_cleanly() {
        let schema = schema();
        let owner_p = PersonSecret::from_seed([1; 32]);
        let donor_p = PersonSecret::from_seed([2; 32]);
        let joiner_p = PersonSecret::from_seed([3; 32]);

        let home_d = DeviceSecret::from_seed([11; 32]);
        let donor_d = DeviceSecret::from_seed([12; 32]);
        let joiner_d = DeviceSecret::from_seed([13; 32]);

        let d_home = TempDir::new();
        let d_donor = TempDir::new();
        let d_joiner = TempDir::new();
        let home_store = open(&d_home);
        let donor_store = open(&d_donor);
        let joiner_store = open(&d_joiner);

        let members = BTreeMap::from([
            (owner_p.public(), Role::Owner),
            (donor_p.public(), Role::Writer),
        ]);
        let devs = vec![
            DeviceRecord::from_cert(DeviceCert::for_device(&owner_p, &home_d)),
            DeviceRecord::from_cert(DeviceCert::for_device(&donor_p, &donor_d)),
        ];
        let epoch1 = EpochKey::from_bytes([0x41; 32]);

        // Space 7 on Home & Donor, PLUS unrelated space 99 on Donor and space 42 on Joiner!
        let home_member = Member {
            schema: &schema,
            space: 7,
            device: home_d.public(),
        };
        let donor_member = Member {
            schema: &schema,
            space: 7,
            device: donor_d.public(),
        };
        home_member
            .create_with_roster(
                &mut home_store.space(7),
                home_d.public(),
                members.clone(),
                devs.clone(),
                epoch1.clone(),
            )
            .unwrap();
        donor_member
            .create_with_roster(
                &mut donor_store.space(7),
                home_d.public(),
                members,
                devs,
                epoch1,
            )
            .unwrap();

        // Create space 99 on Donor and space 42 on Joiner to verify complete multi-space isolation.
        let donor_99 = Member {
            schema: &schema,
            space: 99,
            device: donor_d.public(),
        };
        donor_99
            .create(
                &mut donor_store.space(99),
                donor_d.public(),
                DeviceCert::for_device(&donor_p, &donor_d),
                EpochKey::from_bytes([0x99; 32]),
            )
            .unwrap();
        let mut s_99 = Session::new(donor_99, donor_d.clone());
        let mut c99_step = insert(1, "s99");
        c99_step.key.0[0] = Value::UInt64(99);
        s_99.local(&mut donor_store.space(99), &make_change(vec![c99_step]))
            .unwrap();

        let joiner_42 = Member {
            schema: &schema,
            space: 42,
            device: joiner_d.public(),
        };
        joiner_42
            .create(
                &mut joiner_store.space(42),
                joiner_d.public(),
                DeviceCert::for_device(&joiner_p, &joiner_d),
                EpochKey::from_bytes([0x42; 32]),
            )
            .unwrap();
        let mut s_42 = Session::new(joiner_42, joiner_d.clone());
        let mut c42_step = insert(1, "s42");
        c42_step.key.0[0] = Value::UInt64(42);
        s_42.local(&mut joiner_store.space(42), &make_change(vec![c42_step]))
            .unwrap();

        let mut home_sess = Session::new(home_member, home_d.clone());
        let mut donor_sess = Session::new(donor_member, donor_d.clone());

        // Populate space 7 with confirmed rows on Home and sync to Donor.
        for id in 1..=20u64 {
            home_sess
                .local(
                    &mut home_store.space(7),
                    &make_change(vec![insert(id, &format!("t{id}"))]),
                )
                .unwrap();
        }
        settle_pair(
            &home_store,
            &mut home_sess,
            &donor_store,
            &mut donor_sess,
            7,
        );

        // Owner creates a one-time invitation for Joiner (Writer).
        let inv = create_invitation(
            &mut home_store.space(7),
            7,
            owner_p.public(),
            home_d.public(),
            new_invitation("Project"),
        )
        .unwrap();
        let preview = preview_space(&home_store, 7, "Project").unwrap();
        assert_eq!(preview.approx_rows, 20);
        assert_eq!(preview.members.len(), 2);

        // Joiner builds signed JoinRequest; Owner redeems it once.
        let joiner_cert = DeviceCert::for_device(&joiner_p, &joiner_d);
        let req = JoinRequest::create(&inv, &joiner_d, joiner_cert).unwrap();
        let admission = redeem_invitation(
            &mut home_sess,
            &mut home_store.space(7),
            &owner_p,
            &req,
            NOW,
        )
        .unwrap();
        assert!(admission.response.accepted);

        // Reusing the SAME invitation secret (even by another device) MUST fail!
        let attacker_p = PersonSecret::from_seed([9; 32]);
        let attacker_d = DeviceSecret::from_seed([19; 32]);
        let attacker_req = JoinRequest::create(
            &inv,
            &attacker_d,
            DeviceCert::for_device(&attacker_p, &attacker_d),
        )
        .unwrap();
        let reuse = redeem_invitation(
            &mut home_sess,
            &mut home_store.space(7),
            &owner_p,
            &attacker_req,
            NOW,
        )
        .unwrap();
        assert!(!reuse.response.accepted);

        // Sync membership (AddMember + AddDevice) to Donor so Donor authorizes Joiner.
        settle_pair(
            &home_store,
            &mut home_sess,
            &donor_store,
            &mut donor_sess,
            7,
        );

        // Now Donor makes unconfirmed local changes in its outbox (insert, update, AND delete!)
        // BEFORE Joiner takes the snapshot from Donor!
        donor_sess
            .local(
                &mut donor_store.space(7),
                &make_change(vec![insert(100, "u100")]),
            )
            .unwrap();
        donor_sess
            .local(
                &mut donor_store.space(7),
                &make_change(vec![update(1, &[(TITLE, text("upd1"))])]),
            )
            .unwrap();
        donor_sess
            .local(&mut donor_store.space(7), &make_change(vec![delete(2)]))
            .unwrap();
        assert_eq!(donor_store.space(7).outbox().unwrap().len(), 3);

        // Also Home commits a post-snapshot change (#21) that Joiner will catch up via normal sync!
        home_sess
            .local(
                &mut home_store.space(7),
                &make_change(vec![insert(21, "t21")]),
            )
            .unwrap();

        // Joiner takes encrypted snapshot from Donor!
        let stats = join_from_donor(
            &donor_store,
            &joiner_store,
            &joiner_d,
            &admission.response,
            JoinHooks::default(),
        )
        .unwrap();
        assert_eq!(stats.rows_imported, 20);
        assert!(stats.frames_sent >= 3);
        assert!(stats.encrypted_bytes > 0);

        // Verify ZERO leftover CDC slots on Donor and ZERO temporary subscriptions/tables on Joiner!
        assert!(donor_store.db().list_cdc_slots().is_empty());
        assert!(joiner_store.db().list_subscriptions().unwrap().is_empty());
        assert!(joiner_store.db().table_id("join_7_tasks").is_err());

        // Donor's unconfirmed outbox rows were reversed cleanly:
        assert_eq!(
            joiner_store.space(7).get(TASKS, &task_key(100)).unwrap(),
            None
        );
        assert_eq!(
            joiner_store.space(7).get(TASKS, &task_key(1)).unwrap(),
            Some(task(1, "t1", 0))
        );
        assert_eq!(
            joiner_store.space(7).get(TASKS, &task_key(2)).unwrap(),
            Some(task(2, "t2", 0))
        );
        // Donor's space 99 did NOT leak to Joiner, and Joiner's space 42 is untouched!
        assert!(joiner_store.space(99).meta().unwrap().is_none());
        let mut k42 = task_key(1);
        k42.0[0] = Value::UInt64(42);
        assert!(joiner_store.space(42).get(TASKS, &k42).unwrap().is_some());

        // Now Joiner connects to Home and Donor and catches up (including Home's #21 and Donor's
        // 3 outbox changes once ordered), then makes its own change #22!
        let joiner_member = Member {
            schema: &schema,
            space: 7,
            device: joiner_d.public(),
        };
        let mut joiner_sess = Session::new(joiner_member, joiner_d.clone());
        settle_pair(
            &home_store,
            &mut home_sess,
            &donor_store,
            &mut donor_sess,
            7,
        );
        settle_pair(
            &home_store,
            &mut home_sess,
            &joiner_store,
            &mut joiner_sess,
            7,
        );
        joiner_sess
            .local(
                &mut joiner_store.space(7),
                &make_change(vec![insert(22, "t22")]),
            )
            .unwrap();
        settle_pair(
            &home_store,
            &mut home_sess,
            &joiner_store,
            &mut joiner_sess,
            7,
        );
        settle_pair(
            &home_store,
            &mut home_sess,
            &donor_store,
            &mut donor_sess,
            7,
        );

        // All 3 devices converged to the exact same log_number, log_hash, and LtHash16!
        let hm = home_store.space(7).meta().unwrap().unwrap();
        let dm = donor_store.space(7).meta().unwrap().unwrap();
        let jm = joiner_store.space(7).meta().unwrap().unwrap();
        assert_eq!(
            (dm.log_number, dm.log_hash, dm.row_lthash),
            (hm.log_number, hm.log_hash, hm.row_lthash.clone())
        );
        assert_eq!(
            (jm.log_number, jm.log_hash, jm.row_lthash),
            (hm.log_number, hm.log_hash, hm.row_lthash)
        );
        assert_eq!(
            joiner_store.space(7).get(TASKS, &task_key(22)).unwrap(),
            Some(task(22, "t22", 0))
        );
        assert_eq!(
            joiner_store.space(7).get(TASKS, &task_key(100)).unwrap(),
            Some(task(100, "u100", 0))
        );
    }

    #[test]
    fn mid_join_removal_aborts_and_drops_donor_cdc_slot() {
        let schema = schema();
        let owner_p = PersonSecret::from_seed([1; 32]);
        let joiner_p = PersonSecret::from_seed([2; 32]);
        let home_d = DeviceSecret::from_seed([11; 32]);
        let joiner_d = DeviceSecret::from_seed([12; 32]);

        let d_home = TempDir::new();
        let d_joiner = TempDir::new();
        let home_store = open(&d_home);
        let joiner_store = open(&d_joiner);

        let home_member = Member {
            schema: &schema,
            space: 7,
            device: home_d.public(),
        };
        home_member
            .create(
                &mut home_store.space(7),
                home_d.public(),
                DeviceCert::for_device(&owner_p, &home_d),
                EpochKey::from_bytes([0x51; 32]),
            )
            .unwrap();
        let mut home_sess = Session::new(home_member, home_d.clone());
        for id in 1..=10u64 {
            home_sess
                .local(
                    &mut home_store.space(7),
                    &make_change(vec![insert(id, &format!("r{id}"))]),
                )
                .unwrap();
        }
        let inv = create_invitation(
            &mut home_store.space(7),
            7,
            owner_p.public(),
            home_d.public(),
            new_invitation("S"),
        )
        .unwrap();
        let req = JoinRequest::create(
            &inv,
            &joiner_d,
            DeviceCert::for_device(&joiner_p, &joiner_d),
        )
        .unwrap();
        let admission = redeem_invitation(
            &mut home_sess,
            &mut home_store.space(7),
            &owner_p,
            &req,
            NOW,
        )
        .unwrap();
        assert!(admission.response.accepted);

        // Remove the joiner right after chunk 0 (SnapshotBegin) while the snapshot is in flight!
        let donor_db = Arc::clone(home_store.db());
        let schema_clone = schema.clone();
        let home_d_clone = home_d.clone();
        let owner_p_clone = owner_p.clone();
        let joiner_pub = joiner_p.public();
        let removed_once = Arc::new(AtomicBool::new(false));
        let removed_flag = Arc::clone(&removed_once);

        let hooks = JoinHooks {
            on_donor_chunk: Some(Box::new(move |chunk_idx| {
                if chunk_idx == 1 && !removed_flag.swap(true, Ordering::SeqCst) {
                    let store =
                        FdbStore::open_unsynced(Arc::clone(&donor_db), schema_clone.clone())?;
                    let m = Member {
                        schema: &schema_clone,
                        space: 7,
                        device: home_d_clone.public(),
                    };
                    let mut s = Session::new(m, home_d_clone.clone());
                    let _ = remove_member(&mut s, &mut store.space(7), &owner_p_clone, joiner_pub)?;
                }
                Ok(())
            })),
            on_import_portion: None,
        };

        let result = join_from_donor(
            &home_store,
            &joiner_store,
            &joiner_d,
            &admission.response,
            hooks,
        );
        assert!(result.is_err(), "mid-join removal must abort snapshot");
        assert!(removed_once.load(Ordering::SeqCst));
        // Donor CDC slot MUST be dropped and joiner must have no leftover space or temp tables!
        check_no_leftovers(&home_store, &joiner_store);
        assert!(joiner_store.space(7).meta().unwrap().is_none());
        drop(joiner_store);
        let joiner_store = open(&d_joiner);
        check_no_leftovers(&home_store, &joiner_store);
        assert!(joiner_store.space(7).meta().unwrap().is_none());
    }

    /// The process of the joiner ends in the middle, so nobody cleans up on either device. The next
    /// attempt does, while somebody else reads.
    #[test]
    fn a_join_that_crashed_is_cleaned_up_on_both_devices() {
        let schema = schema();
        let (owner, joining) = (
            PersonSecret::from_seed([1; 32]),
            PersonSecret::from_seed([2; 32]),
        );
        let home = DeviceSecret::from_seed([11; 32]);
        let device = DeviceSecret::from_seed([12; 32]);
        let dirs = Arc::new([(); 3].map(|()| (TempDir::new(), TempDir::new())));
        let (home_store, joiner_store) = (open(&dirs[0].0), open(&dirs[0].1));
        let member = |space, device: &DeviceSecret| Member {
            schema: &schema,
            space,
            device: device.public(),
        };
        // The joiner has another space already.
        let other = member(42, &device);
        let cert = DeviceCert::for_device(&joining, &device);
        let key = EpochKey::from_bytes([0x42; 32]);
        other
            .create(&mut joiner_store.space(42), device.public(), cert, key)
            .unwrap();
        let mut step = insert(1, "keep");
        step.key.0[0] = Value::UInt64(42);
        let other_key = step.key.clone();
        Session::new(other, device.clone())
            .local(&mut joiner_store.space(42), &make_change(vec![step]))
            .unwrap();

        let cert = DeviceCert::for_device(&owner, &home);
        let key = EpochKey::from_bytes([0x52; 32]);
        member(7, &home)
            .create(&mut home_store.space(7), home.public(), cert, key)
            .unwrap();
        let mut session = Session::new(member(7, &home), home.clone());
        let steps = (1..=50).map(|id| insert(id, &format!("t{id}"))).collect();
        session
            .local(&mut home_store.space(7), &make_change(steps))
            .unwrap();
        let invitation = create_invitation(
            &mut home_store.space(7),
            7,
            owner.public(),
            home.public(),
            new_invitation("S"),
        )
        .unwrap();
        let cert = DeviceCert::for_device(&joining, &device);
        let request = JoinRequest::create(&invitation, &device, cert).unwrap();
        let admission = redeem_invitation(
            &mut session,
            &mut home_store.space(7),
            &owner,
            &request,
            NOW,
        )
        .unwrap();

        // The files of both devices during the snapshot, and after the first portion.
        let from = Arc::clone(&dirs);
        let copy = move |number: usize| {
            crash_copy::crash_copy(from[0].0.path(), from[number].0.path());
            crash_copy::crash_copy(from[0].1.path(), from[number].1.path());
        };
        let copy_import = copy.clone();
        let mut imported = |_, portion| {
            if portion == 0 {
                copy_import(2);
            }
            Ok(())
        };
        let hooks = JoinHooks {
            on_donor_chunk: Some(Box::new(move |chunk| {
                if chunk == 1 {
                    copy(1);
                }
                Ok(())
            })),
            on_import_portion: Some(&mut imported),
        };
        join_from_donor(
            &home_store,
            &joiner_store,
            &device,
            &admission.response,
            hooks,
        )
        .unwrap();
        check_no_leftovers(&home_store, &joiner_store);

        for (number, (home_copy, joiner_copy)) in dirs[1..].iter().enumerate() {
            let (home_store, joiner_store) = (open(home_copy), open(joiner_copy));
            // Otherwise this would test nothing.
            assert_eq!(home_store.db().list_cdc_slots().len(), 1 - number);
            assert!(joiner_store.db().subscription("frt_join_7").is_some());
            let reading = joiner_store.space(42);
            assert!(reading.get(TASKS, &other_key).unwrap().is_some());

            let stats = join_from_donor(
                &home_store,
                &joiner_store,
                &device,
                &admission.response,
                JoinHooks::default(),
            )
            .unwrap();
            assert_eq!(stats.rows_imported, 50);
            check_no_leftovers(&home_store, &joiner_store);
            assert!(reading.get(TASKS, &other_key).unwrap().is_some());
            drop(reading);
            drop(joiner_store);

            // It also goes on with new changes after opening it once more.
            let joiner_store = open(joiner_copy);
            check_no_leftovers(&home_store, &joiner_store);
            let mut home_session = Session::new(member(7, &home), home.clone());
            let mut joiner_session = Session::new(member(7, &device), device.clone());
            joiner_session
                .local(
                    &mut joiner_store.space(7),
                    &make_change(vec![insert(100, "new")]),
                )
                .unwrap();
            settle_pair(
                &home_store,
                &mut home_session,
                &joiner_store,
                &mut joiner_session,
                7,
            );
            let hash = |store: &FdbStore| store.space(7).meta().unwrap().unwrap().row_lthash;
            assert_eq!(hash(&joiner_store), hash(&home_store));
            assert!(
                home_store
                    .space(7)
                    .get(TASKS, &task_key(100))
                    .unwrap()
                    .is_some()
            );
            let kept = joiner_store.space(42).get(TASKS, &other_key).unwrap();
            assert!(kept.is_some());
        }
    }

    #[test]
    fn interrupted_join_recovers_cleanly_without_disturbing_other_spaces() {
        let schema = schema();
        let owner_p = PersonSecret::from_seed([1; 32]);
        let joiner_p = PersonSecret::from_seed([2; 32]);
        let home_d = DeviceSecret::from_seed([11; 32]);
        let joiner_d = DeviceSecret::from_seed([12; 32]);

        let d_home = TempDir::new();
        let d_joiner = TempDir::new();
        let home_store = open(&d_home);
        let joiner_store = open(&d_joiner);

        // Pre-existing space 42 on joiner.
        let j42 = Member {
            schema: &schema,
            space: 42,
            device: joiner_d.public(),
        };
        j42.create(
            &mut joiner_store.space(42),
            joiner_d.public(),
            DeviceCert::for_device(&joiner_p, &joiner_d),
            EpochKey::from_bytes([0x42; 32]),
        )
        .unwrap();
        let mut s42 = Session::new(j42, joiner_d.clone());
        let mut c42 = insert(1, "keep");
        c42.key.0[0] = Value::UInt64(42);
        s42.local(&mut joiner_store.space(42), &make_change(vec![c42]))
            .unwrap();

        let home_m = Member {
            schema: &schema,
            space: 7,
            device: home_d.public(),
        };
        home_m
            .create(
                &mut home_store.space(7),
                home_d.public(),
                DeviceCert::for_device(&owner_p, &home_d),
                EpochKey::from_bytes([0x52; 32]),
            )
            .unwrap();
        let mut home_sess = Session::new(home_m, home_d.clone());
        // Insert 5,500 rows (2 portions of 5,000 + 500) via batched changes.
        for batch in 0..11u64 {
            let steps: Vec<_> = (batch * 500 + 1..=(batch + 1) * 500)
                .map(|id| insert(id, &format!("x{:03}", id % 1000)))
                .collect();
            // Titles have a unique index so use unique 4-byte titles!
            let _ = steps;
        }
        // Use NULL titles so 5,500 rows insert rapidly without unique-title collisions.
        for batch in 0..11u64 {
            let steps: Vec<_> = (batch * 500 + 1..=(batch + 1) * 500)
                .map(|id| crate::change::Step {
                    table: TASKS,
                    key: task_key(id),
                    op: crate::change::Op::Insert,
                    set: vec![(crate::test_tables::VOTES, Value::Int64(id as i64))],
                    add: vec![],
                    expect: vec![],
                })
                .collect();
            home_sess
                .local(&mut home_store.space(7), &make_change(steps))
                .unwrap();
        }

        let inv = create_invitation(
            &mut home_store.space(7),
            7,
            owner_p.public(),
            home_d.public(),
            new_invitation("Big"),
        )
        .unwrap();
        let req = JoinRequest::create(
            &inv,
            &joiner_d,
            DeviceCert::for_device(&joiner_p, &joiner_d),
        )
        .unwrap();
        let admission = redeem_invitation(
            &mut home_sess,
            &mut home_store.space(7),
            &owner_p,
            &req,
            NOW,
        )
        .unwrap();

        // Simulate crash right after the FIRST 5,000-row portion commits!
        let mut crash_hook = |_table: TableNo, portion_idx: usize| -> Result<()> {
            if portion_idx == 0 {
                return Err(Error::Device("simulated crash after portion 0".into()));
            }
            Ok(())
        };
        let err = join_from_donor(
            &home_store,
            &joiner_store,
            &joiner_d,
            &admission.response,
            JoinHooks {
                on_donor_chunk: None,
                on_import_portion: Some(&mut crash_hook),
            },
        );
        assert!(err.is_err());
        assert!(home_store.db().list_cdc_slots().is_empty());
        assert!(joiner_store.space(7).meta().unwrap().is_none());

        // Space 42 on joiner is completely untouched!
        let mut k42 = task_key(1);
        k42.0[0] = Value::UInt64(42);
        assert!(joiner_store.space(42).get(TASKS, &k42).unwrap().is_some());

        // Retrying join now succeeds cleanly across both portions (5,000 + 500)!
        let stats = join_from_donor(
            &home_store,
            &joiner_store,
            &joiner_d,
            &admission.response,
            JoinHooks::default(),
        )
        .unwrap();
        assert_eq!(stats.rows_imported, 5_500);
        assert_eq!(stats.portions_committed, 2);
        assert!(home_store.db().list_cdc_slots().is_empty());
        assert_eq!(
            joiner_store.space(7).meta().unwrap().unwrap().row_lthash,
            home_store.space(7).meta().unwrap().unwrap().row_lthash
        );
        assert!(joiner_store.space(42).get(TASKS, &k42).unwrap().is_some());
    }

    #[test]
    fn removal_rotates_epoch_purges_space_without_touching_others_and_blocks_stubborn_device() {
        let schema = schema();
        let owner_p = PersonSecret::from_seed([1; 32]);
        let ana_p = PersonSecret::from_seed([2; 32]);
        let bob_p = PersonSecret::from_seed([3; 32]);
        let home_d = DeviceSecret::from_seed([11; 32]);
        let ana_d = DeviceSecret::from_seed([12; 32]);
        let bob_d = DeviceSecret::from_seed([13; 32]);

        let d_home = TempDir::new();
        let d_ana = TempDir::new();
        let d_bob = TempDir::new();
        let home_store = open(&d_home);
        let ana_store = open(&d_ana);
        let bob_store = open(&d_bob);

        let members = BTreeMap::from([
            (owner_p.public(), Role::Owner),
            (ana_p.public(), Role::Writer),
            (bob_p.public(), Role::Writer),
        ]);
        let devs = vec![
            DeviceRecord::from_cert(DeviceCert::for_device(&owner_p, &home_d)),
            DeviceRecord::from_cert(DeviceCert::for_device(&ana_p, &ana_d)),
            DeviceRecord::from_cert(DeviceCert::for_device(&bob_p, &bob_d)),
        ];
        let epoch1 = EpochKey::from_bytes([0x61; 32]);

        let home_m = Member {
            schema: &schema,
            space: 7,
            device: home_d.public(),
        };
        let ana_m = Member {
            schema: &schema,
            space: 7,
            device: ana_d.public(),
        };
        let bob_m = Member {
            schema: &schema,
            space: 7,
            device: bob_d.public(),
        };
        for (m, s) in [
            (home_m, &home_store),
            (ana_m, &ana_store),
            (bob_m, &bob_store),
        ] {
            m.create_with_roster(
                &mut s.space(7),
                home_d.public(),
                members.clone(),
                devs.clone(),
                epoch1.clone(),
            )
            .unwrap();
        }

        // Bob also owns another space (space 88) that MUST survive purging space 7!
        let bob_88 = Member {
            schema: &schema,
            space: 88,
            device: bob_d.public(),
        };
        bob_88
            .create(
                &mut bob_store.space(88),
                bob_d.public(),
                DeviceCert::for_device(&bob_p, &bob_d),
                EpochKey::from_bytes([0x88; 32]),
            )
            .unwrap();
        let mut s88 = Session::new(bob_88, bob_d.clone());
        let mut c88 = insert(1, "s88");
        c88.key.0[0] = Value::UInt64(88);
        s88.local(&mut bob_store.space(88), &make_change(vec![c88]))
            .unwrap();

        let mut home_sess = Session::new(home_m, home_d.clone());
        let mut ana_sess = Session::new(ana_m, ana_d.clone());
        let mut bob_sess = Session::new(bob_m, bob_d.clone());

        home_sess
            .local(
                &mut home_store.space(7),
                &make_change(vec![insert(1, "e1")]),
            )
            .unwrap();
        settle_pair(&home_store, &mut home_sess, &ana_store, &mut ana_sess, 7);
        settle_pair(&home_store, &mut home_sess, &bob_store, &mut bob_sess, 7);

        // Owner removes Bob and rotates to epoch 2!
        let removal = remove_member(
            &mut home_sess,
            &mut home_store.space(7),
            &owner_p,
            bob_p.public(),
        )
        .unwrap();
        assert_eq!(removal.new_epoch, 2);
        // Key wraps MUST NOT include Bob!
        assert!(removal.key_wraps.iter().all(|p| p.device != bob_d.public()));
        assert!(removal.key_wraps.iter().any(|p| p.device == ana_d.public()));

        settle_pair(&home_store, &mut home_sess, &ana_store, &mut ana_sess, 7);
        assert_eq!(ana_store.space(7).meta().unwrap().unwrap().epoch, 2);

        // Stubborn Bob ignores removal and tries to send a local change in epoch 1!
        let (_, stubborn_msgs) = bob_sess
            .local(
                &mut bob_store.space(7),
                &make_change(vec![insert(9, "evil")]),
            )
            .unwrap();
        for o in stubborn_msgs {
            if o.to == home_d.public() {
                let replies = home_sess
                    .handle(&mut home_store.space(7), &o.message)
                    .unwrap();
                // Home replies with RemovedNotice and NEVER orders Bob's edit!
                for r in replies {
                    bob_sess
                        .handle(&mut bob_store.space(7), &r.message)
                        .unwrap();
                }
            }
        }
        assert_eq!(home_store.space(7).get(TASKS, &task_key(9)).unwrap(), None);
        assert!(bob_sess.received_removal().is_some());

        // New epoch 2 change on Home syncs to Ana and cannot be decrypted by Bob.
        let (_, e2_msgs) = home_sess
            .local(
                &mut home_store.space(7),
                &make_change(vec![insert(2, "e2")]),
            )
            .unwrap();
        let _ = e2_msgs;
        settle_pair(&home_store, &mut home_sess, &ana_store, &mut ana_sess, 7);
        assert_eq!(
            ana_store.space(7).get(TASKS, &task_key(2)).unwrap(),
            Some(task(2, "e2", 0))
        );
        // Check log entry for insert(2, "e2") is encrypted under epoch 2 and fails open with epoch 1!
        let e2_log = home_store.space(7).log(3, Limit::count(1)).unwrap();
        assert_eq!(e2_log[0].epoch, 2);
        let crate::ordered::OrderSigRecord::Batch(batch) =
            crate::ordered::decode_order_sig(e2_log[0].order_sig.as_deref().unwrap()).unwrap()
        else {
            panic!("expected batch head");
        };
        assert_ne!(batch.space_tag, space_tag(&epoch1, 7));
        assert!(batch.entries[0].envelope.open(7, &epoch1).is_err());

        // Honest removed device purges space 7 cleanly without touching space 88!
        let deleted = purge_removed_space(&bob_store, 7).unwrap();
        assert!(deleted >= 1);
        assert!(bob_store.space(7).meta().unwrap().is_none());
        assert_eq!(bob_store.space(7).get(TASKS, &task_key(1)).unwrap(), None);
        let mut k88 = task_key(1);
        k88.0[0] = Value::UInt64(88);
        assert!(bob_store.space(88).meta().unwrap().is_some());
        assert!(bob_store.space(88).get(TASKS, &k88).unwrap().is_some());
    }

    #[test]
    fn small_tables_become_readable_first_while_writes_stay_locked_until_done() {
        use crate::schema::{Column, ColumnNo, ColumnType, Table};

        let col = |name: &str, ty| Column {
            name: name.into(),
            ty,
            nullable: false,
            indexable: true,
        };
        let big = Table {
            name: "big".into(),
            columns: vec![
                col("space", ColumnType::UInt64),
                col("id", ColumnType::UInt64),
            ],
            key: vec![ColumnNo(0), ColumnNo(1)],
        };
        let small = Table {
            name: "small".into(),
            columns: vec![
                col("space", ColumnType::UInt64),
                col("id", ColumnType::UInt64),
            ],
            key: vec![ColumnNo(0), ColumnNo(1)],
        };
        let two_tables = Schema::new(vec![big, small], vec![]).unwrap();
        let d_home = TempDir::new();
        let d_joiner = TempDir::new();
        let open_two = |dir: &TempDir| {
            let db = Arc::new(
                fdb::Database::open(
                    dir.path(),
                    fdb::DbConfig {
                        sync_on_commit: false,
                        ..fdb::DbConfig::default()
                    },
                )
                .unwrap(),
            );
            FdbStore::open_unsynced(db, two_tables.clone()).unwrap()
        };
        let home_store = open_two(&d_home);
        let joiner_store = open_two(&d_joiner);

        let owner_p = PersonSecret::from_seed([1; 32]);
        let joiner_p = PersonSecret::from_seed([2; 32]);
        let home_d = DeviceSecret::from_seed([11; 32]);
        let joiner_d = DeviceSecret::from_seed([12; 32]);

        let home_m = Member {
            schema: &two_tables,
            space: 7,
            device: home_d.public(),
        };
        home_m
            .create(
                &mut home_store.space(7),
                home_d.public(),
                DeviceCert::for_device(&owner_p, &home_d),
                EpochKey::from_bytes([0x71; 32]),
            )
            .unwrap();
        let mut home_sess = Session::new(home_m, home_d.clone());

        // Populate 5 rows in `small` (TableNo(1)) and 5,200 rows in `big` (TableNo(0)).
        let small_steps: Vec<_> = (1..=5u64)
            .map(|id| crate::change::Step {
                table: TableNo(1),
                key: Key(vec![Value::UInt64(7), Value::UInt64(id)]),
                op: crate::change::Op::Insert,
                set: vec![],
                add: vec![],
                expect: vec![],
            })
            .collect();
        home_sess
            .local(
                &mut home_store.space(7),
                &Change::new(&two_tables, small_steps).unwrap(),
            )
            .unwrap();
        for batch in 0..11u64 {
            let start = batch * 500 + 1;
            let end = (start + 499).min(5_200);
            if start > end {
                break;
            }
            let steps: Vec<_> = (start..=end)
                .map(|id| crate::change::Step {
                    table: TableNo(0),
                    key: Key(vec![Value::UInt64(7), Value::UInt64(id)]),
                    op: crate::change::Op::Insert,
                    set: vec![],
                    add: vec![],
                    expect: vec![],
                })
                .collect();
            home_sess
                .local(
                    &mut home_store.space(7),
                    &Change::new(&two_tables, steps).unwrap(),
                )
                .unwrap();
        }

        let inv = create_invitation(
            &mut home_store.space(7),
            7,
            owner_p.public(),
            home_d.public(),
            new_invitation("Two"),
        )
        .unwrap();
        let req = JoinRequest::create(
            &inv,
            &joiner_d,
            DeviceCert::for_device(&joiner_p, &joiner_d),
        )
        .unwrap();
        let admission = redeem_invitation(
            &mut home_sess,
            &mut home_store.space(7),
            &owner_p,
            &req,
            NOW,
        )
        .unwrap();

        // Observe table import order and verify:
        // (1) `small` (TableNo(1)) finishes FIRST and is readable while `big` is still importing,
        // (2) writing stays locked (meta == None -> local fails) until the last portion finishes!
        let mut order = Vec::new();
        let mut saw_small_readable_and_writes_locked = false;
        let joiner_m = Member {
            schema: &two_tables,
            space: 7,
            device: joiner_d.public(),
        };
        let mut hook = |table: TableNo, _portion: usize| -> Result<()> {
            order.push(table);
            if table == TableNo(1) {
                let row = joiner_store
                    .space(7)
                    .get(TableNo(1), &Key(vec![Value::UInt64(7), Value::UInt64(1)]))?;
                assert!(row.is_some(), "small table must be readable immediately");
                let write_locked = joiner_m.local(
                    &mut joiner_store.space(7),
                    &Change::new(
                        &two_tables,
                        vec![crate::change::Step {
                            table: TableNo(1),
                            key: Key(vec![Value::UInt64(7), Value::UInt64(99)]),
                            op: crate::change::Op::Insert,
                            set: vec![],
                            add: vec![],
                            expect: vec![],
                        }],
                    )
                    .unwrap(),
                );
                assert!(write_locked.is_err(), "writing must stay locked mid-import");
                saw_small_readable_and_writes_locked = true;
            }
            Ok(())
        };
        let stats = join_from_donor(
            &home_store,
            &joiner_store,
            &joiner_d,
            &admission.response,
            JoinHooks {
                on_donor_chunk: None,
                on_import_portion: Some(&mut hook),
            },
        )
        .unwrap();
        assert_eq!(stats.rows_imported, 5_205);
        assert_eq!(order, vec![TableNo(1), TableNo(0), TableNo(0)]);
        assert!(saw_small_readable_and_writes_locked);
        assert!(home_store.db().list_cdc_slots().is_empty());

        // Now writing is unlocked!
        let outcome = joiner_m
            .local(
                &mut joiner_store.space(7),
                &Change::new(
                    &two_tables,
                    vec![crate::change::Step {
                        table: TableNo(1),
                        key: Key(vec![Value::UInt64(7), Value::UInt64(99)]),
                        op: crate::change::Op::Insert,
                        set: vec![],
                        add: vec![],
                        expect: vec![],
                    }],
                )
                .unwrap(),
            )
            .unwrap();
        assert!(matches!(outcome, crate::apply::Outcome::Applied(_)));
    }

    /// A space with one owner, whose device is the home.
    fn found<'a, T: Tx>(
        schema: &'a Schema,
        tx: &mut T,
        owner: &PersonSecret,
        device: &DeviceSecret,
    ) -> Session<'a> {
        let member = Member {
            schema,
            space: 7,
            device: device.public(),
        };
        let cert = DeviceCert::for_device(owner, device);
        let key = EpochKey::generate().unwrap();
        member.create(tx, device.public(), cert, key).unwrap();
        Session::new(member, device.clone())
    }

    #[test]
    fn an_invitation_ends_at_its_second_and_says_nothing_about_it() {
        let schema = schema();
        let owner = PersonSecret::from_seed([1; 32]);
        let home = DeviceSecret::from_seed([11; 32]);
        let dir = TempDir::new();
        let store = open(&dir);
        let mut tx = store.space(7);
        let mut session = found(&schema, &mut tx, &owner, &home);
        let new = new_invitation("Late");
        let end = new.expires;
        let invite = create_invitation(&mut tx, 7, owner.public(), home.public(), new).unwrap();
        assert_eq!(invite.expires, end);
        let request = |person: u8, invite: &Invitation| {
            let person = PersonSecret::from_seed([person; 32]);
            let device = DeviceSecret::generate().unwrap();
            JoinRequest::create(invite, &device, DeviceCert::for_device(&person, &device)).unwrap()
        };
        let before = tx.meta().unwrap();
        // It was never created, or it is too late.
        let mut unknown = invite.clone();
        unknown.secret = InviteSecret::from_bytes([1; 32]);
        let mut late = invite.clone();
        // What the joiner believes about the time does not matter.
        late.expires = u64::MAX;
        let mut refused = vec![];
        for (invite, now) in [(&unknown, NOW), (&invite, end), (&late, u64::MAX)] {
            let request = request(2, invite);
            let outcome = redeem_invitation(&mut session, &mut tx, &owner, &request, now).unwrap();
            refused.push(outcome);
        }
        assert_eq!(tx.meta().unwrap(), before);
        let accepted = request(2, &invite);
        let accepted = redeem_invitation(&mut session, &mut tx, &owner, &accepted, end - 1);
        assert!(accepted.unwrap().response.accepted);
        // Now it is used.
        let request = request(3, &invite);
        let used = redeem_invitation(&mut session, &mut tx, &owner, &request, NOW).unwrap();
        refused.push(used);
        for outcome in &refused {
            assert!(!outcome.response.accepted);
            assert_eq!(outcome, &refused[0]);
        }
    }

    #[test]
    fn an_invitation_that_cannot_be_sent_is_not_created() {
        let schema = schema();
        let owner = PersonSecret::from_seed([1; 32]);
        let home = DeviceSecret::from_seed([11; 32]);
        let mut tx = crate::tx_mem::MemTx::new(&schema);
        found(&schema, &mut tx, &owner, &home);
        let new = new_invitation(&"x".repeat(crate::identity::MAX_SPACE_NAME_BYTES + 1));
        let created = create_invitation(&mut tx, 7, owner.public(), home.public(), new);
        assert!(matches!(created, Err(Error::Device(_))), "{created:?}");
        assert!(tx.invites().unwrap().is_empty());
    }

    /// Numbers of spaces are random, so this is an attack or somebody who joins twice.
    #[test]
    fn a_space_whose_number_exists_already_cannot_be_joined() {
        let schema = schema();
        let (owner, eva) = (
            PersonSecret::from_seed([1; 32]),
            PersonSecret::from_seed([2; 32]),
        );
        let home = DeviceSecret::from_seed([11; 32]);
        let device = DeviceSecret::from_seed([12; 32]);
        let dirs = [TempDir::new(), TempDir::new()];
        let [theirs, mine] = [0, 1].map(|n| open(&dirs[n]));
        let mut session = found(&schema, &mut theirs.space(7), &owner, &home);
        let row = make_change(vec![insert(1, "theirs")]);
        session.local(&mut theirs.space(7), &row).unwrap();
        let mut own = found(&schema, &mut mine.space(7), &eva, &device);
        let row = make_change(vec![insert(1, "mine")]);
        own.local(&mut mine.space(7), &row).unwrap();
        let before = mine.space(7).meta().unwrap();

        let new = new_invitation("Same number");
        let mut tx = theirs.space(7);
        let invite = create_invitation(&mut tx, 7, owner.public(), home.public(), new).unwrap();
        let cert = DeviceCert::for_device(&eva, &device);
        let request = JoinRequest::create(&invite, &device, cert).unwrap();
        let admitted = redeem_invitation(&mut session, &mut tx, &owner, &request, NOW).unwrap();
        assert!(admitted.response.accepted);
        drop(tx);
        let joined = join_from_donor(
            &theirs,
            &mine,
            &device,
            &admitted.response,
            JoinHooks::default(),
        );
        let error = format!("{:?}", joined.unwrap_err());
        assert!(error.contains("already has space 7"), "{error}");
        assert_eq!(mine.space(7).meta().unwrap(), before);
        let row = mine.space(7).get(TASKS, &task_key(1)).unwrap();
        assert_eq!(row, Some(task(1, "mine", 0)));
        check_no_leftovers(&theirs, &mine);
    }

    #[test]
    fn remove_device_revokes_only_target_device_and_join_in_memory_matches_donor() {
        let schema = schema();
        let owner_p = PersonSecret::from_seed([1; 32]);
        let ana_p = PersonSecret::from_seed([2; 32]);
        let home_d = DeviceSecret::from_seed([11; 32]);
        let ana_d1 = DeviceSecret::from_seed([12; 32]);
        let ana_d2 = DeviceSecret::from_seed([13; 32]);

        let mut home_tx = crate::tx_mem::MemTx::new(&schema);
        let mut ana2_tx = crate::tx_mem::MemTx::new(&schema);

        let home_m = Member {
            schema: &schema,
            space: 7,
            device: home_d.public(),
        };
        home_m
            .create_with_roster(
                &mut home_tx,
                home_d.public(),
                BTreeMap::from([
                    (owner_p.public(), Role::Owner),
                    (ana_p.public(), Role::Writer),
                ]),
                vec![
                    DeviceRecord::from_cert(DeviceCert::for_device(&owner_p, &home_d)),
                    DeviceRecord::from_cert(DeviceCert::for_device(&ana_p, &ana_d1)),
                ],
                EpochKey::from_bytes([0x81; 32]),
            )
            .unwrap();
        let mut home_sess = Session::new(home_m, home_d.clone());
        home_sess
            .local(&mut home_tx, &make_change(vec![insert(1, "row1")]))
            .unwrap();

        // Add Ana's second device via invitation & join_in_memory.
        let inv = create_invitation(
            &mut home_tx,
            7,
            owner_p.public(),
            home_d.public(),
            new_invitation("Mem"),
        )
        .unwrap();
        let req =
            JoinRequest::create(&inv, &ana_d2, DeviceCert::for_device(&ana_p, &ana_d2)).unwrap();
        let admission =
            redeem_invitation(&mut home_sess, &mut home_tx, &owner_p, &req, NOW).unwrap();
        assert!(admission.response.accepted);
        join_in_memory(
            &home_tx,
            &mut ana2_tx,
            &schema,
            &ana_d2,
            &admission.response,
        )
        .unwrap();
        assert_eq!(
            ana2_tx.meta().unwrap().unwrap().row_lthash,
            home_tx.meta().unwrap().unwrap().row_lthash
        );

        // Revoke ana_d1 while keeping ana_d2 active!
        let removal = remove_device(
            &mut home_sess,
            &mut home_tx,
            &owner_p,
            ana_p.public(),
            ana_d1.public(),
        )
        .unwrap();
        assert_eq!(removal.new_epoch, 2);
        assert!(
            removal
                .key_wraps
                .iter()
                .all(|p| p.device != ana_d1.public())
        );
        assert!(
            removal
                .key_wraps
                .iter()
                .any(|p| p.device == ana_d2.public())
        );
        assert!(!home_tx.devices().unwrap()[&ana_d1.public()].active);
        assert!(home_tx.devices().unwrap()[&ana_d2.public()].active);
    }

    #[test]
    fn join_succeeds_under_concurrent_writes_on_another_space() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let schema = schema();
        let owner_p = PersonSecret::from_seed([21; 32]);
        let joiner_p = PersonSecret::from_seed([22; 32]);
        let donor_d = DeviceSecret::from_seed([31; 32]);
        let joiner_d = DeviceSecret::from_seed([32; 32]);

        let d_donor = TempDir::new();
        let d_joiner = TempDir::new();
        let donor_store = open(&d_donor);
        let joiner_store = open(&d_joiner);

        let donor_m = Member {
            schema: &schema,
            space: 7,
            device: donor_d.public(),
        };
        donor_m
            .create_with_roster(
                &mut donor_store.space(7),
                donor_d.public(),
                BTreeMap::from([(owner_p.public(), Role::Owner)]),
                vec![DeviceRecord::from_cert(DeviceCert::for_device(
                    &owner_p, &donor_d,
                ))],
                EpochKey::from_bytes([0x61; 32]),
            )
            .unwrap();
        let mut donor_sess = Session::new(donor_m, donor_d.clone());
        let steps: Vec<_> = (1..=200).map(|id| insert(id, &format!("t{id}"))).collect();
        donor_sess
            .local(&mut donor_store.space(7), &make_change(steps))
            .unwrap();

        let inv = create_invitation(
            &mut donor_store.space(7),
            7,
            owner_p.public(),
            donor_d.public(),
            new_invitation("Concurrent"),
        )
        .unwrap();
        let req = JoinRequest::create(
            &inv,
            &joiner_d,
            DeviceCert::for_device(&joiner_p, &joiner_d),
        )
        .unwrap();
        let admission = redeem_invitation(
            &mut donor_sess,
            &mut donor_store.space(7),
            &owner_p,
            &req,
            NOW,
        )
        .unwrap();
        assert!(admission.response.accepted);

        // Create space 99 on joiner and hammer it with concurrent writes while space 7 joins.
        let other_m = Member {
            schema: &schema,
            space: 99,
            device: joiner_d.public(),
        };
        other_m
            .create_with_roster(
                &mut joiner_store.space(99),
                joiner_d.public(),
                BTreeMap::from([(joiner_p.public(), Role::Owner)]),
                vec![DeviceRecord::from_cert(DeviceCert::for_device(
                    &joiner_p, &joiner_d,
                ))],
                EpochKey::from_bytes([0x62; 32]),
            )
            .unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let writer_db = Arc::clone(joiner_store.db());
        let writer_dev = joiner_d.public();
        let writer = std::thread::spawn(move || -> u64 {
            let s = crate::test_tables::schema();
            let store = FdbStore::open_unsynced(writer_db, s.clone()).unwrap();
            let m = Member {
                schema: &s,
                space: 99,
                device: writer_dev,
            };
            let mut n = 0u64;
            while !stop_flag.load(Ordering::Relaxed) {
                n += 1;
                let step = crate::change::Step {
                    table: TASKS,
                    key: crate::value::Key(vec![
                        crate::value::Value::UInt64(99),
                        crate::value::Value::UInt64(n),
                    ]),
                    op: crate::change::Op::Insert,
                    set: vec![(TITLE, text(&format!("other-{n}")))],
                    add: vec![],
                    expect: vec![],
                };
                let ch = Change::new(&s, vec![step]).unwrap();
                let _ = m.local(&mut store.space(99), &ch);
                std::thread::sleep(Duration::from_millis(1));
            }
            n
        });

        // Somebody else also reads all the time. This holds one snapshot until the end.
        let reading = joiner_store.space(99);
        let seen = |id| {
            let key = Key(vec![Value::UInt64(99), Value::UInt64(id)]);
            reading.get(TASKS, &key).unwrap()
        };
        let before: Vec<_> = (1..=1_000).map(seen).collect();
        let stats = join_from_donor(
            &donor_store,
            &joiner_store,
            &joiner_d,
            &admission.response,
            JoinHooks::default(),
        )
        .unwrap();
        stop.store(true, Ordering::Relaxed);
        let other_writes = writer.join().unwrap();
        assert!((1..=1_000).map(seen).eq(before.iter().cloned()));
        assert!(other_writes > before.iter().flatten().count() as u64);
        drop(reading);

        assert!(other_writes > 0);
        assert_eq!(stats.rows_imported, 200);
        check_no_leftovers(&donor_store, &joiner_store);
        assert_eq!(
            joiner_store.space(7).meta().unwrap().unwrap().row_lthash,
            donor_store.space(7).meta().unwrap().unwrap().row_lthash
        );
    }
}
