# Audit of `cf395c1` · sync y3 phase C: the store signs, sends and receives

Commit of 2026-12-29, range `cf395c1^..cf395c1`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 5 Medium, 4 Low

The store now signs its own changes, sends them, and takes those of others in portions between the work of the apps. Two real stores are tested with the scenarios of Y1 and Y2. F-001 was the most serious mistake, and is corrected since `ded3cbc`. F-002 is corrected since `a778d25`. Still open: entries that were checked in an earlier step are not compared with the log again, so a home with an old copy can hide that its history differs (F-006).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | An app that keeps writing prevents every membership decision | `crates/frt-store/src/sync.rs:577` |
| F-002 | Medium | Messages over the flood limit are dropped and never made up for | `crates/frt-store/src/sync.rs:808` |
| F-003 | Medium | A contact that could not be saved is never retried | `crates/frt-store/src/sync.rs:909` |
| F-004 | Medium | Members and state stay outdated after a partly saved message | `crates/frt-store/src/sync.rs:794` |
| F-005 | Medium | A taken-over store can collect signed decisions for later use | `crates/frt-broker/src/reconcile.rs:337` |
| F-006 | Medium | Prechecked batches are applied after the log changed, hiding a fork | `crates/frt-sync/src/exchange.rs:897` |
| F-007 | Low | An outdated held message sends entries back to their sender | `crates/frt-store/src/sync.rs:832` |
| F-008 | Low | Y2's hostile scenarios are not run with real stores | `crates/frt-store/tests/two_stores.rs:596` |
| F-009 | Low | Device added while a removal is signed never gets its notice | `crates/frt-sync/src/decide.rs:185` |
| F-010 | Low | Random runs throw away the change number they should compare | `crates/frt-sim/src/twins.rs:846` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+frt-store` | `crates/frt-broker/interfaces/broker.frt` (20)<br>`crates/frt-broker/src/govern.rs` (145)<br>`crates/frt-broker/src/install.rs` (12)<br>`crates/frt-broker/src/lib.rs` (1)<br>`crates/frt-broker/src/person.rs` (12)<br>`crates/frt-broker/src/reconcile.rs` (45)<br>`crates/frt-broker/src/store_host.rs` (107)<br>`crates/frt-broker/tests/b2.rs` (42)<br>`crates/frt-broker/tests/b3.rs` (1)<br>`crates/frt-broker/tests/b3/scenarios.rs` (1)<br>`crates/frt-broker/tests/bench_b3.rs` (1)<br>`crates/frt-broker/tests/store_host.rs` (78)<br>`crates/frt-store/interfaces/store.frt` (5)<br>`crates/frt-store/src/batch.rs` (7)<br>`crates/frt-store/src/copies.rs` (171)<br>`crates/frt-store/src/lib.rs` (2)<br>`crates/frt-store/src/message.rs` (16)<br>`crates/frt-store/src/own.rs` (442)<br>`crates/frt-store/src/reopen_tests.rs` (28)<br>`crates/frt-store/src/rights_tests.rs` (23)<br>`crates/frt-store/src/serve_tests.rs` (6)<br>`crates/frt-store/src/store.rs` (150)<br>`crates/frt-store/src/sync.rs` (1144)<br>`crates/frt-store/src/write_tests.rs` (58)<br>`crates/frt-store/src/writer.rs` (39)<br>`crates/frt-store/tests/catching_up.rs` (112)<br>`crates/frt-store/tests/failed_sync.rs` (11)<br>`crates/frt-store/tests/hostile.rs` (15)<br>`crates/frt-store/tests/idle.rs` (6)<br>`crates/frt-store/tests/memory.rs` (6)<br>`crates/frt-store/tests/same_as_store.rs` (6)<br>`crates/frt-store/tests/stores/mod.rs` (602)<br>`crates/frt-store/tests/two_stores.rs` (869) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10 |
| `sub:frt-sync+glue-bundle` | `crates/frt-sync/src/decide.rs` (382)<br>`crates/frt-sync/src/exchange.rs` (600)<br>`crates/frt-sync/src/exchange_tests.rs` (115)<br>`crates/frt-sync/src/governance.rs` (6)<br>`crates/frt-sync/src/join.rs` (238)<br>`crates/frt-sync/src/lib.rs` (1)<br>`crates/frt-sync/src/ordered.rs` (375)<br>`crates/frt-sync/src/tx.rs` (4)<br>`crates/frt-sync/src/tx_fdb.rs` (57)<br>`crates/frt-sync/src/tx_mem.rs` (8)<br>`crates/frt-sync/src/tx_tests.rs` (3)<br>`crates/frt-app/src/message.rs` (2)<br>`crates/frt-app/src/store_backend.rs` (2)<br>`crates/frt-app/tests/remote.rs` (15)<br>`crates/frt-app/tests/stores/mod.rs` (6)<br>`crates/frt-cli/tests/build.rs` (1)<br>`crates/frt-sim/examples/app_times.rs` (4)<br>`crates/frt-sim/examples/live_group_times.rs` (6)<br>`crates/frt-sim/examples/store_times.rs` (13)<br>`crates/frt-sim/src/apps.rs` (100)<br>`crates/frt-sim/src/live_link.rs` (8)<br>`crates/frt-sim/src/statements.rs` (8)<br>`crates/frt-sim/src/twins.rs` (24)<br>`crates/frt-test/src/lib.rs` (4) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10 |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/sync_y3_plan.md` (2)<br>`plans/sync_y3_results.md` (89)<br>`plans/test_resources.md` (74)<br>`specs/frt_store.md` (6)<br>`specs/frt_sync.md` (7) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_y3_plan.md, section "7. C — The store signs, sends and receives", as of cf395c1^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Creating a space** uses `Member::create` with a real certificate and a random epoch key. `create_for_store` is deleted. | `sub:frt-broker+frt-store`, `sub:frt-sync+glue-bundle` | Met | — | crates/frt-store/src/own.rs:1135-1163 uses the real cert and `EpochKey::generate`. It calls `create_with_roster` directly instead of `Member::create`, with the same effect (crates/frt-sync/src/ordered.rs:167-180). `create_for_store` is gone from the store |
| R-02 | **Own changes** keep their path through the writer: computing, limits, answers and usage in one transaction. On the home, the signature is added before the write, so `ordered.rs` gets one function for it that both `Session` and the store use. | `sub:frt-broker+frt-store`, `sub:frt-sync+glue-bundle` | Met | — | crates/frt-store/src/writer.rs:437-464, crates/frt-store/src/own.rs:1425-1428 -> crates/frt-sync/src/ordered.rs:281 |
| R-03 | **Foreign messages** are jobs of the writer with `Source::Sync`, which already has its own turns. One message is at most one portion, so an app waits no longer than for a long batch of another app. | `sub:frt-broker+frt-store`, `sub:frt-sync+glue-bundle` | Partial | F-002, F-006 | Entries are divided into steps (crates/frt-sync/src/exchange.rs:887-963), but the split loses a check |
| R-04 | **Collecting:** with more than 100 own unconfirmed changes, the store waits up to 1 s for more foreign entries ([spec]). | `sub:frt-broker+frt-store`, `sub:frt-sync+glue-bundle` | Met | F-007 | crates/frt-store/src/sync.rs:832-881. It waits before asking for entries; the spec was changed openly |
| R-05 | **After each commit** the new `Have` goes out, for own changes at most every 50 ms, at once if an app of this database is visible. | `sub:frt-broker+frt-store`, `sub:frt-sync+glue-bundle` | Met | — | crates/frt-store/src/sync.rs:231-238, 646-668, 884-925 |
| R-06 | **Roles** come only from the log. `StoreControl.SetRole` becomes `Govern(space, op)`: the store names the next number, the broker signs, the store commits. If an own change took the number in between, it is repeated. | `sub:frt-broker+frt-store`, `sub:frt-sync+glue-bundle` | Partial | F-001, F-005, F-009 | Govern/Decide and the retry exist (crates/frt-broker/src/reconcile.rs:332-365, crates/frt-store/src/sync.rs:571-586), but a busy app wins every attempt |
| R-07 | **Errors:** a full disk or a database that must be reopened is a matter of this device and stops nobody else. `Stop` concerns one space. The others go on. | `sub:frt-broker+frt-store`, `sub:frt-sync+glue-bundle` | Partial | F-003, F-004 | Pause and restart per space: crates/frt-store/src/sync.rs:746-759, 909-913. Not everything is retried |
| R-08 | **State of a space** as in [3.1], with an event when it changes. The answer to a batch contains the number of the own change. The store reports the members when it opens and when they change. | `sub:frt-broker+frt-store`, `sub:frt-sync+glue-bundle` | Partial | F-004, F-010 | State, members and change number exist (crates/frt-store/src/sync.rs:473-492, 1010-1065; crates/frt-store/src/writer.rs:458-464). Events are missing after a partly saved message |
| R-09 | Exit check: Two real stores in one test program, connected by a queue, pass the scenarios of Y1 and Y2. The 100,000 twin runs of S1 pass. While 10,000 foreign entries arrive, a batch of an app waits no longer than 150 ms (p99). | `sub:frt-broker+frt-store`, `sub:frt-sync+glue-bundle` | Partial | F-008, F-010 | No tests were run |
| R-10 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show cf395c1^:plans/sync_y3_plan.md`) | `sub:frt-broker+frt-store`, `sub:frt-sync+glue-bundle` | Partial | F-008 | "Yes: … pass the scenarios of Y1 and Y2" overstates the coverage. Other open points are listed honestly |

## 4. Canonical findings

### F-001 · High · An app that keeps writing prevents every membership decision

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-broker+frt-store` / R-06
- **Location:** `crates/frt-store/src/sync.rs:577`

