# Audit of `a3cd554` · sync y2 implement phase C: governance log entries, role checks and DeviceKey migration

Commit of 2026-12-26, range `a3cd554^..a3cd554`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 3 High, 3 Medium, 1 Low

Roles and devices are changed through signed entries in the log, and every device evaluates them the same way.

Three rules were too weak. On a device that is not the home, a second change made before the first one is confirmed is lost without a sign (F-001). The home itself could be removed (F-002). And a Reader can claim the device key of somebody else for good (F-003).

F-001 and F-002 were corrected later. **F-003 is still open at HEAD** and needs only a Reader who knows the device key of the other person.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A second pending change of the members is lost without a sign | `crates/frt-sync/src/ordered.rs:268` |
| F-002 | High | The home can be removed from its own space | `crates/frt-sync/src/governance.rs:548` |
| F-003 | High | A Reader can claim the device key of another person for good | `crates/frt-sync/src/governance.rs:575` |
| F-004 | Medium | The last owner is protected as a person, not as somebody who can act | `crates/frt-sync/src/governance.rs:479` |
| F-005 | Medium | The random runs contain no change of members and no Reader | `crates/frt-sim/src/world.rs:63` |
| F-006 | Medium | No test changes members on another device than the home | `crates/frt-sync/src/ordered_tests.rs:658` |
| F-007 | Low | Different member lists are not noticed by the comparison of rows | `crates/frt-sync/src/hash.rs:24` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-sync+frt-broker+frt-store` | `crates/frt-sim/examples/store_times.rs` (6)<br>`crates/frt-sim/examples/times.rs` (160)<br>`crates/frt-sim/src/apps.rs` (44)<br>`crates/frt-sim/src/device.rs` (167)<br>`crates/frt-sim/src/files.rs` (63)<br>`crates/frt-sim/src/run.rs` (32)<br>`crates/frt-sim/src/statements.rs` (6)<br>`crates/frt-sim/src/store.rs` (28)<br>`crates/frt-sim/src/world.rs` (149)<br>`crates/frt-sync/src/apply.rs` (24)<br>`crates/frt-sync/src/change.rs` (5)<br>`crates/frt-sync/src/crypto.rs` (15)<br>`crates/frt-sync/src/errors.rs` (6)<br>`crates/frt-sync/src/exchange.rs` (93)<br>`crates/frt-sync/src/exchange_tests.rs` (415)<br>`crates/frt-sync/src/governance.rs` (872)<br>`crates/frt-sync/src/hash.rs` (122)<br>`crates/frt-sync/src/lib.rs` (1)<br>`crates/frt-sync/src/message.rs` (97)<br>`crates/frt-sync/src/ordered.rs` (457)<br>`crates/frt-sync/src/ordered_tests.rs` (442)<br>`crates/frt-sync/src/tx.rs` (97)<br>`crates/frt-sync/src/tx_fdb.rs` (432)<br>`crates/frt-sync/src/tx_mem.rs` (58)<br>`crates/frt-sync/src/tx_tests.rs` (111)<br>`crates/frt-broker/src/store_host.rs` (4)<br>`crates/frt-store/src/own.rs` (52)<br>`crates/frt-store/src/seen.rs` (24)<br>`crates/frt-store/src/statement_tests.rs` (9)<br>`crates/frt-store/src/store.rs` (4)<br>`crates/frt-store/src/test_store.rs` (5)<br>`crates/frt-store/src/write_tests.rs` (12)<br>`crates/frt-store/src/writer.rs` (1)<br>`crates/frt-store/tests/hostile.rs` (8)<br>`crates/frt-store/tests/idle.rs` (4)<br>`crates/frt-store/tests/memory.rs` (4) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11 |

## 3. Requirement compliance matrix

Source: plans/sync_y2_plan.md, section "7. C — Governance entries, roles and `DeviceKey` migration", as of a3cd554^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) `Role { Reader, Writer, Owner }`. | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Met | — | governance.rs:23-67 |
| R-02 | (step 1) `GovOp` (signed by a `PersonKey`, with a monotonic per-person governance sequence or log binding): - `AddMember { person: PersonKey, role: Role }` — author must be an active `Owner`. - `SetRole { person: PersonKey, role: Role }` — author must be an active `Owner`; refused if it would leave the space with zero `Owner`s. - `Remove | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Met | — | governance.rs:493-616. The plan's rules leave B, C and D open. |
| R-03 | (step 1) `SpaceMembers` pure state machine (used both in `ordered.rs` and in the `frt-sim` simple reference). | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Partial | F-005 | The pure state machine exists. `frt-sim` never uses it (no `SpaceMembers` or `Governance` in `crates/frt-sim`) |
| R-04 | Migrate `DeviceId` -> `DeviceKey` across `frt-sync`, `frt-store` (~10 call sites) and `frt-sim`, keeping every existing S1 and Y1 test passing. | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Met | — | No `DeviceId` left. Store roles moved to `PersonKey::from_u64_id` (own.rs:559-604, 873-880). I found nothing lost. |
| R-05 | (step 3) `Member::create` initializes the space with the creator as `Owner`, their `DeviceCert`, epoch `1`, and initial `epoch_key`. | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Met | — | ordered.rs:93-164. The success path of `Member::create` has no test. |
| R-06 | (step 3) Every log entry carries `LogPayload::Data(Change)` or `LogPayload::Governance(SignedGovOp)`. | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Met | — | governance.rs:309, tx.rs:90-104 |
| R-07 | (step 3) When applying a log entry at index `n`: - Verify `entry.device` is active in `frt_devices` and belongs to an active member in `frt_members` at index `n`. - For `Data(Change)`: require `role ∈ { Writer, Owner }`; otherwise record `applied = false` (entry stays in log, rows unchanged). - For `Governance(op)`: verify `op`'s person- | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Met | — | ordered.rs:579-607, 663-689. State is evaluated per index and written in the same transaction, both in `order` and `receive`. |
| R-08 | (step 3) Local changes check the local author's current role before adding to the outbox (refused immediately if `Reader` or removed). | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Met | — | A |
| R-09 | Update `tx.rs`, `tx_mem.rs` and `tx_fdb.rs` with `frt_members`, `frt_devices`, `frt_epochs`, `frt_invites`, `term`, `epoch`, `checkpoint_sig` and `row_lthash`. | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Met | — | tx_fdb.rs:128-230, 849-949; tx_mem.rs:205-223 |
| R-10 | Exit check: All Y1 random runs (in memory and with `fdb`) and all `frt-store` S1 tests still pass after the `DeviceKey` migration. A `Reader`'s change is refused identically on every device; demoting a `Writer` to `Reader` at log #50 applies #49 and refuses #51 everywhere; removing the last `Owner` is refused everywhere; a person can add and revoke their own devices without an owner. | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Partial | F-001, F-006 | The named unit tests exist (ordered_tests.rs:505, 535, 602). "Add and revoke own devices" bypasses the author's device |
| R-11 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show a3cd554^:plans/sync_y2_plan.md`) | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Met | F-005 | Plan and specs unchanged. No results document exists yet (first added in 431d5b9), so nothing is falsely claimed there. The false claim is a code comment, see F-005. |

## 4. Canonical findings

### F-001 · High · A second pending change of the members is lost without a sign

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-sim+frt-sync+frt-broker+frt-store` / R-08, R-10
- **Location:** `crates/frt-sync/src/ordered.rs:268`

