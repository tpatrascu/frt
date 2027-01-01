# Audit of `ded3cbc` · sync y3 phase G: joining and leaving over the network, and energy

Commit of 2026-12-30, range `ded3cbc^..ded3cbc`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 3 High, 6 Medium, 3 Low

A device can look at an invitation, join, continue after a break, and leave, and unused connections rest on battery. If the store closes while it deletes a space, the deletion counts as finished, and the remaining rows stay on the disk forever (F-003). That is still so in the code of today. Two other serious findings were fixed later: looking at a second invitation silenced the spaces that were already shared (F-001), and somebody who left while offline could stay a member (F-002).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Looking at a second invitation silences the spaces already shared | `crates/frt-net/src/service.rs:303` |
| F-002 | High | A "no" to the old invitation counts as being removed | `crates/frt-store/src/outside.rs:431` |
| F-003 | High | Closing the store during deletion leaves rows behind forever | `crates/frt-store/src/outside.rs:450` |
| F-004 | Medium | A restarting host permanently refuses valid joins | `crates/frt-net/src/links.rs:1531` |
| F-005 | Medium | The end of a join can erase the new leave record | `crates/frt-store/src/outside.rs:486` |
| F-006 | Medium | One unanswered request blocks further joins on that connection | `crates/frt-net/src/links.rs:1546` |
| F-007 | Medium | Opening an app on mains power does not wake resting partners | `crates/frt-net/src/links.rs:690` |
| F-008 | Medium | Resting cuts large messages on slow links, repeatedly | `crates/frt-net/src/links.rs:1049` |
| F-009 | Medium | The broker never corrects outdated joining and leaving entries | `crates/frt-broker/src/spaces.rs:146` |
| F-010 | Low | Joining with an expired invitation asks forever | `crates/frt-broker/src/sharing.rs:350` |
| F-011 | Low | The test "leaves directly after joining" waits until everything is exchanged | `crates/frt-broker/tests/sync.rs:884` |
| F-012 | Low | Doc comment of `partners` now describes `expected_members` | `crates/frt-sync/src/exchange.rs:168` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+frt-net+frt-store` | `crates/frt-broker/interfaces/broker.frt` (78)<br>`crates/frt-broker/src/bin/frt-b1-app.rs` (27)<br>`crates/frt-broker/src/govern.rs` (43)<br>`crates/frt-broker/src/install.rs` (20)<br>`crates/frt-broker/src/lib.rs` (2)<br>`crates/frt-broker/src/person.rs` (7)<br>`crates/frt-broker/src/reconcile.rs` (112)<br>`crates/frt-broker/src/serve.rs` (12)<br>`crates/frt-broker/src/serve/sync.rs` (64)<br>`crates/frt-broker/src/sharing.rs` (303)<br>`crates/frt-broker/src/space_sync.rs` (125)<br>`crates/frt-broker/src/spaces.rs` (359)<br>`crates/frt-broker/src/store_host.rs` (149)<br>`crates/frt-broker/tests/store_host.rs` (5)<br>`crates/frt-broker/tests/sync.rs` (487)<br>`crates/frt-net/interfaces/sync.frt` (11)<br>`crates/frt-net/src/addresses.rs` (5)<br>`crates/frt-net/src/addresses_tests.rs` (7)<br>`crates/frt-net/src/links.rs` (326)<br>`crates/frt-net/src/links_tests.rs` (331)<br>`crates/frt-net/src/news.rs` (4)<br>`crates/frt-net/src/node.rs` (49)<br>`crates/frt-net/src/node_tests.rs` (2)<br>`crates/frt-net/src/service.rs` (51)<br>`crates/frt-net/src/service_tests.rs` (225)<br>`crates/frt-net/src/wire.rs` (23)<br>`crates/frt-store/src/copies.rs` (42)<br>`crates/frt-store/src/lib.rs` (1)<br>`crates/frt-store/src/outside.rs` (913)<br>`crates/frt-store/src/own.rs` (76)<br>`crates/frt-store/src/store.rs` (60)<br>`crates/frt-store/src/sync.rs` (382)<br>`crates/frt-store/src/writer.rs` (32)<br>`crates/frt-store/tests/joining.rs` (411)<br>`crates/frt-store/tests/stores/mod.rs` (51)<br>`crates/frt-store/tests/two_stores.rs` (62) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:frt-sync+frt-sim+frt-test+tests-net` | `crates/frt-sync/src/crypto.rs` (1)<br>`crates/frt-sync/src/decide.rs` (52)<br>`crates/frt-sync/src/exchange.rs` (16)<br>`crates/frt-sync/src/identity.rs` (68)<br>`crates/frt-sync/src/join.rs` (14)<br>`crates/frt-sync/src/lib.rs` (1)<br>`crates/frt-sync/src/message.rs` (124)<br>`crates/frt-sync/src/outside.rs` (293)<br>`crates/frt-sync/src/snapshot.rs` (19)<br>`crates/frt-sync/src/tx_fdb.rs` (60)<br>`crates/frt-sim/examples/times.rs` (1)<br>`crates/frt-sim/src/files.rs` (1)<br>`crates/frt-sim/src/net.rs` (72)<br>`crates/frt-test/src/story.rs` (2)<br>`crates/frt-test/src/world.rs` (7)<br>`tests/net/node.sh` (2) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/sync_y3_plan.md` (14)<br>`plans/sync_y3_results.md` (69)<br>`specs/frt_broker.md` (8)<br>`specs/frt_store.md` (4)<br>`specs/frt_sync.md` (13) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_y3_plan.md, section "11. G — Joining over the network, and energy", as of ded3cbc^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Joining:** the new device connects with the address in the invitation, sends `JoinRequest`, gets `JoinResponse`, then the parts of the snapshot. Name, members and size are shown before the user agrees, so the request has two steps: look, then join. | `sub:frt-broker+frt-net+frt-store`, `sub:frt-sync+frt-sim+frt-test+tests-net` | Partial | F-001, F-004, F-006 | look, then join: crates/frt-broker/src/sharing.rs:139,179; crates/frt-store/src/outside.rs:517-606 |
| R-02 | **A different schema hash** stops before anything is copied, with "needs version … of the app". | `sub:frt-broker+frt-net+frt-store`, `sub:frt-sync+frt-sim+frt-test+tests-net` | Met | — | checked before any contact: crates/frt-broker/src/sharing.rs:350-368; test crates/frt-broker/tests/sync.rs |
| R-03 | **Continuing** after a break, a restart of either side, or a change of network: from the last part that was saved. | `sub:frt-broker+frt-net+frt-store`, `sub:frt-sync+frt-sim+frt-test+tests-net` | Partial | F-004 | file and record continue (crates/frt-store/src/outside.rs:794-826), but a restarted host can end a valid join |
| R-04 | **Power** as in [D8]. `set_power` is a library call, and the UI service will provide the values. | `sub:frt-broker+frt-net+frt-store`, `sub:frt-sync+frt-sim+frt-test+tests-net` | Partial | F-007, F-008 | crates/frt-net/src/links.rs:688-697,1049-1073 |
| R-05 | **After sleep** (the clock jumps, or the network changed): start at the beginning of the pauses. | `sub:frt-broker+frt-net+frt-store`, `sub:frt-sync+frt-sim+frt-test+tests-net` | Met | — | crates/frt-net/src/links.rs:710-718 (pauses reset; mostly earlier phases) |
| R-06 | **Leaving** as in [D11]. The request waits until a device of an owner has it, also after a restart. The home and its person cannot leave before the home has moved, which is part of Y4. | `sub:frt-broker+frt-net+frt-store`, `sub:frt-sync+frt-sim+frt-test+tests-net` | Partial | F-002, F-003, F-005, F-009 | home and last owner refused, request is persistent, but it can be lost |
| R-07 | Exit check: Join with 100,000 rows while the donor writes, with a connection that breaks 20 times. Wrong, expired, used and changed invitations get the same answer. With one idle partner on battery, the service wakes up less than once in 2 s on average over 10 minutes. A device that leaves while no owner is online is removed once one is. | `sub:frt-broker+frt-net+frt-store`, `sub:frt-sync+frt-sim+frt-test+tests-net` | Partial | F-010, F-011 | the 20-break join is tested; the energy check is an `#[ignore]` test (crates/frt-broker/tests/sync.rs:469), not run here |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show ded3cbc^:plans/sync_y3_plan.md`) | `sub:frt-broker+frt-net+frt-store`, `sub:frt-sync+frt-sim+frt-test+tests-net` | Partial | F-002, F-007, F-011 | - |