**Issue.** Draft and save are two separate writer jobs, with signing (and two broker round trips) in between. If an app always has a batch waiting, the writer runs it in that gap and it takes the drafted number. Each of the 20 attempts ends in `Again`, so nothing is saved. Apps count as hostile (specs/frt_sync.md section 12), so one with write rights can stop the owner from removing a member or device. `admit` fails in the same way.

**Evidence.** `govern` → `draft` notes `meta.next_number` (crates/frt-sync/src/decide.rs:169) → the app batch commits (crates/frt-store/src/writer.rs:448-459) → `decide` → `Draft::save` sees another number → `Again` (crates/frt-sync/src/decide.rs:224-226) → after 20 attempts `Ok(Decision::Again)`.

All places: crates/frt-store/src/sync.rs:577-585 and 608-631; crates/frt-broker/src/reconcile.rs:337-364

**Fix.** After a draft, hold back app batches for that space for a short, limited time.

**Test.** Submit batches without a pause while calling `draft`, sleep 5 ms, `decide`, 20 times; all must be `Saved`.

**At HEAD.** Fixed in ded3cbc (apps wait up to 100 ms). plans/sync_y3_results.md (phase G) reports this failure in 5 of 6 runs for joins, and says removals had it too.

**Checked.** The draft and the saving are separate jobs, and `Draft::save` answers `Again` as soon as `next_number` has changed. It was traced, not measured.

