# Audit of `f92446a` · sync y3 phase B: keys, notices, contacts and joins survive a restart

Commit of 2026-12-29, range `f92446a^..f92446a`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 2 High, 4 Medium, 2 Low

Keys and notices of a removal are saved together with it, and joining continues after an interruption. But a new device trusts the copy that it gets from any member. That member can make itself an owner in the copy (F-001) and write rows into other spaces of the new device (F-002). Both were reproduced with a test and are still open. After a loss of power, a joiner can wait for ever (F-004), and a removed device does not learn of it if the owner who removed it is new (F-006).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A member who gives a copy can make itself owner in it | `crates/frt-sync/src/join.rs:872` |
| F-002 | High | A copy can write rows into other spaces of the joiner | `crates/frt-sync/src/join.rs:722` |
| F-003 | Medium | Random runs never crash during a removal, invitation or contact | `crates/frt-sim/src/world.rs:654` |
| F-004 | Medium | Donor says "Done" to a joiner that lost part of its file | `crates/frt-sync/src/snapshot.rs:186` |
| F-005 | Medium | Receiver keeps downloading after loading has already failed | `crates/frt-sync/src/snapshot.rs:488` |
| F-006 | Medium | Removed device ignores a notice from an owner it does not know | `crates/frt-sync/src/exchange.rs:552` |
| F-007 | Low | Counter for simultaneous removals also counts removals in sequence | `crates/frt-sim/src/world.rs:669` |
| F-008 | Low | Epoch is read before the snapshot is taken, not from it | `crates/frt-sync/src/snapshot.rs:245` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim` | `crates/frt-sim/examples/times.rs` (80)<br>`crates/frt-sim/src/device.rs` (5)<br>`crates/frt-sim/src/files.rs` (195)<br>`crates/frt-sim/src/hostile.rs` (94)<br>`crates/frt-sim/src/run.rs` (3)<br>`crates/frt-sim/src/shorten.rs` (3)<br>`crates/frt-sim/src/store.rs` (19)<br>`crates/frt-sim/src/world.rs` (775) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:frt-sync` | `crates/frt-sync/src/apply.rs` (16)<br>`crates/frt-sync/src/contact.rs` (12)<br>`crates/frt-sync/src/envelope.rs` (121)<br>`crates/frt-sync/src/exchange.rs` (810)<br>`crates/frt-sync/src/exchange_tests.rs` (89)<br>`crates/frt-sync/src/governance.rs` (97)<br>`crates/frt-sync/src/join.rs` (1069)<br>`crates/frt-sync/src/lib.rs` (5)<br>`crates/frt-sync/src/members_tests.rs` (812)<br>`crates/frt-sync/src/message.rs` (620)<br>`crates/frt-sync/src/ordered.rs` (147)<br>`crates/frt-sync/src/ordered_tests.rs` (6)<br>`crates/frt-sync/src/snapshot.rs` (949)<br>`crates/frt-sync/src/snapshot_tests.rs` (459)<br>`crates/frt-sync/src/tx.rs` (26)<br>`crates/frt-sync/src/tx_fdb.rs` (136)<br>`crates/frt-sync/src/tx_mem.rs` (37)<br>`crates/frt-sync/src/tx_tests.rs` (57) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:frt-store` | `crates/frt-store/src/seen.rs` (16) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/server_o1_plan.md` (2)<br>`plans/sync_y3_plan.md` (8)<br>`plans/sync_y3_results.md` (101)<br>`specs/frt_sync.md` (30) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_y3_plan.md, section "6. B — Rules that survive a restart, and joining in two halves", as of f92446a^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **`Session` owns what it needs,** instead of borrowing the schema, so that a store can keep one per space. | `sub:frt-sim`, `sub:frt-sync`, `sub:frt-store` | Met | — | crates/frt-sim/src/world.rs:1516-1518 (`Session` without borrowed data); rest: other slice |
| R-02 | **Key packages and notices of removal** are written in the transaction of the removal and deleted when the recipient's `Have` shows the new epoch. The home and the author of the removal both keep them. Remove the workaround from `world.rs` **first**, and see the random runs fail. | `sub:frt-sim`, `sub:frt-sync`, `sub:frt-store` | Partial | F-003, F-006 | Key and notices are written with the removal (crates/frt-sync/src/ordered.rs:411-471). The home re-seals from `frt_epochs` and does not store packages, a documented change. Notices are never deleted. Removal of the workaround: other slice |
| R-03 | **`Contacts` message:** after `Have`, each side sends the contacts whose number the other does not have. Any member passes them on. Up to 32 per message. | `sub:frt-sim`, `sub:frt-sync`, `sub:frt-store` | Met | — | crates/frt-sim/src/world.rs:549-569, :1109-1127; rest: other slice |
| R-04 | **Donor half:** takes the snapshot, encrypts each frame as today, writes it to a spool file and drops its slot at once. Then sends parts by number. It checks before each part that the joiner is still a member. One spool per database at a time, deleted at the end, after an hour without contact, and when the store opens. | `sub:frt-sim`, `sub:frt-sync`, `sub:frt-store` | Partial | F-004, F-008, F-001 | crates/frt-sync/src/snapshot.rs:166-337. Slot dropped at once, membership checked before each part, one spool, expiry and cleanup on open all present. Parts go by byte position (documented). The "finished" shortcut can wedge a joiner |
| R-05 | **Receiving half:** a `ReplicationSource` that takes frames from a queue. The import with 5,000 rows per transaction, its [time for live views], the check of `LtHash16` and the cleaning up stay as they are. | `sub:frt-sim`, `sub:frt-sync`, `sub:frt-store` | Partial | F-005, F-002 | crates/frt-sync/src/snapshot.rs:809-949. The queue is a file (documented). A failed load is not noticed until everything has arrived |
| R-06 | `join_from_donor` becomes these two halves with a queue in between, so the tests of Y2 test the new code. | `sub:frt-sim`, `sub:frt-sync`, `sub:frt-store` | Met | — | crates/frt-sim/src/files.rs `join_from` calls the new `join_from_donor` and checks for leftover slots, subscriptions, `frt_copy` and `frt_join_1` |
| R-07 | **The owner is not the home:** the invitation counts only after the home has confirmed the entry. Until then the joiner gets "waiting for the home", and asks again. | `sub:frt-sim`, `sub:frt-sync`, `sub:frt-store` | Met | — | crates/frt-sim/src/world.rs:495-547, :1130-1145 |
| R-08 | Exit check: 10,000 random runs in memory and 500 with fdb, without the workaround. A join interrupted at every part continues, and leaves no slot, no spool and no temporary table. Removing the joiner in the middle ends it. The same with an owner that is not the home, and with a home that is offline. | `sub:frt-sim`, `sub:frt-sync`, `sub:frt-store` | Partial | F-003, F-007, F-004 | Process crash at each part, removal at each part, owner that is not the home and absent home are tested (crates/frt-sync/src/snapshot_tests.rs, crates/frt-sync/src/members_tests.rs). Loss of unsynced file data is not. Random runs: other slice, not run |
| R-09 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show f92446a^:plans/sync_y3_plan.md`) | `sub:frt-sim`, `sub:frt-sync`, `sub:frt-store` | Partial | F-007, F-004, F-006 | Design changes are listed. "Continues after an interruption" does not hold after a power loss, and "a notice for each removed device" does not hold for later owners |

## 4. Canonical findings

### F-001 · High · A member who gives a copy can make itself owner in it

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-sync` / R-04, R-05
- **Location:** `crates/frt-sync/src/join.rs:872`

