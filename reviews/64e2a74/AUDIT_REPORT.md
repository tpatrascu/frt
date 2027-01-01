# Audit of `64e2a74` · sync y2 implement phase E: fdb Subscription snapshot joining and member/device removal

Commit of 2026-12-26, range `64e2a74^..64e2a74`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 1 Critical, 10 High, 5 Medium, 2 Low

Invitations, joining from a copy and removals work in the tests, which run in one process without interruptions. Almost every interruption, second owner or hostile partner breaks them.

The most serious case: an owner removes somebody on a device that is not the home, and the space stops for everybody (F-001). Removals by a Writer (F-003), two removals at the same time (F-002) and a restart (F-004) also cut off members who should stay. After a failed write, a device can even be told to delete a space from which nobody removed it (F-005).

All of the Critical and High findings except one were corrected in later phases. **F-010 is still open at HEAD**: whoever hands over the copy can write their own rows and their own list of members into it. HEAD receives this copy from a remote device, so the finding matters more now than it did in this commit. Two Medium findings about large spaces are open too (F-014, F-015).

In section 4, line numbers without a file name are in the file named just before, or else in `crates/frt-sync/src/join.rs`. The files `subscriber.rs`, `subscriptions.rs` and `txn.rs` are those of fdb at `c29dba3`.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Critical | A removal on another device than the home stops the space for everybody | `crates/frt-sync/src/join.rs:359` |
| F-002 | High | Two removals at nearly the same time: one is lost, or its author is locked out | `crates/frt-sync/src/join.rs:312` |
| F-003 | High | A Writer who removes an own device locks out everybody else or stops the space | `crates/frt-sync/src/join.rs:387` |
| F-004 | High | New keys and removal notices are lost if the app restarts | `crates/frt-sync/src/join.rs:359` |
| F-005 | High | A removal that failed still tells the device to delete the space | `crates/frt-sync/src/join.rs:359` |
| F-006 | High | A crash during a copy leaves a slot, tables or unchecked rows behind | `crates/frt-sync/src/join.rs:481` |
| F-007 | High | A finished join can end with an error and leave its temporary tables | `crates/frt-sync/src/join.rs:603` |
| F-008 | High | A device that has just joined cannot help one that is further behind | `crates/frt-sync/src/join.rs:1011` |
| F-009 | High | A lost answer to an invitation locks the device out for good | `crates/frt-sync/src/join.rs:216` |
| F-010 | High | A joining device trusts the rows and the member list of the donor | `crates/frt-sync/src/join.rs:919` |
| F-011 | High | A removed device never deletes its copy | `crates/frt-sync/src/join.rs:464` |
| F-012 | Medium | A copy is encrypted with an old key that a removed member still has | `crates/frt-sync/src/join.rs:555` |
| F-013 | Medium | The joining device cannot preview a space, and nothing carries the messages | `crates/frt-sync/src/join.rs:113` |
| F-014 | Medium | A portion of a copy has no limit in bytes | `crates/frt-sync/src/join.rs:821` |
| F-015 | Medium | Deleting a space reads the deleted rows again and again | `crates/frt-sync/src/tx_fdb.rs:303-355` |
| F-016 | Medium | The crash test does not crash | `crates/frt-sync/src/join.rs:1908` |
| F-017 | Low | A device that has lost its database repeats its numbers | `crates/frt-sync/src/join.rs:1000` |
| F-018 | Low | A changed frame counts as a bug and not as a fault of the device | `crates/frt-sync/src/errors.rs:155-169` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sync` | `crates/frt-sync/src/crypto.rs` (1)<br>`crates/frt-sync/src/exchange.rs` (38)<br>`crates/frt-sync/src/join.rs` (2405)<br>`crates/frt-sync/src/lib.rs` (1)<br>`crates/frt-sync/src/ordered.rs` (93)<br>`crates/frt-sync/src/tx_fdb.rs` (403)<br>`crates/frt-sync/src/tx_tests.rs` (4) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |

## 3. Requirement compliance matrix

Source: plans/sync_y2_plan.md, section "9. E — Joining via `fdb` snapshots and member/device removal", as of 64e2a74^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) **Invitation & admission:** - Owner calls `create_invitation(space, name, role)` -> stores `BLAKE3(secret)` in `frt_invites (used = false)`. - Joiner previews `(space_name, members, approx_rows)` and sends `JoinRequest` (signed by joiner's device, carrying `DeviceCert` and MAC proof of `secret`). - Owner checks `frt_invites` (ma | `sub:frt-sync` | Partial | F-009, F-013 | The one-time invite is atomic on the home (ordered.rs:451-539). The joiner has no way to preview, and there is no handshake endpoint |
| R-02 | (step 1) **Snapshot transfer (`fdb` `Subscription`):** - Donor verifies joiner is an active member before opening the CDC slot and re-verifies before sending each `Frame` chunk (if joiner is removed mid-copy, donor aborts immediately and drops the CDC slot!). - Donor streams `ReplicationScope::Tables` filtered by `space = X` (shared tabl | `sub:frt-sync` | Partial | F-006, F-007, F-010, F-012, F-014 | The per-frame check, outbox reversal and 5,000-row portions exist. Slot drop is not confirmed (1200-1202), frames use the joiner's key, donor state is unproven |
| R-03 | (step 1) **Interrupted join:** crashing mid-transfer or mid-portion leaves existing spaces untouched and restarts or resumes cleanly when reopened. | `sub:frt-sync` | Broken | F-006, F-007 | Only a returned `Err` is cleaned up, not a killed process |
| R-04 | (step 2) Owner appends `RemoveMember { person, new_epoch }` or `RemoveDevice { person, device, new_epoch }`, generates a fresh `epoch_key`, creates `KeyWrap`s for every remaining active device, and saves a signed `RemovedNotice`. | `sub:frt-sync` | Broken | F-001, F-002, F-003, F-004, F-005 | Works only for an Owner on the home device whose process never restarts |
| R-05 | (step 2) When the removed device receives either the log entry or the `RemovedNotice`, it deletes all rows of `space` from the shared tables (in 5,000-row portions) plus its `frt_space`, `frt_log`, `frt_outbox`, `frt_seen`, `frt_members`, `frt_devices` and `frt_epochs` rows, leaving other spaces intact. | `sub:frt-sync` | Partial | F-011, F-015 | The purge exists (464-477) but nothing calls it |
| R-06 | (step 2) If a hostile removed device skips deletion and keeps sending changes, every honest device ignores/refuses them and encrypts all new data under `new_epoch`. | `sub:frt-sync` | Met for a home-owner removal | — | exchange.rs:356-364, 611-616 |
| R-07 | Exit check: A new device joining a space with existing rows, concurrent donor outbox entries, and other spaces already on the joiner converges to the exact same `LtHash16` and log as all other devices, leaves zero leftover temporary tables or donor CDC slots, and survives crashes at every step of the join. Reusing an invitation fails. Removing a member mid-join aborts the snapshot cleanly. Removing a member/device rotates the epoch, cleans up the removed device's local space without harming its other spaces, and prevents a stubborn removed device from reading new changes or making accepted edits. | `sub:frt-sync` | Partial | — | Converges in the happy path. Crash, concurrency and non-home cases fail |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 64e2a74^:plans/sync_y2_plan.md`) | `sub:frt-sync` | N/a | — | No results document exists yet, and this commit changes no plan or spec |