### F-002 · Medium · Messages over the flood limit are dropped and never made up for

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker+frt-store` / R-03
- **Location:** `crates/frt-store/src/sync.rs:808`

**Issue.** `Session::begin` returns the same empty `Done` for a dropped message as for a handled one. The store schedules nothing afterwards. If two busy apps exceed 64 messages/s (burst 128) and the dropped message was the last one, both devices stay connected with different rows until somebody writes or reconnects.

**Evidence.** `take` → `begin` → `examine` → `FloodDecision::Drop` → `nothing()` (crates/frt-sync/src/exchange.rs:497-502) → `Handled::Done([])` → neither `again_at` nor a `Have`.

All places: crates/frt-store/src/sync.rs:808-819

**Fix.** Report ignored senders and send them a `Have` once after about 1 s.

**Test.** Use up the burst with repeated messages, deliver one final new `Have`, advance the clock, expect equal rows without a new link.

**At HEAD.** Fixed in a778d25.

### F-003 · Medium · A contact that could not be saved is never retried

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker+frt-store` / R-07
- **Location:** `crates/frt-store/src/sync.rs:909`

**Issue.** `set_reachable` is called with new addresses while the disk is full. `renew_contact` fails and sets `again_at`. When the pause ends, `tick` only calls `connect_all`. The new contact is not signed or sent, even once there is room, until the host calls `set_reachable` again. Partners keep the old address. This contradicts "The store tries again by itself" (line 77).

**Evidence.** `set_reachable` 456-466 → `renew_contact` → `attempt` → `failed` 746-753 → `tick` 909-913 → `connect_all` only. The only other caller of `renew_contact` is `create` (line 533).

