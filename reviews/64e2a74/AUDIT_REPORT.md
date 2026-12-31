# Audit of `64e2a74` · sync y2 implement phase E: fdb Subscription snapshot joining and member/device removal

Commit of 2026-12-26, range `64e2a74^..64e2a74`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 Critical, 8 High, 2 Medium

Invitations, joining from a copy and removals work in the tests, which run in one process without interruptions.

Almost every interruption or hostile partner breaks them. The most serious case: an owner removes somebody on a device that is not the home, and the space stops for everybody (F-001). Seven of the nine Critical and High findings were corrected in later phases, and F-004 at least in part.

**F-002 is still open at HEAD**: a member who hands over the copy can write their own rows and their own list of members into it. HEAD receives this copy from a remote device, so the finding matters more now than it did in this commit.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Critical | A removal on another device than the home stops the space for everybody | `crates/frt-sync/src/join.rs:359` |
| F-002 | High | A joining device trusts the rows and the member list of the donor | `crates/frt-sync/src/join.rs:919` |
| F-003 | High | Two removals before the home answers: the second one is lost | `crates/frt-sync/src/join.rs:312` |
| F-004 | High | New keys and removal notices are lost if the home restarts | `crates/frt-sync/src/join.rs:359` |
| F-005 | High | A removed device never deletes its copy | `crates/frt-sync/src/join.rs:464` |
| F-006 | High | A lost answer to an invitation locks the device out for good | `crates/frt-sync/src/join.rs:216` |
| F-007 | High | A copy is encrypted with an old key that a removed member still has | `crates/frt-sync/src/join.rs:528` |
| F-008 | High | A crash during a copy leaves a slot that holds back the log of the donor | `crates/frt-sync/src/join.rs:484` |
| F-009 | High | A finished join can end with an error and leave its temporary tables | `crates/frt-sync/src/join.rs:534` |
| F-010 | Medium | The crash test does not crash | `crates/frt-sync/src/join.rs:1908` |
| F-011 | Medium | A device that has lost its database repeats its numbers | `crates/frt-sync/src/join.rs:1004` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sync` | `crates/frt-sync/src/crypto.rs` (1)<br>`crates/frt-sync/src/exchange.rs` (38)<br>`crates/frt-sync/src/join.rs` (2405)<br>`crates/frt-sync/src/lib.rs` (1)<br>`crates/frt-sync/src/ordered.rs` (93)<br>`crates/frt-sync/src/tx_fdb.rs` (403)<br>`crates/frt-sync/src/tx_tests.rs` (4) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |

## 3. Requirement compliance matrix

Source: plans/sync_y2_plan.md, section "9. E — Joining via `fdb` snapshots and member/device removal", as of 64e2a74^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) **Invitation & admission:** - Owner calls `create_invitation(space, name, role)` -> stores `BLAKE3(secret)` in `frt_invites (used = false)`. - Joiner previews `(space_name, members, approx_rows)` and sends `JoinRequest` (signed by joiner's device, carrying `DeviceCert` and MAC proof of `secret`). - Owner checks `frt_invites` (ma | `sub:frt-sync` | Partial | F-006 | One-time use is atomic (join.rs:257-260, ordered.rs:500-538). A lost answer cannot be repeated |
| R-02 | (step 1) **Snapshot transfer (`fdb` `Subscription`):** - Donor verifies joiner is an active member before opening the CDC slot and re-verifies before sending each `Frame` chunk (if joiner is removed mid-copy, donor aborts immediately and drops the CDC slot!). - Donor streams `ReplicationScope::Tables` filtered by `space = X` (shared tabl | `sub:frt-sync` | Partial | F-002, F-007, F-008 | Membership is checked before the slot and before each frame (join.rs:1278, 1243). Frame key, roster check and slot cleanup are wrong |
| R-03 | (step 1) **Interrupted join:** crashing mid-transfer or mid-portion leaves existing spaces untouched and restarts or resumes cleanly when reopened. | `sub:frt-sync` | Partial | F-006, F-008, F-009 | Errors clean up; real crashes do not |
| R-04 | (step 2) Owner appends `RemoveMember { person, new_epoch }` or `RemoveDevice { person, device, new_epoch }`, generates a fresh `epoch_key`, creates `KeyWrap`s for every remaining active device, and saves a signed `RemovedNotice`. | `sub:frt-sync` | Broken | F-001, F-003, F-004 | Works only if the owner's device is the home. The notice is not saved |
| R-05 | (step 2) When the removed device receives either the log entry or the `RemovedNotice`, it deletes all rows of `space` from the shared tables (in 5,000-row portions) plus its `frt_space`, `frt_log`, `frt_outbox`, `frt_seen`, `frt_members`, `frt_devices` and `frt_epochs` rows, leaving other spaces intact. | `sub:frt-sync` | Missing | F-005 | `purge_removed_space` is called only by a test (join.rs:2108) |
| R-06 | (step 2) If a hostile removed device skips deletion and keeps sending changes, every honest device ignores/refuses them and encrypts all new data under `new_epoch`. | `sub:frt-sync` | Partial | F-007 | The home refuses the removed device (exchange.rs:356). The snapshot can still use the old key |
| R-07 | Exit check: A new device joining a space with existing rows, concurrent donor outbox entries, and other spaces already on the joiner converges to the exact same `LtHash16` and log as all other devices, leaves zero leftover temporary tables or donor CDC slots, and survives crashes at every step of the join. Reusing an invitation fails. Removing a member mid-join aborts the snapshot cleanly. Removing a member/device rotates the epoch, cleans up the removed device's local space without harming its other spaces, and prevents a stubborn removed device from reading new changes or making accepted edits. | `sub:frt-sync` | Partial | F-010 | Few crash points tested; no removal from a non-home device |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 64e2a74^:plans/sync_y2_plan.md`) | `sub:frt-sync` | Partial | F-007 | This commit changes no docs. The later sync_y2_results.md says frames use "the space's current `EpochKey`"; untrue here |