## 4. Canonical findings

### F-001 · Critical · A removal on another device than the home stops the space for everybody

- **Severity / Confidence / Category / Slice / Req:** Critical / high / `bug` / `sub:frt-sync` / R-04
- **Location:** `crates/frt-sync/src/join.rs:359`

**Issue.** When an owner on a non-home device removes somebody, the home enters epoch e+1 without its key. From then on the home cannot send `Have` or `Entries`, so the space is dead. The comment at 333 claims it works "identically whether this owner is home or non-home".

**Evidence.** the owner's own epoch stays e (ordered.rs:429-441) -> wraps are sent only for `meta.epoch` = e (exchange.rs:151, 264) or if `have.epoch < meta.epoch` (541), so never -> the home orders the op with key `None` (ordered.rs:1007) and commits -> `tell_all` -> `epoch_tag` returns `Error::Bug("missing epoch")` (exchange.rs:441-446). Every later `connect` or `entries` fails the same way (907, 1013).

All places: crates/frt-sync/src/join.rs:359-366 (remove_member), 441-446 (remove_device)

**Fix.** Deliver the home's wrap before or with the op, and do not order a rotation without its key.

**Test.** Three devices, a non-home owner removes the third, all settle.

**At HEAD.** Fixed (`offer`, exchange.rs:626)