**Issue.** On a non-home device, `local_gov` checks an operation against confirmed members only and ignores own governance waiting in the outbox.
- An offline owner revokes stolen devices d1 and d2. Both must be signed with `new_epoch = 2`, and both return `Ok(true)`. The home applies d1 (epoch 2) and refuses d2 with `WrongEpoch`. **d2 stays active, and nobody is told.**
- Signing d2 with epoch 3 returns `Ok(false)`.
- Offline `AddMember` then `AddDevice` for the same person: the second returns `Ok(false)`.
- Two owners who remove at the same time lose one removal in the same way.

**Evidence.** `load_members` uses `meta.epoch` (569-576) → `apply_gov` (270) → outbox, `meta.epoch` unchanged (294-296) → home `order` → governance.rs:598-601 → `applied = false` (ordered.rs:603). Line 534 keeps the doomed entry as `Applied`. Lines 297-306 also store the author's key under `frt_epochs[2]` before the home has accepted the rotation.

All places: crates/frt-sync/src/ordered.rs:268-273, 294-307, 534

**Fix.** Evaluate against members plus pending own governance. Bind a removal to its key, not to an epoch number. Report refused own entries.

**Test.** Non-home owner submits two `RemoveDevice` before any contact; after ordering, both are inactive everywhere.

