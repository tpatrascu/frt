//! Phase A exit checks for `frt-box`:
//! - 100,000 random runs with up to 20 devices verifying retention, eviction, protected streams,
//!   isolation, exact byte counts, and `DiskOp` crash-recovery equivalence. The devices remember
//!   what they have really saved, and nothing may go before everybody who needs it has it.
//! - Dedicated checks for 1,000-device lists, 1 GB quota eviction, multi-epoch `replaces` chains,
//!   account isolation, and Phase A planted mistakes.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use frt_box::account::{
    AccountLimits, AccountOrigin, AccountRecord, AccountSecret, ConnectionSecret,
    DEFAULT_MAX_KEYS_PER_SPACE, DEFAULT_SPACE_BYTES, RegistrationPolicy, SpaceList,
};
use frt_box::feed::{Batch, Feed, NewsItem, Told};
use frt_box::message::{
    DoneOutcome, DoneRequest, GetOutcome, GetRequest, HelloOutcome, HelloRequest, ListOutcome,
    ListRequest, PutOutcome, PutRequest, RegisterOutcome, StreamRange,
};
use frt_box::shelf::{DiskOp, DoneRecord, NewsNotice, PieceRecord, Shelf, SpaceRecord};
use frt_box::{
    AccountKey, ConnectionKey, HOUR_MS, MAX_MESSAGE_BYTES, MAX_RETENTION_MS,
    MAX_VARIANTS_PER_NUMBER, SpaceTag, StreamId, StreamKind, StreamRef,
};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }

    fn range(&mut self, lo: u64, hi_inclusive: u64) -> u64 {
        lo + (self.next() % (hi_inclusive - lo + 1))
    }

    fn chance(&mut self, num: u64, den: u64) -> bool {
        (self.next() % den) < num
    }
}

type DiskPieceKey = (SpaceTag, StreamRef, u64, ConnectionKey);

/// Simple disk mirror rebuilt purely from `DiskOp`s emitted by `Shelf`.
#[derive(Default, Clone)]
struct DiskMirror {
    accounts: BTreeMap<AccountKey, AccountRecord>,
    spaces: BTreeMap<SpaceTag, SpaceRecord>,
    pieces: BTreeMap<DiskPieceKey, PieceRecord>,
    done: BTreeMap<(SpaceTag, ConnectionKey), u64>,
}

impl DiskMirror {
    fn apply(&mut self, ops: &[DiskOp]) {
        for op in ops {
            match op {
                DiskOp::PutAccount(rec) => {
                    self.accounts.insert(rec.key, rec.clone());
                }
                DiskOp::DeleteAccount(key) => {
                    assert!(self.accounts.remove(key).is_some(), "missing account");
                }
                DiskOp::PutSpace(rec) => {
                    self.spaces.insert(rec.tag, rec.clone());
                }
                DiskOp::DeleteSpace(tag) => {
                    assert!(self.spaces.remove(tag).is_some(), "missing space");
                }
                DiskOp::PutPiece(rec) => {
                    let key = (rec.tag, rec.stream, rec.number, rec.sender);
                    assert!(
                        self.pieces.insert(key, rec.clone()).is_none(),
                        "duplicate PutPiece for {key:?}"
                    );
                }
                DiskOp::PutDone(rec) => {
                    self.done.insert((rec.tag, rec.device), rec.position);
                }
                DiskOp::DeleteDone { tag, device } => {
                    assert!(self.done.remove(&(*tag, *device)).is_some(), "missing done");
                }
                DiskOp::DeletePiece {
                    tag,
                    stream,
                    number,
                    sender,
                } => {
                    let key = (*tag, *stream, *number, *sender);
                    assert!(
                        self.pieces.remove(&key).is_some(),
                        "DeletePiece for missing piece {key:?}"
                    );
                }
            }
        }
    }

    /// Whether all devices that need this piece have confirmed it, without asking `except`.
    fn confirmed_without(&self, piece: &PieceRecord, except: ConnectionKey) -> bool {
        let done = |device: ConnectionKey| {
            let confirmed = self.done.get(&(piece.tag, device)).copied().unwrap_or(0);
            device == except || confirmed >= piece.position
        };
        match piece.stream.kind {
            StreamKind::ForDevice(target) => done(target),
            StreamKind::Numbered | StreamKind::Latest => {
                self.spaces[&piece.tag].keys.iter().all(|&k| done(k))
            }
        }
    }

    /// The newest position that is still known from the disk.
    fn newest(&self, tag: SpaceTag) -> u64 {
        let pieces = self.pieces.values().filter(|p| p.tag == tag);
        let done = self.done.iter().filter(|((t, _), _)| *t == tag);
        pieces
            .map(|p| p.position)
            .chain(done.map(|(_, &position)| position))
            .max()
            .unwrap_or(0)
    }

    fn total_bytes(&self) -> u64 {
        self.pieces.values().map(|p| p.bytes.len() as u64).sum()
    }

    fn rebuild(&self, policy: RegistrationPolicy) -> Shelf {
        Shelf::from_records(
            policy,
            self.accounts.values().cloned().collect(),
            self.spaces.values().cloned().collect(),
            self.pieces.values().cloned().collect(),
            self.done
                .iter()
                .map(|(&(tag, device), &position)| DoneRecord {
                    tag,
                    device,
                    position,
                })
                .collect(),
        )
        .expect("Shelf::from_records must succeed for DiskOp mirror")
    }
}

/// The devices of a run. What one of them has saved outlives its connection.
#[derive(Default)]
struct Devices {
    connections: BTreeMap<ConnectionKey, Conn>,
    saved: BTreeSet<(ConnectionKey, DiskPieceKey, Vec<u8>)>,
    /// Confirms what it does not have.
    careless: Option<ConnectionKey>,
}

struct Conn {
    feed: Feed,
    /// An answer to `List` that is still on the way.
    answer: Option<(SpaceTag, u64, u64, Vec<StreamRange>)>,
    /// Up to where the device has saved everything, by tag.
    has: BTreeMap<SpaceTag, u64>,
}

impl Devices {
    fn save(
        &mut self,
        device: ConnectionKey,
        tag: SpaceTag,
        stream: StreamRef,
        number: u64,
        bytes: Vec<u8>,
    ) {
        // Who sent it does not matter, and the device does not learn it.
        let key = (tag, stream, number, ConnectionKey([0; 32]));
        self.saved.insert((device, key, bytes));
    }

    fn tell(&mut self, notice: &NewsNotice) {
        for device in &notice.recipients {
            if let Some(conn) = self.connections.get_mut(device) {
                conn.feed.push(&notice.item);
            }
        }
    }

    fn disconnect(&mut self, devices: &[ConnectionKey]) {
        for device in devices {
            self.connections.remove(device);
        }
    }

    /// No piece may go because of confirmations before everybody who needs it has saved it.
    fn check_everybody_has(&self, seed: u64, after: &DiskMirror, piece: &PieceRecord) {
        let Some(space) = after.spaces.get(&piece.tag) else {
            return;
        };
        for &device in &space.keys {
            if piece.stream.kind.recipient().is_some_and(|t| t != device)
                || self.careless == Some(device)
            {
                continue;
            }
            let key = (
                piece.tag,
                piece.stream,
                piece.number,
                ConnectionKey([0; 32]),
            );
            assert!(
                self.saved.contains(&(device, key, piece.bytes.clone())),
                "seed {seed}: {piece:?} is gone, and {device:?} does not have it"
            );
        }
    }
}