### F-002 · High · Two removals at nearly the same time: one is lost, or its author is locked out

- **Severity / Confidence / Category / Slice / Req:** High / high / `concurrency` / `sub:frt-sync` / R-04
- **Location:** `crates/frt-sync/src/join.rs:312`

**Issue.** Owner A (not home) removes X while home owner H removes Y. A has already stored its own key as `epochs[e+1]`. H's real key for e+1 is ignored, so A is locked out for good.

**Evidence.** ordered.rs:432-440 stores K_A -> `on_key_wrap` skips known epochs (exchange.rs:847) -> everything tagged with K_H is dropped (371).

All places: crates/frt-sync/src/join.rs:312-313, 365-366

**Fix.** Keep an unconfirmed key apart, identified by its tag.

**Test.** Two owners remove different people at the same time.

**At HEAD.** Fixed (keys by tag, exchange.rs:1096-1150)

**Checked.** The same cause also affects one owner alone. `new_epoch` comes from the confirmed state (`join.rs:312`), so an owner away from the home who removes X and then Y gives both the same number. Both calls return `Ok`, the home refuses the second one with `WrongEpoch`, and Y stays a member. At HEAD the expected state is used (`expected_members`).

### F-003 · High · A Writer who removes an own device locks out everybody else or stops the space

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-sync` / R-04
- **Location:** `crates/frt-sync/src/join.rs:387`

**Issue.** Governance lets a Writer remove their own lost device (governance.rs:595). `remove_device` then signs the wraps with the Writer's key, and every recipient requires an Owner. If the Writer is on the home, everybody else is locked out. Otherwise F-001 applies.

**Evidence.** 429 -> exchange.rs:842-845 `continue` -> messages with the e+1 tag are dropped at 371. The notice is rejected too (462-467).

**Fix.** Accept the key from the author of the applied removal.

**Test.** A Writer revokes their own second device, then all exchange a change.

**At HEAD.** Fixed

### F-004 · High · New keys and removal notices are lost if the app restarts

- **Severity / Confidence / Category / Slice / Req:** High / high / `missing-req` / `sub:frt-sync` / R-04
- **Location:** `crates/frt-sync/src/join.rs:359`

**Issue.** Key wraps and the `RemovedNotice` exist only in `Session` maps. If the owner's app restarts while member X is offline, X never gets key e+1. The removed device is never told. The plan says "saves".

**Evidence.** `Session::new` has empty maps (exchange.rs:88-89) -> `connect`/`on_have` find no wrap (151, 543) -> the home's messages carry the e+1 tag and X drops them (371). Keys are wrapped only inside `remove_*` (347, 429).

All places: crates/frt-sync/src/join.rs:359-363, 441-442

**Fix.** Save notices in the same transaction, and wrap on demand from `frt_epochs`.

**Test.** Remove, recreate all sessions, connect the offline member.

**At HEAD.** Fixed

### F-005 · High · A removal that failed still tells the device to delete the space

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-sync` / R-04
- **Location:** `crates/frt-sync/src/join.rs:359`

**Issue.** Wraps and notices are queued before the op is committed. If saving fails, a member who was not removed gets a valid signed notice at the next contact and no sync any more. A caller that obeys purges the space, including unconfirmed changes.

**Evidence.** queue -> `local_gov_with_epoch_key` returns `Err` (lost entries exchange.rs:231, disk full, `CdcConsumerRaced`) -> `connect` sends only the notice (144-147) -> the target accepts it, since the owner is valid and the epoch higher (465-473). The same happens if the home later refuses the op.

All places: crates/frt-sync/src/join.rs:359-366, 441-449

**Fix.** Queue after the commit, and send only once the removal is in the log.

**Test.** Let the write fail, then connect the target.

**At HEAD.** Fixed

