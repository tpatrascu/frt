# Audit of `a3cd554` · sync y2 implement phase C: governance log entries, role checks and DeviceKey migration

Commit of 2026-12-26, range `a3cd554^..a3cd554`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 3 High, 3 Medium, 4 Low

Roles and devices are changed through signed entries in the log, and every device evaluates them the same way.

Three rules are too weak. On a device that is not the home, a second change made before the first one is confirmed is lost without a sign (F-001). The home itself could be removed (F-003). And a Reader can claim the device key of somebody else for good (F-002). The keys of new epochs are also stored under a number that another removal can take first (F-004).

F-001 and F-003 were corrected later. **F-002 is still open at HEAD** and needs only a Reader who knows the device key of the other person.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A second pending change of the members is lost without a sign | `crates/frt-sync/src/ordered.rs:268` |
| F-002 | High | A Reader can claim the device key of another person for good | `crates/frt-sync/src/governance.rs:575` |
| F-003 | High | The home can be removed from its own space | `crates/frt-sync/src/governance.rs:548` |
| F-004 | Medium | The key of a new epoch is stored before the epoch exists, or not at all | `crates/frt-sync/src/ordered.rs:297` |
| F-005 | Medium | The last owner is protected as a person, not as somebody who can act | `crates/frt-sync/src/governance.rs:590` |
| F-006 | Medium | No random run or test covers changes of members away from the home | `crates/frt-sync/src/governance.rs:433` |
| F-007 | Low | Every local change reads all members and devices of the space | `crates/frt-sync/src/ordered.rs:323` |
| F-008 | Low | A stored signature can belong to an older state of the log | `crates/frt-sync/src/ordered.rs:709` |
| F-009 | Low | A space can be created with the certificate of another device | `crates/frt-sync/src/ordered.rs:93` |
| F-010 | Low | Different member lists are not noticed by the comparison of rows | `crates/frt-sync/src/hash.rs:24` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-sync+frt-broker+frt-store` | `crates/frt-sim/examples/store_times.rs` (6)<br>`crates/frt-sim/examples/times.rs` (160)<br>`crates/frt-sim/src/apps.rs` (44)<br>`crates/frt-sim/src/device.rs` (167)<br>`crates/frt-sim/src/files.rs` (63)<br>`crates/frt-sim/src/run.rs` (32)<br>`crates/frt-sim/src/statements.rs` (6)<br>`crates/frt-sim/src/store.rs` (28)<br>`crates/frt-sim/src/world.rs` (149)<br>`crates/frt-sync/src/apply.rs` (24)<br>`crates/frt-sync/src/change.rs` (5)<br>`crates/frt-sync/src/crypto.rs` (15)<br>`crates/frt-sync/src/errors.rs` (6)<br>`crates/frt-sync/src/exchange.rs` (93)<br>`crates/frt-sync/src/exchange_tests.rs` (415)<br>`crates/frt-sync/src/governance.rs` (872)<br>`crates/frt-sync/src/hash.rs` (122)<br>`crates/frt-sync/src/lib.rs` (1)<br>`crates/frt-sync/src/message.rs` (97)<br>`crates/frt-sync/src/ordered.rs` (457)<br>`crates/frt-sync/src/ordered_tests.rs` (442)<br>`crates/frt-sync/src/tx.rs` (97)<br>`crates/frt-sync/src/tx_fdb.rs` (432)<br>`crates/frt-sync/src/tx_mem.rs` (58)<br>`crates/frt-sync/src/tx_tests.rs` (111)<br>`crates/frt-broker/src/store_host.rs` (4)<br>`crates/frt-store/src/own.rs` (52)<br>`crates/frt-store/src/seen.rs` (24)<br>`crates/frt-store/src/statement_tests.rs` (9)<br>`crates/frt-store/src/store.rs` (4)<br>`crates/frt-store/src/test_store.rs` (5)<br>`crates/frt-store/src/write_tests.rs` (12)<br>`crates/frt-store/src/writer.rs` (1)<br>`crates/frt-store/tests/hostile.rs` (8)<br>`crates/frt-store/tests/idle.rs` (4)<br>`crates/frt-store/tests/memory.rs` (4) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11 |

## 3. Requirement compliance matrix

Source: plans/sync_y2_plan.md, section "7. C — Governance entries, roles and `DeviceKey` migration", as of a3cd554^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) `Role { Reader, Writer, Owner }`. | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Met | — | crates/frt-sync/src/governance.rs:23-27 |
| R-02 | (step 1) `GovOp` (signed by a `PersonKey`, with a monotonic per-person governance sequence or log binding): - `AddMember { person: PersonKey, role: Role }` — author must be an active `Owner`. - `SetRole { person: PersonKey, role: Role }` — author must be an active `Owner`; refused if it would leave the space with zero `Owner`s. - `Remove | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Partial | F-001, F-002, F-005 | governance.rs:449-617. Every rule is there as the plan words it, with log binding at :459. Gaps in the rules: A, B, D |
| R-03 | (step 1) `SpaceMembers` pure state machine (used both in `ordered.rs` and in the `frt-sim` simple reference). | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Partial | F-006 | `SpaceMembers` is used in ordered.rs only. Nothing in `frt-sim` uses it |
| R-04 | Migrate `DeviceId` -> `DeviceKey` across `frt-sync`, `frt-store` (~10 call sites) and `frt-sim`, keeping every existing S1 and Y1 test passing. | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Met | — | No `DeviceId` left in `crates/`. No old test was removed |
| R-05 | (step 3) `Member::create` initializes the space with the creator as `Owner`, their `DeviceCert`, epoch `1`, and initial `epoch_key`. | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Met | F-009 | ordered.rs:93-164 |
| R-06 | (step 3) Every log entry carries `LogPayload::Data(Change)` or `LogPayload::Governance(SignedGovOp)`. | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Met | — | governance.rs:309-312, tx.rs:73-104 |
| R-07 | (step 3) When applying a log entry at index `n`: - Verify `entry.device` is active in `frt_devices` and belongs to an active member in `frt_members` at index `n`. - For `Data(Change)`: require `role ∈ { Writer, Owner }`; otherwise record `applied = false` (entry stays in log, rows unchanged). - For `Governance(op)`: verify `op`'s person- | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Met | F-004 | ordered.rs:579-607 (role and device checked per entry, same transaction) |
| R-08 | (step 3) Local changes check the local author's current role before adding to the outbox (refused immediately if `Reader` or removed). | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Met | — | ordered.rs:268-273, 322-326 |
| R-09 | Update `tx.rs`, `tx_mem.rs` and `tx_fdb.rs` with `frt_members`, `frt_devices`, `frt_epochs`, `frt_invites`, `term`, `epoch`, `checkpoint_sig` and `row_lthash`. | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Met | F-004, F-008 | tx.rs:26-63, 130-146; tx_fdb.rs:129-230 |
| R-10 | Exit check: All Y1 random runs (in memory and with `fdb`) and all `frt-store` S1 tests still pass after the `DeviceKey` migration. A `Reader`'s change is refused identically on every device; demoting a `Writer` to `Reader` at log #50 applies #49 and refuses #51 everywhere; removing the last `Owner` is refused everywhere; a person can add and revoke their own devices without an owner. | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Partial | F-001, F-006 | The four named cases pass by reading: ordered_tests.rs:505-672. Nothing covers governance submitted off the home, sent through the exchange, or stored in fdb (F-006). Runs not executed |
| R-11 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show a3cd554^:plans/sync_y2_plan.md`) | `sub:frt-sim+frt-sync+frt-broker+frt-store` | Met | — | No plan or spec change. The results document is due only in phase G (plan §11, step 4) |

## 4. Canonical findings

### F-001 · High · A second pending change of the members is lost without a sign

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-sim+frt-sync+frt-broker+frt-store` / R-02, R-08
- **Location:** `crates/frt-sync/src/ordered.rs:268`