struct KeyPool {
    accounts: Vec<AccountSecret>,
    devices: Vec<ConnectionKey>,
}

impl KeyPool {
    fn new() -> Self {
        let accounts = (1u8..=3)
            .map(|i| AccountSecret::from_seed([i; 32]))
            .collect();
        let devices = (1u8..=24)
            .map(|i| {
                let mut seed = [0u8; 32];
                seed[0] = i;
                seed[31] = i.wrapping_mul(37);
                ConnectionSecret::from_seed(seed).public()
            })
            .collect();
        Self { accounts, devices }
    }
}

fn test_addr(i: u8) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, i)), 4433)
}

fn make_tag(seed: u64, counter: u64) -> SpaceTag {
    let mut bytes = [0u8; 32];
    bytes[..8].copy_from_slice(&seed.to_le_bytes());
    bytes[8..16].copy_from_slice(&counter.to_le_bytes());
    bytes[16..24].copy_from_slice(&(seed ^ counter.rotate_left(17)).to_le_bytes());
    SpaceTag(bytes)
}

/// Check that every piece deleted during a `Put` had a strictly legal cause:
/// expiry, ancestor transition, same-sender Latest replacement, or oldest-first
/// Numbered eviction within the same account (NEVER protected eviction, NEVER cross-account!).
#[allow(clippy::too_many_arguments)]
fn verify_put_deletions(
    seed: u64,
    devices: &Devices,
    before: &DiskMirror,
    after: &DiskMirror,
    caller: ConnectionKey,
    req: &PutRequest,
    now_ms: u64,
) {
    let req_space = &before.spaces[&req.tag];
    let req_account = req_space.account;

    // Surviving numbered pieces in the same account (used to verify strict oldest-first eviction).
    let min_surviving_acct_numbered = after
        .pieces
        .values()
        .filter(|p| {
            p.stream.kind == StreamKind::Numbered
                && after.spaces[&p.tag].account == req_account
                && before
                    .pieces
                    .contains_key(&(p.tag, p.stream, p.number, p.sender))
        })
        .map(|p| (p.stored_at_ms, p.insert_seq))
        .min();

    let min_surviving_space_numbered = after
        .pieces
        .values()
        .filter(|p| {
            p.stream.kind == StreamKind::Numbered
                && after.spaces[&p.tag].space_id == req_space.space_id
                && before
                    .pieces
                    .contains_key(&(p.tag, p.stream, p.number, p.sender))
        })
        .map(|p| (p.stored_at_ms, p.insert_seq))
        .min();

    for (key, old_piece) in &before.pieces {
        if after.pieces.contains_key(key) {
            continue;
        }
        let old_space = &before.spaces[&old_piece.tag];

        // 1. 30-day piece expiry or superseded tag expiry.
        if now_ms >= old_piece.stored_at_ms.saturating_add(MAX_RETENTION_MS) {
            continue;
        }
        if old_space.expires_at_ms.is_some_and(|exp| now_ms >= exp) {
            continue;
        }

        // 2. Caller transitioned off an ancestor superseded tag of the same space.
        if old_space.space_id == req_space.space_id
            && old_space.replaced_by.is_some()
            && old_space.keys.contains(&caller)
            && old_piece.tag != req.tag
        {
            if old_piece.stream.kind == StreamKind::ForDevice(caller) {
                continue;
            }
            if before.confirmed_without(old_piece, caller) {
                devices.check_everybody_has(seed, after, old_piece);
                continue;
            }
        }

        // 3. Same-sender `Latest` replacement with a strictly higher number.
        if old_piece.tag == req.tag
            && old_piece.stream == req.stream
            && old_piece.stream.kind == StreamKind::Latest
            && old_piece.sender == caller
            && req.number > old_piece.number
        {
            continue;
        }

        // 4. Quota eviction: MUST be Numbered, MUST be in the same account, and MUST be older
        //    than surviving numbered pieces in its scope!
        assert_eq!(
            old_piece.stream.kind,
            StreamKind::Numbered,
            "seed {seed}: protected piece {key:?} deleted unexpectedly during Put!"
        );
        assert_eq!(
            old_space.account, req_account,
            "seed {seed}: cross-account eviction of {key:?}!"
        );
        let evicted_ord = (old_piece.stored_at_ms, old_piece.insert_seq);
        if old_space.space_id == req_space.space_id {
            if let Some(min_surv) = min_surviving_space_numbered {
                assert!(
                    evicted_ord < min_surv,
                    "seed {seed}: non-oldest space piece evicted ({evicted_ord:?} >= {min_surv:?})"
                );
            }
        } else if let Some(min_surv) = min_surviving_acct_numbered {
            assert!(
                evicted_ord < min_surv,
                "seed {seed}: non-oldest account piece evicted ({evicted_ord:?} >= {min_surv:?})"
            );
        }
    }
}

/// Check that every piece deleted during `Done` had a strictly legal cause.
fn verify_done_deletions(
    seed: u64,
    devices: &Devices,
    before: &DiskMirror,
    after: &DiskMirror,
    caller: ConnectionKey,
    req: &DoneRequest,
    now_ms: u64,
) {
    let req_space = before.spaces.get(&req.tag);
    for (key, old_piece) in &before.pieces {
        if after.pieces.contains_key(key) {
            continue;
        }
        let old_space = &before.spaces[&old_piece.tag];
        if now_ms >= old_piece.stored_at_ms.saturating_add(MAX_RETENTION_MS)
            || old_space.expires_at_ms.is_some_and(|exp| now_ms >= exp)
        {
            continue;
        }
        if let Some(rs) = req_space
            && old_space.space_id == rs.space_id
            && old_space.replaced_by.is_some()
            && old_space.keys.contains(&caller)
            && old_piece.tag != req.tag
        {
            if old_piece.stream.kind == StreamKind::ForDevice(caller) {
                continue;
            }
            if before.confirmed_without(old_piece, caller) {
                devices.check_everybody_has(seed, after, old_piece);
                continue;
            }
        }
        assert_eq!(
            old_piece.tag, req.tag,
            "seed {seed}: Done deleted wrong tag"
        );
        assert!(
            old_piece.position <= req.position,
            "seed {seed}: Done deleted position {} > {}",
            old_piece.position,
            req.position
        );
        if let Some(target) = old_piece.stream.kind.recipient() {
            assert_eq!(caller, target, "seed {seed}: deleted for another device");
        }
        assert!(
            before.confirmed_without(old_piece, caller),
            "seed {seed}: Done deleted a piece before everybody confirmed it"
        );
        devices.check_everybody_has(seed, after, old_piece);
    }
}

/// Check that every piece deleted during `Hello`/`List`/`Get`/`Expire` was due to expiry or
/// ancestor transition only.
fn verify_read_deletions(
    seed: u64,
    devices: &Devices,
    before: &DiskMirror,
    after: &DiskMirror,
    caller: ConnectionKey,
    req_tag: SpaceTag,
    now_ms: u64,
) {
    let req_space = before.spaces.get(&req_tag);
    for (key, old_piece) in &before.pieces {
        if after.pieces.contains_key(key) {
            continue;
        }
        let old_space = &before.spaces[&old_piece.tag];
        if now_ms >= old_piece.stored_at_ms.saturating_add(MAX_RETENTION_MS)
            || old_space.expires_at_ms.is_some_and(|exp| now_ms >= exp)
        {
            continue;
        }
        let legal_transition = req_space.is_some_and(|rs| {
            old_space.space_id == rs.space_id
                && old_space.replaced_by.is_some()
                && old_space.keys.contains(&caller)
                && old_piece.tag != req_tag
                && (old_piece.stream.kind == StreamKind::ForDevice(caller)
                    || before.confirmed_without(old_piece, caller))
        });
        assert!(
            legal_transition,
            "seed {seed}: read call deleted piece {key:?} without expiry or transition"
        );
        devices.check_everybody_has(seed, after, old_piece);
    }
}