### F-006 · High · A crash during a copy leaves a slot, tables or unchecked rows behind

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-sync` / R-02, R-03, R-07
- **Location:** `crates/frt-sync/src/join.rs:481`

**Issue.** A killed process is not cleaned up.
(1) Killed during the transfer: the donor's durable slot leaks. It records every later commit, up to fdb's 4 GiB limit. The retry discards the `AbandonedSlot` and uses a new slot name.
(2) Killed after the install (914) but before 603: the subscription and a full second copy stay, because 534 refuses before the cleanup at 538.
(3) Killed during import: unverified partial rows stay until somebody joins again. Nothing runs at open.
Drop errors are swallowed, so "confirms the donor dropped its slot" is missing.

**Evidence.** 484 `let _ =` -> fdb `subscriber.rs`:328-336 returns the slot unhandled -> fdb `subscriber.rs`:168 makes a new name per attempt.

All places: crates/frt-sync/src/join.rs:481-501, 534-538, 1200-1202

**Fix.** Clean up at open, drop the returned slot by name, and check it is gone.

**Test.** Copy both databases at each step, reopen, retry, then expect no slots and no `join_*` tables.

**At HEAD.** Fixed (`unfinished_joins`, snapshot.rs)

### F-007 · High · A finished join can end with an error and leave its temporary tables

- **Severity / Confidence / Category / Slice / Req:** High / high / `concurrency` / `sub:frt-sync` / R-02
- **Location:** `crates/frt-sync/src/join.rs:603`

**Issue.** Fdb refuses `drop_subscription(Drop)` while any transaction is open, even a reader of another space. The join then returns `Err` although the space is installed. The temporary tables stay, and a retry says "joiner already has space".

**Evidence.** 914 installs -> 605 `?` -> fdb `subscriber.rs`:310 -> fdb `subscriptions.rs`:196 `TransactionsActive`. In the error paths the same failure is swallowed before partial rows are deleted.

All places: crates/frt-sync/src/join.rs:603-605 (also 577, 619)

**Fix.** Treat the drop as retryable cleanup after success.

**Test.** Hold a read transaction on another space during the join.

**At HEAD.** Fixed (first in 431d5b9)

### F-008 · High · A device that has just joined cannot help one that is further behind

- **Severity / Confidence / Category / Slice / Req:** High / high / `integration` / `sub:frt-sync` / R-07
- **Location:** `crates/frt-sync/src/join.rs:1011`

**Issue.** A joined device has no log before N, but `entries()` assumes a full log. A member at M < N that connects gets nothing, and the joiner reports `Error::Bug("missing log entries")`. If the joiner already has N+1 onwards, it sends a batch with a gap. The peer asks again, and this repeats until the flood limit drops a message.

**Evidence.** exchange.rs:939 empty -> 941. Or 695-697 -> 820 `tell` -> 554 again.

All places: crates/frt-sync/src/join.rs:1011-1028; exchange.rs:552-554, 937-944

**Fix.** Answer nothing if the first stored entry is after the wanted one.

**Test.** A lagging peer connects only to a fresh joiner.

**At HEAD.** Fixed (exchange.rs:1305)

### F-009 · High · A lost answer to an invitation locks the device out for good

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-sync` / R-01, R-03
- **Location:** `crates/frt-sync/src/join.rs:216`

**Issue.** An admitted device can be stranded. If the `JoinResponse` is lost, the same request is refused because the invite is used, and a new invite is refused because the device is known. If anybody is removed before the copy, the package has an old epoch and every attempt fails at 936. No function issues a new response.

**Evidence.** 218 `!inv.used` -> 221; 225 -> 226.

All places: crates/frt-sync/src/join.rs:216-227, 936-940

**Fix.** Answer the same certificate again with the current key.

**Test.** Redeem twice with the same request; remove Bob between admission and copy.

**At HEAD.** Fixed (`admission`, decide.rs)

### F-010 · High · A joining device trusts the rows and the member list of the donor

- **Severity / Confidence / Category / Slice / Req:** High / medium / `security` / `sub:frt-sync` / R-02
- **Location:** `crates/frt-sync/src/join.rs:919`