**Issue.** `local_gov` checks an operation against the confirmed members only and ignores own governance operations still in the outbox. On an owner's device that is not the home:
- It submits `RemoveMember{bob, new_epoch 2}` and then `RemoveMember{carol, new_epoch 2}`. Both return `Ok(true)`. The log applies the first and refuses the second with `WrongEpoch`. Carol stays a full member, and nothing reports it. Giving `new_epoch 3` for the second is refused locally, so two removals can never be queued.
- It submits `AddMember(x)` and then `AddDevice(x's cert)`. The second gets `Ok(false)` (`UnknownMember`) until the first has made a round trip.
- Any epoch change that is ordered first also voids a pending removal. A member, even a Reader, can add and revoke own devices repeatedly to defeat the removals of a non-home owner.

**Evidence.** exchange.rs:110-123 -> ordered.rs:268 `load_members` (:569-576 reads only `tx.members/devices` and `meta.epoch`) -> :295 outbox, `Ok(true)` -> home `order` :419 -> :598-603 `WrongEpoch` => `applied = false` -> author's `receive` :492-514 drops the outbox entry and returns only `Taken::UpTo`.

All places: crates/frt-sync/src/ordered.rs:268-273 (with governance.rs:557-560, 598-601)

**Fix.** Evaluate against the members with pending own operations applied. Do not let concurrent removals claim the same epoch number. Report refused own entries.