fn check_mirror_sync(seed: u64, shelf: &Shelf, mirror: &DiskMirror) {
    shelf.assert_invariants();
    assert_eq!(
        shelf.total_bytes_used(),
        mirror.total_bytes(),
        "seed {seed}: shelf byte count disagrees with DiskOp mirror"
    );
    assert_eq!(
        shelf.total_pieces(),
        mirror.pieces.len(),
        "seed {seed}: shelf piece count disagrees with DiskOp mirror"
    );
}

fn run_one_seed(seed: u64, pool: &KeyPool) {
    let mut rng = Rng(seed ^ 0x55aa_55aa_1234_5678);
    let policy = RegistrationPolicy {
        open_registration: rng.chance(1, 2),
        open_limits: AccountLimits {
            max_bytes: rng.range(120, 600),
            max_space_bytes: rng.range(80, 400),
            max_spaces: 3,
            max_keys_per_space: 20,
            max_streams_per_space: 32,
            max_pieces_per_device_hour: rng.range(3, 60) as u32,
            max_bytes_per_device_hour: rng.range(200, 4_000),
        },
        max_open_accounts: 2,
        max_signups_per_ip_hour: 2,
    };
    let mut shelf = Shelf::new(policy);
    let mut mirror = DiskMirror::default();
    let mut now_ms = rng.range(0, 10_000);

    // Half of the runs are calm: a few devices that mostly get to confirm what they have, before it
    // expires or has to make room.
    let calm = rng.chance(1, 2);

    // 2 accounts so cross-account isolation is exercised in every run.
    let acct_count = 2usize;
    let mut acct_limits = Vec::with_capacity(acct_count);
    for account in pool.accounts.iter().take(acct_count) {
        let space_bytes = rng.range(80, 360) * if calm { 20 } else { 1 };
        let acct_bytes = rng.range(space_bytes, space_bytes * 2 + 120);
        let limits = AccountLimits {
            max_bytes: acct_bytes,
            max_space_bytes: space_bytes,
            max_spaces: 3,
            max_keys_per_space: 20,
            max_streams_per_space: 32,
            max_pieces_per_device_hour: rng.range(4, 100) as u32,
            max_bytes_per_device_hour: rng.range(160, 8_000),
        };
        let ops = shelf
            .add_account(account.public(), None, limits, now_ms)
            .unwrap();
        mirror.apply(&ops);
        acct_limits.push(limits);
    }

    // Up to 20 devices used in spaces, plus 4 dedicated outsider devices (`devices[20..24]`).
    let num_devices = rng.range(2, if calm { 4 } else { 20 }) as usize;
    let mut tag_counter = 1u64;
    let mut active_heads: Vec<(usize, SpaceTag, u64, Vec<ConnectionKey>)> = Vec::new();
    let mut all_known_tags: Vec<SpaceTag> = Vec::new();
    let mut old_lists: Vec<SpaceList> = Vec::new();

    // Register 1 initial space per account.
    for a in 0..acct_count {
        let count = rng.range(2, num_devices as u64) as usize;
        let mut keys = Vec::new();
        while keys.len() < count {
            let k = pool.devices[rng.below(num_devices)];
            if !keys.contains(&k) {
                keys.push(k);
            }
        }
        let tag = make_tag(seed, tag_counter);
        tag_counter += 1;
        let list = SpaceList::sign(&pool.accounts[a], tag, 1, keys.clone(), None).unwrap();
        let res = shelf.register(list.clone(), now_ms);
        assert_eq!(res.outcome, RegisterOutcome::Ok);
        mirror.apply(&res.disk_ops);
        active_heads.push((a, tag, 1, list.keys.clone()));
        all_known_tags.push(tag);
        old_lists.push(list);
    }

    let mut devices = Devices {
        careless: rng
            .chance(1, 4)
            .then(|| pool.devices[rng.below(num_devices)]),
        ..Devices::default()
    };
    // A backup of the server, which may come back later.
    let mut backup = (mirror.clone(), active_heads.clone(), all_known_tags.clone());
    let mut backup_lists = (old_lists.clone(), acct_limits.clone());

    let steps = if calm {
        rng.range(100, 200)
    } else {
        rng.range(40, 80)
    };
    for _ in 0..steps {
        // Advance time: small ticks, hourly ticks, or occasional 15..31 day jumps.
        let jump = if calm && !rng.chance(1, 20) {
            0
        } else {
            rng.below(10)
        };
        now_ms = now_ms.saturating_add(match jump {
            0..=5 => rng.range(0, 60_000),
            6..=7 => rng.range(HOUR_MS / 2, HOUR_MS * 2),
            8 => rng.range(MAX_RETENTION_MS / 2, MAX_RETENTION_MS - 1),
            _ => rng.range(MAX_RETENTION_MS, MAX_RETENTION_MS + HOUR_MS),
        });

        match rng.below(26) {
            // A device does one of the things that it does while it is connected.
            12..=24 => {
                device_step(
                    seed,
                    &mut rng,
                    &mut shelf,
                    &mut mirror,
                    &mut devices,
                    &pool.devices[..num_devices],
                    &all_known_tags,
                    now_ms,
                );
            }
            // The server starts again, makes a backup, or is set back to it.
            25 => {
                match rng.below(4) {
                    0 => {
                        backup = (mirror.clone(), active_heads.clone(), all_known_tags.clone());
                        backup_lists = (old_lists.clone(), acct_limits.clone());
                        continue;
                    }
                    1 => {
                        (mirror, active_heads, all_known_tags) = backup.clone();
                        (old_lists, acct_limits) = backup_lists.clone();
                    }
                    _ => {}
                }
                shelf = mirror.rebuild(policy);
                devices.connections.clear();
                check_mirror_sync(seed, &shelf, &mirror);
            }
            // Put a piece (Numbered, Latest, or ForDevice).
            0..=4 if !active_heads.is_empty() => {
                let idx = rng.below(active_heads.len());
                let (_, head_tag, _, ref keys) = active_heads[idx];
                let tag = if rng.chance(1, 5) && !all_known_tags.is_empty() {
                    all_known_tags[rng.below(all_known_tags.len())]
                } else {
                    head_tag
                };
                let caller = if rng.chance(4, 5) {
                    keys[rng.below(keys.len())]
                } else {
                    pool.devices[rng.below(pool.devices.len())]
                };
                let stream_slot = rng.below(if calm { 1 } else { 4 }) as u8;
                let stream = match rng.below(5) {
                    0..=2 => StreamRef::numbered(StreamId::derive(tag, "num", &[stream_slot])),
                    3 => StreamRef::latest(StreamId::derive(tag, "lat", &[stream_slot])),
                    _ => {
                        let target = if rng.chance(4, 5) {
                            keys[rng.below(keys.len())]
                        } else {
                            pool.devices[20 + rng.below(4)]
                        };
                        StreamRef::for_device(StreamId::derive(tag, "dev", &[stream_slot]), target)
                    }
                };
                let number = rng.range(1, if calm { 4 } else { 12 });
                let len = rng.range(4, 140) as usize;
                let mut bytes = vec![0u8; len];
                bytes[0] = (seed ^ number) as u8;
                bytes[len - 1] = rng.next() as u8;
                let req = PutRequest {
                    tag,
                    stream,
                    number,
                    bytes,
                };
                let before = mirror.clone();
                // A device uploads only what it has saved.
                devices.save(caller, tag, stream, number, req.bytes.clone());
                let res = shelf.put(caller, req.clone(), now_ms);
                mirror.apply(&res.disk_ops);
                check_mirror_sync(seed, &shelf, &mirror);
                devices.disconnect(&res.disconnected_keys);
                if let Some(notice) = &res.notify {
                    devices.tell(notice);
                }

                let was_authorized = before.spaces.get(&tag).is_some_and(|s| {
                    !s.retired
                        && s.keys.contains(&caller)
                        && !s.expires_at_ms.is_some_and(|e| now_ms >= e)
                });
                if !was_authorized {
                    assert_eq!(res.outcome, PutOutcome::Unknown);
                    verify_read_deletions(seed, &devices, &before, &mirror, caller, tag, now_ms);
                } else {
                    assert_ne!(res.outcome, PutOutcome::Unknown);
                    if res.outcome == PutOutcome::Ok {
                        verify_put_deletions(
                            seed, &devices, &before, &mirror, caller, &req, now_ms,
                        );
                    } else {
                        // A refused/full/rate-limited/too-large Put must never evict any piece!
                        verify_read_deletions(
                            seed, &devices, &before, &mirror, caller, tag, now_ms,
                        );
                    }
                }
            }
            // A confirmation from a device that has not saved anything, or is not on the list.
            5..=6 if !all_known_tags.is_empty() => {
                let tag = all_known_tags[rng.below(all_known_tags.len())];
                let caller = match devices.careless {
                    Some(device) if rng.chance(3, 4) => device,
                    _ => pool.devices[20 + rng.below(4)],
                };
                let req = DoneRequest {
                    tag,
                    position: rng.range(1, 12),
                };
                let newest = mirror.newest(tag);
                let before = mirror.clone();
                let res = shelf.done(caller, req, now_ms);
                mirror.apply(&res.disk_ops);
                check_mirror_sync(seed, &shelf, &mirror);

                let was_authorized = before.spaces.get(&tag).is_some_and(|s| {
                    !s.retired
                        && s.keys.contains(&caller)
                        && !s.expires_at_ms.is_some_and(|e| now_ms >= e)
                });
                if !was_authorized {
                    assert_eq!(res.outcome, DoneOutcome::Unknown);
                } else {
                    if req.position <= newest {
                        assert_eq!(res.outcome, DoneOutcome::Ok);
                    }
                    verify_done_deletions(seed, &devices, &before, &mirror, caller, &req, now_ms);
                }
            }
            // List and Get verification against mirror.
            7..=8 if !all_known_tags.is_empty() => {
                let tag = all_known_tags[rng.below(all_known_tags.len())];
                let caller = if let Some(s) = mirror.spaces.get(&tag)
                    && !s.keys.is_empty()
                    && rng.chance(3, 4)
                {
                    s.keys[rng.below(s.keys.len())]
                } else {
                    pool.devices[rng.below(pool.devices.len())]
                };
                let before = mirror.clone();
                let list_res = shelf.list(caller, ListRequest { tag, have: vec![] }, now_ms);
                mirror.apply(&list_res.disk_ops);
                check_mirror_sync(seed, &shelf, &mirror);
                verify_read_deletions(seed, &devices, &before, &mirror, caller, tag, now_ms);

                let auth_now = mirror
                    .spaces
                    .get(&tag)
                    .is_some_and(|s| !s.retired && s.keys.contains(&caller));
                match list_res.outcome {
                    ListOutcome::Unknown => assert!(!auth_now),
                    ListOutcome::Streams {
                        position,
                        streams: ranges,
                    } => {
                        assert!(auth_now);
                        assert!(position >= mirror.newest(tag));
                        // Compare returned ranges directly against mirror's pieces on `tag`.
                        let mut expected: BTreeMap<StreamRef, (u64, u64)> = BTreeMap::new();
                        for p in mirror.pieces.values().filter(|p| p.tag == tag) {
                            if let StreamKind::ForDevice(target) = p.stream.kind
                                && target != caller
                            {
                                continue;
                            }
                            expected
                                .entry(p.stream)
                                .and_modify(|(f, l)| {
                                    *f = (*f).min(p.number);
                                    *l = (*l).max(p.number);
                                })
                                .or_insert((p.number, p.number));
                        }
                        let expected_vec: Vec<StreamRange> = expected
                            .into_iter()
                            .map(|(stream, (first, last))| StreamRange {
                                stream,
                                first,
                                last,
                            })
                            .collect();
                        assert_eq!(ranges, expected_vec, "seed {seed}: List mismatch");

                        // Fetch first range with Get and verify exact bytes match mirror.
                        if let Some(first_range) = ranges.first() {
                            let before_get = mirror.clone();
                            let get_res = shelf.get(
                                caller,
                                GetRequest {
                                    tag,
                                    stream: first_range.stream,
                                    from: first_range.first,
                                    max_bytes: 65_536,
                                },
                                now_ms,
                            );
                            mirror.apply(&get_res.disk_ops);
                            check_mirror_sync(seed, &shelf, &mirror);
                            verify_read_deletions(
                                seed,
                                &devices,
                                &before_get,
                                &mirror,
                                caller,
                                tag,
                                now_ms,
                            );
                            let GetOutcome::Pieces(got) = get_res.outcome else {
                                panic!("seed {seed}: authorized Get returned Unknown");
                            };
                            assert!(!got.is_empty());
                            assert_eq!(got[0].number, first_range.first);
                        }
                    }
                }
            }
            // Register: update keys, epoch rotation (`replaces`), or hostile replay.
            9 => {
                if !old_lists.is_empty() && rng.chance(1, 4) {
                    // Replay an older list -> MUST be refused!
                    let replay = old_lists[rng.below(old_lists.len())].clone();
                    let res = shelf.register(replay, now_ms);
                    assert_eq!(res.outcome, RegisterOutcome::Refused);
                    mirror.apply(&res.disk_ops);
                    check_mirror_sync(seed, &shelf, &mirror);
                } else if !active_heads.is_empty() {
                    let idx = rng.below(active_heads.len());
                    let (a, old_tag, old_num, _) = active_heads[idx].clone();
                    let new_num = old_num + 1;
                    let count = rng.range(1, num_devices as u64) as usize;
                    let mut keys = Vec::new();
                    while keys.len() < count {
                        let k = pool.devices[rng.below(num_devices)];
                        if !keys.contains(&k) {
                            keys.push(k);
                        }
                    }
                    let do_replace = rng.chance(1, 2);
                    let new_tag = if do_replace {
                        let t = make_tag(seed, tag_counter);
                        tag_counter += 1;
                        t
                    } else {
                        old_tag
                    };
                    let replaces = if do_replace { Some(old_tag) } else { None };
                    let list = SpaceList::sign(&pool.accounts[a], new_tag, new_num, keys, replaces)
                        .unwrap();
                    let before = mirror.clone();
                    let res = shelf.register(list.clone(), now_ms);
                    mirror.apply(&res.disk_ops);
                    check_mirror_sync(seed, &shelf, &mirror);
                    devices.disconnect(&res.disconnected_keys);
                    for (key, piece) in &before.pieces {
                        let expired = now_ms >= piece.stored_at_ms.saturating_add(MAX_RETENTION_MS)
                            || before.spaces[&piece.tag]
                                .expires_at_ms
                                .is_some_and(|e| now_ms >= e);
                        if !expired && !mirror.pieces.contains_key(key) {
                            devices.check_everybody_has(seed, &mirror, piece);
                        }
                    }
                    if res.outcome == RegisterOutcome::Ok {
                        active_heads[idx] = (a, new_tag, new_num, list.keys.clone());
                        if do_replace {
                            all_known_tags.push(new_tag);
                        }
                        old_lists.push(list);
                    }
                }
            }
            // Adjust account limits mid-run (verifying protected streams never evicted).
            10 => {
                let a = rng.below(acct_count);
                let mut lim = acct_limits[a];
                lim.max_space_bytes = rng.range(60, 400);
                lim.max_bytes = rng.range(lim.max_space_bytes, lim.max_space_bytes * 2 + 100);
                let before = mirror.clone();
                let res = shelf
                    .set_account_limits(pool.accounts[a].public(), lim, now_ms)
                    .unwrap();
                mirror.apply(&res.disk_ops);
                acct_limits[a] = lim;
                check_mirror_sync(seed, &shelf, &mirror);
                for (key, old_piece) in &before.pieces {
                    if mirror.pieces.contains_key(key) {
                        continue;
                    }
                    let old_space = &before.spaces[&old_piece.tag];
                    if now_ms >= old_piece.stored_at_ms.saturating_add(MAX_RETENTION_MS)
                        || old_space.expires_at_ms.is_some_and(|e| now_ms >= e)
                    {
                        continue;
                    }
                    assert_eq!(old_piece.stream.kind, StreamKind::Numbered);
                    assert_eq!(old_space.account, pool.accounts[a].public());
                }
            }
            // Probe isolation: outsiders & removed devices MUST get Unknown on every call,
            // plus occasional CreateAccount / empty-list delete checks.
            _ => {
                if rng.chance(1, 5) {
                    let ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, rng.range(1, 4) as u8));
                    let req = frt_box::CreateAccountRequest {
                        account_key: pool.accounts[2].public(),
                        contact: Some("open@example.com".into()),
                    };
                    let res = shelf.create_account(req, ip, now_ms);
                    mirror.apply(&res.disk_ops);
                    if !policy.open_registration {
                        assert_eq!(res.outcome, frt_box::CreateAccountOutcome::Refused);
                    }
                }
                let outsider = pool.devices[20 + rng.below(4)];
                for &tag in &all_known_tags {
                    let h = shelf.hello(outsider, HelloRequest { tag }, test_addr(99), now_ms);
                    assert_eq!(h.outcome, HelloOutcome::Unknown);
                    mirror.apply(&h.disk_ops);
                    let l = shelf.list(outsider, ListRequest { tag, have: vec![] }, now_ms);
                    assert_eq!(l.outcome, ListOutcome::Unknown);
                    mirror.apply(&l.disk_ops);
                    let g = shelf.get(
                        outsider,
                        GetRequest {
                            tag,
                            stream: StreamRef::numbered(StreamId([0; 32])),
                            from: 1,
                            max_bytes: 1024,
                        },
                        now_ms,
                    );
                    assert_eq!(g.outcome, GetOutcome::Unknown);
                    mirror.apply(&g.disk_ops);
                    let d = shelf.done(outsider, DoneRequest { tag, position: 1 }, now_ms);
                    assert_eq!(d.outcome, DoneOutcome::Unknown);
                    mirror.apply(&d.disk_ops);
                }
                check_mirror_sync(seed, &shelf, &mirror);
            }
        }
    }

    // End-of-run checks:
    // 1. Reconstruct from DiskOp mirror and assert identical state.
    let rebuilt = mirror.rebuild(policy);
    rebuilt.assert_invariants();
    assert_eq!(rebuilt.total_bytes_used(), shelf.total_bytes_used());
    assert_eq!(rebuilt.total_pieces(), shelf.total_pieces());
    assert_eq!(rebuilt.all_registered_keys(), shelf.all_registered_keys());
    assert_eq!(rebuilt.oldest_piece_ms(), shelf.oldest_piece_ms());
    assert_eq!(rebuilt.total_active_spaces(), shelf.total_active_spaces());

    // The last step may have moved the clock without calling the shelf.
    mirror.apply(&shelf.expire(now_ms).disk_ops);

    // 2. Verify another member of the same space can NEVER read or delete a ForDevice(target) piece.
    let for_dev_pieces: Vec<PieceRecord> = mirror
        .pieces
        .values()
        .filter(|p| matches!(p.stream.kind, StreamKind::ForDevice(_)))
        .cloned()
        .collect();
    for p in for_dev_pieces {
        let StreamKind::ForDevice(target) = p.stream.kind else {
            unreachable!()
        };
        // An earlier round may have confirmed this one as its target.
        if !mirror
            .pieces
            .contains_key(&(p.tag, p.stream, p.number, p.sender))
        {
            continue;
        }
        let keys = mirror.spaces[&p.tag].keys.clone();
        if let Some(&other) = keys.iter().find(|&&k| k != target) {
            let g = shelf.get(
                other,
                GetRequest {
                    tag: p.tag,
                    stream: p.stream,
                    from: 1,
                    max_bytes: 65_536,
                },
                now_ms,
            );
            assert_eq!(g.outcome, GetOutcome::Pieces(vec![]));
            mirror.apply(&g.disk_ops);
            let d = shelf.done(
                other,
                DoneRequest {
                    tag: p.tag,
                    position: p.position,
                },
                now_ms,
            );
            assert_eq!(d.outcome, DoneOutcome::Ok);
            mirror.apply(&d.disk_ops);
            // Piece MUST still exist after `other` called Done!
            assert!(
                mirror
                    .pieces
                    .contains_key(&(p.tag, p.stream, p.number, p.sender)),
                "seed {seed}: non-target deleted ForDevice piece!"
            );
        }
    }

    // 3. Advancing past 30 days expires every remaining piece and superseded tag.
    let far_future = now_ms.saturating_add(MAX_RETENTION_MS).saturating_add(1);
    let exp = shelf.expire(far_future);
    mirror.apply(&exp.disk_ops);
    check_mirror_sync(seed, &shelf, &mirror);
    assert_eq!(shelf.total_bytes_used(), 0);
    assert_eq!(shelf.total_pieces(), 0);
}