**At HEAD.** Fixed in f92446a (`expected_members`, `new_tag`, `new_keys`).

### F-002 · High · The home can be removed from its own space

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-sim+frt-sync+frt-broker+frt-store` / R-02
- **Location:** `crates/frt-sync/src/governance.rs:548`

**Issue.** The home device, or its person, can be removed. Nothing can move the home before Y4.
- The removed home keeps ordering: `order` checks only `meta.home == self.device`, never that the home is still active. A removed member can therefore still delay or omit everybody's changes.
- If it leaves, nothing is ever confirmed again.

**Evidence.** Second owner's `RemoveMember{home person}` → devices inactive (566-571) → `meta.home` unchanged (`apply_gov_delta`, ordered.rs:663-689) → `order` still accepts.

All places: crates/frt-sync/src/governance.rs:548-574, 590-613; ordered.rs:392

**Fix.** Refuse removal of the home until it has moved.

**Test.** `RemoveMember` and `RemoveDevice` aimed at the home are refused on all devices.

**At HEAD.** Fixed (`GovRefusal::IsHome`, governance.rs:583, 620).

### F-003 · High · A Reader can claim the device key of another person for good

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-sim+frt-sync+frt-broker+frt-store` / R-02
- **Location:** `crates/frt-sync/src/governance.rs:575`

**Issue.** `AddDevice` needs no proof that the certified device agrees. `DeviceCert` carries only the person's signature. **A Reader can claim somebody else's device key for good.**
- Mallory (Reader in space B) knows Bob's device key from another shared space; a store uses one key for all its spaces (own.rs:50-53). She submits `AddDevice{cert: sign(mallory, bob_device, any valid x25519)}`, which applies everywhere.
- When an owner later invites Bob, his real certificate gets `DeviceAlreadyKnown` on every device.
- Removing Mallory does not help: the record stays, inactive, and no operation deletes or reassigns it.

**Evidence.** `cert.verify` (576; identity.rs `DeviceCert::verify`, person signature only) → author == `cert.person` (580) → insert (587) → later 583-585.

All places: crates/frt-sync/src/governance.rs:575-589

**Fix.** Require a signature by the device key over (space, person) in `AddDevice`.

**Test.** A Reader's certificate for a foreign device key is refused, and its real owner can still be added.

**At HEAD.** Still present (governance.rs:597-610, identity.rs:36-41). Invitations hit it too: decide.rs:368 refuses the joiner.

**Checked.** At HEAD the certificate still has only the signature of the person (`identity.rs:36-41`, `:71-77`), and `AddDevice` still refuses every key that is already known (`governance.rs:597-610`).

### F-004 · Medium · The last owner is protected as a person, not as somebody who can act

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-sync+frt-broker+frt-store` / R-02
- **Location:** `crates/frt-sync/src/governance.rs:479`

**Issue.** Last-owner protection counts persons, not owners who can still act.
- The only owner revokes their only device: accepted.
- Or: `AddMember{Carol, Owner}` without a device, then the first owner demotes themselves: accepted, since the count is 2.
- Either way no active owner device is left, so members, roles and removals are frozen for good.

**Evidence.** `owner_count` reads only `members`; `RemoveDevice` never checks owners.

All places: crates/frt-sync/src/governance.rs:479-481, 542, 561, 590-613

**Fix.** Refuse whatever leaves no owner with an active device.

**Test.** Both sequences are refused.

**At HEAD.** Rule still present (governance.rs:564, 580, 612-635). `decide.rs` stops a device from removing itself, but not the second sequence.

### F-005 · Medium · The random runs contain no change of members and no Reader

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-sync+frt-broker+frt-store` / R-03
- **Location:** `crates/frt-sim/src/world.rs:63`