## 4. Canonical findings

### F-001 · High · Looking at a second invitation silences the spaces already shared

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-broker+frt-net+frt-store` / R-01
- **Location:** `crates/frt-net/src/service.rs:303`

**Issue.** `Lost(voice)` is per space, but the store only gets the device. Bob already shares space 1 with Ana and looks at her invitation to space 2 in the same database. The preview ends the turn, so space 2 is "lost". Bob's store then disconnects Ana in every space. The connection stays open and space 1 is never reported as reached again. Bob's own changes stop going out until Ana sends something or the connection or store restarts.

**Evidence.** crates/frt-net/src/links.rs:1039-1045 → 1321-1327 → crates/frt-net/src/service.rs:303 → crates/frt-store/src/sync.rs:609-620 → crates/frt-sync/src/exchange.rs:289-313 (sends only to `partners`)

**Fix.** After a `Lost`, repeat `Reached` if the device still has another voice there.

**Test.** Two spaces, one partner; look at the second, then write in the first.

**At HEAD.** Fixed (`for_stores`, crates/frt-net/src/links.rs:992)

**Checked.** `tell_stores` reports each space by itself (links.rs:1321-1327), `service.rs:303` passes on only the device, and the store then disconnects it in all spaces (sync.rs:618-623). Today `for_stores` repeats `Reached` if the device still has another space there.

### F-002 · High · A "no" to the old invitation counts as being removed

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-broker+frt-net+frt-store` / R-06
- **Location:** `crates/frt-store/src/outside.rs:431`