/// Connects, asks, reads news, confirms or disconnects.
#[allow(clippy::too_many_arguments)]
fn device_step(
    seed: u64,
    rng: &mut Rng,
    shelf: &mut Shelf,
    mirror: &mut DiskMirror,
    devices: &mut Devices,
    pool: &[ConnectionKey],
    tags: &[SpaceTag],
    now_ms: u64,
) {
    let device = pool[rng.below(pool.len())];
    // Mostly a tag that the device is on, and mostly the newest.
    let known: Vec<SpaceTag> = tags
        .iter()
        .copied()
        .filter(|t| mirror.spaces[t].keys.contains(&device))
        .collect();
    let Some(&newest) = known.last() else {
        return;
    };
    let tag = if rng.chance(4, 5) {
        newest
    } else {
        known[rng.below(known.len())]
    };

    let Some(mut conn) = devices.connections.remove(&device) else {
        devices.connections.insert(
            device,
            Conn {
                feed: Feed::new(device),
                answer: None,
                has: BTreeMap::new(),
            },
        );
        return;
    };
    let before = mirror.clone();

    // The answer arrives. Since the server wrote it, pieces may have come and gone.
    if let Some((tag, round, position, streams)) = conn.answer.take() {
        conn.feed.start(tag, round, Some(position));
        for range in streams {
            let mut from = range.first;
            loop {
                let request = GetRequest {
                    tag,
                    stream: range.stream,
                    from,
                    max_bytes: 400,
                };
                let got = shelf.get(device, request, now_ms);
                mirror.apply(&got.disk_ops);
                devices.disconnect(&got.disconnected_keys);
                let GetOutcome::Pieces(pieces) = got.outcome else {
                    return;
                };
                let Some(last) = pieces.last() else {
                    break;
                };
                from = last.number + 1;
                for piece in pieces {
                    devices.save(device, tag, range.stream, piece.number, piece.bytes);
                }
            }
        }
        let has = conn.has.entry(tag).or_default();
        *has = position.max(*has);
        verify_read_deletions(seed, devices, &before, mirror, device, tag, now_ms);
        devices.connections.insert(device, conn);
        return;
    }

    // It asks once per connection. Asking more often would hide what is missing in the news.
    let action = if conn.has.contains_key(&tag) && !rng.chance(1, 50) {
        rng.range(1, 15)
    } else {
        0
    };
    match action {
        0 => {
            let round = conn.feed.ask(tag);
            let listed = shelf.list(device, ListRequest { tag, have: vec![] }, now_ms);
            mirror.apply(&listed.disk_ops);
            devices.disconnect(&listed.disconnected_keys);
            match listed.outcome {
                ListOutcome::Streams { position, streams } => {
                    conn.answer = Some((tag, round, position, streams));
                }
                ListOutcome::Unknown => conn.feed.start(tag, round, None),
            }
            verify_read_deletions(seed, devices, &before, mirror, device, tag, now_ms);
        }
        1..=8 => match conn.feed.take() {
            None => {}
            Some(Batch::Behind(_)) => unreachable!("so many pieces never wait here"),
            Some(Batch::Pieces(pieces)) => {
                let last = pieces.last().unwrap().0.position;
                let tag = pieces[0].0.tag;
                let mut positions = pieces.iter().map(|(item, _)| item.position);
                assert!(positions.by_ref().is_sorted());
                for (item, told) in pieces {
                    let item: Arc<NewsItem> = item;
                    assert_eq!(item.tag, tag);
                    // The traffic of the account may be used up.
                    let fetch = match told {
                        Told::Own => continue,
                        Told::Announced => true,
                        Told::WithBytes => rng.chance(1, 10),
                    };
                    if !fetch {
                        let bytes = item.bytes.clone().unwrap();
                        devices.save(device, tag, item.stream, item.number, bytes);
                        continue;
                    }
                    let request = GetRequest {
                        tag,
                        stream: item.stream,
                        from: item.number,
                        max_bytes: 65_536,
                    };
                    let got = shelf.get(device, request, now_ms);
                    mirror.apply(&got.disk_ops);
                    devices.disconnect(&got.disconnected_keys);
                    let GetOutcome::Pieces(pieces) = got.outcome else {
                        return;
                    };
                    for piece in pieces {
                        devices.save(device, tag, item.stream, piece.number, piece.bytes);
                    }
                }
                let has = conn.has.entry(tag).or_default();
                *has = last.max(*has);
                verify_read_deletions(seed, devices, &before, mirror, device, tag, now_ms);
            }
        },
        9..=14 => {
            let Some(&position) = conn.has.get(&tag).filter(|&&p| p > 0) else {
                devices.connections.insert(device, conn);
                return;
            };
            let request = DoneRequest { tag, position };
            let done = shelf.done(device, request, now_ms);
            mirror.apply(&done.disk_ops);
            devices.disconnect(&done.disconnected_keys);
            assert_ne!(
                done.outcome,
                DoneOutcome::Refused,
                "seed {seed}: it was told"
            );
            verify_done_deletions(seed, devices, &before, mirror, device, &request, now_ms);
        }
        // The connection ends, perhaps between the news and the confirmation.
        _ => return,
    }
    check_mirror_sync(seed, shelf, mirror);
    devices.connections.insert(device, conn);
}