## 4. Canonical findings

### F-001 · Critical · A removal on another device than the home stops the space for everybody

- **Severity / Confidence / Category / Slice / Req:** Critical / high / `bug` / `sub:frt-sync` / R-04
- **Location:** `crates/frt-sync/src/join.rs:359`

**Issue.** An owner removes someone from a device that is not the home, e.g. a phone. The home orders the entry and enters epoch N+1 without its key. From then on its `Have`, `Entries` and local changes return `Error::Bug`, so the space halts for everyone.
Variant: governance.rs:595 lets a non-owner remove their own device. Wraps they sign are refused even if delivered by hand (exchange.rs:842).

**Evidence.** Outbox branch keeps epoch N (ordered.rs:429-441) → home applies the entry with key `None` (ordered.rs:1007) → `tell_all` → `epoch_tag` fails (exchange.rs:887, 441-446). The remover sends wraps only for its own epoch N (exchange.rs:151, 264), or to a peer with a lower epoch (541), so never to the home.

All places: join.rs:359-366, 441-446

**Fix.** Send the home its key together with the removal.

**Test.** A non-home owner removes a member; all converge.

**At HEAD.** Fixed (`offer`, exchange.rs).

### F-002 · High · A joining device trusts the rows and the member list of the donor

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-sync` / R-02
- **Location:** `crates/frt-sync/src/join.rs:919`

**Issue.** The checkpoint signs only the log hash. Rows are compared with the donor's own `row_lthash`; members and devices are not compared with anything signed, and certificates are not verified. Bob (Writer) sets himself to Owner in his own `frt_members` and acts as donor. The joiner installs that and then accepts Bob's key wraps and removal notices. Forged rows end in `RowsDiffer` once the home is contacted.
`pkg.owner` is checked only against the donor's roster, never against the invitation. Row keys are not checked for `space`; here only the donor-side filter prevents rows for the joiner's other spaces.

**Evidence.** join.rs:775-795 → 904-914; envelope.rs:465-472; exchange.rs:842.

All places: join.rs:919-973, 833-844, 894-900

**Fix.** Have the home sign row digest and roster hash; verify certificates, inviter and row space.

**Test.** Tampered donor roster; row of space 42 in a copy of space 7.

**At HEAD.** Still present (join.rs:595-690, 702-760). The copy now comes from a remote donor and I found no row-space check, so this deserves priority.

**Checked.** Read again at HEAD: `join.rs:677-683` compares the rows with `donor_meta.row_lthash`, and `validate_donor_snapshot` (`:702-760`) compares members and devices with nothing that is signed.

### F-003 · High · Two removals before the home answers: the second one is lost

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-sync` / R-04
- **Location:** `crates/frt-sync/src/join.rs:312`

