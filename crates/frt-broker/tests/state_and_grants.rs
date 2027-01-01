//! Phase D verification suite for `frt-broker`:
//! - `BrokerState` wire format (nesting depth <= 8, > 64 KiB payload, 1 MiB cap, invariants)
//! - Crash-safe `StateStore` (`state.new` -> `fdatasync` -> `rename` -> `fsync`, exclusive `flock`,
//!   partial write stopped after EVERY byte count, single-byte flip at EVERY byte position,
//!   truncation including 0-byte file, trailing byte, symlink refusal, `0700`/`0600` modes)
//! - `GrantTable` 10,000 seeded random runs against a simple reference model (issue, pass_on,
//!   revoke, `Date`/`AppCloses`/`Once` expiry, capability table, persistence restart)
//! - `ExpiryTimer` (`timerfd`) unit tests for `ECANCELED` (backward & forward jumps) and past / `0`
//!   timestamps
//! - Live `BrokerLoop` tests: idle broker with 1-hour expiry wakes up 0 times (0 vol ctxt switches,
//!   0 ns CPU), live 1-second `Date` expiry propagates to passed-on children, live `AppCloses`
//!   propagation, live `Once` consumption, and in-flight `AddApp` revocation race.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use frt_broker::grants::{
    AppId, ChannelNumber, DatabaseId, ExpiryTimer, GrantError, GrantId, GrantTable, OpenChannel,
    RevokeOutcome, RevokedChannel, RevokedGrant, TimerRead, expire_and_sync_timer,
    handle_timer_read, now_unix_secs, synthetic_fixed_db_id,
};
use frt_broker::process::ProcessTable;
use frt_broker::proto::broker::{
    Client as BrokerClient, Event as BrokerEvent, VERSION as BROKER_VERSION,
};
use frt_broker::proto::store_control::{Call as StoreControlCall, Reply as StoreControlReply};
use frt_broker::proto::{
    AppLimits, AppRecord, BrokerRequestDatabaseReply, BrokerState, DatabaseRecord, DeviceName,
    GivenName, GrantChoices, GrantObject, GrantRecord, GrantSource, GrantUntil, InstalledApp,
    NetworkRecord, OwnName, PublisherRecord, StoreControlAddAppReply, StoredTableGrant,
};
use frt_broker::serve::{BrokerLoop, InitialBrokerState};
use frt_broker::state::{
    MAX_STATE_FILE_BYTES, StateError, StateStore, WriteFault, allocate_app, decode_state_bytes,
    empty_broker_state, encode_state_bytes, is_known_publisher, record_publisher,
    referenced_package_hashes, validate_state,
};
use frt_ipc::socket::RecvBorrow;
use frt_ipc::{
    AppLoop, ChannelMode, ChannelPair, ChannelState, FrameHeader, Hello, ProtocolEvent,
    RecvOutcome, Secret32,
};

/// Deterministic SplitMix64 PRNG (zero external RNG crates).
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn range(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }

    fn bool(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }
}