fn run_random_suite(runs: u64) {
    let pool = KeyPool::new();
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(runs.max(1) as usize);
    let chunk = runs.div_ceil(threads as u64);
    std::thread::scope(|scope| {
        for t in 0..threads {
            let start = 1 + t as u64 * chunk;
            let end = (start + chunk - 1).min(runs);
            if start > end {
                continue;
            }
            let pool_ref = &pool;
            scope.spawn(move || {
                for seed in start..=end {
                    run_one_seed(seed, pool_ref);
                }
            });
        }
    });
}

#[test]
fn random_shelf_runs_hold() {
    #[cfg(debug_assertions)]
    let runs = 500;
    #[cfg(not(debug_assertions))]
    let runs = 100_000;
    run_random_suite(runs);
}

#[test]
#[ignore = "slow"]
fn hundred_thousand_random_shelf_runs_always() {
    run_random_suite(100_000);
}

#[test]
fn thousand_device_space_limit_and_full_done_lifecycle() {
    let mut shelf = Shelf::default();
    let account = AccountSecret::from_seed([42; 32]);
    shelf
        .add_account(account.public(), None, AccountLimits::default(), 0)
        .unwrap();

    let mut keys: Vec<ConnectionKey> = (0u32..DEFAULT_MAX_KEYS_PER_SPACE + 1)
        .map(|i| {
            let mut seed = [0u8; 32];
            seed[..4].copy_from_slice(&i.to_le_bytes());
            ConnectionSecret::from_seed(seed).public()
        })
        .collect();

    let tag = SpaceTag([88; 32]);
    // 1,001 keys hits `LimitReached`.
    let too_many = SpaceList::sign(&account, tag, 1, keys.clone(), None).unwrap();
    assert_eq!(
        shelf.register(too_many, 0).outcome,
        RegisterOutcome::LimitReached
    );

    // Exactly 1,000 keys succeeds.
    keys.pop();
    let list = SpaceList::sign(&account, tag, 1, keys.clone(), None).unwrap();
    assert_eq!(shelf.register(list, 0).outcome, RegisterOutcome::Ok);

    let stream = StreamRef::numbered(StreamId::derive(tag, "log", &[1]));
    let uploader = keys[0];
    assert_eq!(
        shelf
            .put(
                uploader,
                PutRequest {
                    tag,
                    stream,
                    number: 1,
                    bytes: vec![7; 512],
                },
                10
            )
            .outcome,
        PutOutcome::Ok
    );

    // The uploader and 998 others say Done: piece MUST still stay until the 1,000th device says Done.
    for &k in &keys[..999] {
        assert_eq!(
            shelf.done(k, DoneRequest { tag, position: 1 }, 11).outcome,
            DoneOutcome::Ok
        );
    }
    assert_eq!(shelf.total_bytes_used(), 512);
    assert_eq!(shelf.total_pieces(), 1);

    // Final (1,000th) device says Done: piece is deleted immediately.
    assert_eq!(
        shelf
            .done(keys[999], DoneRequest { tag, position: 1 }, 12)
            .outcome,
        DoneOutcome::Ok
    );
    assert_eq!(shelf.total_bytes_used(), 0);
    assert_eq!(shelf.total_pieces(), 0);
    shelf.assert_invariants();
}