**Test.** A non-home owner queues two removals offline. After the exchange, both people are gone on all devices.

**At HEAD.** Fixed (`expected_members` ordered.rs:984, `new_tag` instead of `new_epoch`, `records.refused`)

### F-002 · High · A Reader can claim the device key of another person for good

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-sim+frt-sync+frt-broker+frt-store` / R-02
- **Location:** `crates/frt-sync/src/governance.rs:575`

**Issue.** `AddDevice` needs no proof that the device agrees, and a device key counts only once per space, for ever. Bob is a Reader in space X and knows Carol's device key K from another shared space. He signs `DeviceCert{person: Bob, device: K, x25519: his own}` and submits `AddDevice` in X, which applies. When Carol is invited to X later, `AddDevice{cert(Carol, K)}` is refused everywhere with `DeviceAlreadyKnown`. An owner's `RemoveDevice` does not free K. Carol can never use that database in X.

**Evidence.** :576 `cert.verify()` -> identity.rs:57-63 checks only the signature of the person -> :580 `author == cert.person` passes for any role -> :583 `contains_key` refuses the real owner of the key.

**Fix.** Require a signature of the device key over (person, device, x25519) in the certificate or in the operation.

**Test.** Bob certifies Carol's device key as his own. It must be refused, and Carol's own certificate must still apply.

**At HEAD.** Still present (governance.rs:605-606; `DeviceCert::verify` in identity.rs is unchanged)

**Checked.** At HEAD the certificate still has only the signature of the person, and `AddDevice` still refuses every key that is already known (`governance.rs:597-610`). The reviewer rated this Medium. It stays High, because the lowest role can use it and no later operation repairs it.

### F-003 · High · The home can be removed from its own space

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

### F-004 · Medium · The key of a new epoch is stored before the epoch exists, or not at all

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-sync+frt-broker+frt-store` / R-07, R-09
- **Location:** `crates/frt-sync/src/ordered.rs:297`

**Issue.** Epoch keys are saved by number before the epoch exists, and removals work without any key.
- Off the home, the key goes into `frt_epochs[new_epoch]` at submission. In case F-001, K2 overwrites K1. Then the first removal begins epoch 2 while the author holds only K2, so the right key is lost. If the home rotates first, the author likewise keeps a wrong key for epoch 2.
- `Session::local_gov` always passes `None`, and the home applies removals of others with `None` (:600). The epoch then advances with no key in `frt_epochs`, and the caller gets `true`.
Impact here is latent: nothing outside the tests reads `epochs()` in this commit. It breaks as soon as envelopes use it.