**Issue.** Any member can be the donor, but only the log hash is signed by the home. Rows are compared with the donor's own `row_lthash`. Members and devices are installed without checking certificates. A stolen Reader device can therefore give a joiner false rows and make itself Owner there, and its `KeyWrap`s and notices then count. Wrong rows may later cause `RowsDiffer`; wrong members are never compared. `join_from_donor` also cannot check that `pkg.owner` is the inviter, as it never gets the invitation.

**Evidence.** 941-956 -> 957-967 use the donor's own members -> 914.

All places: crates/frt-sync/src/join.rs:919-974, 895, 1011-1018

**Fix.** Verify certificates and bind members and row hash to a signature of home or owner.

**Test.** A donor with an extra Owner row must be refused.

**At HEAD.** Partly. The joiner uses the inviting owner's device (frt-store/src/outside.rs:829-835); join.rs:702-760 still checks no certificates

**Checked.** Read again at HEAD: `join.rs:677-683` compares the rows with `donor_meta.row_lthash`, and `validate_donor_snapshot` (`:702-760`) compares members and devices with nothing that is signed. The package must come from the person who invited (`outside.rs:835`), but that says nothing about the content of the copy. `f92446a` has reproduced findings about the same gap.

### F-011 · High · A removed device never deletes its copy

- **Severity / Confidence / Category / Slice / Req:** High / high / `missing-req` / `sub:frt-sync` / R-05
- **Location:** `crates/frt-sync/src/join.rs:464`

**Issue.** A notice only sets `received_removal` in memory. Only a test calls `purge_removed_space`. If the process dies during a purge, shared rows are partly gone but `frt_space` still shows a normal active space, and nothing resumes.

**Evidence.** All places: crates/frt-sync/src/join.rs:464-477; exchange.rs:471-473

**Fix.** Save a "removing" mark first and finish at open.

**Test.** Crash after the first portion, reopen.

**At HEAD.** Fixed (frt-store/src/own.rs:1252, saved record)

**Checked.** It is High, because the plan demands that the removed device deletes the space when it gets the entry or the notice (section 9, step 4).

### F-012 · Medium · A copy is encrypted with an old key that a removed member still has

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-sync` / R-02, R-06
- **Location:** `crates/frt-sync/src/join.rs:555`

**Issue.** The "donor" seals frames with the key from the joiner's package and never compares it with its own epoch. After Bob's removal, a joiner with an epoch-e package makes the donor send the whole current space under a key Bob has. It is rejected only after the transfer.

**Evidence.** 1278 checks membership only -> 1291 streams -> 936 rejects.

All places: crates/frt-sync/src/join.rs:555-557, 1244-1245

**Fix.** Use the donor's own current key and refuse another epoch before opening the slot.

**Test.** Rotate first, expect zero frames.

**At HEAD.** Fixed (space_tag check, snapshot.rs:200-206)

**Checked.** The earlier report rated this High. It is Medium here, because the removed member must also be able to record the encrypted copy on its way.

### F-013 · Medium · The joining device cannot preview a space, and nothing carries the messages

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-sync` / R-01, R-02
- **Location:** `crates/frt-sync/src/join.rs:113`

**Issue.** `Session` drops `JoinRequest`/`JoinResponse` for a "join coordinator (Phase E)" that does not exist. `preview_space` needs the owner's database, so the joiner cannot preview. `join_from_donor` needs both databases in one process, and encrypting and decrypting are one function (1236-1259).

**Evidence.** All places: crates/frt-sync/src/join.rs:113, 507-513; exchange.rs:345-351

**Fix.** Separate donor and joiner state machines over messages.

**Test.** Join through encoded messages only.

**At HEAD.** Fixed (snapshot.rs, decide.rs)

### F-014 · Medium · A portion of a copy has no limit in bytes

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `perf` / `sub:frt-sync` / R-02
- **Location:** `crates/frt-sync/src/join.rs:821`

**Issue.** Portions are limited by rows only. 5,000 rows of 300 KB are 1.5 GB, held as rows, fdb rows and a batch at once. All other write paths limit bytes (tx_fdb.rs:40, ordered.rs:35). If a view watches the table, more than 1 GiB exceeds fdb's limit per transaction (fdb `txn.rs`:375), so every retry fails.

**Evidence.** All places: crates/frt-sync/src/join.rs:821-845, 62

**Fix.** Also end a portion at about 32 MB.