#[test]
fn one_gigabyte_space_quota_evicts_oldest_numbered_and_keeps_protected() {
    let mut shelf = Shelf::default();
    let account = AccountSecret::from_seed([77; 32]);
    let limits = AccountLimits {
        max_bytes: DEFAULT_SPACE_BYTES * 2,
        max_space_bytes: DEFAULT_SPACE_BYTES,
        max_pieces_per_device_hour: 10_000,
        max_bytes_per_device_hour: DEFAULT_SPACE_BYTES * 2,
        ..AccountLimits::default()
    };
    shelf
        .add_account(account.public(), None, limits, 0)
        .unwrap();

    let ana = ConnectionSecret::from_seed([1; 32]).public();
    let bob = ConnectionSecret::from_seed([2; 32]).public();
    let tag = SpaceTag([11; 32]);
    let list = SpaceList::sign(&account, tag, 1, vec![ana, bob], None).unwrap();
    assert_eq!(shelf.register(list, 0).outcome, RegisterOutcome::Ok);

    let numbered = StreamRef::numbered(StreamId::derive(tag, "env", &[1]));
    let latest = StreamRef::latest(StreamId::derive(tag, "contacts", &[1]));
    let wrap = StreamRef::for_device(StreamId::derive(tag, "wrap", &[2]), bob);

    // Store protected metadata & key wrap first (1 MB each).
    assert_eq!(
        shelf
            .put(
                ana,
                PutRequest {
                    tag,
                    stream: latest,
                    number: 1,
                    bytes: vec![0xaa; 1_000_000],
                },
                1
            )
            .outcome,
        PutOutcome::Ok
    );
    assert_eq!(
        shelf
            .put(
                ana,
                PutRequest {
                    tag,
                    stream: wrap,
                    number: 1,
                    bytes: vec![0xbb; 1_000_000],
                },
                2
            )
            .outcome,
        PutOutcome::Ok
    );

    // Upload 250 pieces of 4,500,000 bytes each (~1.125 GB > 1 GB default space limit).
    let chunk_size = 4_500_000usize;
    assert!(chunk_size <= MAX_MESSAGE_BYTES);
    for n in 1..=250u64 {
        let put = shelf.put(
            ana,
            PutRequest {
                tag,
                stream: numbered,
                number: n,
                bytes: vec![n as u8; chunk_size],
            },
            10 + n,
        );
        assert_eq!(put.outcome, PutOutcome::Ok);
        assert!(shelf.space_bytes_used(tag).unwrap() <= DEFAULT_SPACE_BYTES);
    }

    // Protected streams MUST remain completely intact, while oldest numbered pieces were evicted
    // so `first > 1`.
    let ListOutcome::Streams {
        streams: ranges, ..
    } = shelf
        .list(bob, ListRequest { tag, have: vec![] }, 500)
        .outcome
    else {
        panic!("expected streams");
    };
    assert_eq!(ranges.len(), 3);
    let num_range = ranges.iter().find(|r| r.stream == numbered).unwrap();
    assert!(
        num_range.first > 20,
        "expected oldest numbered pieces evicted"
    );
    assert_eq!(num_range.last, 250);
    assert!(ranges.iter().any(|r| r.stream == latest));
    assert!(ranges.iter().any(|r| r.stream == wrap));

    // Exact expected remaining numbered pieces: (1_000_000_000 - 2_000_000) / 4_500_000 = 221.
    let expected_numbered_count = (DEFAULT_SPACE_BYTES - 2_000_000) / chunk_size as u64;
    assert_eq!(
        num_range.last - num_range.first + 1,
        expected_numbered_count
    );
    assert_eq!(
        shelf.space_bytes_used(tag).unwrap(),
        2_000_000 + expected_numbered_count * chunk_size as u64
    );
    shelf.assert_invariants();
}