**Issue.** Any member can be the donor of a copy, and the joiner takes the table of members and roles from that copy as it is. The signed checkpoint of the home proves only the number and the hash of the log, not the members, devices or rows. A member with the role Writer changes its own database, gives itself the role Owner and hands out the copy. The new device accepts that person as an owner, also for later removals and rotations of the key.

**Evidence.** `validate_donor_snapshot` checks home, epoch, key and checkpoint, crates/frt-sync/src/join.rs:838-871 → it asks the members of the copy itself whether the joiner is active, crates/frt-sync/src/join.rs:872-884 → `build_installed_records` writes `donor_members`, crates/frt-sync/src/join.rs:928

All places: crates/frt-sync/src/join.rs:872, 928

**Fix.** Put a digest of members, devices and rows into the signed checkpoint of the home, and compare it before the import.

**Test.** `a_donor_cannot_change_its_role_in_a_copy` in section 7.

**At HEAD.** Still present, reproduced with a test

**Checked.** `64e2a74` has the first version of this mistake (F-002 there). This commit wrote the import anew and kept it.

### F-002 · High · A copy can write rows into other spaces of the joiner

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-sync` / R-05
- **Location:** `crates/frt-sync/src/join.rs:722`

**Issue.** The rows of a copy are imported without a check that they belong to the space that is joined. A hostile member adds rows of another space, and adapts the sum of the rows, which it computes itself. The rows then appear in a space that the joining person has on the device already, for example a private one. No other device of that space has them.

**Evidence.** The donor leaves the condition for the space out of its subscription → `import_snapshot_tables` copies all rows of each temporary table, crates/frt-sync/src/join.rs:722 → the shared table holds the rows of all spaces

**Fix.** Refuse the copy if the first column of a row is not the space that is joined.

**Test.** `a_copy_brings_no_rows_of_other_spaces` in section 7.

**At HEAD.** Still present, reproduced with a test

**Checked.** The proof writes a task into space 42 on the joiner while it joins space 7.

### F-003 · Medium · Random runs never crash during a removal, invitation or contact

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim` / R-02
- **Location:** `crates/frt-sim/src/world.rs:654`