**Issue.** `new_epoch` comes from confirmed state only. A non-home owner removes X, then Y, before the home answers. Both calls return Ok with epoch N+1, and K2 overwrites K1. The home refuses Y's removal (`WrongEpoch`), so Y stays a member, yet Y is sent a signed `RemovedNotice`. Notices are also queued before the commit, so a failed write still sends one.

**Evidence.** governance.rs:557-560; ordered.rs:432-440; exchange.rs:144-147.

All places: join.rs:312, 359-363, 401, 441-443

**Fix.** Compute from expected state; release notices only after confirmation.

**Test.** Two removals while offline; failing write.

**At HEAD.** Epoch choice fixed (`expected_members`); notice timing not checked.

### F-004 · High · New keys and removal notices are lost if the home restarts

- **Severity / Confidence / Category / Slice / Req:** High / high / `missing-req` / `sub:frt-sync` / R-04
- **Location:** `crates/frt-sync/src/join.rs:359`

**Issue.** Wraps and notices exist only in `Session` memory and the return value. If the home restarts after the commit, offline members never get key N+1, and the removed device is never told.

**Evidence.** exchange.rs:88-89; `Records` (tx.rs) has no field for them; exchange.rs:151, 543 read only the maps.

All places: join.rs:359-363

**Fix.** Save notices in the same transaction; wrap keys on demand.

**Test.** Restart the home after a removal, then connect an offline member.

**At HEAD.** Fixed.

### F-005 · High · A removed device never deletes its copy

- **Severity / Confidence / Category / Slice / Req:** High / high / `missing-req` / `sub:frt-sync` / R-05
- **Location:** `crates/frt-sync/src/join.rs:464`

**Issue.** Nothing starts the purge. The log entry sets no signal, and afterwards the notice is ignored because `notice.epoch > meta.epoch` is false (exchange.rs:471). The purge deletes rows first and `frt_space` last, without a marker. After a crash the space looks complete and writable with rows missing.

**Evidence.** All places: join.rs:464-477

**Fix.** Save a "leaving" state first and resume at open.

**Test.** Crash after the first portion, reopen.

**At HEAD.** Fixed (`leave`, tx_fdb.rs).

### F-006 · High · A lost answer to an invitation locks the device out for good

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-sync` / R-01R-03
- **Location:** `crates/frt-sync/src/join.rs:216`

**Issue.** If the `JoinResponse` is lost, a retry is refused because the invitation is used. A new invitation is refused too, because the device is known. If the epoch rotates before the copy, validation always fails and no new answer can be obtained. That device key can never join.

**Evidence.** All places: join.rs:216-227, 936

**Fix.** Bind the invitation to the device and answer again with the current key.

**Test.** Redeem twice with the same device; rotate in between.

**At HEAD.** Fixed (`used_by`).

### F-007 · High · A copy is encrypted with an old key that a removed member still has

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-sync` / R-02R-06
- **Location:** `crates/frt-sync/src/join.rs:528`

**Issue.** Frames are sealed with the key from the joiner's package, not the donor's current one. Joiner admitted in epoch 1, Mallory removed (epoch 2), then the copy starts: epoch-2 rows go out under the epoch-1 key, which Mallory has. The mismatch is noticed only after the transfer (936).

