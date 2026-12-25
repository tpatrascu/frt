# Implementation plan: synchronization — identity, encryption, joining and removing

- **Specification:** [synchronization](../specs/frt_sync.md), sections 3, 4, 5.1, 6, 9, 11 and 12. This is step Y2 of its [order of work](../specs/frt_sync.md#13-order-of-work), building directly on finished [Y1](sync_two_stores_results.md)
- **Database:** always the latest `main` of `fdb` (checked at `e2eed3d` in `Cargo.lock`)
- **Results:** record them in `sync_y2_results.md` in this directory
- **Decided:** D1 to D6 ([section 4](#4-decisions)), accepted on 2026-12-25
- **Waiting on you:** nothing

## 1. Goal

Add cryptographic identity, signatures, epoch encryption, deterministic membership/role enforcement, joining from snapshots and removing members/devices to `frt-sync` — still without a real network (`frt-sim` carries encrypted envelopes in memory).

**Done when**

- every row of [section 12 of the spec](../specs/frt_sync.md#12-what-a-hostile-member-can-do) ("What a hostile member can do") is an automated test that passes,
- a hostile non-home device can never stop a space on honest devices, forge another device's change, read data after removal, or starve honest members by flooding,
- a device joins an existing space via an `fdb` subscription snapshot (reversing unconfirmed outbox rows, importing in 5,000-row portions, cleaning up the donor's CDC slot) and converges with the rest of the space,
- 10,000 random runs with `fdb` (including invitations, role changes, device additions, removals, epoch rotations, joins, crashes and hostile actors) end with equal copies,
- every planted mistake of [phase F](#10-f--prove-that-it-holds) is found, and signature/encryption costs are measured.

| Part of this step | Not part of it | Comes in |
| --- | --- | --- |
| Person, device and connection keys; signed device certificates; 6-digit pairing code | Real `iroh` network, local discovery, NAT relays | Y3 |
| Signed/encrypted `Envelope` (XChaCha20-Poly1305), epoch rotation (HPKE), hidden `space_tag` | Moving the home (higher term), absent-device log trimming | Y4 |
| Governance log entries (`AddMember`, `SetRole`, `RemoveMember`, `AddDevice`, `RemoveDevice`) | Range-hash diffing/repair of diverged copies, 1,000-device gossip | Y4 |
| Home-signed order batches & checkpoints (Byzantine-safe `Stop`), per-device flood limits | Merging (CRDTs), algorithms in apps, large object transfer | Y5 |
| Joining via `fdb` `Subscription` (5,000-row portions) & member/device removal | Joint approval (2PC), cross-space moves, collaborative text | Y6 |
| Tamper-resistant `LtHash16` row hash | Wiring foreign changes & schema switches into `frt-store` | Store S3 |

| Phase | Content | Depends on |
| --- | --- | --- |
| **A** | Crypto primitives, identity & certificate chain, invitations, `LtHash16` | |
| **B** | `Envelope` encryption/signing, epoch keys, HPKE wraps, home order signatures | A |
| **C** | Governance log entries, deterministic role/device checks, `DeviceKey` migration | A, B |
| **D** | Signed exchange, Byzantine-safe `Stop`, per-device flood limits | B, C |
| **E** | Joining via `fdb` `Subscription` snapshots and member/device removal | C, D |
| **F** | Hostile-member suite (all of section 12), random runs, planted mistakes | A to E |
| **G** | Measurements (with crypto on) and decision | F |

## 2. What was checked beforehand

I inspected `crates/frt-sync/` (`hash.rs`, `tx.rs`, `ordered.rs`, `exchange.rs`), `crates/frt-store/` (`DeviceId` call sites), `Cargo.lock` and `fdb`'s `RUST_API.md` (subscriptions and frames).

| Fact | Consequence |
| --- | --- |
| **`Cargo.lock` has `blake3 1.8.9` and `getrandom`,** and no Ed25519 / X25519 / XChaCha20 / HPKE crates yet | Add standard audited pure-Rust crates: `ed25519-dalek`, `x25519-dalek`, `chacha20poly1305`, `hpke`, `zeroize` ([D1](#4-decisions)) |
| **`DeviceId(u64)` is used in only ~10 places in `frt-store` and `frt-sim`.** A 64-bit ID is vulnerable to 2³² birthday collisions if an attacker controls keys | Replace `DeviceId(u64)` in `frt-sync` with 32-byte `DeviceKey([u8; 32])` and `PersonKey([u8; 32])` so every log entry and envelope names its verifying key directly ([D2](#4-decisions)) |
| **An old-copy backup restore can make a device encrypt two different changes under the same `(epoch, device, number)`** | Never derive XChaCha20-Poly1305 nonces deterministically from `(epoch, device, number)` — use fresh 24-byte random nonces from `getrandom` so Poly1305 is never broken on restore ([D3](#4-decisions)) |
| **Y1's `RowSum` is a plain modular sum over 256-bit hashes** ([hash.rs](../crates/frt-sync/src/hash.rs#L3-L4)), which a malicious peer can forge by solving subset-sum/linear combinations. Meanwhile, a 10,000-row change touches 20,000 row hashes | Use `LtHash16` (BLAKE3 XOF -> 1,024 `u16` lanes): SIS-hard (~128-bit security), zero extra dependencies, ~0.5 µs/row (~10 ms for 10,000 rows vs ~800 ms for Ristretto255) ([D6](#4-decisions)) |
| **Y1 had unsigned `Have` and `Entries`,** letting any buggy or hostile device stop a space on honest devices ([Y1 results](sync_two_stores_results.md#open-for-the-next-phases-3)) | Sign home order batches and checkpoints; require valid conflicting home signatures to trigger `HistoriesDiffer` or `NumberUsedTwice` ([D5](#4-decisions)) |
| **`fdb` already provides `Subscription` with `ReplicationScope::Tables` predicates (`space = X`), `name_prefix`, and `Frame::encode` / `FrameDecoder`,** and `drop_subscription` leaves the CDC slot on the source if detached ([fdb RUST_API.md](../../fdb/docs/RUST_API.md#copying-tables-of-another-database-ingestsubscriberrs)) | Join uses `fdb` `Subscription` + `Frame` transport, inserts into real tables in **5,000-row portions** (learned in [S1 phase G](store_s1_results.md#what-has-to-change-before-s2)), reverses donor's `frt_outbox`, and explicitly drops the donor's CDC slot |
| **Y1's `frt-sync` tables already omitted `term`, `epoch`, `key`, `members`, `devices`** to be added in Y2 ([Y1 plan](sync_two_stores_plan.md#5-b--the-same-rules-on-fdb)) | Extend `frt_space` and `frt_log`, and add `frt_members`, `frt_devices`, `frt_epochs` and `frt_invites` inside the same single-transaction model |

**Not checked:** exact Ed25519 `verify_strict` and HPKE timings of the Rust crates on this CPU (measured in phase G; Y1's appendix measured OpenSSL at 0.07 ms sign / 0.25 ms verify).

## 3. Structure

```text
frt/crates/
  frt-sync/
    src/crypto.rs          PersonKey, DeviceKey, ConnectionKey, Ed25519 verify_strict,
                           XChaCha20-Poly1305, HPKE (RFC 9180), domain-separated signing, zeroize
    src/identity.rs        DeviceCert, ConnectionCert, 6-digit SAS pairing code, Invitation
    src/envelope.rs        Envelope { space_tag, epoch, from, number, count, nonce, body, sig },
                           OrderBatch (home signature), HomeCheckpoint, KeyWrap (HPKE)
    src/governance.rs      GovOp (AddMember, SetRole, RemoveMember, AddDevice, RemoveDevice),
                           Role (Reader | Writer | Owner), deterministic SpaceMembers state
    src/hash.rs            LtHash16 (2,048 B incremental multiset hash + 32 B BLAKE3 digest),
                           running log hash covering term, epoch, device, number and payload
    src/limits.rs          per-device rate, pending-change and byte flood limits
    src/join.rs            Invitation handshake, donor authorization, fdb Subscription snapshot
                           (5,000-row portions, outbox reversal, hash check, slot cleanup)
    src/ordered.rs         extended with LogPayload::Data | Governance, role/device/epoch checks
    src/exchange.rs        signed Have (with HomeCheckpoint), encrypted Changes/Entries, KeyWrap
    src/tx.rs              updated DeviceKey, Meta (+term, epoch, checkpoint), members/devices/epochs
    src/tx_mem.rs          updated in-memory Tx (still fast for 1,000,000 runs)
    src/tx_fdb.rs          extended frt_space/frt_log + frt_members, frt_devices, frt_epochs, frt_invites
  frt-store/               update DeviceId -> DeviceKey call sites (~10 places), keep S1 tests green
  frt-sim/
    src/world.rs           extended with real keys, envelopes, governance, joins, removals
    src/hostile.rs         automated tests for every line of frt_sync.md section 12 (`--test sync-hostile`)
    examples/times.rs      updated with Y2 crypto, batched envelopes and join benchmarks
```

**New and extended store tables** (all updated atomically inside the same `Tx::write` transaction as the shared rows):

```sql
frt_space   (space, home, term, epoch, next_number, log_number, log_hash, checkpoint_sig,
             row_lthash, stopped)
frt_log     (space, number, term, epoch, device, device_number, payload, applied, hash, order_sig)
frt_members (space, person, role)                                  -- reader | writer | owner
frt_devices (space, device, person, x25519, cert, active)          -- certified devices of members
frt_epochs  (space, epoch, key, space_tag)                         -- retained for catching up
frt_invites (space, secret_hash, role, used)                       -- owner's one-time invites
```

## 4. Decisions

D1 to D6 were accepted on 2026-12-25.

| # | Decision | Why | Otherwise |
| --- | --- | --- | --- |
| **D1** | **Use `ed25519-dalek` (`verify_strict`), `x25519-dalek`, `chacha20poly1305`, `hpke` (RFC 9180: DHKEM-X25519 + HKDF-SHA256 + ChaCha20Poly1305), `blake3`, `zeroize` and `getrandom`** | Pure Rust, audited, constant-time, directly matches [frt_sync.md#4](../specs/frt_sync.md#4-keys); `verify_strict` prevents Ed25519 malleability and small-order key attacks | OpenSSL C FFI or custom hybrid encryption |
| **D2** | **Replace `DeviceId(u64)` in `frt-sync` with 32-byte `DeviceKey([u8; 32])` and `PersonKey([u8; 32])`** (keeping `u64` only for app row keys) | Eliminates 64-bit collision grinding and removes ID-to-key indirection when checking signatures (+24 B per log entry) | Keep `u64` IDs with a mapping table vulnerable to 2³² birthday collisions |
| **D3** | **Use fresh 24-byte random nonces (`getrandom`) in every `Envelope`, with all header fields as AAD** | Safe even if a device restores an old backup copy and encrypts a different change under the same `(epoch, device, number)` | Deterministic nonce reuse after backup restore breaks Poly1305 completely |
| **D4** | **Record all membership, role, device and epoch changes as signed `GovOp` entries inside the ordered log** | Every device applies them at the exact same log index, so role checks are 100% deterministic everywhere ([runtime design](../specs/frt_design_v1.md#111-one-database-seen-in-parts)) | Out-of-band membership causes devices to disagree on whether an entry applies (`RowsDiffer`) |
| **D5** | **Carry a home-signed `HomeCheckpoint` inside `Have`, and require valid conflicting home signatures before triggering `HistoriesDiffer` or `NumberUsedTwice`** | Closes Y1's open Y2 hole: a hostile non-home member can never stop honest devices by sending spoofed `Have` messages, while true home equivocation is still proved and caught | Any compromised member can DoS-stop every device in a space with one spoofed `Have` |
| **D6** | **Replace Y1's `RowSum` with `LtHash16` (BLAKE3 XOF -> 1,024 `u16` lanes, 2,048 B stored, 32 B BLAKE3 digest in `Have`)** | SIS collision-resistant (~128-bit security), incremental add/sub, zero new dependencies, ~0.5 µs/row (~10 ms for 10,000 rows) | Ristretto255 keeps state at 32 B but adds ~0.8 s to a 10,000-row change |

## 5. A — Cryptography, identity chain, invitations and `LtHash16`

1. Add `ed25519-dalek`, `x25519-dalek`, `chacha20poly1305`, `hpke` and `zeroize` to `crates/frt-sync/Cargo.toml`. Wrap every secret key in `ZeroizeOnDrop`.
2. Write `crypto.rs` with strict domain separation (`"frt v1 <purpose>"` prefixes on every signature and KDF):
   - Key types: `PersonSecret`/`PersonKey`, `DeviceSecret`/`DeviceKey` (Ed25519 + X25519 pair), `ConnectionSecret`/`ConnectionKey` (Ed25519 for sync service in Y3).
   - Always verify Ed25519 with `verify_strict` (rejects non-canonical `S` and small-order keys).
   - XChaCha20-Poly1305 encrypt/decrypt with fresh 24-byte `getrandom` nonces and mandatory AAD.
   - HPKE single-shot seal/open (`X25519HkdfSha256`, `HkdfSha256`, `ChaCha20Poly1305`) with domain-separated `info` binding `(space_id, epoch, recipient_device_key)`.
3. Write `identity.rs`:
   - `DeviceCert { person, device, x25519, sig_by_person }` — verified strictly against `person`.
   - `ConnectionCert { device, connection, sig_by_device }` — verified against `device` (ready for Y3).
   - `pairing_code(person_pub, new_device_pub, nonce) -> [u8; 6]` (6 decimal digits from BLAKE3, [section 3](../specs/frt_sync.md#3-people-and-devices)).
   - `Invitation { space, space_name, owner_person, owner_device, secret: [u8; 32] }` and `JoinRequest` carrying BLAKE3-MAC proof of `secret` over the joiner's `DeviceCert` (so the secret is bound to one joiner and cannot be hijacked in transit).
   - Canonical byte encodings (matching `change.rs` rules: fixed little-endian, exact lengths, zero trailing bytes, checked with round-trip and mutation tests).
4. Upgrade `hash.rs` to `LtHash16`:
   - Expand `BLAKE3("frt v1 row lthash", encode_row(table, row))` via XOF into 2,048 bytes (1,024 little-endian `u16`s).
   - `add` / `subtract` use wrapping 16-bit lane arithmetic; `digest(&self) -> Hash` returns `BLAKE3("frt v1 row digest", state_bytes)`.
   - Keep `after_entry` covering `(before, term, epoch, device, device_number, payload_bytes)`.

**Exit check.** Every crypto primitive passes official test vectors (RFC 8032 / RFC 9180 / XChaCha20-Poly1305) and rejects tampered ciphertext, tampered AAD, wrong keys, small-order keys and malleable signatures. `LtHash16` is order-independent, exact under add+subtract, and matches fresh recomputation across 100,000 random row deltas. Every certificate and invitation encoding is strictly canonical.

## 6. B — Envelopes, epoch keys and home order signatures

1. Write `envelope.rs`:
   - `space_tag(epoch_key, space) -> [u8; 32]` via `BLAKE3("frt v1 space tag", epoch_key || space)` — changes completely on every epoch rotation so relays/servers cannot correlate a space across epochs.
   - `Envelope`:
     - Plaintext body holds `count` canonical `LogPayload` items (batching up to `MESSAGE_LIMIT` changes under **one** Ed25519 signature, per [section 4](../specs/frt_sync.md#4-keys)).
     - Header: `(space_tag, epoch, from: DeviceKey, number: u64, count: u32, nonce: [u8; 24])`.
     - Ciphertext: XChaCha20-Poly1305 under `epoch_key` with full header as AAD.
     - Signature: Ed25519 by `from` over `"frt v1 envelope" || header || ciphertext`.
   - **`KeyWrap` (HPKE epoch key distribution):**
     - `EpochKeyPackage { space, epoch, owner: PersonKey, device: DeviceKey, enc_key: [u8; 32], ciphertext, sig_by_owner }`.
     - Owner seals `epoch_key` to each remaining active device's certified X25519 key via HPKE and signs the package with the owner's **person key**.
     - Recipients verify `owner` has `Role::Owner`, verify `sig_by_owner`, and open the HPKE ciphertext with their device X25519 secret key.
   - **`OrderBatch` and `HomeCheckpoint` (home signatures):**
     - `OrderBatch`: `{ space_tag, term, first_number, before_hash, entries: [OrderedItem], home_sig }` where `home_sig` covers `(space_tag, term, first_number, before_hash, after_hash, [envelope_hashes])`. The home signs encrypted envelopes without needing to decrypt them (ready for the mailbox server as home in O2!).
     - `HomeCheckpoint`: `{ space_tag, term, log_number, log_hash, home_sig }` — stored on every device whenever it advances `log_number`, and attached to `Have`.

**Exit check.** Envelopes batching 1 to 500 changes round-trip, verify in one signature check, and reject any bit flip in `space_tag`, `epoch`, `from`, `number`, `count`, `nonce`, `body` or `signature`. Rotating an epoch changes `space_tag`, delivers the new key to all remaining devices via HPKE, and leaves a removed device unable to decrypt or recognize new envelopes. `OrderBatch` and `HomeCheckpoint` verify strictly against the space's home key.

## 7. C — Governance entries, roles and `DeviceKey` migration

1. Write `governance.rs`:
   - `Role { Reader, Writer, Owner }`.
   - `GovOp` (signed by a `PersonKey`, with a monotonic per-person governance sequence or log binding):
     - `AddMember { person: PersonKey, role: Role }` — author must be an active `Owner`.
     - `SetRole { person: PersonKey, role: Role }` — author must be an active `Owner`; refused if it would leave the space with zero `Owner`s.
     - `RemoveMember { person: PersonKey, new_epoch: u64 }` — author must be an active `Owner`, `new_epoch == current_epoch + 1`, refused if it removes the last `Owner`. Deactivates all devices of `person` and advances the space's epoch.
     - `AddDevice { cert: DeviceCert }` — `cert` must verify against `cert.person`, and `cert.person` must be an active member.
     - `RemoveDevice { person: PersonKey, device: DeviceKey, new_epoch: u64 }` — author must be `person` (self-revoking a lost device) or an active `Owner`; advances epoch to `new_epoch`.
   - `SpaceMembers` pure state machine (used both in `ordered.rs` and in the `frt-sim` simple reference).
2. Migrate `DeviceId` -> `DeviceKey` across `frt-sync`, `frt-store` (~10 call sites) and `frt-sim`, keeping every existing S1 and Y1 test passing.
3. Update `ordered.rs` (`Member::create`, `local`, `order`, `receive`):
   - `Member::create` initializes the space with the creator as `Owner`, their `DeviceCert`, epoch `1`, and initial `epoch_key`.
   - Every log entry carries `LogPayload::Data(Change)` or `LogPayload::Governance(SignedGovOp)`.
   - When applying a log entry at index `n`:
     - Verify `entry.device` is active in `frt_devices` and belongs to an active member in `frt_members` at index `n`.
     - For `Data(Change)`: require `role ∈ { Writer, Owner }`; otherwise record `applied = false` (entry stays in log, rows unchanged).
     - For `Governance(op)`: verify `op`'s person-key signature and `SpaceMembers` authorization rules; if valid, update `frt_members` / `frt_devices` / `epoch` inside the same transaction as the log entry. If invalid, record `applied = false`.
   - Local changes check the local author's current role before adding to the outbox (refused immediately if `Reader` or removed).
4. Update `tx.rs`, `tx_mem.rs` and `tx_fdb.rs` with `frt_members`, `frt_devices`, `frt_epochs`, `frt_invites`, `term`, `epoch`, `checkpoint_sig` and `row_lthash`.

**Exit check.** All Y1 random runs (in memory and with `fdb`) and all `frt-store` S1 tests still pass after the `DeviceKey` migration. A `Reader`'s change is refused identically on every device; demoting a `Writer` to `Reader` at log #50 applies #49 and refuses #51 everywhere; removing the last `Owner` is refused everywhere; a person can add and revoke their own devices without an owner.

## 8. D — Signed exchange, Byzantine-safe `Stop` and flood limits

1. Update `message.rs` and `exchange.rs`:
   - All wire messages (`Have`, `Changes`, `Entries`, `KeyWrap`, `JoinRequest`, `JoinResponse`, `RemovedNotice`) carry `space_tag` (or `space` only inside encrypted/authenticated join handshake) and are signed by their sender's `DeviceKey`.
   - Reject and ignore any message whose signature fails or whose sender is not an active certified device of the space — **never** mutate state or trigger `Stop` on an unverified message.
   - `Have` carries the sender's `HomeCheckpoint` for `log_number` (plus `row_hash` = `LtHash16::digest()`, `epoch`, `seen`).
   - **Byzantine-safe `Stop` rules ([D5](#4-decisions)):**
     - `HistoriesDiffer`: triggered **only** when a valid `HomeCheckpoint` or `OrderBatch` signed by the space's `home` at `(term, number)` disagrees with our own home-signed log hash at `number`.
     - `NumberUsedTwice`: triggered **only** from a home-signed `OrderBatch` containing our own `DeviceKey` with a mismatched change or number `>= next_number` (never from an unverified `Have.seen`!).
     - `NumberMissing`: triggered from a home-signed `OrderBatch` skipping a number for a device.
     - `RowsDiffer`: triggered only when an active member presents a signed `Have` with the **same** verified `HomeCheckpoint` `(term, log_number, log_hash)` and a different `row_hash` (still flagged as a local/peer divergence, never silently overwritten).
   - **Forwarding:** any member can relay valid signed `OrderBatch`es and `KeyWrap`s to peers; the home orders verified `Envelope`s from active members without decrypting if running as a blind home, or decrypts and applies when running as a member device.
2. Write `limits.rs` (per-device flood protection, [section 12](../specs/frt_sync.md#12-what-a-hostile-member-can-do)):
   - Per-device token bucket / quota on the home and on peers: max envelopes per second, max unconfirmed bytes in flight, and max `Changes` accepted per device per exchange round (fair round-robin across devices so one device's backlog never starves others).
   - Excess messages from a flooding device are dropped (not fatal), leaving honest devices unaffected while an owner issues `RemoveDevice` + epoch rotation.

**Exit check.** All Y1 exchange tests pass with full signatures and encryption. A hostile non-home device sending spoofed `Have` hashes, fake `Entries`, forged `seen` maps, or bit-flipped envelopes cannot stop any honest device. A compromised/old-copy home signing two different histories for the same `(term, number)` still triggers `HistoriesDiffer` on both sides. Under a flooding device, honest members continue exchanging changes smoothly until the owner removes the flooder.

## 9. E — Joining via `fdb` snapshots and member/device removal

1. Write `join.rs`:
   - **Invitation & admission:**
     - Owner calls `create_invitation(space, name, role)` -> stores `BLAKE3(secret)` in `frt_invites (used = false)`.
     - Joiner previews `(space_name, members, approx_rows)` and sends `JoinRequest` (signed by joiner's device, carrying `DeviceCert` and MAC proof of `secret`).
     - Owner checks `frt_invites` (marks `used = true` in the same transaction as appending `AddMember` + `AddDevice` so an invite works **at most once**), sends `KeyWrap` for the current epoch.
   - **Snapshot transfer (`fdb` `Subscription`):**
     - Donor verifies joiner is an active member before opening the CDC slot and re-verifies before sending each `Frame` chunk (if joiner is removed mid-copy, donor aborts immediately and drops the CDC slot!).
     - Donor streams `ReplicationScope::Tables` filtered by `space = X` (shared tables + `frt_outbox` + `frt_members` + `frt_devices`) as `fdb` `Frame`s (encrypted under the current epoch key) along with the donor's `HomeCheckpoint` and `frt_seen` at that exact commit.
     - Joiner receives frames into a temporary `fdb` `Subscription` with `name_prefix = "join_<space>_"` alongside its existing spaces.
     - Joiner reverses the donor's unconfirmed `frt_outbox` rows so only confirmed rows remain, then inserts into the real tables in **portions of 5,000 rows** (small tables first -> space becomes **readable** while large tables finish; writing stays locked until the last portion).
     - Joiner verifies the imported rows' `LtHash16::digest()` equals the donor's `row_hash` at `log_number`, installs `frt_space`, `frt_members`, `frt_devices`, `frt_epochs` and `frt_seen`, unlocks writing, calls `drop_subscription(OnDrop::Drop)` **and confirms the donor dropped its CDC slot**.
     - Joiner continues with normal `Have` / `Entries` exchange from `log_number + 1`.
   - **Interrupted join:** crashing mid-transfer or mid-portion leaves existing spaces untouched and restarts or resumes cleanly when reopened.
2. **Member & device removal:**
   - Owner appends `RemoveMember { person, new_epoch }` or `RemoveDevice { person, device, new_epoch }`, generates a fresh `epoch_key`, creates `KeyWrap`s for every remaining active device, and saves a signed `RemovedNotice`.
   - When the removed device receives either the log entry or the `RemovedNotice`, it deletes all rows of `space` from the shared tables (in 5,000-row portions) plus its `frt_space`, `frt_log`, `frt_outbox`, `frt_seen`, `frt_members`, `frt_devices` and `frt_epochs` rows, leaving other spaces intact.
   - If a hostile removed device skips deletion and keeps sending changes, every honest device ignores/refuses them and encrypts all new data under `new_epoch`.

**Exit check.** A new device joining a space with existing rows, concurrent donor outbox entries, and other spaces already on the joiner converges to the exact same `LtHash16` and log as all other devices, leaves zero leftover temporary tables or donor CDC slots, and survives crashes at every step of the join. Reusing an invitation fails. Removing a member mid-join aborts the snapshot cleanly. Removing a member/device rotates the epoch, cleans up the removed device's local space without harming its other spaces, and prevents a stubborn removed device from reading new changes or making accepted edits.

## 10. F — Prove that it holds

1. **Hostile-member suite (`crates/frt-sim/src/hostile.rs`, `--test sync-hostile`).** One dedicated automated test for **every** line of [section 12 of the spec](../specs/frt_sync.md#12-what-a-hostile-member-can-do):
   - `reader_cannot_change_rows` and `writer_cannot_run_owner_governance`
   - `forged_change_in_anas_name_is_rejected` (wrong signature, altered AAD, altered number, small-order key)
   - `hostile_member_cannot_stop_space_with_spoofed_have_or_entries`
   - `equivocating_home_is_caught_with_histories_differ`
   - `home_omitting_a_number_is_caught_with_number_missing` and `delayed_change_stays_unconfirmed`
   - `flooding_device_is_rate_limited_and_removed_by_owner`
   - `short_change_touching_many_long_rows_does_not_apply_over_envelopes`
   - `removed_member_cannot_decrypt_new_epoch_or_apply_changes`
2. **Extended random runs (`frt-sim --test world --store fdb`).** 10,000 runs with `fdb` and 200,000 in memory across 2 to 6 devices: real keys, encrypted envelopes, invitations, joins mid-run (with concurrent writes!), role changes, device additions/revocations, member removals + epoch rotations, crashes, lost/repeated messages, and occasional hostile packets injected by a rogue device. Compare every honest device against the simple reference at the end.
3. **Planted mistakes.** Build each into an isolated copy with its own `CARGO_TARGET_DIR` (plus an unaltered control copy). Every one must fail within the test suite or 1,000 random runs:

   | # | Mistake |
   | --- | --- |
   | 1 | Skip Ed25519 signature verification on `Envelope` |
   | 2 | Use non-strict Ed25519 verification or omit domain-separation prefix |
   | 3 | Omit `space_tag`, `epoch` or `number` from XChaCha20-Poly1305 AAD |
   | 4 | Keep the same `space_tag` after rotating the epoch |
   | 5 | Keep encrypting with the old `epoch_key` after `RemoveMember` / `RemoveDevice` |
   | 6 | Include the removed member/device in the new epoch's HPKE `KeyWrap` list |
   | 7 | Skip verifying the person-key signature on `DeviceCert` |
   | 8 | Omit the role check when applying a `Data` entry in the log |
   | 9 | Allow a `Writer` (non-`Owner`) to apply `AddMember`, `SetRole` or `RemoveMember` |
   | 10 | Allow removing or demoting the last `Owner` |
   | 11 | Allow an invitation secret to be redeemed twice |
   | 12 | Trigger `HistoriesDiffer` from a `Have` without verifying its `HomeCheckpoint` signature |
   | 13 | Skip verifying the home signature on `OrderBatch` (`Entries`) |
   | 14 | Skip reversing the donor's unconfirmed `frt_outbox` during join |
   | 15 | Forget to drop the donor's CDC slot after join, or fail to abort join when joiner is removed mid-copy |
   | 16 | Omit per-device flood limits |

**Exit check.** All section-12 hostile tests, 10,000 `fdb` random runs, 200,000 in-memory random runs, and all `frt-store` S1 tests pass. All 16 planted mistakes are caught, and the unaltered control copy has zero findings.

## 11. G — Measure and decide

On an idle computer, with `sync_on_commit = true` (`cargo run --release -p frt-sim --example times`):

1. **Primitive costs:** Ed25519 sign and `verify_strict`, XChaCha20-Poly1305 encrypt/decrypt (1 KiB, 64 KiB, 4 MB), HPKE wrap/unwrap, **epoch key rotation for 1,000 devices** (total time and total message bytes; spec estimates ~0.1 s and ~100 KB), and `LtHash16` per row and for 10,000 rows.
2. **Exchange times with full Y2 crypto:** repeat Y1's matrix (`0`, `100`, `1,000` own changes × `1`, `1,000` new entries; 10,000-entry catch-up in batched envelopes of 500 vs 1 per envelope; 100,000 and 10,000,000 tasks). Compare directly against the Y1 baseline in [sync_two_stores_results.md](sync_two_stores_results.md#times).
3. **Joining:** 10,000, 100,000 and 1,000,000 rows in 5,000-row portions — record snapshot transfer time, import time, longest pause for concurrent writes on the joiner, and confirm zero leftover CDC slots.
4. Write `sync_y2_results.md`, and correct [frt_sync.md](../specs/frt_sync.md) wherever anything differed.
5. **The design has to change before Y3** if:
   - receiving 1 entry with 100 own changes exceeds **16 ms** (including signature check, decryption, `LtHash16` and disk sync),
   - catching up 10,000 entries in batched envelopes drops below **2,000 entries/sec**,
   - rotating an epoch key for 1,000 devices takes more than **1 s**,
   - `LtHash16` adds more than **50 ms** to a 10,000-row change, or
   - any test in [section 12 of the spec](../specs/frt_sync.md#12-what-a-hostile-member-can-do) fails.

## 12. Checks for every phase

```sh
cargo update fdb
cargo fmt --all -- --check
cargo clippy --locked --all-targets
cargo test --locked --all-targets
cargo run --locked --release -p frt-sim -- --store memory --runs 50000
cargo run --locked --release -p frt-sim -- --store fdb --runs 500
cargo run --locked --release -p frt-sim -- --test sync-hostile           # from F
```

- Run `frt-store` tests too at every phase after C so the `DeviceKey` migration never breaks S1.
- Use a memory-backed `TMPDIR` (e.g. `/dev/shm/frt`) for random runs and a real local disk for phase G benchmarks.
- Copies with planted mistakes get their own `CARGO_TARGET_DIR`.
- Each phase leaves everything passing and is one commit.

## 13. Main risks

| Risk | Where it shows | Response |
| --- | --- | --- |
| Signature verification dominates catch-up time | G, 10,000-entry catch-up | Batch up to 500 changes per `Envelope` (one Ed25519 signature per envelope, per [section 4](../specs/frt_sync.md#4-keys)); verify `OrderBatch` once per batch |
| Epoch rotation races with in-flight envelopes from epoch `e` | F, random runs with concurrent removals | Retain past epoch keys in `frt_epochs` for decrypting older entries while enforcing membership/role state at each log index |
| Joiner imports unconfirmed donor rows or misses changes after the snapshot commit | E and F, random joins with concurrent writes | Reverse donor's `frt_outbox` from the same snapshot commit, verify `LtHash16` against donor's confirmed `row_hash`, then catch up from `log_number + 1` |
| Hostile non-home member finds a path to trigger `Stop` on honest devices | D and F, `hostile.rs` | Require cryptographic `HomeCheckpoint` / `OrderBatch` proof for every `Stop` condition except verified same-checkpoint `RowsDiffer` |
| Subtle cryptographic protocol mistake in our composition | Review before production | Keep every primitive standard (`ed25519-dalek`, RFC 9180 HPKE, XChaCha20-Poly1305, `LtHash16`), domain-separate every signature/KDF, and schedule the specialist review noted in [section 4](../specs/frt_sync.md#4-keys) |