**Issue.** This phase is about rules that survive a restart, and R-02 requires that keys and notices are written in the transaction of the removal. Only `Event::Change` and `Event::Deliver` carry a `Trouble`. `RemoveMember`, `Invite` and the new `Contact` cannot carry one, so a crash or failing database call inside them is never tried.
Suppose `frt_new_keys` or `frt_removals` were written in a second transaction after the outbox entry. A crash in between would leave a removal whose key nobody has, and the home would wait for it forever. All 50,200 runs would still pass. The same holds for an invitation marked as used without its `AddDevice`.
Today's code does write the removal in one transaction (crates/frt-sync/src/ordered.rs:436-444), so this is a missing test, not a live bug.

**Evidence.** `World::happen` → `remove_member` (:627) → `files.remove_member(..)` without trouble (crates/frt-sim/src/files.rs) → `remove_with_key` on the plain `Tx`. `Crashing` and `Faulty` are only used by `Files::call`, which knows only `Call::{Local, Connect, Handle}`. crates/frt-sync/src/members_tests.rs `restart` (:113) only replaces sessions between complete calls.

**Fix.** Give these three events a `trouble` field and pass them through the same `Crashing`/`Faulty` wrapper as `Files::call`.

**Test.** An owner that is not the home removes somebody and crashes at each `Moment`. Afterwards either nothing is saved, or outbox entry, key and notice are all there, and the home reaches the new epoch.

**At HEAD.** Still present (crates/frt-sim/src/world.rs:654, no trouble)

### F-004 · Medium · Donor says "Done" to a joiner that lost part of its file

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sync` / R-04, R-08
- **Location:** `crates/frt-sync/src/snapshot.rs:186`

**Issue.** - The donor returns `Done` whenever `request.copy == self.finished`, without looking at `request.from`.
- The joiner never syncs its file. It has all bytes in the page cache, sends its last request, and the donor deletes the copy and remembers its id.
- The joiner's computer loses power during the import (20 s for a million rows). After the restart the file is shorter than `total`.
- It asks with the same `CopyId` and a smaller `from`. The donor answers `Done` every time. That is no message ("There is nothing to send"), so the joiner waits forever.
- This lasts until the donor is opened again or finishes another copy.

**Evidence.** `take` writes without sync, :505-508 → last request sets `finished`, :200-203 → `open_join_file` gives `len = file_len - start`, :765 → `request()` sends `from = saved < total`, :479-485 → `answer` returns `Done`, :186-188

**Fix.** Return `Done` from the shortcut only if the joiner has everything (remember the total with the id). Otherwise write a new copy. Also `sync_data` the joiner's file before it reports the copy as complete.

**Test.** Take all parts, ask once more (`Done`), cut the joiner's file by 1,000 bytes, reopen the receiver and ask again. It must get a part with a new `CopyId`.

**At HEAD.** Still present (crates/frt-sync/src/snapshot.rs:197). crates/frt-store/src/copies.rs:190 sends nothing for `Done`, and crates/frt-store/src/outside.rs asks for the last time just before the import.

**Checked.** snapshot.rs:186 looks only at the number of the copy, and `take` writes without a sync (snapshot.rs:505).

### F-005 · Medium · Receiver keeps downloading after loading has already failed

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sync` / R-05
- **Location:** `crates/frt-sync/src/snapshot.rs:488`

