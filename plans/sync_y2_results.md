# Results: synchronization Y2 — identity, encryption, joining and removing

Belongs to the [plan](sync_y2_plan.md). Implemented across phases A through G on 2026-12-26 (`frt-sync`, `frt-store`, `frt-broker`, `frt-sim`), built and measured against `fdb` `c29dba3b`, with final workspace checks verified after updating `fdb` to `40fd52cf`.

## Summary and decision

**The design holds.** Every one of the five Phase G decision criteria in [section 11 of the plan](sync_y2_plan.md#11-g--measure-and-decide) passes with comfortable margin on real local disk with `sync_on_commit = true`:

| Decision criterion | Threshold | Measured (Y2) | Result |
| --- | --- | --- | --- |
| Receive 1 entry with 100 own changes (Ed25519 `verify_strict` + XChaCha20-Poly1305 + `LtHash16` + disk sync) | <= 16 ms | **8.02 ms** median (95 %: 10.53 ms; 100k tasks, 16 MiB cache) / **8.29 ms** on 10M tasks | **Pass** (even with 3.35 ms VM `fsync`) |
| Catch up 10,000 entries in batched envelopes (500/envelope) | >= 2,000 entries/s | **6,373 entries/s** wall (**6,622 entries/s** device; 1.6 s total) | **Pass** (3.2x margin) |
| Rotate epoch key for 1,000 devices (HPKE + owner Ed25519 + wire encoding) | <= 1 s | **278.1 ms** median (max 279.6 ms), **232.1 KB** total wire | **Pass** (3.6x margin) |
| `LtHash16` overhead on 10,000 rows | <= 50 ms | **23.5 ms** (10k inserts) / **47.0 ms** (10k updates, 20k row hashes) | **Pass** |
| All tests in [`frt_sync.md#12`](../specs/frt_sync.md#12-what-a-hostile-member-can-do) (`--test sync-hostile`) | All pass | **10 / 10 passed** in 2.0 s | **Pass** |

## A — Cryptographic primitives, identity certificates and `LtHash16`

**Done** in commit `d6f1f30`.

- Pure-Rust dependencies added to `frt-sync`: `ed25519-dalek` 2.x (strict verification via `verify_strict`), `x25519-dalek` 2.x (low-order point validation via `was_contributory()`), `chacha20poly1305` (`XChaCha20Poly1305` with fresh 24-byte OS-random nonces and mandatory AAD), `hpke` 0.13 (RFC 9180 single-shot `DHKEM(X25519, HKDF-SHA256)`, `HKDF-SHA256`, `ChaCha20Poly1305`), `zeroize`, `getrandom`.
- All secret types (`PersonSecret`, `DeviceSecret`, `ConnectionSecret`, `EpochKey`, `InviteSecret`) implement `ZeroizeOnDrop` and redact `Debug`.
- Every signature and KDF enforces an explicit `"frt v1 "` domain separation label.
- `identity.rs`: strictly canonical `DeviceCert`, `ConnectionCert`, 6-digit uniform BLAKE3-XOF SAS `pairing_code`, `Invitation`, and keyed-MAC `JoinRequest`.
- `hash.rs`: replaced XOR row hash with `LtHash16` (1,024 x `u16` = 2,048-byte homomorphic multiset state, 32-byte BLAKE3 digest).

| Exit check | Result |
| --- | --- |
| Official test vectors (RFC 8032 Ed25519, draft-irtf-cfrg-xchacha, RFC 9180 HPKE A.2.1) | All pass |
| Weak / small-order Ed25519 & X25519 keys, small-order `R` (valid under non-strict `verify`, rejected by `verify_strict`), wrong domain | All rejected |
| `LtHash16` matches fresh recomputation across 100,000 random inserts/updates/deletes | Passed, zero drift |

## B — Envelopes, HPKE key wraps and home signatures

**Done** in commit `d6b1819`.

- `envelope.rs`:
  - `Envelope`: batches 1 to 500 canonical payloads under one XChaCha20-Poly1305 encryption (full 108-byte header as AAD) and one Ed25519 device signature.
  - `EpochKeyPackage`: HPKE-sealed 32-byte `EpochKey` bound to `(space, epoch, recipient_device)` in HPKE `info` and `(space, epoch, owner, recipient_device)` in AAD, signed by an owner's `PersonKey` (232 bytes encoded).
  - `OrderBatch` and `HomeCheckpoint`: home-signed batch headers covering `(space_tag, term, first_number, before_hash, after_hash, [envelope_hashes])` plus trailing checkpoint signature, enabling blind-home ordering in O2 without decrypting envelopes.
- All structures enforce single canonical encoding and reject truncation, trailing bytes, and any bit flip.

## C — Governance entries, roles and `DeviceKey` migration

**Done** in commit `a3cd554`.

- `governance.rs`: `Role { Reader, Writer, Owner }`, `GovOp` (`AddMember`, `SetRole`, `RemoveMember`, `AddDevice`, `RemoveDevice`), `SignedGovOp` bound to `(space, device, device_number)` and signed by `PersonKey`, `LogPayload { Data, Governance }`, and deterministic `SpaceMembers` state machine shared by `ordered.rs` and `frt-sim`'s simple reference.
- Migrated `DeviceId` -> `DeviceKey` across `frt-sync`, `frt-store`, `frt-broker`, and `frt-sim`.
- Updated `tx.rs`, `tx_mem.rs`, and `tx_fdb.rs` with the 8 store tables (`frt_space`, `frt_outbox`, `frt_log`, `frt_seen`, `frt_members`, `frt_devices`, `frt_epochs`, `frt_invites`) plus `term`, `epoch`, `checkpoint_sig`, and 2 KiB `row_lthash`.
- Verified all `frt-store` S1 tests and 50,000 memory + 500 `fdb` + 500 `apps` `frt-sim` runs remained green after migration.

## D — Signed exchange, Byzantine-safe `Stop` and flood limits

**Done** in commit `9f6b7db`.

- `limits.rs`: deterministic (`now_ms`) per-device `FloodGuard` (message, envelope, byte token buckets, max changes per round, in-flight byte cap) and `FairQueue`.
- `message.rs`: signed `WireMessage` wrapping all 7 canonical `Message` variants (`Have`, `Changes`, `Entries`, `KeyWrap`, `JoinRequest`, `JoinResponse`, `RemovedNotice`), decoded without `&Schema`.
- `ordered.rs` & `envelope.rs`: added `OrderedItem { envelope, skip, take }` so multi-item envelopes split cleanly across `MAX_PORTION_ROW_BYTES` without breaking author signatures, and `OrderSigRecord::Batch / Ref` so each `OrderBatch` is stored once per batch head in `frt_log`.
- `exchange.rs`:
  - Wire signatures and active membership are checked **before** mutating state or debiting flood quotas.
  - **Byzantine-safe `Stop` rules ([D5](sync_y2_plan.md#4-decisions)):** `HistoriesDiffer` and `NumberUsedTwice` trigger only from home-signed `HomeCheckpoint` / `OrderBatch` proofs; `RowsDiffer` triggers only from the authenticated home's `Have` at a matching verified checkpoint; Home's `ends` map updates only from home-verified checkpoints so a rogue peer cannot freeze the home.
- **Bug caught by Y1 random runs (seed 8914):** after Home returned to an old copy and re-batched `[1..=2]` overlapping an earlier `[1..=1]`, `Session::entries` packed non-contiguous batches into one `Entries` message. Fixed by splitting on non-contiguous `first_number` / `before_hash` and added `seed_8914_memory` regression test.

## E — Joining via `fdb` snapshots and member/device removal

**Done** in commit `64e2a74` (with concurrent-drop retry added in Phase G).

- `join.rs`:
  - `preview_space`, `create_invitation`, `redeem_invitation` (atomically marks `used = true` in the same transaction as `AddMember` + `AddDevice`).
  - `join_from_donor`: wraps `fdb::ingest::DatabaseSource` over `fdb::Subscription` (`ReplicationScope::Tables` filtered by `space = X`, `name_prefix = "join_<space>_"`), encrypts every `fdb::Frame` under the space's current `EpochKey`, verifies joiner authorization before opening the CDC slot **and** before every frame chunk (aborting immediately and dropping the CDC slot on mid-copy removal), reverses the donor's unconfirmed `frt_outbox`, imports shared tables in **5,000-row portions** smallest-table-first, verifies `LtHash16`, atomically installs space metadata, and drops both the temporary subscription and the donor's CDC slot.
  - `cleanup_partial_join`, `join_in_memory`, `remove_member`, `remove_device`, and `purge_removed_space` (5,000-row portions preserving other spaces).
- **Bug caught by Phase G concurrent-write join benchmark:** when another space on the joiner's `fdb::Database` commits concurrently, `drop_subscription(OnDrop::Drop)` can fail transiently with `"cannot drop table ... while transactions are active"`. Added `drop_subscription_with_retry` in `join.rs` plus unit test `join_succeeds_under_concurrent_writes_on_another_space`.

## F — Prove that it holds

**Done** in commit `926696b`.

### 1. Hostile-member suite (`--test sync-hostile`)

All 10 dedicated tests in `crates/frt-sim/src/hostile.rs` covering every row of [`frt_sync.md#12`](../specs/frt_sync.md#12-what-a-hostile-member-can-do) pass in 2.0 s:

1. `reader_cannot_change_rows`
2. `writer_cannot_run_owner_governance`
3. `forged_change_in_anas_name_is_rejected` (wrong signature, altered AAD, altered number, small-order Ed25519/X25519 keys, forged `DeviceCert`)
4. `hostile_member_cannot_stop_space_with_spoofed_have_or_entries`
5. `equivocating_home_is_caught_with_histories_differ`
6. `home_omitting_a_number_is_caught_with_number_missing`
7. `delayed_change_stays_unconfirmed`
8. `flooding_device_is_rate_limited_and_removed_by_owner`
9. `short_change_touching_many_long_rows_does_not_apply_over_envelopes`
10. `removed_member_cannot_decrypt_new_epoch_or_apply_changes` (also checks invite single-use, donor outbox reversal, mid-join removal abort, and zero CDC slot leaks)

### 2. Extended Y2 random runs

2 to 6 devices with real Ed25519 signatures, XChaCha20-Poly1305 envelopes, HPKE epoch rotations, mid-run `fdb::Subscription` joins, role changes, member removals, crashes at all 4 moments, lost/repeated messages, and hostile packets injected by rogue peers. Every `fdb` run also replays in memory side by side and compares semantic message fingerprints and final state against the deterministic `Reference` + `SpaceMembers` model.

| Suite | Runs | Total steps | Failures | Key Y2 events exercised |
| --- | --- | --- | --- | --- |
| `world` (`fdb`, 16 shards, 5m54s) | **10,000** | 395,477 | **0** | 10,322 role changes, 2,669 mid-run `fdb` joins (0 leaked CDC slots), 4,034 removals + rotations, 10,847 hostile packets rejected, 15,374 crashes |
| `world` (`memory`, 16 shards, 27m16s) | **200,000** | 7,908,880 | **0** | 202,043 role changes, 54,053 mid-run joins, 81,179 removals + rotations, 217,590 hostile packets rejected, 305,542 crashes |
| `old-copies` (`fdb` + `memory`) | **500** `fdb` + **50,000** `memory` | ~2.0M | **0** | All runs either converged or stopped cleanly with `HistoriesDiffer` / `NumberUsedTwice`; 0 `RowsDiffer` |
| `changes`, `device`, `apps` (`fdb`) | **500** each | — | **0** | Full Y1 + S1 regression check |

**Real protocol bugs found and fixed by extended Y2 random runs:**

1. **Snapshot joiner meeting a lagging peer (`seed_3_snapshot_joiner_meets_lagging_peer`):** A device that joined via snapshot at `log_number = k` has no `frt_log` rows for `1..=k`; `Session::entries` returned `Error::Bug` instead of `Ok(None)`. Fixed so snapshot joiners politely decline serving pre-snapshot entries.
2. **Out-of-order multi-epoch `KeyWrap` and LIFO undecryptable-entry ping-pong (`seed_74_out_of_order_multi_epoch_key_wraps`, `seed_21_lifo_entries_with_epoch_rotation`):** Under multiple consecutive removals with `latest_first: true`: (a) `best_epoch_in_map` advertised an out-of-order newer epoch `> meta.epoch`, hiding a missing intermediate epoch key; (b) `Session::on_have` sent future-epoch `Entries` alongside `KeyWrap`, triggering undecryptable-entry ping-pongs under LIFO delivery that exhausted `FloodGuard` before the buried `KeyWrap` was processed; and (c) Home restarting after a removal needed to re-wrap stored epochs for offline peers. Fixed by clamping `best_epoch_in_map` to `..=target_epoch`, delivering one missing epoch `KeyWrap` per round-trip, tagging `Entries` with `have.space_tag`, restricting `entries()` to batches with `epoch <= have.epoch`, and re-queuing stored rotated epoch wraps when the owner reopens.

### 3. Planted mistakes (16 / 16 caught, 0 findings in control copy)

Each mistake was applied in an isolated workspace copy with its own `CARGO_TARGET_DIR` and bumped file timestamps (plus an unaltered control copy `00_control` and separate sub-cases for both variants of #2 and #15 — 19 isolated copies total).

| # | Planted mistake | Caught by (`frt-sync` unit / `sync-hostile` / `world`) |
| --- | --- | --- |
| 0 | **Control (unaltered)** | **PASS — 0 findings** (`frt-sync` 114/114, `sync-hostile` 10/10, `world` 1,000 memory + 25 `fdb`) |
| 1 | Skip Ed25519 signature verification on `Envelope` | `envelope::tests::envelope_batches_1_to_500_items_and_rejects_any_bit_flip` |
| 2a | Use non-strict Ed25519 verification (`Verifier::verify` instead of `verify_strict`) | `crypto::tests::ed25519_strict_rejects_weak_keys_malleability_and_wrong_domain` (small-order `R` vector) |
| 2b | Omit `"frt v1 "` domain-separation prefix | `crypto::tests::ed25519_strict_rejects_weak_keys_malleability_and_wrong_domain` |
| 3 | Omit `space_tag`, `epoch`, `from`, and `number` from XChaCha20-Poly1305 AAD | `envelope::tests::envelope_batches_1_to_500_items_and_rejects_any_bit_flip` (ciphertext transplantation test) |
| 4 | Keep the same `space_tag` after rotating the epoch | 3 unit tests (`crypto`, `envelope`, `join`) + `sync-hostile` (`removed_member_cannot_decrypt_new_epoch_or_apply_changes`) |
| 5 | Keep encrypting with the old `epoch_key` after `RemoveMember` | `join::tests::removal_rotates_epoch...` + `sync-hostile` (`removed_member_cannot_decrypt_new_epoch_or_apply_changes`) |
| 6 | Include the removed member/device in the new epoch's HPKE `KeyWrap` list | `join::tests::removal_rotates_epoch...` + `sync-hostile` (`flooding_device_is_rate_limited_and_removed_by_owner`) |
| 7 | Skip verifying the person-key signature on `DeviceCert` | `identity::tests::device_and_connection_certs_verify_and_reject_tampering` + `sync-hostile` (`forged_change_in_anas_name_is_rejected`) |
| 8 | Omit the role check when applying a `Data` entry in the log | 2 `ordered_tests` + `sync-hostile` (`reader_cannot_change_rows`) + `world` memory **seed 14** |
| 9 | Allow a `Writer` (non-`Owner`) to apply `AddMember`, `SetRole`, or `RemoveMember` | `governance::tests` + `sync-hostile` (`writer_cannot_run_owner_governance`) |
| 10 | Allow removing or demoting the last `Owner` | `governance::tests` + `ordered_tests` + `sync-hostile` (`writer_cannot_run_owner_governance`) |
| 11 | Allow an invitation secret to be redeemed twice | `join::tests::join_with_donor_outbox...` + `sync-hostile` (`removed_member_cannot_decrypt_new_epoch_or_apply_changes`) |
| 12 | Trigger `HistoriesDiffer` from a `Have` without verifying `HomeCheckpoint` signature | `exchange_tests::hostile_non_home_cannot_stop_or_freeze_honest_devices` + `sync-hostile` (`hostile_member_cannot_stop_space_with_spoofed_have_or_entries`) + `world` memory **seed 8** |
| 13 | Skip verifying the home signature on `OrderBatch` (`Entries`) | `exchange_tests::hostile_non_home_cannot_stop_or_freeze_honest_devices` + `sync-hostile` (`hostile_member_cannot_stop_space_with_spoofed_have_or_entries`) + `world` memory **seed 6** |
| 14 | Skip reversing the donor's unconfirmed `frt_outbox` during join | `join::tests::join_with_donor_outbox...` + `sync-hostile` (`removed_member_cannot_decrypt_new_epoch_or_apply_changes`) |
| 15a | Forget to drop the donor's CDC slot after join | 3 `join::tests` + `sync-hostile` (`removed_member_cannot_decrypt_new_epoch_or_apply_changes`) + `world` `fdb` **seed 3** |
| 15b | Fail to abort join when joiner is removed mid-copy | `join::tests::mid_join_removal_aborts_and_drops_donor_cdc_slot` + `sync-hostile` (`removed_member_cannot_decrypt_new_epoch_or_apply_changes`) |
| 16 | Omit per-device flood limits | `limits::tests` + `exchange_tests` + `sync-hostile` (`flooding_device_is_rate_limited_and_removed_by_owner`) |

## G — Measurements on real local disk

Measured on an idle machine (AMD Ryzen 7 1700X, 16 vCPUs, real local disk `/dev/vda1` under `/var/tmp`, `sync_on_commit = true`, release build via `cargo run --release -p frt-sim --example times`).

**Disk `fsync` note when comparing against Y1:** a raw 4 KiB `fsync` on this VM's `/var/tmp` disk takes **3.35 ms** median (95 %: 5.82 ms), versus **1.1 ms** on the laptop NVMe used in [Y1](sync_two_stores_results.md#times) — a +2.25 ms floor on every single-commit transaction regardless of crypto. Even including this slower disk, all single-entry and catch-up numbers clear their thresholds easily.

### 1. Cryptographic primitives, 1,000-device epoch rotation and `LtHash16`

| Operation | Measured | Notes |
| --- | --- | --- |
| Ed25519 sign (`"frt v1 "` domain) | **55.3 µs** (18,090 /s) | Spec earlier OpenSSL figure: 70 µs |
| Ed25519 `verify_strict` (`"frt v1 "` domain) | **80.8 µs** (12,373 /s) | 3.1x faster than spec's 250 µs OpenSSL figure |
| XChaCha20-Poly1305 (1 KiB) | **2.36 µs** enc (433 MB/s) / **2.32 µs** dec (441 MB/s) | Fresh 24-byte OS-random nonce + 108 B AAD |
| XChaCha20-Poly1305 (64 KiB) | **79.6 µs** enc (823 MB/s) / **79.9 µs** dec (820 MB/s) | |
| XChaCha20-Poly1305 (4 MB) | **5.23 ms** enc (765 MB/s) / **5.60 ms** dec (715 MB/s) | Max single change / frame |
| HPKE raw (X25519 + HKDF-SHA256 + ChaCha20Poly1305) | **202.7 µs** seal / **126.9 µs** open | |
| Signed `EpochKeyPackage` (HPKE + owner Ed25519) | **277.0 µs** seal / **230.8 µs** open | 232 bytes encoded per device |
| **Epoch rotation for 1,000 devices** | **278.1 ms** median (max 279.6 ms) | **232.1 KB** total wire bytes (threshold: <= 1 s) |
| `LtHash16` per row (`add_row`) | **2.35 µs** | 1,024 x `u16` BLAKE3 XOF |
| `LtHash16` for 10,000 inserts | **23.5 ms** median (max 23.7 ms) | Threshold: <= 50 ms |
| `LtHash16` for 10,000 updates (`sub_row` + `add_row`) | **47.0 ms** median (max 47.2 ms) | 20,000 row hashes, still <= 50 ms |

### 2. Exchange matrix with full Y2 crypto vs Y1 baseline

100,000 tasks, one synchronous live view in memory, `sync_on_commit = true`, full wire decode -> Ed25519 `verify_strict` -> XChaCha20-Poly1305 decrypt -> undo/apply/reapply + `LtHash16` -> disk commit -> signed `Have` encode:

| Own changes | New entries | Y1 median (16 MiB, 1.1 ms fsync) | **Y2 median (16 MiB, 3.35 ms fsync)** | Y2 95 % | **Y2 median (128 MiB)** |
| --- | --- | --- | --- | --- | --- |
| 0 | 1 | 1.4 ms | **5.37 ms** | 7.84 ms | 5.21 ms |
| 10 | 1 | 1.5 ms | **6.17 ms** | 8.54 ms | 5.61 ms |
| **100** | **1** | **2.3 ms** | **8.02 ms** | **10.53 ms** | **7.92 ms** |
| 100, all on one row | 1 | 1.8 ms | **6.58 ms** | 9.15 ms | 6.70 ms |
| 1,000 | 1 | 20 ms | **27.76 ms** | 42.07 ms | 19.91 ms |
| 1,000, all on one row | 1 | 4.6 ms | **9.74 ms** | 14.08 ms | 10.56 ms |
| 0 | 1,000 | 82 ms | **146.0 ms** | 156.8 ms | 115.5 ms |
| 100 | 1,000 | 90 ms | **162.9 ms** | 165.1 ms | 129.0 ms |
| 1,000 | 1,000 | 166 ms | **220.6 ms** | 228.7 ms | 105.8 ms |

An own change takes **3.76–4.17 ms** on this disk (vs 1.3 ms on Y1's laptop NVMe), confirming that single-entry Y2 crypto + `LtHash16` adds under **1 ms** on top of the disk sync and transaction cost.

**Ten million tasks** (3.24 GB database, 100,000 rows in live view, 16 MiB cache, `sync_on_commit = true`):

| Own changes | New entries | Y1 median (10M) | **Y2 median (10M)** | Y2 95 % |
| --- | --- | --- | --- | --- |
| 0 | 1 | 2.3 ms | **5.55 ms** | 8.17 ms |
| 10 | 1 | — | **5.85 ms** | 8.19 ms |
| **100** | **1** | **3.3 ms** | **8.29 ms** | **10.82 ms** |
| 1,000 | 1 | 32 ms | **42.49 ms** | 46.67 ms |
| 0 | 1,000 | 600 ms | **194.9 ms** | 219.1 ms |
| 100 | 1,000 | — | **237.1 ms** | 262.7 ms |
| 1,000 | 1,000 | 520 ms | **347.9 ms** | 352.2 ms |

An own change on the 10M-row database takes **3.90–4.27 ms** (nearly identical to 100k rows). Multi-entry batches are actually **1.5x–3x faster** than Y1 on the 10M-row table thanks to `fdb` improvements since `8366dba`.

### 3. Catch-up after 10,000 entries: batched (500/envelope) vs unbatched (1/envelope)

| Scenario | Batching | Total wall | Device time | Throughput (wall / device) | Longest msg | Messages | Wire bytes |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 10,000 missed, 0 own | **500 / envelope** | **1.6 s** | 1.5 s | **6,373 / 6,622 entries/s** | 93.6 ms | 44 | 1.91 MB |
| 10,000 missed, 100 own | **500 / envelope** | **1.9 s** | 1.8 s | **5,346 / 5,614 entries/s** | 118.4 ms | 50 | 1.93 MB |
| 10,000 missed, 1,000 own | **500 / envelope** | **2.5 s** | 2.3 s | **3,976 / 4,263 entries/s** | 125.3 ms | 56 | 2.09 MB |
| 10,000 missed, 0 own | 500 / envelope (measured again, see below) | 1.0 s | 1.0 s | 9,954 / 10,364 entries/s | 52.3 ms | 44 | 1.91 MB |
| 10,000 missed, 0 own | **1 / envelope** (measured again, see below) | 3.9–4.5 s | 3.8–4.4 s | **2,212–2,541 / 2,271–2,608 entries/s** | 264–294 ms | 44 | 7.07 MB |
| 0 missed, 1,000 own | batched | 206.6 ms | 89.9 ms | — | 45.3 ms | 15 | 226 KB |
| 0 missed, 10,000 own | batched | 4.6 s | 3.5 s | — | 278.6 ms | 123 | 1.86 MB |

Batching 500 changes per `Envelope` makes catching up about **four times as fast** (9,954 vs 2,212–2,541 entries/s) and **cuts wire bytes by 73 %** (1.91 MB vs 7.07 MB), which confirms [section 4 of the spec](../specs/frt_sync.md#4-keys).

The last two rows were measured again on 2027-01-01, one after the other, on this VM with a load of 6 to 8. The first measurement of one change per envelope (3,119 entries/s and 4.13 MB) was wrong: the home got all changes in one message and put them into common order batches, so the device never had a batch for each change. The other rows are still the old ones.

**Largest allowed changes & storage overhead (100,000 tasks):**

| Change | Y2 receive | Y2 own change | Entry around it | Log bytes / entry (Y1 -> Y2) |
| --- | --- | --- | --- | --- |
| 10,000 steps (701 KB wire) | 495.5 ms | 493.8 ms | 148.8 ms | — |
| 1,900 long texts (3.94 MB wire) | 634.1 ms | 104.1 ms | 77.5 ms | — |
| Add to a counter (84 B payload) | — | — | — | 307 -> 409 B (includes `OrderBatch` sig/ref) |
| New title (175 B payload) | — | — | — | 589 -> 694 B |
| New task (177 B payload) | — | — | — | 746 -> 841 B |

### 4. Joining via encrypted `fdb` snapshots (5,000-row portions)

Both donor and joiner use 16 MiB cache and `sync_on_commit = true` on real local disk. A background thread continuously commits writes to another space (`space = 2`) on the joiner throughout the entire snapshot transfer, portioned import, `LtHash16` check, metadata install, and temp-table drop:

| Rows in joined space | Portions | Total time | Encrypted snapshot transfer | Import + `LtHash16` + install | Concurrent space-2 writes (median / 95 % / longest pause) | Leftover donor CDC slots |
| --- | --- | --- | --- | --- | --- | --- |
| **10,000** (+ 20 lists) | 3 | **0.43 s** | 0.20 s (10 frames, 0.85 MB) | 0.18 s | 48 writes: **5.61 ms** / 10.10 ms / **35.5 ms** | **0** |
| **100,000** (+ 20 lists) | 21 | **2.72 s** | 0.83 s (32 frames, 8.52 MB) | 1.81 s | 312 writes: **6.94 ms** / 8.89 ms / **54.5 ms** | **0** |
| **1,000,000** (+ 20 lists) | 201 | **25.58 s** | 7.58 s (252 frames, 86.17 MB) | 17.81 s | 3,050 writes: **6.83 ms** / 8.35 ms / **159.9 ms** | **0** |

During a **1,000,000-row** join, 3,050 concurrent writes to another space on the same joiner database kept a **6.83 ms median** latency (8.35 ms p95, longest pause 159.9 ms) and finished with **zero leftover donor CDC slots** and **zero leftover temporary join tables**.

### Open for the next steps

- **Y3 (iroh transport):** wire `ConnectionCert`, `WireMessage` framing, and `EncryptedSnapshotSource` over real iroh QUIC streams with local discovery + known addresses + team-chosen relays.
- **Y4:** `frt_receipt`, absent-device log trimming, binary-search `LtHash16` divergence localization, owner-signed home migration (`term + 1`), and 1,000-device gossip simulation.
- **Pre-production security review:** schedule the external cryptographic review of the composition (`crypto.rs`, `identity.rs`, `envelope.rs`, `governance.rs`, `join.rs`) noted in [`frt_sync.md#4`](../specs/frt_sync.md#4-keys).