All places: crates/frt-store/src/sync.rs:909-913, 986-1007

**Fix.** Call `renew_contact` in the `again` branch; it does nothing if the contact is current.

**Test.** Let `Point::Commit` fail with `Full` during `set_reachable`, clear it, pass 1 s, expect the partner to have the contact.

**At HEAD.** Still present (crates/frt-store/src/sync.rs:1304-1308, 1469-1490).

### F-004 · Medium · Members and state stay outdated after a partly saved message

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker+frt-store` / R-08, R-07
- **Location:** `crates/frt-store/src/sync.rs:794`

**Issue.** A message with several portions commits the first one, which removes a member. The second fails with `Full`. `has_changed` runs only when a message is finished or the space stops. So `members()`, `space_state()` and `Partners` still show the removed member while the log says otherwise, for as long as the disk is full. Other plans use `Members` as the audience of a space.

**Evidence.** `go_on` returns `None` after a commit (crates/frt-sync/src/exchange.rs:952-953) → `Some(None)` 797-800, no `look_at` → next `go_on` fails → `failed`, no `look_at` → `tick` → `connect_all`, no `look_at`.

All places: crates/frt-store/src/sync.rs:794-803

**Fix.** Call `has_changed` after a failed `go_on`, or after each saved portion.

**Test.** 150 single-entry batches with a removal in the first portion, fail the second commit, expect the `Members` event.

**At HEAD.** Still present (crates/frt-store/src/sync.rs:1169-1178, 1121-1134).

### F-005 · Medium · A taken-over store can collect signed decisions for later use

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:frt-broker+frt-store` / R-06
- **Location:** `crates/frt-broker/src/reconcile.rs:337`

**Issue.** The broker signs any number that the store names, and signs again after each `Again`, up to 20 times. A compromised store (the threat named at govern.rs:18-19) names future numbers, answers `Again`, and keeps valid copies of "Bea is Owner". After the user demotes Bea, it commits a copy when its own numbering gets there. For `RemoveMember`, the broker also signs notices for up to 1,024 devices of the store's choice, including other members' devices. Those accept a notice signed by an owner (crates/frt-sync/src/message.rs:271-274) and report that they were removed.

**Evidence.** `Manager::govern` → `govern::sign` → `person.decide(…, missing.number, op)`. `SignedGovOp::verify` (crates/frt-sync/src/governance.rs:252-265) binds only space, author, device, number and op.

All places: crates/frt-broker/src/reconcile.rs:337-364; crates/frt-broker/src/govern.rs:113-133

**Fix.** Bind a decision to something that expires, such as the previous decision, and check removed devices against members known to the broker.

**Test.** A fake store that answers `Again` with rising numbers must not get several usable signatures.

**At HEAD.** Still present (crates/frt-broker/src/govern.rs:106-143, crates/frt-broker/src/reconcile.rs:422-445).