**Issue.** - The loading thread ends with an error at the first frame that is damaged or has a wrong length. Its result is read only in `finish`, which needs `saved == total`.
- Honest case: a damaged byte near the start of a file that is continued after a power loss. The joiner still downloads the whole rest, then `finish` deletes everything and joining begins anew.
- Hostile case: any member can be the donor, and `total` has no upper limit. With `total = u64::MAX` and junk as content, the joiner writes parts until its disk is full. No error is reported before that.

**Evidence.** `event` returns `corrupt`, :840 or :850 → thread ends, stored in `load`, :613-629 → `take` checks only position and total, :501-509 → `finish` joins the thread, :536-540. `SnapshotPart::decode` checks only `end <= total`.

**Fix.** In `take`, check whether the thread has finished before the copy is complete, and return its error and clean up. Refuse a `total` far above the size shown in the preview, or above a fixed limit.

**Test.** Damage the first frame, then assert that `take` fails within a few parts. Send a part with `total = u64::MAX` and assert that it is refused.

**At HEAD.** Still present (crates/frt-sync/src/snapshot.rs:519)

**Checked.** The result of the thread is read only in `finish` (snapshot.rs:536). `take` compares `total` only with the first part.

### F-006 · Medium · Removed device ignores a notice from an owner it does not know

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sync` / R-02
- **Location:** `crates/frt-sync/src/exchange.rs:552`

**Issue.** - Bob's laptop is offline. Ana (home) makes Cara an owner. Cara removes Bob.
- The laptop comes back. Its own member table still says that Cara is a writer or unknown, so `is_valid` is false and the notice is dropped without a word.
- Nobody sends it log entries anymore, because it is not active. So it can never learn that Cara is an owner, and never learns that it was removed. The space stays on the laptop forever.
- The check for a known owner existed before this commit. But the commit rewrote notices for devices that were away for long, and added removals by other owners. The results claim that this case works.

**Evidence.** Bob's `Have` → `is_active_device` false → only `notice()`, :361-368 → `on_removed_notice`, :550-555 → `is_valid` looks up `by` in the old members (crates/frt-sync/src/message.rs, `RemovedNotice::is_valid`) → dropped

**Fix.** The home adds its own signature, which the removed device can always check, or sends the log entries that made the signer an owner. At least report "somebody says that this device was removed".

**Test.** In crates/frt-sync/src/members_tests.rs: device 2 is away, the home gives device 1 the role of an owner (`SetRole`), 1 removes 2, 2 meets the home. Assert `received_removal().is_some()`. The random test never changes roles, so it cannot find this.

**At HEAD.** Still present (crates/frt-sync/src/exchange.rs:670)

**Checked.** `on_removed_notice` asks the old table of members (exchange.rs:552), and a device that is not active gets only the notice (exchange.rs:364).

### F-007 · Low · Counter for simultaneous removals also counts removals in sequence

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim` / R-08, R-09
- **Location:** `crates/frt-sim/src/world.rs:669`