**Issue.** The host has saved the joiner's contact, but the connection breaks before the joiner hears that. The user leaves offline. On reconnect the device sends only its `JoinRequest`. The host now knows it as a partner, no invitation is open, and it answers "no". The device deletes its record without ever sending `LeaveRequest`. It stays a member and no new epoch begins.

**Evidence.** crates/frt-store/src/outside.rs:772-777 → crates/frt-store/src/sync.rs:1544 (contact known: `None`) → crates/frt-net/src/links.rs:1517-1521 → 793-801 → crates/frt-store/src/outside.rs:431 → 500-508

**Fix.** After a "no", send the `LeaveRequest`; accept only a `RemovedNotice`.

**Test.** This sequence through `Links`.

**At HEAD.** Fixed (crates/frt-store/src/outside.rs:518)

**Checked.** `Refused` leads to `has_left` for a space that is being left (outside.rs:431). Today `leave_without_invitation` goes on asking instead.

### F-003 · High · Closing the store during deletion leaves rows behind forever

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-broker+frt-net+frt-store` / R-06
- **Location:** `crates/frt-store/src/outside.rs:450`

**Issue.** A removed user deletes a large copy, and the broker shuts down before it is done. `delete_space` returns `Stopped`, which sets no `again_at`. So `State::Delete` counts as finished: the `Deleting` record is erased and `Gone` reported. The remaining rows, log and epoch keys have no record, so nothing deletes them later.

**Evidence.** crates/frt-store/src/outside.rs:283 → crates/frt-store/src/own.rs:1290-1292 → crates/frt-store/src/outside.rs:862-869 → 450-456 → 470

All places: crates/frt-store/src/outside.rs:450-456

**Fix.** Mark completion only after `delete_space` returned `Ok`.

**Test.** Close after the first portion, reopen, expect no rows.

**At HEAD.** Still present (crates/frt-store/src/outside.rs:443-461)

**Checked.** Closing waits for this thread first, while the store can still write (store.rs:617-620). `delete_space` returns `Stopped`, which `go_on` ignores (outside.rs:865-869). `again_at` is empty, so the space counts as deleted (outside.rs:450-456), and `end` erases the record. `writable` does not look at closing (own.rs:1362-1367). It was traced and not tried.

### F-004 · Medium · A restarting host permanently refuses valid joins

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-broker+frt-net+frt-store` / R-03
- **Location:** `crates/frt-net/src/links.rs:1531`