fn fresh_home(tag: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = PathBuf::from(format!(
        "/var/tmp/frt-b2-d-{tag}-{}-{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    dir
}

struct TempHome(PathBuf);

impl TempHome {
    fn new(tag: &str) -> Self {
        Self(fresh_home(tag))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn db_id(tag: u8) -> DatabaseId {
    let mut id = [0u8; 32];
    id[0] = tag;
    id[31] = tag.wrapping_mul(17);
    id
}

fn key32(tag: u8) -> [u8; 32] {
    let mut k = [tag; 32];
    k[0] = tag.wrapping_add(1);
    k
}

fn sample_table_grant(table: &str, cond: Option<&str>) -> StoredTableGrant {
    StoredTableGrant {
        table: table.into(),
        read: vec!["space".into(), "id".into(), "title".into()],
        insert: vec!["space".into(), "id".into(), "title".into()],
        update: vec!["title".into()],
        delete: false,
        condition: cond.map(str::to_owned),
    }
}

/// Construct a rich, maximally-nested valid `BrokerState` exercising every record and union arm.
fn rich_sample_state() -> BrokerState {
    let pub_a = key32(1);
    let pub_b = key32(2);
    let db1 = db_id(1);
    let db2 = db_id(2);

    BrokerState {
        generation: 0,
        next_app_id: 5,
        next_grant_id: 6,
        publishers: vec![
            PublisherRecord {
                key: pub_a,
                first_seen_unix_secs: 1_700_000_000,
            },
            PublisherRecord {
                key: pub_b,
                first_seen_unix_secs: 1_700_000_100,
            },
        ],
        apps: vec![
            AppRecord {
                id: 1,
                publisher: pub_a,
                name: "Tasks".into(),
                installed: Some(InstalledApp {
                    package_hash: key32(10),
                    version: 3,
                    allow_jit: false,
                    allow_background: true,
                }),
                removed: false,
                limits: Some(AppLimits {
                    memory: 64 << 20,
                    threads: 1024,
                    weight: 1,
                    unread_ms: 5_000,
                }),
            },
            AppRecord {
                id: 2,
                publisher: pub_b,
                name: "Reports".into(),
                installed: Some(InstalledApp {
                    package_hash: key32(20),
                    version: 1,
                    allow_jit: true,
                    allow_background: false,
                }),
                removed: false,
                limits: None,
            },
            AppRecord {
                id: 3,
                publisher: pub_a,
                name: "OldNotes".into(),
                installed: None,
                removed: true,
                limits: None,
            },
            // Simulates state write 1 during install (allocated ID, not yet installed).
            AppRecord {
                id: 4,
                publisher: pub_b,
                name: "Pending".into(),
                installed: None,
                removed: false,
                limits: None,
            },
        ],
        databases: vec![
            DatabaseRecord {
                id: db1,
                defining_app: 1,
                name: "tasks".into(),
                device_seed: Secret32(key32(30)),
                schema_hash: key32(31),
            },
            DatabaseRecord {
                id: db2,
                defining_app: 3, // Defining app was removed; database remains!
                name: "notes".into(),
                device_seed: Secret32(key32(40)),
                schema_hash: key32(41),
            },
        ],
        grants: vec![
            GrantRecord {
                id: 1,
                holder: 1,
                object: GrantObject::Database(db1),
                from: GrantSource::Install,
                until: GrantUntil::Revoked,
                choices: GrantChoices {
                    spaces: Some(vec![7, 8]),
                    accepted_optional: vec!["update tasks(title)".into()],
                    explicit_tables: Vec::new(),
                    passed_on_name: None,
                },
            },
            GrantRecord {
                id: 2,
                holder: 2,
                object: GrantObject::Database(db1),
                from: GrantSource::PassedOnBy(1),
                until: GrantUntil::Date(2_000_000_000),
                choices: GrantChoices {
                    spaces: Some(vec![7]),
                    accepted_optional: Vec::new(),
                    explicit_tables: vec![sample_table_grant("tasks", Some("not archived"))],
                    passed_on_name: Some("shared_tasks".into()),
                },
            },
            GrantRecord {
                id: 3,
                holder: 2,
                object: GrantObject::Database(db2),
                from: GrantSource::Prompt,
                until: GrantUntil::AppCloses,
                choices: GrantChoices {
                    spaces: None,
                    accepted_optional: Vec::new(),
                    explicit_tables: Vec::new(),
                    passed_on_name: None,
                },
            },
            GrantRecord {
                id: 4,
                holder: 4,
                object: GrantObject::Database(db2),
                from: GrantSource::Picked,
                until: GrantUntil::Once,
                choices: GrantChoices {
                    spaces: None,
                    accepted_optional: Vec::new(),
                    explicit_tables: Vec::new(),
                    passed_on_name: None,
                },
            },
        ],
        network: NetworkRecord {
            announce: false,
            entered: Some("203.0.113.9:4000".into()),
        },
        me: Some(OwnName {
            name: "Ana".into(),
            number: 7,
        }),
        people: vec![GivenName {
            person: key32(30),
            name: "Bob".into(),
        }],
        devices: vec![DeviceName {
            connection: key32(31),
            name: "Laptop".into(),
        }],
        layout: Vec::new(),
    }
}

// ============================================================================
// 1. State file wire format, permissions, lock, partial writes, corruption
// ============================================================================

#[test]
fn state_roundtrip_permissions_and_app_number_preservation() {
    let home = TempHome::new("roundtrip");

    // Start fresh when state does not exist (`ENOENT`).
    let (mut store, mut state) = StateStore::open(home.path()).expect("open fresh home");
    assert_eq!(state, empty_broker_state());

    // Check 0700 on broker/ and 0600 on broker/lock.
    let broker_mode = fs::metadata(store.broker_dir())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(broker_mode, 0o700, "broker/ must be 0700");
    let lock_mode = fs::metadata(store.lock_path())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(lock_mode, 0o600, "broker/lock must be 0600");

    // Populate rich maximally-nested state (verifies wire nesting depth <= MAX_DEPTH = 8).
    state = rich_sample_state();
    assert!(is_known_publisher(&state, &key32(1)));
    assert!(!record_publisher(&mut state, key32(1), 999));
    assert!(record_publisher(&mut state, key32(99), 1_700_000_500));

    // D11: reinstalling a removed app reuses its old app number; different key with same name gets
    // a fresh app number.
    let reused_id = allocate_app(&mut state, key32(1), "OldNotes".into()).unwrap();
    assert_eq!(reused_id, 3);
    let distinct_id = allocate_app(&mut state, key32(99), "Tasks".into()).unwrap();
    assert_eq!(distinct_id, 5);
    assert_eq!(state.next_app_id, 6);

    let refs = referenced_package_hashes(&state);
    assert_eq!(refs.len(), 2);
    assert!(refs.contains(&key32(10)));
    assert!(refs.contains(&key32(20)));

    let gen1 = store.save(&mut state).expect("save gen 1");
    assert_eq!(gen1, 1);
    assert_eq!(state.generation, 1);
    assert!(!store.state_new_path().exists());

    let state_mode = fs::metadata(store.state_path())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(state_mode, 0o600, "broker/state must be 0600");

    let gen2 = store.save(&mut state).expect("save gen 2");
    assert_eq!(gen2, 2);
    assert_eq!(state.generation, 2);
    drop(store);

    // Reopen and verify exact equality.
    let (_store2, loaded) = StateStore::open(home.path()).expect("reopen");
    assert_eq!(loaded, state);
}

#[test]
fn limits_outside_of_the_range_are_neither_written_nor_read() {
    let least = (64 << 20, 8, 1, 1_000);
    let most = (16 << 30, 1024, 100, 86_400_000);
    let outside = [
        (least.0 - 1, 8, 1, 1_000),
        (least.0, 7, 1, 1_000),
        (least.0, 8, 0, 1_000),
        (least.0, 8, 1, 999),
        (most.0 + 1, 1024, 100, most.3),
        (most.0, 1025, 100, most.3),
        (most.0, 1024, 101, most.3),
        (most.0, 1024, 100, most.3 + 1),
    ];
    let mut state = rich_sample_state();
    let mut check = |(memory, threads, weight, unread_ms)| {
        state.apps[0].limits = Some(AppLimits {
            memory,
            threads,
            weight,
            unread_ms,
        });
        encode_state_bytes(&state)
    };
    for limits in [least, most] {
        decode_state_bytes(&check(limits).unwrap()).unwrap();
    }
    for limits in outside {
        assert!(matches!(check(limits), Err(StateError::InvalidState(_))));
    }
    // Writing refuses them, so change the bytes: the weight is the last byte in which these differ.
    let mut bytes = check(least).unwrap();
    let other = check((least.0, least.1, 2, least.3)).unwrap();
    let at = (0..bytes.len()).find(|&i| bytes[i] != other[i]).unwrap();
    bytes[at] = 101;
    let end = bytes.len() - 32;
    let hash = blake3::hash(&bytes[..end]);
    bytes[end..].copy_from_slice(hash.as_bytes());
    assert!(matches!(
        decode_state_bytes(&bytes),
        Err(StateError::InvalidState(_))
    ));
}

#[test]
fn state_above_64kib_succeeds_and_above_1mib_is_refused() {
    let home = TempHome::new("large");
    let (mut store, mut state) = StateStore::open(home.path()).unwrap();

    // Create > 80 KiB payload (exceeds frt_ipc::decode's 64 KiB cap, proving Decoder::new works).
    for i in 1..=1_000u64 {
        let mut pub_key = [0u8; 32];
        pub_key[..8].copy_from_slice(&i.to_le_bytes());
        let id = allocate_app(&mut state, pub_key, format!("app-with-long-name-{i:04}")).unwrap();
        let app = state.apps.iter_mut().find(|a| a.id == id).unwrap();
        app.installed = Some(InstalledApp {
            package_hash: pub_key,
            version: i,
            allow_jit: false,
            allow_background: false,
        });
    }
    let encoded = encode_state_bytes(&state).unwrap();
    assert!(
        encoded.len() > 80 * 1024 && encoded.len() < MAX_STATE_FILE_BYTES,
        "expected 80 KiB..1 MiB state, got {} bytes",
        encoded.len()
    );

    store.save(&mut state).unwrap();
    drop(store);

    let (mut store2, loaded) = StateStore::open(home.path()).unwrap();
    assert_eq!(loaded, state);

    // Push state past 1 MiB cap via `layout` bytes; save must refuse without clobbering `state`.
    let before = fs::read(store2.state_path()).unwrap();
    let mut oversized = loaded.clone();
    oversized.layout = vec![0xAB; MAX_STATE_FILE_BYTES];
    let err = store2.save(&mut oversized).unwrap_err();
    assert!(
        matches!(err, StateError::TooLarge { .. }),
        "expected TooLarge, got {err:?}"
    );
    assert_eq!(fs::read(store2.state_path()).unwrap(), before);
}

#[test]
fn state_write_stopped_after_every_byte_count_leaves_old_state_loadable() {
    let home = TempHome::new("partial-write");

    // 1. Partial write when no previous `state` file exists yet -> reopen starts fresh and deletes
    //    `state.new`.
    let mut v1 = rich_sample_state();
    let v1_bytes = encode_state_bytes(&BrokerState {
        generation: 1,
        ..v1.clone()
    })
    .unwrap();
    for cut in [
        0,
        1,
        7,
        14,
        v1_bytes.len() / 2,
        v1_bytes.len() - 1,
        v1_bytes.len(),
    ] {
        let (mut store, loaded) = StateStore::open(home.path()).unwrap();
        assert_eq!(loaded, empty_broker_state());
        let mut candidate = v1.clone();
        let err = store
            .save_with_fault(&mut candidate, Some(WriteFault::StopAfterBytes(cut)))
            .unwrap_err();
        assert!(matches!(
            err,
            StateError::InjectedFault(WriteFault::StopAfterBytes(_))
        ));
        assert_eq!(candidate.generation, 0);
        assert_eq!(
            fs::metadata(store.state_new_path()).unwrap().len() as usize,
            cut
        );
        assert!(!store.state_path().exists());
        drop(store);

        let (store2, loaded2) = StateStore::open(home.path()).unwrap();
        assert_eq!(loaded2, empty_broker_state());
        assert!(
            !store2.state_new_path().exists(),
            "leftover state.new must be deleted"
        );
    }

    // 2. Commit v1 (`generation == 1`), then stop writing v2 after EVERY single byte count 0..=L
    //    and also at FailBeforeRename.
    {
        let (mut store, _) = StateStore::open(home.path()).unwrap();
        store.save(&mut v1).unwrap();
        assert_eq!(v1.generation, 1);
    }

    let mut v2_base = v1.clone();
    record_publisher(&mut v2_base, key32(77), 1_750_000_000);
    let _ = allocate_app(&mut v2_base, key32(77), "ExtraApp".into()).unwrap();
    let v2_encoded = encode_state_bytes(&BrokerState {
        generation: 2,
        ..v2_base.clone()
    })
    .unwrap();

    for cut in 0..=v2_encoded.len() {
        let (mut store, loaded) = StateStore::open(home.path()).unwrap();
        assert_eq!(loaded, v1, "old v1 must load cleanly before cut={cut}");
        assert!(!store.state_new_path().exists());

        let mut candidate = v2_base.clone();
        let err = store
            .save_with_fault(&mut candidate, Some(WriteFault::StopAfterBytes(cut)))
            .unwrap_err();
        assert!(matches!(
            err,
            StateError::InjectedFault(WriteFault::StopAfterBytes(n)) if n == cut
        ));
        assert_eq!(
            candidate.generation, 1,
            "generation must not advance on fault"
        );
        assert_eq!(
            fs::metadata(store.state_new_path()).unwrap().len() as usize,
            cut
        );
        drop(store);

        let (store_after, loaded_after) = StateStore::open(home.path()).unwrap();
        assert_eq!(
            loaded_after, v1,
            "old v1 must remain intact after crash at cut={cut}"
        );
        assert!(
            !store_after.state_new_path().exists(),
            "leftover state.new must be cleaned after cut={cut}"
        );
    }

    // Also test FailBeforeRename -> old v1 survives, leftover state.new deleted.
    {
        let (mut store, _) = StateStore::open(home.path()).unwrap();
        let mut candidate = v2_base.clone();
        let err = store
            .save_with_fault(&mut candidate, Some(WriteFault::FailBeforeRename))
            .unwrap_err();
        assert!(matches!(
            err,
            StateError::InjectedFault(WriteFault::FailBeforeRename)
        ));
        assert!(store.state_new_path().exists());
    }
    {
        let (mut store, loaded) = StateStore::open(home.path()).unwrap();
        assert_eq!(loaded, v1);
        assert!(!store.state_new_path().exists());

        // Test FailAfterRenameBeforeDirSync -> v2 is already atomically in place.
        let mut candidate = v2_base.clone();
        let err = store
            .save_with_fault(
                &mut candidate,
                Some(WriteFault::FailAfterRenameBeforeDirSync),
            )
            .unwrap_err();
        assert!(matches!(
            err,
            StateError::InjectedFault(WriteFault::FailAfterRenameBeforeDirSync)
        ));
        assert_eq!(candidate.generation, 2);
    }
    {
        let (_store, loaded) = StateStore::open(home.path()).unwrap();
        assert_eq!(loaded.generation, 2);
        assert!(is_known_publisher(&loaded, &key32(77)));
    }
}

#[test]
fn single_byte_flip_truncation_zero_byte_and_trailing_byte_refuse_without_modifying_state() {
    let home = TempHome::new("corrupt");

    let valid_bytes = {
        let (mut store, _) = StateStore::open(home.path()).unwrap();
        let mut state = rich_sample_state();
        store.save(&mut state).unwrap();
        fs::read(store.state_path()).unwrap()
    };
    let state_path = home.path().join("broker/state");

    // 1. Every single flipped byte across header, payload, and BLAKE3 hash must fail and leave
    //    `broker/state` byte-for-byte unchanged.
    for pos in 0..valid_bytes.len() {
        let mut tampered = valid_bytes.clone();
        tampered[pos] ^= 0x01;
        fs::write(&state_path, &tampered).unwrap();

        let err = match StateStore::open(home.path()) {
            Ok(_) => panic!("flipped byte at pos {pos} must be refused"),
            Err(e) => e,
        };
        assert!(!err.to_string().is_empty());
        assert_eq!(
            fs::read(&state_path).unwrap(),
            tampered,
            "refused open must never modify damaged state (pos={pos})"
        );
    }

    // 2. Every truncated length `0..valid_bytes.len()` (including 0 bytes!) must refuse and leave
    //    `broker/state` untouched.
    for len in 0..valid_bytes.len() {
        let truncated = &valid_bytes[..len];
        fs::write(&state_path, truncated).unwrap();
        let err = match StateStore::open(home.path()) {
            Ok(_) => panic!("truncated state len={len} must be refused"),
            Err(e) => e,
        };
        if len == 0 {
            assert!(
                matches!(err, StateError::EmptyFile(_)),
                "0-byte state should report EmptyFile, got {err:?}"
            );
        }
        assert_eq!(
            fs::read(&state_path).unwrap(),
            truncated,
            "refused open must not overwrite truncated state (len={len})"
        );
    }

    // 3. One appended trailing byte must refuse and leave `broker/state` untouched.
    let mut appended = valid_bytes.clone();
    appended.push(0x00);
    fs::write(&state_path, &appended).unwrap();
    let err = match StateStore::open(home.path()) {
        Ok(_) => panic!("appended byte must be refused"),
        Err(e) => e,
    };
    assert!(matches!(err, StateError::TrailingBytes), "got {err:?}");
    assert_eq!(fs::read(&state_path).unwrap(), appended);

    // 4. Oversized file (> 1 MiB) must refuse without modifying it.
    let huge = vec![0x55u8; MAX_STATE_FILE_BYTES + 1];
    fs::write(&state_path, &huge).unwrap();
    let err = match StateStore::open(home.path()) {
        Ok(_) => panic!("oversized state must be refused"),
        Err(e) => e,
    };
    assert!(matches!(err, StateError::TooLarge { .. }), "got {err:?}");
    assert_eq!(
        fs::metadata(&state_path).unwrap().len() as usize,
        huge.len()
    );
}

#[test]
fn state_store_refuses_symlinks_non_regular_files_and_double_open_lock() {
    let home = TempHome::new("lock-and-symlinks");

    // 1. Second `StateStore::open` on the same home folder is refused by `broker/lock`.
    let (store1, _) = StateStore::open(home.path()).expect("first open");
    let err = match StateStore::open(home.path()) {
        Ok(_) => panic!("second concurrent open must be refused by broker/lock"),
        Err(e) => e,
    };
    assert!(
        matches!(err, StateError::Locked(_)),
        "expected StateError::Locked, got {err:?}"
    );
    drop(store1);

    // Reopen succeeds once the lock owner drops.
    let (store2, _) = StateStore::open(home.path()).expect("reopen after lock release");
    // Spawn a child process while holding `broker/lock`, then drop `store2` while the child is
    // still alive: `O_CLOEXEC` must ensure the child did not inherit the lock FD.
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("0.5")
        .spawn()
        .expect("spawn sleep");
    drop(store2);
    let (store3, _) = StateStore::open(home.path())
        .expect("reopen must succeed while child is running (O_CLOEXEC on broker/lock)");
    drop(store3);
    let _ = child.wait();

    // 2. Symlink at `broker/state` is refused (`O_NOFOLLOW`).
    let decoy = home.path().join("decoy");
    fs::write(&decoy, b"not-a-state").unwrap();
    let state_path = home.path().join("broker/state");
    symlink(&decoy, &state_path).unwrap();
    let err = match StateStore::open(home.path()) {
        Ok(_) => panic!("symlink broker/state must be refused"),
        Err(e) => e,
    };
    assert!(matches!(err, StateError::Io { .. }), "got {err:?}");
    fs::remove_file(&state_path).unwrap();

    // 3. Directory at `broker/state` is refused (`NotRegularFile`).
    fs::create_dir(&state_path).unwrap();
    let err = match StateStore::open(home.path()) {
        Ok(_) => panic!("directory at broker/state must be refused"),
        Err(e) => e,
    };
    assert!(matches!(err, StateError::NotRegularFile(_)), "got {err:?}");
    fs::remove_dir(&state_path).unwrap();

    // 4. Symlink at `broker/lock` is refused (`O_NOFOLLOW`).
    let lock_path = home.path().join("broker/lock");
    fs::remove_file(&lock_path).unwrap();
    symlink(&decoy, &lock_path).unwrap();
    let err = match StateStore::open(home.path()) {
        Ok(_) => panic!("symlink broker/lock must be refused"),
        Err(e) => e,
    };
    assert!(matches!(err, StateError::Io { .. }), "got {err:?}");
}

#[test]
fn validate_state_rejects_every_structural_violation() {
    let base = rich_sample_state();
    assert!(validate_state(&base).is_ok());

    type StateMutator = fn(&mut BrokerState);
    let cases: &[(&str, StateMutator)] = &[
        ("next_app_id == 0", |s| s.next_app_id = 0),
        ("next_grant_id == 0", |s| s.next_grant_id = 0),
        ("duplicate publisher", |s| {
            s.publishers.push(s.publishers[0].clone())
        }),
        ("app id >= next_app_id", |s| s.apps[0].id = s.next_app_id),
        ("empty app name", |s| s.apps[0].name.clear()),
        ("duplicate app id", |s| {
            let mut dup = s.apps[0].clone();
            dup.name = "Other".into();
            s.apps.push(dup);
        }),
        ("duplicate (publisher, name)", |s| {
            let mut dup = s.apps[0].clone();
            dup.id = s.next_app_id;
            s.next_app_id += 1;
            s.apps.push(dup);
        }),
        ("removed app with installed version", |s| {
            s.apps[0].removed = true
        }),
        ("installed version 0", |s| {
            s.apps[0].installed.as_mut().unwrap().version = 0
        }),
        ("duplicate db id", |s| {
            s.databases.push(s.databases[0].clone())
        }),
        ("unknown defining_app", |s| {
            s.databases[0].defining_app = 999
        }),
        ("grant held by removed app", |s| s.grants[0].holder = 3),
        ("grant for unknown db", |s| {
            s.grants[0].object = GrantObject::Database(db_id(250))
        }),
        ("duplicate (holder, db) violates D8", |s| {
            let mut dup = s.grants[0].clone();
            dup.id = s.next_grant_id;
            s.next_grant_id += 1;
            s.grants.push(dup);
        }),
        ("passed-on grant self cycle", |s| {
            s.grants[1].from = GrantSource::PassedOnBy(s.grants[1].id)
        }),
        ("passed-on grant forward cycle (parent > child)", |s| {
            s.grants[1].from = GrantSource::PassedOnBy(4)
        }),
        ("passed-on grant object mismatch with parent", |s| {
            s.grants.push(GrantRecord {
                id: 5,
                holder: 4,
                object: GrantObject::Database(db_id(1)),
                from: GrantSource::PassedOnBy(4), // grant 4 is on db2, mismatch!
                until: GrantUntil::Revoked,
                choices: GrantChoices {
                    spaces: None,
                    accepted_optional: Vec::new(),
                    explicit_tables: Vec::new(),
                    passed_on_name: None,
                },
            });
        }),
        ("passed-on grant missing parent", |s| {
            s.grants.remove(0); // remove parent grant 1 while grant 2 still references PassedOnBy(1)
        }),
        ("non-passed-on grant with explicit_tables", |s| {
            s.grants[0]
                .choices
                .explicit_tables
                .push(sample_table_grant("tasks", None))
        }),
        ("non-passed-on grant with passed_on_name", |s| {
            s.grants[0].choices.passed_on_name = Some("alias".into());
        }),
        ("empty spaces list", |s| {
            s.grants[0].choices.spaces = Some(Vec::new())
        }),
        ("duplicate spaces entry", |s| {
            s.grants[0].choices.spaces = Some(vec![7, 7])
        }),
    ];

    for &(label, mutate) in cases {
        let mut s = base.clone();
        mutate(&mut s);
        assert!(
            validate_state(&s).is_err(),
            "expected validate_state to reject: {label}"
        );
    }
}

#[test]
fn random_state_decoder_inputs_never_panic_or_pass() {
    let valid = encode_state_bytes(&rich_sample_state()).unwrap();
    let mut rng = Rng::new(0xD5_0000_0001);

    for i in 0..20_000usize {
        if i % 2 == 0 {
            // Pure random bytes.
            let len = rng.range(256);
            let mut buf = vec![0u8; len];
            for b in &mut buf {
                *b = rng.next_u64() as u8;
            }
            assert!(decode_state_bytes(&buf).is_err());
        } else {
            // Mutate valid state bytes.
            let mut buf = valid.clone();
            let flips = 1 + rng.range(4);
            for _ in 0..flips {
                let idx = rng.range(buf.len());
                buf[idx] ^= 1u8.wrapping_shl((rng.next_u64() % 8) as u32);
            }
            if buf != valid {
                assert!(decode_state_bytes(&buf).is_err());
            }
        }
    }
}

#[test]
fn names_in_the_state_are_as_others_may_see_them() {
    let good = rich_sample_state();
    assert!(validate_state(&good).is_ok());
    let mut twice = good.clone();
    twice.people.extend(good.people.clone());
    let mut mine = good.clone();
    mine.me.as_mut().unwrap().name = "a\nb".into();
    let mut given = good;
    given.people[0].name = String::new();
    for state in [twice, mine, given] {
        let checked = validate_state(&state);
        assert!(matches!(checked, Err(StateError::InvalidState(_))));
    }
}

// ============================================================================
// 2. GrantTable 10,000 seeded random runs against a simple reference model
// ============================================================================

/// Dead-simple reference implementation of the grant tree and capability table with zero
/// auxiliary indexes or optimizations (transitive revocation via naive fixed-point loop).
struct RefModel {
    next_grant_id: GrantId,
    grants: BTreeMap<GrantId, GrantRecord>,
    channels: BTreeSet<(GrantId, DatabaseId, ChannelNumber)>,
}

impl RefModel {
    fn new() -> Self {
        Self {
            next_grant_id: 1,
            grants: BTreeMap::new(),
            channels: BTreeSet::new(),
        }
    }

    fn is_active(&self, grant_id: GrantId, now: u64) -> bool {
        let mut cur = grant_id;
        loop {
            let Some(g) = self.grants.get(&cur) else {
                return false;
            };
            if let GrantUntil::Date(t) = g.until
                && t <= now
            {
                return false;
            }
            match g.from {
                GrantSource::PassedOnBy(pid) => cur = pid,
                _ => return true,
            }
        }
    }

    fn active_db_grant(&self, holder: AppId, db: DatabaseId, now: u64) -> Option<GrantId> {
        self.grants
            .values()
            .find(|g| {
                g.holder == holder
                    && g.object == GrantObject::Database(db)
                    && self.is_active(g.id, now)
            })
            .map(|g| g.id)
    }

    fn issue(
        &mut self,
        holder: AppId,
        db: DatabaseId,
        from: GrantSource,
        until: GrantUntil,
        choices: GrantChoices,
        now: u64,
    ) -> Result<GrantId, ()> {
        if let GrantUntil::Date(t) = until
            && t <= now
        {
            return Err(());
        }
        if self
            .grants
            .values()
            .any(|g| g.holder == holder && g.object == GrantObject::Database(db))
        {
            return Err(());
        }
        let id = self.next_grant_id;
        self.next_grant_id += 1;
        self.grants.insert(
            id,
            GrantRecord {
                id,
                holder,
                object: GrantObject::Database(db),
                from,
                until,
                choices,
            },
        );
        Ok(id)
    }

    fn pass_on(
        &mut self,
        parent_id: GrantId,
        recipient: AppId,
        until: GrantUntil,
        choices: GrantChoices,
        now: u64,
    ) -> Result<GrantId, ()> {
        let parent = self.grants.get(&parent_id).ok_or(())?.clone();
        if !self.is_active(parent_id, now) {
            return Err(());
        }
        if let GrantUntil::Date(t) = until
            && t <= now
        {
            return Err(());
        }
        if self
            .grants
            .values()
            .any(|g| g.holder == recipient && g.object == parent.object)
        {
            return Err(());
        }
        let id = self.next_grant_id;
        self.next_grant_id += 1;
        self.grants.insert(
            id,
            GrantRecord {
                id,
                holder: recipient,
                object: parent.object,
                from: GrantSource::PassedOnBy(parent_id),
                until,
                choices,
            },
        );
        Ok(id)
    }

    fn revoke_roots(&mut self, roots: impl IntoIterator<Item = GrantId>) -> RevokeOutcome {
        let mut dead: BTreeSet<GrantId> = roots
            .into_iter()
            .filter(|id| self.grants.contains_key(id))
            .collect();
        // Fixed-point closure over PassedOnBy edges.
        loop {
            let mut added = false;
            for (&gid, g) in &self.grants {
                if !dead.contains(&gid)
                    && let GrantSource::PassedOnBy(pid) = g.from
                    && dead.contains(&pid)
                {
                    dead.insert(gid);
                    added = true;
                }
            }
            if !added {
                break;
            }
        }

        let mut outcome = RevokeOutcome::default();
        for gid in &dead {
            let g = self.grants.remove(gid).unwrap();
            let chans: Vec<_> = self
                .channels
                .iter()
                .copied()
                .filter(|&(cg, _, _)| cg == *gid)
                .collect();
            for item in chans {
                self.channels.remove(&item);
                outcome.closed_channels.push(RevokedChannel {
                    grant_id: *gid,
                    holder: g.holder,
                    db_id: item.1,
                    number: item.2,
                });
            }
            outcome.revoked_grants.push(RevokedGrant {
                id: *gid,
                holder: g.holder,
                object: g.object,
            });
        }
        outcome
    }

    fn expire_due(&mut self, now: u64) -> RevokeOutcome {
        let roots: Vec<GrantId> = self
            .grants
            .values()
            .filter(|g| matches!(g.until, GrantUntil::Date(t) if t <= now))
            .map(|g| g.id)
            .collect();
        self.revoke_roots(roots)
    }

    fn revoke_app_closes(&mut self, holder: AppId) -> RevokeOutcome {
        let roots: Vec<GrantId> = self
            .grants
            .values()
            .filter(|g| g.holder == holder && matches!(g.until, GrantUntil::AppCloses))
            .map(|g| g.id)
            .collect();
        self.revoke_roots(roots)
    }

    fn revoke_all_for_holder(&mut self, holder: AppId) -> RevokeOutcome {
        let roots: Vec<GrantId> = self
            .grants
            .values()
            .filter(|g| g.holder == holder)
            .map(|g| g.id)
            .collect();
        self.revoke_roots(roots)
    }

    fn record_channel(
        &mut self,
        grant_id: GrantId,
        db: DatabaseId,
        number: ChannelNumber,
        now: u64,
    ) -> Result<Option<RevokeOutcome>, ()> {
        if !self.is_active(grant_id, now) {
            return Err(());
        }
        let g = self.grants.get(&grant_id).ok_or(())?;
        if g.object != GrantObject::Database(db) {
            return Err(());
        }
        if self
            .channels
            .iter()
            .any(|&(_, cdb, cnum)| cdb == db && cnum == number)
        {
            return Err(());
        }
        let is_once = matches!(g.until, GrantUntil::Once);
        self.channels.insert((grant_id, db, number));
        if is_once {
            Ok(Some(self.revoke_roots([grant_id])))
        } else {
            Ok(None)
        }
    }

    fn remove_channel(&mut self, db: DatabaseId, number: ChannelNumber) -> Option<GrantId> {
        let found = self
            .channels
            .iter()
            .copied()
            .find(|&(_, cdb, cnum)| cdb == db && cnum == number)?;
        self.channels.remove(&found);
        Some(found.0)
    }

    fn restart(&mut self, now: u64) -> RevokeOutcome {
        self.channels.clear();
        let roots: Vec<GrantId> = self
            .grants
            .values()
            .filter(|g| match g.until {
                GrantUntil::AppCloses => true,
                GrantUntil::Date(t) => t <= now,
                _ => false,
            })
            .map(|g| g.id)
            .collect();
        self.revoke_roots(roots)
    }

    fn next_expiry(&self) -> Option<u64> {
        self.grants
            .values()
            .filter_map(|g| match g.until {
                GrantUntil::Date(t) => Some(t),
                _ => None,
            })
            .min()
    }
}

fn build_state_fixture(num_apps: u64, num_dbs: u8) -> BrokerState {
    let mut state = empty_broker_state();
    for app_id in 1..=num_apps {
        let mut pk = [0u8; 32];
        pk[0] = app_id as u8;
        let allocated = allocate_app(&mut state, pk, format!("App{app_id}")).unwrap();
        assert_eq!(allocated, app_id);
        state.apps[(app_id - 1) as usize].installed = Some(InstalledApp {
            package_hash: pk,
            version: 1,
            allow_jit: false,
            allow_background: false,
        });
    }
    for d in 1..=num_dbs {
        state.databases.push(DatabaseRecord {
            id: db_id(d),
            defining_app: 1,
            name: format!("db{d}"),
            device_seed: Secret32(key32(d)),
            schema_hash: key32(d.wrapping_add(100)),
        });
    }
    state
}

fn assert_matches_ref(table: &GrantTable, model: &RefModel, num_apps: u64, num_dbs: u8, now: u64) {
    table.assert_invariants();
    assert_eq!(table.next_grant_id(), model.next_grant_id);
    assert_eq!(table.len(), model.grants.len());
    assert_eq!(table.next_expiry_secs(), model.next_expiry());
    assert_eq!(table.open_channel_count(), model.channels.len());

    let actual_grants: Vec<GrantRecord> = table.iter().cloned().collect();
    let expected_grants: Vec<GrantRecord> = model.grants.values().cloned().collect();
    assert_eq!(actual_grants, expected_grants);

    for app in 1..=num_apps {
        for d in 1..=num_dbs {
            let db = db_id(d);
            let actual = table.active_database_grant(app, &db, now).map(|g| g.id);
            let expected = model.active_db_grant(app, db, now);
            assert_eq!(actual, expected, "holder={app} db={d} now={now}");
        }
    }

    for &gid in model.grants.keys() {
        let expected_chans: Vec<OpenChannel> = model
            .channels
            .iter()
            .filter(|&&(cg, _, _)| cg == gid)
            .map(|&(_, db, num)| OpenChannel {
                db_id: db,
                number: num,
            })
            .collect();
        assert_eq!(table.channels_for_grant(gid), expected_chans);
    }
}

fn random_until(rng: &mut Rng, now: u64) -> GrantUntil {
    match rng.range(5) {
        0 => GrantUntil::Revoked,
        1 => GrantUntil::AppCloses,
        2 => GrantUntil::Once,
        3 => GrantUntil::Date(now.saturating_add(1 + rng.range(40) as u64)),
        // Sometimes generate already-due or zero timestamps to verify rejection.
        _ => {
            if rng.bool() {
                GrantUntil::Date(0)
            } else {
                GrantUntil::Date(now.saturating_sub(rng.range(5) as u64))
            }
        }
    }
}

fn random_choices(rng: &mut Rng, is_passed_on: bool) -> GrantChoices {
    let spaces = if rng.bool() {
        None
    } else {
        let s1 = 1 + (rng.range(5) as u64);
        Some(vec![s1])
    };
    if is_passed_on {
        GrantChoices {
            spaces,
            accepted_optional: Vec::new(),
            explicit_tables: vec![sample_table_grant("tasks", Some("not archived"))],
            passed_on_name: if rng.bool() {
                Some("shared".into())
            } else {
                None
            },
        }
    } else {
        GrantChoices {
            spaces,
            accepted_optional: if rng.bool() {
                vec!["delete tasks".into()]
            } else {
                Vec::new()
            },
            explicit_tables: Vec::new(),
            passed_on_name: None,
        }
    }
}

#[test]
fn grant_table_10000_seeded_random_runs_match_reference_model() {
    const RUNS: usize = 10_000;
    const STEPS_PER_RUN: usize = 35;
    const NUM_APPS: u64 = 6;
    const NUM_DBS: u8 = 3;

    let mut rng = Rng::new(0x0B20_00D1_0000);
    let base_state = build_state_fixture(NUM_APPS, NUM_DBS);

    for run in 0..RUNS {
        let mut table = GrantTable::new();
        let mut model = RefModel::new();
        let mut now: u64 = 1_700_000_000 + (run as u64 * 100);
        let mut open_channel_pool: Vec<(DatabaseId, ChannelNumber)> = Vec::new();

        for _step in 0..STEPS_PER_RUN {
            match rng.range(10) {
                // 0, 1: issue
                0 | 1 => {
                    let holder = 1 + rng.range(NUM_APPS as usize) as u64;
                    let db = db_id(1 + rng.range(NUM_DBS as usize) as u8);
                    let from = match rng.range(3) {
                        0 => GrantSource::Install,
                        1 => GrantSource::Prompt,
                        _ => GrantSource::Picked,
                    };
                    let until = random_until(&mut rng, now);
                    let choices = random_choices(&mut rng, false);

                    let r_actual = table.issue(
                        holder,
                        GrantObject::Database(db),
                        from.clone(),
                        until.clone(),
                        choices.clone(),
                        now,
                    );
                    let r_ref = model.issue(holder, db, from, until, choices, now);
                    assert_eq!(r_actual.ok(), r_ref.ok(), "issue mismatch in run {run}");
                }
                // 2, 3: pass_on
                2 | 3 => {
                    let max_id = table.next_grant_id().max(2);
                    let parent_id = if !model.grants.is_empty() && rng.range(4) != 0 {
                        let keys: Vec<GrantId> = model.grants.keys().copied().collect();
                        keys[rng.range(keys.len())]
                    } else {
                        1 + (rng.next_u64() % max_id)
                    };
                    let recipient = 1 + rng.range(NUM_APPS as usize) as u64;
                    let until = random_until(&mut rng, now);
                    let choices = random_choices(&mut rng, true);

                    let r_actual =
                        table.pass_on(parent_id, recipient, until.clone(), choices.clone(), now);
                    let r_ref = model.pass_on(parent_id, recipient, until, choices, now);
                    assert_eq!(r_actual.ok(), r_ref.ok(), "pass_on mismatch in run {run}");
                }
                // 4: open capability channel
                4 => {
                    let grant_id = if !model.grants.is_empty() && rng.range(4) != 0 {
                        let keys: Vec<GrantId> = model.grants.keys().copied().collect();
                        keys[rng.range(keys.len())]
                    } else {
                        1 + rng.range(table.next_grant_id() as usize + 1) as u64
                    };
                    let db = match model.grants.get(&grant_id) {
                        Some(g) if rng.range(5) != 0 => {
                            let GrantObject::Database(d) = g.object;
                            d
                        }
                        _ => db_id(1 + rng.range(NUM_DBS as usize) as u8),
                    };
                    let chan_num = table.next_channel_number();
                    let r_actual = table.record_channel(grant_id, db, chan_num, now);
                    let r_ref = model.record_channel(grant_id, db, chan_num, now);
                    assert_eq!(
                        r_actual.ok(),
                        r_ref.ok(),
                        "record_channel mismatch in run {run}"
                    );
                    open_channel_pool.push((db, chan_num));
                }
                // 5: close capability channel (including idempotent double-close)
                5 => {
                    if !open_channel_pool.is_empty() {
                        let idx = rng.range(open_channel_pool.len());
                        let (db, num) = open_channel_pool[idx];
                        assert_eq!(
                            table.remove_channel(db, num),
                            model.remove_channel(db, num),
                            "remove_channel mismatch in run {run}"
                        );
                    }
                }
                // 6: revoke a grant (root, middle, leaf, or non-existent)
                6 => {
                    let target = if !model.grants.is_empty() && rng.range(4) != 0 {
                        let keys: Vec<GrantId> = model.grants.keys().copied().collect();
                        keys[rng.range(keys.len())]
                    } else {
                        1 + rng.range(table.next_grant_id() as usize + 2) as u64
                    };
                    let out_actual = table.revoke(target);
                    let out_ref = model.revoke_roots([target]);
                    assert_eq!(out_actual, out_ref, "revoke mismatch in run {run}");
                }
                // 7: advance/jump clock + expire_due
                7 => {
                    if rng.range(6) == 0 {
                        // Simulate backward wall-clock jump.
                        now = now.saturating_sub(1 + rng.range(15) as u64);
                    } else {
                        now = now.saturating_add(rng.range(25) as u64);
                    }
                    let out_actual = table.expire_due(now);
                    let out_ref = model.expire_due(now);
                    assert_eq!(out_actual, out_ref, "expire_due mismatch in run {run}");
                }
                // 8: AppCloses or remove_app
                8 => {
                    let holder = 1 + rng.range(NUM_APPS as usize) as u64;
                    if rng.bool() {
                        assert_eq!(
                            table.revoke_app_closes(holder),
                            model.revoke_app_closes(holder),
                            "revoke_app_closes mismatch in run {run}"
                        );
                    } else {
                        assert_eq!(
                            table.revoke_all_for_holder(holder),
                            model.revoke_all_for_holder(holder),
                            "revoke_all_for_holder mismatch in run {run}"
                        );
                    }
                }
                // 9: full serialize -> decode -> restart cycle!
                _ => {
                    now = now.saturating_add(rng.range(20) as u64);
                    let mut st = base_state.clone();
                    table.sync_to_state(&mut st);
                    let wire = encode_state_bytes(&st).expect("encode_state_bytes");
                    let decoded = decode_state_bytes(&wire).expect("decode_state_bytes");
                    assert_eq!(decoded, st);
                    let (reloaded, out_actual) =
                        GrantTable::from_state(&decoded, now).expect("from_state");
                    let out_ref = model.restart(now);
                    assert_eq!(out_actual, out_ref, "restart mismatch in run {run}");
                    table = reloaded;
                    open_channel_pool.clear();
                }
            }

            assert_matches_ref(&table, &model, NUM_APPS, NUM_DBS, now);
        }
    }
}

#[test]
fn grant_table_disk_restart_randomized_sequences() {
    let home = TempHome::new("disk-restart");
    let mut rng = Rng::new(0xD15C_0001);
    let mut state = build_state_fixture(4, 2);
    let mut table = GrantTable::new();
    let mut model = RefModel::new();
    let mut now = 1_700_000_000u64;

    for round in 0..40usize {
        for _ in 0..8 {
            let holder = 1 + rng.range(4) as u64;
            let db = db_id(1 + rng.range(2) as u8);
            let until = random_until(&mut rng, now);
            let choices = random_choices(&mut rng, false);
            let _ = table.issue(
                holder,
                GrantObject::Database(db),
                GrantSource::Install,
                until.clone(),
                choices.clone(),
                now,
            );
            let _ = model.issue(holder, db, GrantSource::Install, until, choices, now);

            if let Some(&pid) = model.grants.keys().next() {
                let recipient = 1 + rng.range(4) as u64;
                let u2 = random_until(&mut rng, now);
                let c2 = random_choices(&mut rng, true);
                let _ = table.pass_on(pid, recipient, u2.clone(), c2.clone(), now);
                let _ = model.pass_on(pid, recipient, u2, c2, now);
            }
        }

        // Persist to disk, drop StateStore, advance wall clock, reopen from disk.
        {
            let (mut store, _) = StateStore::open(home.path()).unwrap();
            table.sync_to_state(&mut state);
            let generation = store.save(&mut state).unwrap();
            assert_eq!(generation, (round + 1) as u64);
        }

        now += rng.range(30) as u64;
        let (_store, loaded) = StateStore::open(home.path()).unwrap();
        assert_eq!(loaded, state);
        let (reloaded, out_actual) = GrantTable::from_state(&loaded, now).unwrap();
        let out_ref = model.restart(now);
        assert_eq!(out_actual, out_ref);
        table = reloaded;
        assert_matches_ref(&table, &model, 4, 2, now);
    }
}

// ============================================================================
// 3. `timerfd` (`ExpiryTimer`) unit tests: past/zero timestamps & ECANCELED
// ============================================================================

#[test]
fn timerfd_never_arms_zero_or_past_and_handles_ecanceled_clock_jumps() {
    let mut table = GrantTable::new();
    let db = db_id(1);
    let now = 1_700_000_000u64;

    // Issue g1 expiring at now+10, pass on to g2 (Revoked), and g3 expiring at now+50.
    let g1 = table
        .issue(
            1,
            GrantObject::Database(db),
            GrantSource::Install,
            GrantUntil::Date(now + 10),
            GrantChoices {
                spaces: None,
                accepted_optional: Vec::new(),
                explicit_tables: Vec::new(),
                passed_on_name: None,
            },
            now,
        )
        .unwrap();
    let g2 = table
        .pass_on(
            g1,
            2,
            GrantUntil::Revoked,
            GrantChoices {
                spaces: None,
                accepted_optional: Vec::new(),
                explicit_tables: vec![sample_table_grant("tasks", None)],
                passed_on_name: None,
            },
            now,
        )
        .unwrap();
    let g3 = table
        .issue(
            3,
            GrantObject::Database(db),
            GrantSource::Install,
            GrantUntil::Date(now + 50),
            GrantChoices {
                spaces: None,
                accepted_optional: Vec::new(),
                explicit_tables: Vec::new(),
                passed_on_name: None,
            },
            now,
        )
        .unwrap();
    table.record_channel(g1, db, 1, now).unwrap();
    table.record_channel(g2, db, 2, now).unwrap();

    // 1. Initial sync at `now`: arms `now + 10` (strictly > now and > 0).
    let mut armed_log = Vec::new();
    let (out, set) = expire_and_sync_timer(&mut table, now, |t| {
        assert_ne!(t, Some(0), "must never pass 0 to TFD_TIMER_ABSTIME");
        if let Some(secs) = t {
            assert!(secs > now, "must never arm past/present timestamp");
        }
        armed_log.push(t);
        Ok(())
    });
    set.unwrap();
    assert!(out.is_empty());
    assert_eq!(armed_log, vec![Some(now + 10)]);

    // 2. ECANCELED (backward wall-clock jump to now - 500): nothing expires, re-arms `now + 10`.
    armed_log.clear();
    let (out, set) = handle_timer_read(&mut table, TimerRead::ClockJumped, now - 500, |t| {
        armed_log.push(t);
        Ok(())
    });
    set.unwrap();
    assert!(out.is_empty());
    assert_eq!(armed_log, vec![Some(now + 10)]);
    assert!(table.is_active(g1, now - 500));
    assert!(table.is_active(g2, now - 500));
    assert!(table.is_active(g3, now - 500));

    // 3. WouldBlock is a no-op and does not re-arm or revoke.
    armed_log.clear();
    let (out, set) = handle_timer_read(&mut table, TimerRead::WouldBlock, now + 100, |t| {
        armed_log.push(t);
        Ok(())
    });
    set.unwrap();
    assert!(out.is_empty());
    assert!(armed_log.is_empty());

    // 4. ECANCELED (forward wall-clock jump to now + 20): expires g1 AND its Revoked child g2,
    //    returns both channels, and re-arms `now + 50` (for g3).
    armed_log.clear();
    let (out, set) = handle_timer_read(&mut table, TimerRead::ClockJumped, now + 20, |t| {
        armed_log.push(t);
        Ok(())
    });
    set.unwrap();
    assert_eq!(
        out.revoked_grants.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![g1, g2]
    );
    assert_eq!(
        out.closed_channels
            .iter()
            .map(|c| c.number)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(armed_log, vec![Some(now + 50)]);

    // 5. ECANCELED (forward jump past all remaining grants): expires g3 and DISARMS (`None`). Setting
    //    the timer fails, and the caller learns both.
    armed_log.clear();
    let (out, set) = handle_timer_read(&mut table, TimerRead::ClockJumped, now + 100, |t| {
        armed_log.push(t);
        Err(std::io::Error::from_raw_os_error(libc::ECANCELED))
    });
    assert_eq!(set.unwrap_err().raw_os_error(), Some(libc::ECANCELED));
    assert_eq!(
        out.revoked_grants.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![g3]
    );
    assert_eq!(armed_log, vec![None]);

    // 6. Direct `ExpiryTimer::set_target(Some(0), true)` refuses `0`, while `Date(0)` loaded via
    //    `BrokerState` expires immediately and disarms.
    let mut real_timer = ExpiryTimer::new().unwrap();
    assert!(real_timer.set_target(Some(0), true).is_err());
    assert!(real_timer.kernel_remaining().unwrap().is_none());

    let mut st = build_state_fixture(1, 1);
    st.next_grant_id = 2;
    st.grants.push(GrantRecord {
        id: 1,
        holder: 1,
        object: GrantObject::Database(db),
        from: GrantSource::Install,
        until: GrantUntil::Date(0),
        choices: GrantChoices {
            spaces: None,
            accepted_optional: Vec::new(),
            explicit_tables: Vec::new(),
            passed_on_name: None,
        },
    });
    let (mut loaded_tbl, startup_expired) = GrantTable::from_state(&st, 0).unwrap();
    assert_eq!(startup_expired.revoked_grants.len(), 1);
    assert!(loaded_tbl.is_empty());
    real_timer
        .sync_with_grants(&mut loaded_tbl, 0, true)
        .1
        .unwrap();
    assert_eq!(real_timer.armed_unix_secs(), None);
    assert!(real_timer.kernel_remaining().unwrap().is_none());

    // 7. Issuing Date(0) or Date(now) fails with AlreadyExpired.
    assert!(matches!(
        loaded_tbl.issue(
            1,
            GrantObject::Database(db),
            GrantSource::Install,
            GrantUntil::Date(0),
            GrantChoices {
                spaces: None,
                accepted_optional: Vec::new(),
                explicit_tables: Vec::new(),
                passed_on_name: None,
            },
            now,
        ),
        Err(GrantError::AlreadyExpired { expiry: 0, .. })
    ));

    // 8. Real kernel `timerfd` arm/disarm check.
    let future = now_unix_secs() + 3600;
    real_timer.set_target(Some(future), true).unwrap();
    let rem = real_timer
        .kernel_remaining()
        .unwrap()
        .expect("timer must be armed in kernel");
    assert!(
        rem >= Duration::from_secs(3590) && rem <= Duration::from_secs(3605),
        "unexpected remaining duration: {rem:?}"
    );
    real_timer.set_target(None, false).unwrap();
    assert!(real_timer.kernel_remaining().unwrap().is_none());
}

// ============================================================================
// 4. Live `BrokerLoop` tests: 0 idle wakeups, 1s expiry, AppCloses, Once, race
// ============================================================================

fn read_thread_wakeups_and_cpu(tid: i32) -> (u64, u64) {
    let pid = std::process::id();
    let status = fs::read_to_string(format!("/proc/{pid}/task/{tid}/status")).unwrap();
    let mut vol = 0u64;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("voluntary_ctxt_switches:") {
            vol = rest.trim().parse().unwrap();
        }
    }
    let sched = fs::read_to_string(format!("/proc/{pid}/task/{tid}/schedstat")).unwrap();
    let cpu_ns: u64 = sched.split_whitespace().next().unwrap().parse().unwrap();
    (vol, cpu_ns)
}

#[test]
fn idle_broker_with_one_hour_expiring_grant_wakes_up_zero_times() {
    let (broker_sock, app_sock) = ChannelPair::service_to_app().unwrap();
    let db = synthetic_fixed_db_id("tasks");
    let now = now_unix_secs();
    let one_hour_later = now + 3600;

    let mut grants = GrantTable::new();
    grants
        .issue(
            1,
            GrantObject::Database(db),
            GrantSource::Install,
            GrantUntil::Date(one_hour_later),
            GrantChoices {
                spaces: None,
                accepted_optional: Vec::new(),
                explicit_tables: Vec::new(),
                passed_on_name: None,
            },
            now,
        )
        .unwrap();

    let mut db_name_map = HashMap::new();
    db_name_map.insert("tasks".to_owned(), db);

    let mut bloop = BrokerLoop::spawn(InitialBrokerState {
        app_channels: vec![(1, broker_sock)],
        store_channels: Vec::new(),
        listeners: Vec::new(),
        processes: Arc::new(Mutex::new(ProcessTable::default())),
        grants,
        db_name_map,
    })
    .unwrap();

    // Complete v2 handshake so the broker channel is settled and completely idle.
    let app_loop = AppLoop::spawn(|| {}).unwrap();
    let ch = app_loop.add_channel(app_sock, BROKER_VERSION, ChannelMode::AppToService);
    assert_eq!(ch.wait_handshake(), Ok(BROKER_VERSION));

    // Verify timerfd is genuinely armed in the kernel for ~1 hour from now.
    assert_eq!(bloop.timer_armed_secs(), Some(one_hour_later));
    let rem = bloop
        .timer_kernel_remaining()
        .expect("timerfd must be armed");
    assert!(
        rem >= Duration::from_secs(3590) && rem <= Duration::from_secs(3605),
        "expected ~1h remaining, got {rem:?}"
    );
    let tid = bloop.thread_tid().expect("broker thread tid");

    // Allow control-cmd wakeup to settle cleanly into epoll_wait(..., -1).
    thread::sleep(Duration::from_millis(150));
    let (vol_before, cpu_before) = read_thread_wakeups_and_cpu(tid);

    // Stay completely idle for 2 seconds with the 1-hour timerfd armed.
    thread::sleep(Duration::from_secs(2));
    let (vol_after, cpu_after) = read_thread_wakeups_and_cpu(tid);

    let delta_vol = vol_after.saturating_sub(vol_before);
    let delta_cpu = cpu_after.saturating_sub(cpu_before);
    assert_eq!(
        delta_vol, 0,
        "idle broker with 1-hour expiring grant woke up {delta_vol} times!"
    );
    assert_eq!(
        delta_cpu, 0,
        "idle broker with 1-hour expiring grant used {delta_cpu} ns CPU!"
    );

    ch.close();
    app_loop.shutdown();
    bloop.shutdown();
}

#[test]
fn live_broker_loop_one_second_date_expiry_revokes_parent_and_passed_on_child() {
    let (b_sock1, a_sock1) = ChannelPair::service_to_app().unwrap();
    let (b_sock2, a_sock2) = ChannelPair::service_to_app().unwrap();
    let db = synthetic_fixed_db_id("tasks");
    let now = now_unix_secs();
    let expiry = now + 2;

    let mut grants = GrantTable::new();
    let g1 = grants
        .issue(
            1,
            GrantObject::Database(db),
            GrantSource::Install,
            GrantUntil::Date(expiry),
            GrantChoices {
                spaces: None,
                accepted_optional: Vec::new(),
                explicit_tables: Vec::new(),
                passed_on_name: None,
            },
            now,
        )
        .unwrap();
    let g2 = grants
        .pass_on(
            g1,
            2,
            GrantUntil::Revoked,
            GrantChoices {
                spaces: None,
                accepted_optional: Vec::new(),
                explicit_tables: vec![sample_table_grant("tasks", None)],
                passed_on_name: Some("tasks".into()),
            },
            now,
        )
        .unwrap();

    let mut db_name_map = HashMap::new();
    db_name_map.insert("tasks".to_owned(), db);

    let mut bloop = BrokerLoop::spawn(InitialBrokerState {
        app_channels: vec![(1, b_sock1), (2, b_sock2)],
        store_channels: Vec::new(),
        listeners: Vec::new(),
        processes: Arc::new(Mutex::new(ProcessTable::default())),
        grants,
        db_name_map,
    })
    .unwrap();

    let app_loop = AppLoop::spawn(|| {}).unwrap();
    let ch1 = app_loop.add_channel(a_sock1, BROKER_VERSION, ChannelMode::AppToService);
    let ch2 = app_loop.add_channel(a_sock2, BROKER_VERSION, ChannelMode::AppToService);
    assert_eq!(ch1.wait_handshake(), Ok(BROKER_VERSION));
    assert_eq!(ch2.wait_handshake(), Ok(BROKER_VERSION));

    assert!(bloop.has_active_grant(1, db));
    assert!(bloop.has_active_grant(2, db));
    assert_eq!(bloop.timer_armed_secs(), Some(expiry));

    // Wait for the kernel `timerfd` to fire and revoke both g1 and g2.
    let ev1 = wait_for_revoked_event(&ch1, Duration::from_secs(5));
    let ev2 = wait_for_revoked_event(&ch2, Duration::from_secs(5));
    assert_revoked(&ev1, g1);
    assert_revoked(&ev2, g2);

    assert!(!bloop.has_active_grant(1, db));
    assert!(!bloop.has_active_grant(2, db));
    assert_eq!(bloop.timer_armed_secs(), None);
    assert!(bloop.timer_kernel_remaining().is_none());

    // Subsequent requests get Denied.
    let client1 = BrokerClient::new(ch1);
    let client2 = BrokerClient::new(ch2);
    assert!(matches!(
        client1.request_database("tasks".into()).unwrap(),
        BrokerRequestDatabaseReply::Denied
    ));
    assert!(matches!(
        client2.request_database("tasks".into()).unwrap(),
        BrokerRequestDatabaseReply::Denied
    ));

    client1.into_inner().close();
    client2.into_inner().close();
    app_loop.shutdown();
    bloop.shutdown();
}

#[test]
fn an_app_that_floods_its_channel_holds_up_nobody() {
    let hello = Hello {
        interface_version: BROKER_VERSION,
    }
    .encode()
    .unwrap();
    let (broker, hostile) = ChannelPair::service_to_app().unwrap();
    let (broker2, honest) = ChannelPair::service_to_app().unwrap();
    let (broker3, talker) = ChannelPair::service_to_app().unwrap();
    let mut bloop = BrokerLoop::spawn(InitialBrokerState {
        app_channels: vec![(1, broker), (2, broker2), (3, broker3)],
        store_channels: Vec::new(),
        listeners: Vec::new(),
        processes: Arc::new(Mutex::new(ProcessTable::default())),
        grants: GrantTable::new(),
        db_name_map: HashMap::new(),
    })
    .unwrap();

    // The broker has nothing to hear from apps, so one that reports events is closed.
    (talker.send_frame(FrameHeader::hello(), &hello, &[])).unwrap();
    (talker.send_frame(FrameHeader::event(1, 0), &[], &[])).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while !matches!(talker.recv_frame().unwrap(), RecvOutcome::Closed) {
        assert!(Instant::now() < until, "the broker listens to events");
        thread::sleep(Duration::from_millis(1));
    }

    // Cancels of a call that is over cost the sender nothing and get no answer.
    (hostile.send_frame(FrameHeader::hello(), &hello, &[])).unwrap();
    (hostile.send_frame(FrameHeader::call(u16::MAX, 1, 0, 0), &[], &[])).unwrap();
    let (hostile, stop) = (Arc::new(hostile), Arc::new(AtomicBool::new(false)));
    let floods: Vec<_> = (0..3)
        .map(|_| {
            let (hostile, stop) = (Arc::clone(&hostile), Arc::clone(&stop));
            thread::spawn(move || {
                let mut sent = 0;
                while !stop.load(Ordering::Relaxed) {
                    let cancel = hostile.send_frame(FrameHeader::cancel(1), &[], &[]);
                    sent += u64::from(cancel.is_ok());
                }
                sent
            })
        })
        .collect();

    let (done, is_done) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let app_loop = AppLoop::spawn(|| {}).unwrap();
        let channel = app_loop.add_channel(honest, BROKER_VERSION, ChannelMode::AppToService);
        let client = BrokerClient::new(channel);
        for _ in 0..100 {
            let reply = client.request_database("tasks".into()).unwrap();
            assert!(matches!(reply, BrokerRequestDatabaseReply::Denied));
        }
        bloop.shutdown();
        done.send(()).unwrap();
    });
    let in_time = is_done.recv_timeout(Duration::from_secs(20));
    stop.store(true, Ordering::Relaxed);
    let sent: u64 = floods.into_iter().map(|it| it.join().unwrap()).sum();
    in_time.expect("the flood has kept the thread of the broker");
    assert!(sent > 1_000, "only {sent} frames were sent");
}

#[test]
fn revocation_before_the_peer_hello_waits_for_version_negotiation() {
    let (broker, app) = ChannelPair::service_to_app().unwrap();
    let db = synthetic_fixed_db_id("tasks");
    let mut grants = GrantTable::new();
    let grant = grants
        .issue(
            1,
            GrantObject::Database(db),
            GrantSource::Prompt,
            GrantUntil::Revoked,
            GrantChoices {
                spaces: None,
                accepted_optional: vec![],
                explicit_tables: vec![],
                passed_on_name: None,
            },
            now_unix_secs(),
        )
        .unwrap();
    let mut bloop = BrokerLoop::spawn(InitialBrokerState {
        app_channels: vec![(1, broker)],
        store_channels: vec![],
        listeners: vec![],
        processes: Arc::new(Mutex::new(ProcessTable::default())),
        grants,
        db_name_map: HashMap::from([("tasks".into(), db)]),
    })
    .unwrap();
    // Force revocation before the broker knows that this peer has connected.
    assert!(!bloop.revoke_grant(grant).is_empty());
    let driver = AppLoop::spawn(|| {}).unwrap();
    let channel = driver.add_channel(app, BROKER_VERSION, ChannelMode::AppToService);
    assert_eq!(channel.wait_handshake(), Ok(BROKER_VERSION));
    let client = BrokerClient::new(channel);
    assert!(matches!(
        client.request_database("tasks".into()).unwrap(),
        BrokerRequestDatabaseReply::Denied
    ));
    let channel = client.into_inner();
    assert_revoked(
        &wait_for_revoked_event(&channel, Duration::from_secs(2)),
        grant,
    );
    assert!(channel.try_recv_event().is_none());
    channel.close();
    driver.shutdown();
    bloop.shutdown();
}

#[test]
fn live_broker_loop_app_closes_revokes_derived_grant_on_other_app() {
    let (b_sock1, a_sock1) = ChannelPair::service_to_app().unwrap();
    let (b_sock2, a_sock2) = ChannelPair::service_to_app().unwrap();
    let db = synthetic_fixed_db_id("tasks");
    let now = now_unix_secs();

    let mut grants = GrantTable::new();
    let g1 = grants
        .issue(
            1,
            GrantObject::Database(db),
            GrantSource::Prompt,
            GrantUntil::AppCloses,
            GrantChoices {
                spaces: None,
                accepted_optional: Vec::new(),
                explicit_tables: Vec::new(),
                passed_on_name: None,
            },
            now,
        )
        .unwrap();
    let g2 = grants
        .pass_on(
            g1,
            2,
            GrantUntil::Revoked,
            GrantChoices {
                spaces: None,
                accepted_optional: Vec::new(),
                explicit_tables: vec![sample_table_grant("tasks", None)],
                passed_on_name: Some("tasks".into()),
            },
            now,
        )
        .unwrap();

    let mut db_name_map = HashMap::new();
    db_name_map.insert("tasks".to_owned(), db);

    let mut bloop = BrokerLoop::spawn(InitialBrokerState {
        app_channels: vec![(1, b_sock1), (2, b_sock2)],
        store_channels: Vec::new(),
        listeners: Vec::new(),
        processes: Arc::new(Mutex::new(ProcessTable::default())),
        grants,
        db_name_map,
    })
    .unwrap();

    let app_loop = AppLoop::spawn(|| {}).unwrap();
    let ch1 = app_loop.add_channel(a_sock1, BROKER_VERSION, ChannelMode::AppToService);
    let ch2 = app_loop.add_channel(a_sock2, BROKER_VERSION, ChannelMode::AppToService);
    assert_eq!(ch1.wait_handshake(), Ok(BROKER_VERSION));
    assert_eq!(ch2.wait_handshake(), Ok(BROKER_VERSION));

    // Close app 1's broker channel -> revokes g1 (AppCloses) AND g2 (PassedOnBy(g1)).
    ch1.close();
    let ev2 = wait_for_revoked_event(&ch2, Duration::from_secs(3));
    assert_revoked(&ev2, g2);
    assert!(!bloop.has_active_grant(1, db));
    assert!(!bloop.has_active_grant(2, db));

    ch2.close();
    app_loop.shutdown();
    bloop.shutdown();
}

#[test]
fn live_broker_loop_once_grant_and_inflight_add_app_revoke_race() {
    // Part A: `Once` grant succeeds on first `RequestDatabase`, then is immediately revoked so a
    // second `RequestDatabase` gets `Denied`.
    let (b_app_sock, app_sock) = ChannelPair::service_to_app().unwrap();
    let (b_store_sock, store_sock) = ChannelPair::service_to_app().unwrap();
    let db = synthetic_fixed_db_id("tasks");
    let now = now_unix_secs();

    let mut grants = GrantTable::new();
    let g_once = grants
        .issue(
            1,
            GrantObject::Database(db),
            GrantSource::Picked,
            GrantUntil::Once,
            GrantChoices {
                spaces: None,
                accepted_optional: Vec::new(),
                explicit_tables: Vec::new(),
                passed_on_name: None,
            },
            now,
        )
        .unwrap();

    let mut bloop = BrokerLoop::spawn(InitialBrokerState {
        app_channels: vec![(1, b_app_sock)],
        store_channels: vec![("tasks".into(), b_store_sock)],
        listeners: Vec::new(),
        processes: Arc::new(Mutex::new(ProcessTable::default())),
        grants,
        db_name_map: HashMap::new(),
    })
    .unwrap();

    // Run a tiny mock store on a background thread that answers `AddApp` with `Ok`.
    let store_thread = thread::spawn(move || {
        let mut st = ChannelState::new(ChannelMode::AppToService, 1);
        let _ = st.flush_to_socket(&store_sock);
        let mut buf = [0u8; frt_ipc::MAX_MESSAGE_BYTES];
        let mut pfd = libc::pollfd {
            fd: store_sock.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            pfd.revents = 0;
            let rc = unsafe { libc::poll(&mut pfd, 1, 200) };
            if rc <= 0 {
                continue;
            }
            match store_sock.recv_into(&mut buf) {
                Ok(RecvBorrow::Frame {
                    header,
                    payload,
                    handles,
                }) => {
                    let payload = payload.to_vec();
                    if let Ok(ProtocolEvent::IncomingCall {
                        call_id,
                        method,
                        payload,
                        handles,
                        ..
                    }) = st.on_frame(header, payload, handles, Instant::now())
                    {
                        let decoded = StoreControlCall::decode(1, method, &payload, handles)
                            .expect("valid StoreControlCall");
                        assert!(matches!(
                            decoded,
                            StoreControlCall::AddApp { app_id: 1, .. }
                        ));
                        let (_, rbytes, rhandles) =
                            StoreControlReply::AddApp(StoreControlAddAppReply::Ok)
                                .encode(1)
                                .unwrap();
                        st.send_reply_final(call_id, &rbytes, rhandles).unwrap();
                        let _ = st.flush_to_socket(&store_sock);
                        break;
                    }
                    let _ = st.flush_to_socket(&store_sock);
                }
                Ok(RecvBorrow::Closed) | Err(_) => break,
                Ok(RecvBorrow::WouldBlock) => {}
            }
        }
    });

    let app_loop = AppLoop::spawn(|| {}).unwrap();
    let ch = app_loop.add_channel(app_sock, BROKER_VERSION, ChannelMode::AppToService);
    assert_eq!(ch.wait_handshake(), Ok(BROKER_VERSION));
    let client = BrokerClient::new(ch);

    let r1 = client.request_database("tasks".into()).unwrap();
    assert!(matches!(r1, BrokerRequestDatabaseReply::Granted { .. }));
    let ch = client.into_inner();
    let ev = wait_for_revoked_event(&ch, Duration::from_secs(3));
    assert_revoked(&ev, g_once);
    assert_eq!(bloop.open_channel_count(), 0);

    let client = BrokerClient::new(ch);
    let r2 = client.request_database("tasks".into()).unwrap();
    assert!(matches!(r2, BrokerRequestDatabaseReply::Denied));

    client.into_inner().close();
    app_loop.shutdown();
    bloop.shutdown();
    store_thread.join().unwrap();

    // Part B: Revoking a grant while `AddApp` is in flight denies the app and records 0 channels.
    let (b_app_sock, app_sock) = ChannelPair::service_to_app().unwrap();
    let (b_store_sock, store_sock) = ChannelPair::service_to_app().unwrap();
    let mut grants = GrantTable::new();
    let g_race = grants
        .issue(
            1,
            GrantObject::Database(db),
            GrantSource::Install,
            GrantUntil::Revoked,
            GrantChoices {
                spaces: None,
                accepted_optional: Vec::new(),
                explicit_tables: Vec::new(),
                passed_on_name: None,
            },
            now_unix_secs(),
        )
        .unwrap();

    let mut bloop = BrokerLoop::spawn(InitialBrokerState {
        app_channels: vec![(1, b_app_sock)],
        store_channels: vec![("tasks".into(), b_store_sock)],
        listeners: Vec::new(),
        processes: Arc::new(Mutex::new(ProcessTable::default())),
        grants,
        db_name_map: HashMap::new(),
    })
    .unwrap();

    let (tx_got_add, rx_got_add) = std::sync::mpsc::channel();
    let (tx_release, rx_release) = std::sync::mpsc::channel();
    let store_thread = thread::spawn(move || {
        let mut st = ChannelState::new(ChannelMode::AppToService, 1);
        let _ = st.flush_to_socket(&store_sock);
        let mut buf = [0u8; frt_ipc::MAX_MESSAGE_BYTES];
        let mut pfd = libc::pollfd {
            fd: store_sock.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            pfd.revents = 0;
            let rc = unsafe { libc::poll(&mut pfd, 1, 200) };
            if rc <= 0 {
                continue;
            }
            match store_sock.recv_into(&mut buf) {
                Ok(RecvBorrow::Frame {
                    header,
                    payload,
                    handles,
                }) => {
                    let payload = payload.to_vec();
                    if let Ok(ProtocolEvent::IncomingCall {
                        call_id,
                        method,
                        payload,
                        handles,
                        ..
                    }) = st.on_frame(header, payload, handles, Instant::now())
                    {
                        let _ = StoreControlCall::decode(1, method, &payload, handles).unwrap();
                        tx_got_add.send(()).unwrap();
                        // Hold reply until broker revokes the grant!
                        rx_release.recv().unwrap();
                        let (_, rbytes, rhandles) =
                            StoreControlReply::AddApp(StoreControlAddAppReply::Ok)
                                .encode(1)
                                .unwrap();
                        st.send_reply_final(call_id, &rbytes, rhandles).unwrap();
                        let _ = st.flush_to_socket(&store_sock);
                        break;
                    }
                    let _ = st.flush_to_socket(&store_sock);
                }
                Ok(RecvBorrow::Closed) | Err(_) => break,
                Ok(RecvBorrow::WouldBlock) => {}
            }
        }
    });

    let app_loop = AppLoop::spawn(|| {}).unwrap();
    let ch = app_loop.add_channel(app_sock, BROKER_VERSION, ChannelMode::AppToService);
    assert_eq!(ch.wait_handshake(), Ok(BROKER_VERSION));

    let app_thread = thread::spawn(move || {
        let client = BrokerClient::new(ch);
        let reply = client.request_database("tasks".into()).unwrap();
        client.into_inner().close();
        reply
    });

    // Wait until mock store has received `AddApp`, then revoke BEFORE letting the store reply!
    rx_got_add
        .recv_timeout(Duration::from_secs(3))
        .expect("store did not receive AddApp");
    let outcome = bloop.revoke_grant(g_race);
    assert_eq!(outcome.revoked_grants.len(), 1);
    tx_release.send(()).unwrap();

    let reply = app_thread.join().unwrap();
    assert!(
        matches!(reply, BrokerRequestDatabaseReply::Denied),
        "in-flight AddApp after revoke must yield Denied, got {reply:?}"
    );
    assert_eq!(bloop.open_channel_count(), 0);

    app_loop.shutdown();
    bloop.shutdown();
    store_thread.join().unwrap();
}

/// Events can carry handles, so they cannot be compared as a whole.
#[track_caller]
fn assert_revoked(event: &BrokerEvent, expected: u64) {
    assert!(
        matches!(event, BrokerEvent::Revoked { grant } if *grant == expected),
        "not grant {expected}: {event:?}"
    );
}

fn wait_for_revoked_event(ch: &frt_ipc::AppChannel, timeout: Duration) -> BrokerEvent {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(ev) = ch.try_recv_event() {
            return BrokerEvent::decode(BROKER_VERSION, ev.event_id, &ev.payload, ev.handles)
                .expect("decode BrokerEvent::Revoked");
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for BrokerEvent::Revoked"
        );
        thread::sleep(Duration::from_millis(10));
    }
}