**Evidence.** All places: join.rs:528, 555-557, 1244-1245

**Fix.** The donor uses its own current key and refuses other epochs.

**Test.** Rotate between admission and copy; expect no frames.

**At HEAD.** Fixed (snapshot.rs `write`).

### F-008 · High · A crash during a copy leaves a slot that holds back the log of the donor

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-sync` / R-02R-07
- **Location:** `crates/frt-sync/src/join.rs:484`

**Issue.** If the process dies during the snapshot, the durable donor slot stays. The retry discards the returned `AbandonedSlot` and uses a new slot name. The old slot holds back the donor's change log, up to fdb's 4 GiB default.

**Evidence.** Fdb subscriber.rs:168, 324-338.

All places: join.rs:484, 538

**Fix.** Drop the returned slot on the donor.

**Test.** Kill during the copy, reopen both, join, expect no slots.

**At HEAD.** Fixed (fixed slot name, cleaned by the donor).

### F-009 · High · A finished join can end with an error and leave its temporary tables

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-sync` / R-03R-07
- **Location:** `crates/frt-sync/src/join.rs:534`

**Issue.** Fdb refuses to drop tables while any transaction is active. A query in another space makes a finished join return `Err`. The retry says "already has space" before it reaches cleanup, so the temporary tables stay; a crash between 914 and 605 does the same. In the error path, the early `?` at 484 leaves unverified partial rows.

**Evidence.** Fdb subscriptions.rs `check_droppable`.

All places: join.rs:534-538, 603-605

**Fix.** Clean up before the check; retry the drop.

**Test.** Hold a read transaction open while joining.

**At HEAD.** Fixed (retry in 431d5b9; later `unfinished_joins`).

### F-010 · Medium · The crash test does not crash

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sync` / R-07
- **Location:** `crates/frt-sync/src/join.rs:1908`

**Issue.** The "crash" is a hook returning `Err`, so normal cleanup runs. No test here reopens a database.

**Evidence.** All places: join.rs:1908-1926

**Fix.** Copy or reopen the files at each step.

**At HEAD.** Not checked.

### F-011 · Medium · A device that has lost its database repeats its numbers

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-sync` / R-03
- **Location:** `crates/frt-sync/src/join.rs:1004`

**Issue.** `next_number` is always 1, even if `donor_seen` already has this device. A device that lost its database but kept key and answer joins again, makes a change, and stops with `NumberMissing`.

**Evidence.** exchange.rs:561-564, 1026-1054.

**Fix.** Use `seen + 1`.

**Test.** Join, make 5 changes, wipe, join again.

**At HEAD.** Line still present (join.rs:791); reachability not checked.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-sync`: F-001 (A removal on another device than the home stops the space for everybody); F-003 (Two removals before the home answers: the second one is lost); F-004 (New keys and removal notices are lost if the home restarts); F-005 (A removed device never deletes its copy); F-006 (A lost answer to an invitation locks the device out for good); F-008 (A crash during a copy leaves a slot that holds back the log of the donor); F-009 (A finished join can end with an error and leave its temporary tables)
- `dom:security`: F-002 (A joining device trusts the rows and the member list of the donor); F-007 (A copy is encrypted with an old key that a removed member still has)

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-010 (The crash test does not crash)
- `sub:frt-sync`: F-011 (A device that has lost its database repeats its numbers)

## 6. High-leverage tests to add

1. Removal from a non-home device, with home restarts and offline members.
2. Hostile donor: changed role, certificate, row, and row of another space.
3. Kill and reopen both databases at every join and purge step; expect no slots, temporary tables or partial spaces.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Two simultaneous joins of one space: the second call's cleanup (538, 487-499) could delete rows while the first installs `frt_space` (913), whose hash is computed in memory. There is no lock, but I found no caller that does this.
- Frame AAD has no transfer ID, so frames of two copies in one epoch might be mixed. Not traced to a wrong result.