**Issue.** The host's service restarts. Store A, with an open invitation, has reported; store B is still opening or in a crash pause. A joiner of a space in B gets "no", as if the space did not exist. It deletes its partial copy and record. If the copy was already complete, it drops the invitation although the host may not know its contact, so it stays a stranger there. The trace is certain; how often the window is hit is not measured.

**Evidence.** crates/frt-net/src/links.rs:1527-1533 → 793-801 → crates/frt-store/src/outside.rs:427-430 → 461-470 / 484-496

All places: crates/frt-net/src/links.rs:1531-1533

**Fix.** Close without "no" until all expected stores have reported.

**Test.** Two databases, the second attaches late.

**At HEAD.** Still present (crates/frt-net/src/links.rs:1690, crates/frt-store/src/outside.rs:433)

**Checked.** The reviewer rated this High. It was lowered, because the user can use the same invitation again after a refusal (sharing.rs:377-383), and because nobody has measured how long the window is. The code matches: a request is refused if no store that has reported has this space open (links.rs:1527-1537). It is worse if the copy was already complete, because the invitation is then forgotten.

### F-005 · Medium · The end of a join can erase the new leave record

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `concurrency` / `sub:frt-broker+frt-net+frt-store` / R-06
- **Location:** `crates/frt-store/src/outside.rs:486`

**Issue.** `known_by_host` runs on the outside thread and clears `frt_outside` unconditionally. If `leave` commits `Leaving` on the writer thread just before, that record is erased. The request continues only in memory; after a restart, the request and any unfinished deletion are lost.

**Evidence.** crates/frt-store/src/sync.rs:944-962 (writer) against crates/frt-store/src/outside.rs:427-429,575-577 → 484-486

**Fix.** Clear only if the record is still `Joining`.

**Test.** Hold a `Have` in the queue, leave, release, reopen.

**At HEAD.** Still present (crates/frt-store/src/outside.rs:502)

**Checked.** `known_by_host` clears the record without looking at what it is (outside.rs:484-487).

### F-006 · Medium · One unanswered request blocks further joins on that connection

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker+frt-net+frt-store` / R-01
- **Location:** `crates/frt-net/src/links.rs:1546`

**Issue.** `asked` ends only with an answer or with the end of the store. For strangers there is a timeout, for partners none. If the host's store fails, its copy queue is full, or the broker only logs an error, every later request on that connection is ignored silently, as long as an app keeps the store open.

**Evidence.** crates/frt-store/src/sync.rs:1318 / crates/frt-broker/src/install.rs:475-477 → no `Answer` → crates/frt-net/src/links.rs:1517-1523

**Fix.** Give `asked` a deadline for partners too.

**Test.** Partner asks, store stays silent, asks again after 40 s.

**At HEAD.** Still present (crates/frt-net/src/links.rs:1675,1704)

**Checked.** `asked` is cleared only by an answer or by the end of the store (links.rs:666, :1568).

### F-007 · Medium · Opening an app on mains power does not wake resting partners

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-broker+frt-net+frt-store` / R-04
- **Location:** `crates/frt-net/src/links.rs:690`