**Issue.** A removal counts as "by two at the same time" if any other device still has a row in `frt_new_keys`. The comment says "Its own removal has not reached the home yet". But the author deletes that row only when it receives the ordered entry back, not when the home orders it.
Sequence: owner 1 removes device 3. The home receives and orders it (epoch 2), and its `Entries` to owner 1 are still under way. The home then removes device 4. The home knew the first removal, so they are strictly in sequence, yet the counter rises. `random_event` (:1600-1607) favours a removal by the home exactly while such a row exists, so this case is likely.
The result: `too_rare` cannot notice if real simultaneous removals stop happening, and the "about 4,000 times" in the results document is only an upper limit.

**Evidence.** `local_gov` stores the key on the author (crates/frt-sync/src/ordered.rs:436-440) → the home orders the removal → the author's row is deleted only in its own `apply_entry` (ordered.rs:1083-1089) → `remove_member` by the home sees a non-empty `new_keys()` on the author → count.

All places: crates/frt-sim/src/world.rs:669-677

**Fix.** Count only if the other author's removal is not in the home's log yet, for example by comparing the waiting tag with the tags in the home's epochs. Correct the sentence in the results.

**Test.** A fixed script where the home orders the first removal, the answer is held back, and the home removes another device. The counter must stay 0. With the first removal held back instead, it must be 1.

**At HEAD.** Still present (crates/frt-sim/src/world.rs:669-677)

**Checked.** The counter looks for a row in `frt_new_keys` of any other device (world.rs:671). When that row is deleted was read by the reviewer.

### F-008 · Low · Epoch is read before the snapshot is taken, not from it

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `concurrency` / `sub:frt-sync` / R-04
- **Location:** `crates/frt-sync/src/snapshot.rs:245`

**Issue.** - `write` reads epoch, key and checkpoint in one transaction and drops it. fdb takes its cut only afterwards, in `source.snapshot`.
- The results say that the first `answer` "does not belong into the thread that writes", so a writer can commit a removal in between.
- The copy then contains `epoch + 1` but is encrypted with the old key. The joiner downloads all of it and fails with "donor epoch does not match JoinResponse epoch key". The comment at :251 wants to prevent exactly that.

**Evidence.** `meta` and `epochs`, :245-250 → `write_file` → `DatabaseSource::snapshot`, :316 → joiner's `validate_donor_snapshot`, crates/frt-sync/src/join.rs:846

All places: crates/frt-sync/src/snapshot.rs:245-261

**Fix.** Read the space again after the snapshot. If epoch, stop or checkpoint do not fit anymore, delete the file and return `NotNow`.

**Test.** Remove another device from the frame hook at frame 0, or from a second thread between the read and the cut. Assert `NotNow` instead of a copy that cannot be used.

**At HEAD.** Still present (crates/frt-sync/src/snapshot.rs:275-287). It is reachable, since crates/frt-store/src/copies.rs:108 runs the donor in a thread of its own.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-001 (A member who gives a copy can make itself owner in it); F-002 (A copy can write rows into other spaces of the joiner)

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-003 (Random runs never crash during a removal, invitation or contact); F-007 (Counter for simultaneous removals also counts removals in sequence)
- `sub:frt-sync`: F-004 (Donor says "Done" to a joiner that lost part of its file); F-005 (Receiver keeps downloading after loading has already failed); F-006 (Removed device ignores a notice from an owner it does not know)
- `dom:concurrency-perf`: F-008 (Epoch is read before the snapshot is taken, not from it)

## 6. High-leverage tests to add

1. `Trouble` for `RemoveMember`, `Invite` and `Contact`, in memory and with fdb (finding F-003).
2. Check every key against the removed devices. crates/frt-sim/src/world.rs:1276-1288 compares only the final epoch, so a device that wrongly got the key of the epoch that began with its own removal is missed as soon as another removal follows.
3. At the end of a run, connect each removed device to the home once and check `received_removal()`. Today `meet_all` drops its letters (:1014-1019) and never connects it, so the random runs do not check the notices.
4. Shorten the joiner's file, or fill its end with zeros, at every position. Do this before and after the donor has said `Done`. The join must always end, with equal rows. `crash_copy` copies the live file with everything in the page cache, so it cannot show this.
5. Random test of removals with `SetRole` and owners who join later. Every removed device must have a notice at the end.
6. Hostile donor: endless `total`, changing `CopyId`s, valid frames without an end. The disk space and time that the joiner uses must have a limit.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every High and Medium finding with the code at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