#[test]
fn multi_rotation_chain_and_stream_id_hides_author_key() {
    let mut shelf = Shelf::default();
    let account = AccountSecret::from_seed([5; 32]);
    shelf
        .add_account(account.public(), None, AccountLimits::default(), 0)
        .unwrap();

    let ana = ConnectionSecret::from_seed([1; 32]).public();
    let bob = ConnectionSecret::from_seed([2; 32]).public();
    let carol = ConnectionSecret::from_seed([3; 32]).public();
    let eva = ConnectionSecret::from_seed([4; 32]).public();
    let tag1 = SpaceTag([1; 32]);
    let tag2 = SpaceTag([2; 32]);
    let tag3 = SpaceTag([3; 32]);

    // Planted mistake #10 check: StreamId must never contain raw author/device key bytes.
    let env_id = StreamId::derive(tag1, "envelopes", &ana.0);
    assert_ne!(env_id.0, ana.0);
    assert!(
        !env_id
            .0
            .windows(8)
            .any(|w| ana.0.windows(8).any(|a| a == w))
    );

    // Epoch 1: [ana, bob, carol, eva].
    let l1 = SpaceList::sign(&account, tag1, 1, vec![ana, bob, carol, eva], None).unwrap();
    assert_eq!(shelf.register(l1, 0).outcome, RegisterOutcome::Ok);

    let wrap1_eva = StreamRef::for_device(StreamId::derive(tag1, "wrap", &eva.0), eva);
    let wrap1_carol = StreamRef::for_device(StreamId::derive(tag1, "wrap", &carol.0), carol);
    assert_eq!(
        shelf
            .put(
                ana,
                PutRequest {
                    tag: tag1,
                    stream: wrap1_eva,
                    number: 2,
                    bytes: b"epoch2-for-eva".to_vec(),
                },
                10
            )
            .outcome,
        PutOutcome::Ok
    );
    assert_eq!(
        shelf
            .put(
                ana,
                PutRequest {
                    tag: tag1,
                    stream: wrap1_carol,
                    number: 2,
                    bytes: b"epoch2-for-carol".to_vec(),
                },
                11
            )
            .outcome,
        PutOutcome::Ok
    );

    // Epoch 2: remove bob -> [ana, carol, eva].
    let l2 = SpaceList::sign(&account, tag2, 2, vec![ana, carol, eva], Some(tag1)).unwrap();
    let r2 = shelf.register(l2, 20);
    assert_eq!(r2.outcome, RegisterOutcome::Ok);
    assert_eq!(r2.disconnected_keys, vec![bob]);

    // Wrap epoch 3 key for eva under tag2 before removing carol.
    let wrap2_eva = StreamRef::for_device(StreamId::derive(tag2, "wrap", &eva.0), eva);
    assert_eq!(
        shelf
            .put(
                ana,
                PutRequest {
                    tag: tag2,
                    stream: wrap2_eva,
                    number: 3,
                    bytes: b"epoch3-for-eva".to_vec(),
                },
                25
            )
            .outcome,
        PutOutcome::Ok
    );

    // Epoch 3: remove carol -> [ana, eva]. Carol must IMMEDIATELY lose access to tag1, tag2, tag3
    // and wrap1_carol must be deleted immediately.
    let l3 = SpaceList::sign(&account, tag3, 3, vec![ana, eva], Some(tag2)).unwrap();
    let r3 = shelf.register(l3, 30);
    assert_eq!(r3.outcome, RegisterOutcome::Ok);
    assert_eq!(r3.disconnected_keys, vec![carol]);
    for tag in [tag1, tag2, tag3] {
        assert_eq!(
            shelf
                .hello(carol, HelloRequest { tag }, test_addr(3), 31)
                .outcome,
            HelloOutcome::Unknown
        );
    }
    assert_eq!(
        shelf.total_bytes_used(),
        (b"epoch2-for-eva".len() + b"epoch3-for-eva".len()) as u64
    );

    // Eva wakes up: fetches epoch2 from tag1, then epoch3 from tag2 (which transitions her off
    // tag1), then contacts tag3 (which transitions her off tag2).
    assert_eq!(
        shelf
            .get(
                eva,
                GetRequest {
                    tag: tag1,
                    stream: wrap1_eva,
                    from: 1,
                    max_bytes: 1024,
                },
                40
            )
            .outcome,
        GetOutcome::Pieces(vec![frt_box::Piece {
            number: 2,
            bytes: b"epoch2-for-eva".to_vec(),
        }])
    );
    assert_eq!(
        shelf
            .get(
                eva,
                GetRequest {
                    tag: tag2,
                    stream: wrap2_eva,
                    from: 1,
                    max_bytes: 1024,
                },
                41
            )
            .outcome,
        GetOutcome::Pieces(vec![frt_box::Piece {
            number: 3,
            bytes: b"epoch3-for-eva".to_vec(),
        }])
    );
    // Contacting tag2 already transitioned Eva off tag1!
    assert_eq!(
        shelf
            .hello(eva, HelloRequest { tag: tag1 }, test_addr(4), 42)
            .outcome,
        HelloOutcome::Unknown
    );
    // Contacting tag3 transitions Eva off tag2 and cleans up wrap2_eva!
    assert!(matches!(
        shelf
            .hello(eva, HelloRequest { tag: tag3 }, test_addr(4), 43)
            .outcome,
        HelloOutcome::Welcome { .. }
    ));
    assert_eq!(
        shelf
            .hello(eva, HelloRequest { tag: tag2 }, test_addr(4), 44)
            .outcome,
        HelloOutcome::Unknown
    );
    assert_eq!(shelf.total_bytes_used(), 0);
    shelf.assert_invariants();
}