**Issue.** Pauses are ended only when `saves` changes from true to false. A desktop on mains power never saves. If a laptop on battery has rested the connection, opening an app on the desktop changes nothing for up to 6¼ minutes. specs/frt_sync.md:144 says everything is connected again.

**Evidence.** crates/frt-net/src/service.rs:202-208 (`battery && !visible`) → crates/frt-net/src/links.rs:688-697; 778-786

**Fix.** Pass `visible` on and end rests when it becomes true.

**Test.** `rested`, then visible without battery.

**At HEAD.** Still present (crates/frt-net/src/links.rs:734)

**Checked.** `saves` is `battery && !visible` (service.rs:203), so it never changes on mains power, and only a change from true to false ends the pauses (links.rs:690).

### F-008 · Medium · Resting cuts large messages on slow links, repeatedly

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `perf` / `sub:frt-broker+frt-net+frt-store` / R-04
- **Location:** `crates/frt-net/src/links.rs:1049`

**Issue.** `last_use` is set when a message is queued, not while it is sent. On battery, a 4.5 MB message on a link below about 1 Mbit/s is cut after 30 s plus 5 s farewell, and again 5 minutes later.

**Evidence.** crates/frt-net/src/node.rs `send` → crates/frt-net/src/links.rs:700-703 → 1060-1067 → crates/frt-net/src/wire.rs:162-168

All places: crates/frt-net/src/links.rs:1049-1057

**Fix.** Do not rest while bytes are waiting or unacknowledged.

**Test.** Throttled link with one large message.

**At HEAD.** Still present (crates/frt-net/src/links.rs:1156-1164)

**Checked.** `rests_at` looks at incoming messages but not at outgoing ones (links.rs:1049-1058). The speed was calculated and not measured.

### F-009 · Medium · The broker never corrects outdated joining and leaving entries

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `integration` / `sub:frt-broker+frt-net+frt-store` / R-06
- **Location:** `crates/frt-broker/src/spaces.rs:146`

**Issue.** Power fails after the store has erased its record, but before the broker saves `Gone` or `Refused`. After the restart the store says nothing about that space. `away` shows `Leaving` or `Asking` forever and the sync service keeps running. For `Leaving`, `leave` returns `Ok` without doing anything (crates/frt-broker/src/sharing.rs:446).

**Evidence.** crates/frt-store/src/outside.rs:470 → crates/frt-broker/src/spaces.rs:341-351 → 264-271

All places: crates/frt-broker/src/spaces.rs:146-150

**Fix.** When a store has opened, drop entries it did not report.

**Test.** Load a file with `Leaving`, open an empty store.

**At HEAD.** Still present (crates/frt-broker/src/spaces.rs:147)

**Checked.** `opened` only clears `is_unknown` (spaces.rs:146-150). Nothing removes entries that the store no longer has.

### F-010 · Low · Joining with an expired invitation asks forever

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker+frt-net+frt-store` / R-07
- **Location:** `crates/frt-broker/src/sharing.rs:350`

**Issue.** `place` ignores `expires`. If the host has no other open invitation, it closes the connection silently. `look` says `NotReached`; `join` stays `Asking` and keeps the service running.

**Evidence.** crates/frt-broker/src/sharing.rs:350-384 → crates/frt-net/src/links.rs:1276-1277

All places: crates/frt-broker/src/sharing.rs:350-384

**Fix.** Report expiry locally.

**Test.** Join with an expired invitation.

**At HEAD.** Still present (crates/frt-broker/src/sharing.rs:350)

### F-011 · Low · The test "leaves directly after joining" waits until everything is exchanged

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker+frt-net+frt-store` / R-07, R-08
- **Location:** `crates/frt-broker/tests/sync.rs:884`