F-001 and F-002 were reproduced at `595e6f4`, in a copy outside of the repository. Both tests fail there, and `crates/frt-sync` has not changed from there to `dfdd960`. They can be added to `crates/frt-sync/src/snapshot_tests.rs`. The second one needs a switch only for tests, `HOSTILE`, that makes `snapshot_scope` leave out the condition for the space:

```rust
/// Device 1, a Writer, has joined. It changes its own database and gives device 2 a copy.
fn copy_from_member(change: impl Fn(&FdbStore), sends_all: bool) -> (Joiner, Result<(u64, usize)>) {
    let home = Home::new();
    let (one, mut donor) = (Joiner::new(), home.donor());
    let to = one.receiver(1, &home.responses[0]);
    finish(&home, &mut donor, to, &one);
    change(&one.store);

    let two = Joiner::new();
    let mut donor = SnapshotDonor::open(&one.store, one.dir.path()).unwrap();
    let mut to = two.receiver(2, &home.responses[1]);
    let device = secret(2).public();
    loop {
        // Only for the donor: `snapshot_scope` then leaves out the condition for the space.
        crate::snapshot::HOSTILE.set(sends_all);
        let answer = donor.answer(&one.store, SPACE, device, &to.request(), 0).unwrap();
        crate::snapshot::HOSTILE.set(false);
        match answer {
            Answer::Part(part) => drop(to.take(&part).unwrap()),
            Answer::Done => break,
            answer => panic!("{answer:?}"),
        }
    }
    let result = to.finish(&two.store, None);
    (two, result)
}

fn sql(store: &FdbStore, sql: &str) {
    let mut session = fdb::SqlSession::new(Arc::clone(store.db()));
    session.execute(sql).unwrap();
}

#[test]
fn a_donor_cannot_change_its_role_in_a_copy() {
    let change = |store: &FdbStore| sql(store, "UPDATE frt_members SET role = 2 WHERE role = 1");
    let (two, result) = copy_from_member(change, false);
    let members = two.store.space(SPACE).members().unwrap();
    assert!(result.is_err() || members[&person(1).public()] == Role::Writer);
}

#[test]
fn a_copy_brings_no_rows_of_other_spaces() {
    use crate::value::{Key, Value};
    let mut foreign = crate::test_tables::task(999, "evil", 0);
    foreign[0] = Value::UInt64(42);
    let change = |store: &FdbStore| {
        store.insert_shared_portion(TASKS, std::slice::from_ref(&foreign)).unwrap();
        let mut sum = store.space(SPACE).meta().unwrap().unwrap().row_lthash;
        sum.add_row(TASKS, &foreign);
        let hex: String = sum.to_bytes().iter().map(|byte| format!("{byte:02x}")).collect();
        sql(store, &format!("UPDATE frt_space SET row_lthash = X'{hex}' WHERE space = 7"));
    };
    let (two, result) = copy_from_member(change, true);
    let key = Key(vec![Value::UInt64(42), Value::UInt64(999)]);
    let row = two.store.space(42).get(TASKS, &key).unwrap();
    assert!(result.is_err() || row.is_none(), "{row:?}");
}
```

**Not verified:**

- The numbers of runs, the four planted mistakes, and the claim that runs fail without the new tables. Nothing was executed.
- How many of the "about 4,000" removals were really simultaneous.
- The measured join times. Of crates/frt-sim/examples/times.rs only the diff was read.
- Correctness of the protocol itself in crates/frt-sync (slice 2). It was read only as far as the traces above needed.
- The 50,200 and 500 random runs, the measurements, and "without the new tables, the runs fail". Nothing was run.
- F-008 was followed in the code but not reproduced. The window is short.
- Whether a joiner at HEAD accepts parts from any member or only from the owner who invited. This decides who can use the hostile case of F-005.
- That one member can keep the only copy busy, by asking for the same part again within each hour. `last_request_ms` is renewed without progress (:197). The results list limits for copies as open for phase D, so it is not a finding here.