**Evidence.** :297 -> tx_fdb.rs:937-943 `put` (upsert); :676-688 sets `meta.epoch` and skips the key if it is `None`.

All places: crates/frt-sync/src/ordered.rs:297-305, 244-247, 600; exchange.rs:123

**Fix.** Bind the key to the operation (for example by its `space_tag`). Move it into `frt_epochs` only when the entry applies. Refuse a removal without a key.

**Test.** Two competing removals with different keys. Afterwards `epochs()[meta.epoch]` has the key of the one that applied.

**At HEAD.** Mostly fixed (`new_keys` by tag, `Rotation`). `local_gov` still accepts a removal without a key (exchange.rs:327-332, ordered.rs:395, 1104-1115)

**Checked.** At HEAD only tests and `frt-sim` call `local_gov` without a key.

### F-005 · Medium · The last owner is protected as a person, not as somebody who can act

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-sync+frt-broker+frt-store` / R-02
- **Location:** `crates/frt-sync/src/governance.rs:590`

**Issue.** The protection of the last owner counts people, not usable devices, and the home is not protected.
- A founder with one device, which is also the home, submits `RemoveDevice` for it. It applies. The space still has one Owner, but every `local` returns `NotAllowed` and every governance operation is refused with `InactiveSubmitter`. The founder cannot add a new device either, because the submitter must be active. The space is read-only for ever.
- The same lockout follows if the only owner with a device demotes itself after adding a second Owner who has no device yet.
- Removing the home's device or person also applies. The removed device then goes on deciding the order: `order` (ordered.rs:391-396) never checks that it is active.

**Evidence.** :595 author == person -> :598-608 only epoch and activity are checked -> :609 `active = false` -> `device_role` is `None` -> ordered.rs:324.

All places: crates/frt-sync/src/governance.rs:590-613 (also 542, 548-574)

**Fix.** Refuse an operation that leaves no Owner with an active device. Refuse removal of the home until it can move.

**Test.** After `Member::create`, `RemoveDevice` of the only device returns `false`.

**At HEAD.** Partly fixed (`IsHome`, governance.rs:583, 620). There is still no check for the last active device of the last owner

**Checked.** The removal of the home is a finding of its own, F-003.

### F-006 · Medium · No random run or test covers changes of members away from the home

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-sync+frt-broker+frt-store` / R-03, R-10
- **Location:** `crates/frt-sync/src/governance.rs:433`

**Issue.** The comment says that `SpaceMembers` is "used both in ordered and in the frt-sim simple reference model". That is false.
- The random runs contain no governance entry, no Reader and no role change. Every payload goes through `expect("data payload")`, and both references apply data without a role check.
- `Content` compares neither members nor devices nor epochs, so the comparison of fdb with memory does not see them either.
- No test covers `local_gov` off the home (which would have shown A), `Session::local_gov`, or a governance payload inside a `Message`.
- No test covers a governance payload in the fdb outbox or log, or update/delete of `frt_members` and `frt_devices` in fdb. tx_tests.rs only inserts one row of each.

**Evidence.** All places: crates/frt-sync/src/governance.rs:433; crates/frt-sim/src/world.rs:60-64, 567-611; crates/frt-sim/src/device.rs:109-125

**Fix.** Replay with `SpaceMembers` in world.rs, generate governance events, and add members, devices and epochs to `Content`.

**Test.** See TESTS TO ADD 1 and 2.

**At HEAD.** Fixed for world.rs (`replay` uses `SpaceMembers`, :1294-1302). The fdb unit tests were not checked

### F-007 · Low · Every local change reads all members and devices of the space

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-sim+frt-sync+frt-broker+frt-store` / R-08
- **Location:** `crates/frt-sync/src/ordered.rs:323`

**Issue.** Each local change reads and decodes all rows of `frt_members` and `frt_devices`, including certificates and revoked devices, which are never deleted. It only needs its own device and role. The cost of every edit grows with the history of the space.

**Evidence.** `compute` -> `load_members` -> tx_fdb.rs:1103-1156 -> `own_space_rows` (one `get` per row).

All places: crates/frt-sync/src/ordered.rs:323, 569-576

**Fix.** Two point lookups. `member_role` (tx_fdb.rs:574) already does one of them.

**Test.** Count the reads of one `local` with 1,000 devices.

**At HEAD.** Still present (ordered.rs:506)

### F-008 · Low · A stored signature can belong to an older state of the log

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sim+frt-sync+frt-broker+frt-store` / R-09
- **Location:** `crates/frt-sync/src/ordered.rs:709`