**Issue.** It claims that the owner does not know the device yet, but calls `settle`, which waits until both are connected and both stores have ended. The store test (crates/frt-store/tests/joining.rs:347) bypasses `Links`. So B was not found, although the results claim this case.

**Evidence.** crates/frt-broker/tests/sync.rs:884 → 896-900 → `settle`

All places: crates/frt-broker/tests/sync.rs:884-900

**Fix.** Leave without `settle`, with the host stopped at chosen moments.

**At HEAD.** Still present (crates/frt-broker/tests/sync.rs:983)

### F-012 · Low · Doc comment of `partners` now describes `expected_members`

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-sync+frt-sim+frt-test+tests-net` / —
- **Location:** `crates/frt-sync/src/exchange.rs:168`

**Issue.** The new function was inserted between the comment "The devices that this one tells what it has." and `partners()`. The generated docs of `expected_members` begin with a false statement, and `partners` has none.

**Evidence.** crates/frt-sync/src/exchange.rs:168 (old comment) → 170 `expected_members` → `partners()` below it without a comment.

All places: crates/frt-sync/src/exchange.rs:168-170

**Fix.** Move the line back above `partners`.

**Test.** None needed.

**At HEAD.** Still present (crates/frt-sync/src/exchange.rs:171-178)

**Seams between subsystems.** The connections think in spaces, and the stores think in devices. The translation between them loses which space is meant (F-001). The answer "no" means several things to a store that joins or leaves: a wrong invitation, one that was used, or a host that does not know yet (F-002, F-004).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-broker+frt-net+frt-store`: F-001 (Looking at a second invitation silences the spaces already shared); F-002 (A "no" to the old invitation counts as being removed); F-003 (Closing the store during deletion leaves rows behind forever); F-007 (Opening an app on mains power does not wake resting partners)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker+frt-net+frt-store`: F-004 (A restarting host permanently refuses valid joins); F-006 (One unanswered request blocks further joins on that connection); F-009 (The broker never corrects outdated joining and leaving entries); F-010 (Joining with an expired invitation asks forever)
- `dom:concurrency-perf`: F-005 (The end of a join can erase the new leave record); F-008 (Resting cuts large messages on slow links, repeatedly)
- `dom:testing`: F-011 (The test "leaves directly after joining" waits until everything is exchanged)
- `dom:architecture`: F-012 (Doc comment of `partners` now describes `expected_members`)

## 6. High-leverage tests to add

1. Random runs with real stores and `Links`: several spaces per database, looks, joins and leaves, a break after each message. In the end, both sides agree on the members and all changes arrive.
2. Close or kill the store at every portion of a deletion and at every write to `frt_outside`, then reopen: either a record or no rows.
3. Restart the host's service with several databases whose stores report in random order: a valid invitation never ends as `Refused`.
4. `SnapshotReceiver::finish` with an `on_portion` that returns `Error::Stopped` after the first portion. `unfinished_joins` must return the join, and a new `open` + `finish` must give the same rows, without asking for a part again.
5. A `--test net` variant in which some computers keep saving energy at the end. Today `finish` always calls `set_saving(false)` first (crates/frt-sim/src/net.rs:1690). So the runs never show that a change arrives within about 6 minutes on battery.
6. Tell `Watch` about `set_saving(false)`, so that it stops accepting `rests_until` (crates/frt-sim/src/net.rs:2199, 2440) once somebody looks at an app. Today only unit tests of `Links` cover this.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- Wakeup rates (0.49/0.47), the 20-break runs and the test counts: read-only review, nothing was run.
- Whether apps still see the rows left by D. Grants for all spaces have no condition on the space, but I did not follow a query to its end.
- While any database is unknown, `Directory::save` writes nothing and reports success (crates/frt-broker/src/spaces.rs:388-391,483-490). Invitations could then be lost in a crash. I did not trace how long that state can last.
- Whether the store checks that the person of a `LeaveRequest` owns the device (`verify` leaves this to the caller by its comment): other slice.