### F-006 · Medium · Prechecked batches are applied after the log changed, hiding a fork

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-sync+glue-bundle` / R-03
- **Location:** `crates/frt-sync/src/exchange.rs:897`

**Issue.** - `ready` holds batches whose `before_hash` was compared with the log in an earlier `go_on`. The next step never compares it again. Between the two steps the store lets app writes run.
- A home returns to an old copy (log X, next own number N) and has lost 100 or more single-entry batches of its own.
- A partner answers the home's first `Have` with `Entries` before the home has received any `Have` of that partner. So `ends` is empty and `can_change` allows writes.
- Step 1 checks 100 signatures and returns `None`. An app now commits a new change, which becomes log X+1 with own number N.
- Step 2 drops the conflicting batch X+1 as "known" and appends X+2 onwards to the different history.
- Expected: `Stop::HistoriesDiffer`. Actual: the numbers continue (N+1 follows N), nothing stops, and the home's log hash no longer matches the checkpoint it stores. Partners then silently ignore its `Have`. The next own change of the home signs a batch that makes honest devices stop.

**Evidence.** - `take_entries` step 1 returns at crates/frt-sync/src/exchange.rs:939-941; the store re-queues the work at crates/frt-store/src/sync.rs:797-799.
- The app write passes crates/frt-store/src/writer.rs:442 because `known_end()` is 0 (crates/frt-sync/src/exchange.rs:538).
- Step 2 pops by number only (crates/frt-sync/src/exchange.rs:896-899).
- `look` with `first == false` skips the hash check (crates/frt-sync/src/exchange.rs:998-1013).
- `receive_inner` positions by number only (crates/frt-sync/src/ordered.rs:819).
- `check_number` accepts own entries on the home (crates/frt-sync/src/ordered.rs:1062-1065).
- The checkpoint of the foreign history is stored (crates/frt-sync/src/ordered.rs:900-904).
- Partners return nothing at crates/frt-sync/src/exchange.rs:668-675.
Before this commit, all batches of a message were checked and applied inside one call.
If the lost entries come from several authors, `NumberMissing` usually stops the space instead. The silent case needs entries that are mostly the home's own.

All places: crates/frt-sync/src/exchange.rs:897-899, 939-947

**Fix.** At the start of each step, compare the front batch's `before_hash` with `hash_at(first_number - 1)`, before popping "known" ones. Return `HistoriesDiffer`, or put `ready` back into `batches`, if it differs.

**Test.** On a restored home, `begin` with 150 own single-entry batches, one `go_on`, a local change, then `go_on`. Expect `HistoriesDiffer`.

**At HEAD.** Still present (crates/frt-sync/src/exchange.rs:926-977)

**Checked.** `take_entries` leaves with `None` while `ready` is full (exchange.rs:939), and the next step only removes batches by their number (exchange.rs:896). The comparison of the hashes in `look` is skipped, because 100 entries are already enough for a portion. How often a restored home gets entries before the first `Have` was not tried.

### F-007 · Low · An outdated held message sends entries back to their sender

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-broker+frt-store` / R-04
- **Location:** `crates/frt-store/src/sync.rs:832`

**Issue.** With more than 100 own changes, a `Have` from the home is held. A later one confirms own changes, is not held, and its entries are taken. The old one stays in `held`. After 1 s it is processed, looks like a partner that is behind, and up to 500 known entries go back to the home. That also uses up this device's flood allowance there.

**Evidence.** `hold` returns false at 849-855 without clearing `held` → `tick` 914-916 → `on_have`, `number < meta.log_number` (crates/frt-sync/src/exchange.rs:745-750) → `Entries`.

All places: crates/frt-store/src/sync.rs:832-881, 903-916

**Fix.** Remove the held message of a sender when a newer one from it is processed.

**Test.** Hold one, deliver a confirming one, pass 1 s, expect no `Entries` to the home.

**At HEAD.** Still present (crates/frt-store/src/sync.rs:1221-1270, 1298-1311).

### F-008 · Low · Y2's hostile scenarios are not run with real stores

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker+frt-store` / R-09, R-10
- **Location:** `crates/frt-store/tests/two_stores.rs:596`

**Issue.** No test in this file covers a flooding member, a validly signed but spoofed `Have` or `Entries`, or `RowsDiffer`. `strange_messages_reach_no_space` covers only undecodable bytes, a wrong tag and a flipped bit. A flood test here would have found B. Also untested: `Exchange::recover` after a panic, and the broker's repetition after `Again`.

**Evidence.** The 19 tests of the file compared with plans/sync_y2_plan.md sections 8 (F-004) and F.

All places: crates/frt-store/tests/two_stores.rs:596-618; plans/sync_y3_results.md ("C — The store signs, sends and receives", exit check table)

**Fix.** Add these scenarios, or name the gap in the results.

**Test.** A member sends signed spoofed `Have`s and a flood; no honest store stops, and all end equal.

**At HEAD.** Not checked in full. Flood tests exist now (crates/frt-store/tests/two_stores.rs:250, 267).

### F-009 · Low · Device added while a removal is signed never gets its notice

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sync+glue-bundle` / R-06
- **Location:** `crates/frt-sync/src/decide.rs:185`

**Issue.** - The devices to be told are fixed when the draft is made. `save` only checks that the own next number is unchanged.
- The home drafts `RemoveMember(Bob)`. While the broker signs, another owner's `AddDevice(bob2)` is ordered. That does not change the home's own number.
- `save` succeeds and removes both devices, but only bob1 has a stored notice. When bob2 speaks, it gets an empty answer and never learns that it was removed.
- Before this commit, the notices were computed from the same state as the removal.