#[test]
fn remove_account_and_delete_space_prevent_replay_and_isolate_others() {
    let mut shelf = Shelf::default();
    let mut mirror = DiskMirror::default();
    let acct1 = AccountSecret::from_seed([1; 32]);
    let acct2 = AccountSecret::from_seed([2; 32]);
    let ana = ConnectionSecret::from_seed([10; 32]).public();
    let bob = ConnectionSecret::from_seed([20; 32]).public();
    let carol = ConnectionSecret::from_seed([30; 32]).public();
    let dave = ConnectionSecret::from_seed([40; 32]).public();

    mirror.apply(
        &shelf
            .add_account(acct1.public(), None, AccountLimits::default(), 0)
            .unwrap(),
    );
    mirror.apply(
        &shelf
            .add_account(acct2.public(), None, AccountLimits::default(), 0)
            .unwrap(),
    );
    let tag1 = SpaceTag([1; 32]);
    let tag2 = SpaceTag([2; 32]);
    let list1 = SpaceList::sign(&acct1, tag1, 1, vec![ana, bob], None).unwrap();
    let list2 = SpaceList::sign(&acct2, tag2, 1, vec![carol, dave], None).unwrap();
    mirror.apply(&shelf.register(list1.clone(), 0).disk_ops);
    mirror.apply(&shelf.register(list2, 0).disk_ops);

    let s1 = StreamRef::numbered(StreamId::derive(tag1, "env", &[1]));
    let s2 = StreamRef::numbered(StreamId::derive(tag2, "env", &[1]));
    mirror.apply(
        &shelf
            .put(
                ana,
                PutRequest {
                    tag: tag1,
                    stream: s1,
                    number: 1,
                    bytes: b"team1".to_vec(),
                },
                1,
            )
            .disk_ops,
    );
    mirror.apply(
        &shelf
            .put(
                carol,
                PutRequest {
                    tag: tag2,
                    stream: s2,
                    number: 1,
                    bytes: b"team2".to_vec(),
                },
                2,
            )
            .disk_ops,
    );

    // Delete space 1 via empty key list -> wipes team1 pieces, refuses replay of list1 even after
    // reconstructing from disk, and leaves team2 untouched.
    let del1 = SpaceList::sign(&acct1, tag1, 2, vec![], None).unwrap();
    let reg = shelf.register(del1, 5);
    assert_eq!(reg.outcome, RegisterOutcome::Ok);
    assert_eq!(reg.disconnected_keys, vec![ana.min(bob), ana.max(bob)]);
    mirror.apply(&reg.disk_ops);

    let mut rebuilt = mirror.rebuild(RegistrationPolicy::default());
    assert_eq!(rebuilt.register(list1, 6).outcome, RegisterOutcome::Refused);
    assert_eq!(rebuilt.total_bytes_used(), b"team2".len() as u64);
    assert_eq!(
        rebuilt
            .account_summary(acct1.public())
            .unwrap()
            .active_spaces,
        0
    );
    assert_eq!(
        rebuilt
            .account_summary(acct2.public())
            .unwrap()
            .active_spaces,
        1
    );

    // Remove account 1 -> team2 remains completely intact.
    let rm = rebuilt.remove_account(acct1.public()).unwrap();
    mirror.apply(&rm.disk_ops);
    assert!(rebuilt.account_summary(acct1.public()).is_none());
    assert_eq!(rebuilt.total_bytes_used(), b"team2".len() as u64);
    assert_eq!(rebuilt.list_accounts().len(), 1);
    assert_eq!(rebuilt.list_accounts()[0].origin, AccountOrigin::Admin);
    rebuilt.assert_invariants();
}

#[test]
fn competing_variants_cap_at_three_and_deduplicate_identical_bytes() {
    let mut shelf = Shelf::default();
    let acct = AccountSecret::from_seed([9; 32]);
    shelf
        .add_account(acct.public(), None, AccountLimits::default(), 0)
        .unwrap();
    let keys: Vec<ConnectionKey> = (1u8..=5)
        .map(|i| ConnectionSecret::from_seed([i; 32]).public())
        .collect();
    let tag = SpaceTag([77; 32]);
    let list = SpaceList::sign(&acct, tag, 1, keys.clone(), None).unwrap();
    assert_eq!(shelf.register(list, 0).outcome, RegisterOutcome::Ok);

    let stream = StreamRef::numbered(StreamId::derive(tag, "env", &[1]));
    for (i, &k) in keys.iter().enumerate().take(MAX_VARIANTS_PER_NUMBER) {
        assert_eq!(
            shelf
                .put(
                    k,
                    PutRequest {
                        tag,
                        stream,
                        number: 10,
                        bytes: vec![i as u8 + 1; 16],
                    },
                    10 + i as u64
                )
                .outcome,
            PutOutcome::Ok
        );
    }
    // 4th distinct content from a 4th device is refused.
    assert_eq!(
        shelf
            .put(
                keys[3],
                PutRequest {
                    tag,
                    stream,
                    number: 10,
                    bytes: vec![99; 16],
                },
                20
            )
            .outcome,
        PutOutcome::Refused
    );
    // 4th device uploading IDENTICAL bytes to variant 0 succeeds idempotently
    // without taking another slot or doubling byte count.
    let bytes_before = shelf.total_bytes_used();
    assert_eq!(
        shelf
            .put(
                keys[3],
                PutRequest {
                    tag,
                    stream,
                    number: 10,
                    bytes: vec![1; 16],
                },
                21
            )
            .outcome,
        PutOutcome::Ok
    );
    assert_eq!(shelf.total_bytes_used(), bytes_before);
    shelf.assert_invariants();
}