**Issue.** The random runs contain no governance entry and no Reader. The models call `as_change().expect("data payload")` and expect epoch 1. The comment at governance.rs:433 ("Used both in `ordered` and in the `frt-sim` simple reference model") is false. So deciding alike about governance under crashes, portions and loss is untested here.

**Evidence.** All places: crates/frt-sim/src/world.rs:63, 574; device.rs:262, 295; governance.rs:433

**Fix.** Add governance events, and replay the log through `SpaceMembers`.

**At HEAD.** Fixed (world.rs:1294-1340).

### F-006 · Medium · No test changes members on another device than the home

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-sync+frt-broker+frt-store` / R-10
- **Location:** `crates/frt-sync/src/ordered_tests.rs:658`

**Issue.** - The self-device exit check calls `home.order` directly. The same add-then-revoke through the member's own `local_gov` fails before confirmation (F-001).
- No test calls `local_gov` on a non-home device, or `Session::local_gov`.
- No applied `RemoveMember` goes through `Member` with either database, and `FdbTx::delete_values` is never run by a test. If that delete failed silently, a removed member would be back at the next transaction.

**Evidence.** All places: crates/frt-sync/src/ordered_tests.rs:658-668; tx_fdb.rs:807-813, 922

**Test.** Remove a member through `order` and `receive` on fdb, reopen, then check members, devices and epoch.

**At HEAD.** Partly covered (world.rs `RemoveMember` events).

### F-007 · Low · Different member lists are not noticed by the comparison of rows

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-sim+frt-sync+frt-broker+frt-store` / R-07
- **Location:** `crates/frt-sync/src/hash.rs:24`

**Issue.** The comment says any divergence of `applied` shows in `LtHash16`. Governance entries change no hashed rows, and the starting roster is in no hash. Two devices with different rosters exchange matching `Have`s until an affected member writes a row.

**Evidence.** All places: crates/frt-sync/src/hash.rs:24-25; exchange.rs:179-184

**Fix.** Put a digest of members, devices and epoch into `Have`.

**Test.** Equal logs with different rosters are detected at once.

**At HEAD.** Comment still present (hash.rs:24-25); I found no roster digest in `Have`.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-sim+frt-sync+frt-broker+frt-store`: F-001 (A second pending change of the members is lost without a sign)
- `dom:security`: F-002 (The home can be removed from its own space); F-003 (A Reader can claim the device key of another person for good)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sim+frt-sync+frt-broker+frt-store`: F-004 (The last owner is protected as a person, not as somebody who can act)
- `dom:testing`: F-005 (The random runs contain no change of members and no Reader); F-006 (No test changes members on another device than the home)
- `dom:architecture`: F-007 (Different member lists are not noticed by the comparison of rows)

## 6. High-leverage tests to add

1. Differential: random governance and data from several owners, some offline, with crashes. Compare `SpaceMembers`, `applied` and epoch on every device after each portion.
2. Property: after any accepted sequence, an owner with an active device exists and the home is active.
3. Hostile Reader: certificate for a foreign device key; data and governance from a revoked device, in the same batch as its removal and in the next one.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Y1 random runs and S1 tests: not run (read-only), and the commit records no result.
- `Changes.device` is not compared with `from` (exchange.rs:228), and messages are unsigned. A partner can send data in an owner's name and so bypass the role check. The plan defers this to phase D, so I do not count it as a finding.
- Each own change now reads and decodes all members and devices (ordered.rs:323). I did not measure the cost at 1,000 devices.