**Evidence.** crates/frt-store/src/sync.rs:577-586 (`draft` and `decide` are separate jobs) → crates/frt-sync/src/decide.rs:224 → `apply_gov` deactivates all devices (crates/frt-sync/src/governance.rs, `RemoveMember`) → crates/frt-sync/src/exchange.rs:461-462 → `notice` finds nothing (crates/frt-sync/src/exchange.rs:625-629).

All places: crates/frt-sync/src/decide.rs:185-189, 224-233

**Fix.** In `save`, recompute the affected devices from `expected_members`, and return `Again` if they differ from `self.removed`.

**Test.** Make the draft, let the home order an `AddDevice` for the same person, then save. Expect `Again`, and a notice for both devices after repeating.

**At HEAD.** Still present (crates/frt-sync/src/decide.rs, `Draft::save` is unchanged)

### F-010 · Low · Random runs throw away the change number they should compare

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sync+glue-bundle` / R-08, R-09
- **Location:** `crates/frt-sim/src/twins.rs:846`

**Issue.** The twins replace every `Committed` with `version: 0, change: None`, and the `apps` model matches `{ version, .. }`. If the number is wrong or missing after a race, a repeated batch or a restart, all twin and app runs still pass. Only one fixed scenario checks numbers (crates/frt-store/tests/two_stores.rs:562-592).

**Evidence.** `Submitted::Committed { version, change }` → normalised at crates/frt-sim/src/twins.rs:849-852 → compared as equal.

All places: crates/frt-sim/src/twins.rs:846-853; crates/frt-sim/src/apps.rs:1717-1725

**Fix.** Keep `change` in the twins. In `apps`, compare it with the model's `next_number - 1`.

**Test.** Return `change + 1` for repeated batches. Both simulations must fail.

**At HEAD.** Still present in the twins (crates/frt-sim/src/twins.rs:849-851). `apps` was not checked

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-broker+frt-store`: F-001 (An app that keeps writing prevents every membership decision)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker+frt-store`: F-002 (Messages over the flood limit are dropped and never made up for); F-003 (A contact that could not be saved is never retried); F-004 (Members and state stay outdated after a partly saved message)
- `dom:security`: F-005 (A taken-over store can collect signed decisions for later use)
- `sub:frt-sync+glue-bundle`: F-006 (Prechecked batches are applied after the log changed, hiding a fork); F-009 (Device added while a removal is signed never gets its notice)
- `dom:concurrency-perf`: F-007 (An outdated held message sends entries back to their sender)
- `dom:testing`: F-008 (Y2's hostile scenarios are not run with real stores); F-010 (Random runs throw away the change number they should compare)

## 6. High-leverage tests to add

1. Random failures (`Full`, `Raced`, panic) at every `Point` while a message with several portions arrives. After recovery, `members`, `space_state` and the last `Partners` event must equal what the database says.
2. An app that writes without a pause during `govern`, `admit` and a removal through the broker, with a delay between the two calls.
3. A flood followed by one last real change, in both directions, with links that stay open. Rows must become equal without a new link.
4. Property test: own writes, decisions and `connect` at random points between `begin` and each `go_on`, on the home and elsewhere. Afterwards, either all logs have equal hashes or the space has stopped.
5. Differential test: `handle` compared with `begin` plus `go_on`, with injected `Raced`/`Full` errors at every step. End state and messages must be the same.
6. Contract test of both `Tx` versions with a non-empty `Records.refused`, including reopening and deleting the space. crates/frt-sync/src/tx_tests.rs:185 uses an empty set.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The 100,000 twin runs and the 55 to 58 ms (p99): nothing was run.
- Whether a decision or `create_space` can exceed the broker's 5 s command limit behind a full message queue (up to 256 messages or 16 MB): the queue is first in, first out, but I could not derive a realistic duration.
- Whether a panic on a home that is still missing entries can lead to numbers used twice: `recover` resets the session and with it `ends`, but I found no input that causes such a panic.
- How often `Entries` arrive at a restored home before any `Have` of the partner. The code allows it, but no network exists in this phase.
- `Changes` are not divided like entries. `on_changes` checks up to 500 envelopes, and the first `order_envelopes` runs in the same job. A hostile member could therefore block longer than the "portion" of 100. Not measured.
- I found nothing that removes rows from `frt_refused`, and the store reads the whole list after each change (crates/frt-store/src/sync.rs:1078). The real growth is unknown.