**Test.** A few hundred rows of 1 MB.

**At HEAD.** Still present (join.rs:604-635)

**Checked.** The plan itself asks for portions of 5,000 rows, so the limit in bytes is missing there too. At HEAD `read_temp_window` and `insert_shared_portion` still count only rows (`join.rs:604-635`).

### F-015 · Medium · Deleting a space reads the deleted rows again and again

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `perf` / `sub:frt-sync` / R-05
- **Location:** `crates/frt-sync/src/tx_fdb.rs:303-355`

**Issue.** Each delete portion scans the index again from the start of the space. Entries of deleted rows stay until a vacuum, so 1,000,000 rows need about 100 million visits.

**Evidence.** tx_fdb.rs:325 -> `get` returns `None` for each dead row.

All places: tx_fdb.rs:303-355; callers 467-473, 491-499

**Fix.** Continue after the last key.

**Test.** Count visits for 50,000 rows.

**At HEAD.** Still present (tx_fdb.rs:435-445)

**Checked.** Each portion at HEAD still starts at the beginning of the space (`tx_fdb.rs:435-445`). The number of visits is calculated, not measured.

### F-016 · Medium · The crash test does not crash

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sync` / R-07
- **Location:** `crates/frt-sync/src/join.rs:1908`

**Issue.** The "crash" is an `Err`, which runs the cleanup that a real crash skips. Removals are tested only by the home owner with live sessions. "Stubborn Bob" sends only a `Have`, so refusing his `Changes` is not tested here.

**Evidence.** All places: crates/frt-sync/src/join.rs:1908-1924, 2035-2081

**Fix.** As in the tests of F-001, F-004 and F-006.

**At HEAD.** Partly fixed (members_tests.rs, `crash_copy`)

### F-017 · Low · A device that has lost its database repeats its numbers

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sync` / R-03
- **Location:** `crates/frt-sync/src/join.rs:1000`

**Issue.** `next_number` is always 1, even if the donor's `seen` has the joiner. Joining again with the same response after losing the database reuses numbers and ends in `NumberMissing` (exchange.rs:1050).

**Evidence.** All places: crates/frt-sync/src/join.rs:1000-1004

**Fix.** `seen[joiner] + 1`.

**Test.** Join, change, wipe, join again.

**At HEAD.** Still present (join.rs:791)

### F-018 · Low · A changed frame counts as a bug and not as a fault of the device

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:frt-sync` / -
- **Location:** `crates/frt-sync/src/errors.rs:155-169`

**Issue.** "Nothing here uses slots, streams or subscriptions" is now false. A tampered frame (1257) becomes `Error::Bug` ("stop the space and report it") instead of a device error.

**Fix.** Classify them.

**Test.** A flipped frame bit gives `Error::Device`.

**At HEAD.** Still present (errors.rs:176-190)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-010 (A joining device trusts the rows and the member list of the donor)

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-014 (A portion of a copy has no limit in bytes); F-015 (Deleting a space reads the deleted rows again and again)
- `dom:testing`: F-016 (The crash test does not crash)
- `sub:frt-sync`: F-017 (A device that has lost its database repeats its numbers)
- `sub:docs`: F-018 (A changed frame counts as a bug and not as a fault of the device)

Nothing to do at HEAD: F-001, F-002, F-003, F-004, F-005, F-006, F-007, F-008, F-009, F-011, F-012, F-013

## 6. High-leverage tests to add

1. Random removals by Owners and Writers on home and non-home devices, with restarts, offline members and two at once. At the end, all active devices have the same epoch key and log.
2. Copy both databases at every commit of a join and of a purge, reopen, retry. Expect no slots, no `join_*` tables and no orphan rows, while another thread keeps transactions open.
3. A hostile donor changes each field of the snapshot (rows, role, certificate, seen, home). The joiner must refuse every one.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- Nothing was built or run. Times for F-014 and F-015 are estimates, and I did not trace whether a view makes the import transaction buffer its rows.
- Whether apps can query the temporary `join_<space>_*` tables, which hold the donor's unconfirmed outbox. I did not check how frt-store hides tables.
- K: whether a later `RowsDiffer` always catches false rows. It needs the home's `Have` at exactly the same log number.