**Issue.** `append` advances `log_number` and `log_hash` but keeps the old `checkpoint_sig`. tx.rs:57 promises a signature for exactly that state. After any entry without a proof, or a partly taken portion, a stored signature belongs to an older state. No caller passes a signature yet.

**Evidence.** All places: crates/frt-sync/src/ordered.rs:709-717 (also 436-438, 516-520)

**Fix.** Clear it in `append`, or store the whole checkpoint with its number.

**Test.** `order_with_proof(.., Some(sig))`, then `local`. `checkpoint_sig` must be `None`.

**At HEAD.** Fixed (`meta.checkpoint` is a complete `HomeCheckpoint`)

### F-009 · Low · A space can be created with the certificate of another device

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sim+frt-sync+frt-broker+frt-store` / R-05
- **Location:** `crates/frt-sync/src/ordered.rs:93`

**Issue.** `create` does not check that `owner_cert.device == self.device`. With the certificate of another device of the same person, it succeeds. Then every local change is `NotAllowed`, and a second `create` fails with "exists".

**Fix.** Return `Error::Bug` if they differ.

**Test.** `create` with a certificate for another device fails and writes nothing.

**At HEAD.** Still present (ordered.rs:167-181)

### F-010 · Low · Different member lists are not noticed by the comparison of rows

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-sim+frt-sync+frt-broker+frt-store` / R-07
- **Location:** `crates/frt-sync/src/hash.rs:24`

**Issue.** The comment says any divergence of `applied` shows in `LtHash16`. Governance entries change no hashed rows, and the starting roster is in no hash. Two devices with different rosters exchange matching `Have`s until an affected member writes a row.

**Evidence.** All places: crates/frt-sync/src/hash.rs:24-25; exchange.rs:179-184

**Fix.** Put a digest of members, devices and epoch into `Have`.

**Test.** Equal logs with different rosters are detected at once.

**At HEAD.** Comment still present (hash.rs:24-25); I found no roster digest in `Have`.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-002 (A Reader can claim the device key of another person for good)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sync`: F-004 (The key of a new epoch is stored before the epoch exists, or not at all); F-005 (The last owner is protected as a person, not as somebody who can act); F-009 (A space can be created with the certificate of another device); F-010 (Different member lists are not noticed by the comparison of rows)
- `dom:concurrency-perf`: F-007 (Every local change reads all members and devices of the space)

Nothing to do at HEAD: F-001, F-003, F-006, F-008

## 6. High-leverage tests to add

1. Random worlds with all five governance operations, submitted from home and non-home devices, offline and concurrently, in memory and fdb. Compare members, devices, epoch, `applied` and the key of the current epoch with a replay through `SpaceMembers`.
2. Differential test of `MemTx` and `FdbTx` on random `Records`: members added, changed, deleted and added again; devices deactivated; governance payloads in outbox and log; reopen in between.
3. Property over random sequences of operations: at least one Owner has an active device, the home is active, and every operation reported as `Ok(true)` either applies or is reported as refused.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- Whether the Y1, S1 and random runs pass: nothing was executed.
- The time cost of F-007 was not measured.
- `create_for_store` uses an all-zero epoch key and a device without a certificate (ordered.rs:170-213). I found no path that uses this key in this commit, so it is not a finding. It is gone at HEAD.
- Entries of unknown or removed devices still get a place in the log with `applied = false`, and `Changes.device` is not compared with the sender (exchange.rs:218-241). The plan allows the first and leaves authentication and limits to phase D, so neither is reported here.
