# Audit of `09dc1a4` · store implement phase B of step S1

Commit of 2026-12-25, range `09dc1a4^..09dc1a4`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 4 Medium, 2 Low

The commit gives the store a fixed pool of query threads. Queries return batches, pause when the receiver is slow, and have limits for time, memory and number. The fair queue, the pausing and the deadline thread do what the plan asks. I found no lost wakeup on the normal paths.
The weak places are the end of the store, the rights and the log. A query that is dropped shortly before the store closes keeps the database open for ever (F-001). An app can get `Revoked` although it lost nothing (F-002). Batches that are already queued still reach an app that has lost its rights (F-003). A log of the host that panics takes query threads away for good (F-004).
Still open today are F-003 (for `QueryRows`), F-004 and F-006. Later commits fixed (F-001), F-002 and F-005.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Closing the store after dropping a query can keep the database open for ever | `crates/frt-store/src/reader.rs:264` |
| F-002 | Medium | An app can get `Revoked` although it has lost nothing | `crates/frt-store/src/reader.rs:540` |
| F-003 | Medium | Queued rows still reach an app after it has lost its rights | `crates/frt-store/src/reader.rs:674` |
| F-004 | Medium | A panic in the log of the host ends a query thread for good | `crates/frt-store/src/reader.rs:455` |
| F-005 | Low | The log can name an older error of the session | `crates/frt-store/src/app.rs:306` |
| F-006 | Low | After a failed removal, old handles can work with the rights of a new app | `crates/frt-store/src/store.rs:132` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store` | `crates/frt-store/src/app.rs` (466)<br>`crates/frt-store/src/crash_tests.rs` (10)<br>`crates/frt-store/src/lib.rs` (4)<br>`crates/frt-store/src/limits.rs` (173)<br>`crates/frt-store/src/own.rs` (80)<br>`crates/frt-store/src/query_tests.rs` (715)<br>`crates/frt-store/src/reader.rs` (770)<br>`crates/frt-store/src/rights_tests.rs` (127)<br>`crates/frt-store/src/store.rs` (39)<br>`crates/frt-store/src/test_store.rs` (29) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:deps` (low risk) | `Cargo.lock` (2) | claims and pins |
| `sub:docs` (low risk) | `plans/store_s1_plan.md` (19)<br>`plans/store_s1_results.md` (50) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/store_s1_plan.md, section 6 "B", at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | `query(number, parameters)` returns batches + version; number and types of parameters checked before fdb | `sub:frt-store` | Met | — | crates/frt-store/src/app.rs:90-125 and 188-200 check number and types before fdb; crates/frt-store/src/own.rs:179-192 finds the version |
| R-02 | Fixed thread pool; 4 running + 28 waiting per app, then Busy; threads take turns between apps | `sub:frt-store` | Met | — | crates/frt-store/src/reader.rs:24-26, 126-146, 290-293 |
| R-03 | Receiver allows bytes; without that the query pauses and frees its thread; at most 30 s open, pauses included | `sub:frt-store` | Met | — | crates/frt-store/src/reader.rs:89-91, 366-379, 401-417, 700-708 |
| R-04 | One deadline thread, no wakeups when idle; time limit counts computing, not pausing | `sub:frt-store` | Met | — | crates/frt-store/src/limits.rs:32-60; crates/frt-store/src/reader.rs:399, 438-459 |
| R-05 | Rights change before first delivered batch -> silent restart; afterwards Revoked if a needed right is lost, else Busy; always one batch ahead | `sub:frt-store` | Partial | F-002, F-003 | Restart, `Revoked` and `Busy` exist (crates/frt-store/src/reader.rs:535-573, 600-626, 639-651), but the last attempt can fail without a reason, and queued batches ignore a change of rights |
| R-06 | A panic in fdb ends only this query and the session is thrown away | `sub:frt-store` | Partial | F-004 | crates/frt-store/src/reader.rs:441-458 catches the panic and drops the session. A second panic in the log of the host ends the thread |
| R-07 | A cancelled stream is never treated as complete (token checked after every batch) | `sub:frt-store` | Met | — | crates/frt-store/src/reader.rs:587-593 looks at the token after every batch |
| R-08 | Exit check: a test exceeding every limit; time limit within 50 ms; other app served meanwhile; no hidden values in buffers | `sub:frt-store` | Partial | — | crates/frt-store/src/query_tests.rs:239-456, 635-681. Large sorts end up to 329 ms late, and long rows exceed the memory limit. Both are disclosed, and the plan allows ignored tests for them (query_tests.rs:300, 477) |

## 4. Canonical findings

### F-001 · Medium · Closing the store after dropping a query can keep the database open for ever

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-store` / -
- **Location:** `crates/frt-store/src/reader.rs:264`

**Issue.** A query that was dropped shortly before the store closes is never removed. It keeps the whole database alive.
1. A query is paused, ready or running. The caller drops its `QueryRows`. This only marks the query as abandoned and leaves the removal to a thread.
2. The caller drops the `Store`. `close` sets `closing`, and every thread leaves its loop before it takes the query.
3. `close` sets the query to `Over`, but does not remove it.
4. The query holds its `Call`, the `Call` holds the app, and the app holds the `Reader` that owns the query. This cycle never ends.

So `Own` and the fdb `Database` with its lock on the directory stay until the process ends. Opening the same directory again in this process fails. One thread of the caller is enough for this.

**Evidence.** crates/frt-store/src/reader.rs:717-734 (removal only for `Waiting` and `Over`) → 347 (`while !all.closing`) → 264-274 (sets `Over`, no `remove`). Cycle: reader.rs:118 → 67 → 42 → crates/frt-store/src/app.rs:145. fdb `39a6bf6` src/db/mod.rs:1227-1265 tries to get the lock for 0.5 s and then fails.

**Fix.** Let `close` remove every abandoned query and drop it after it has released the lock.

**Test.** Pause a query, drop its rows, the app and the store, and open the same directory again. Repeat this 100 times. `closing_the_store_ends_all_queries` never opens the directory again.

**At HEAD.** Fixed in `bd356ad` ("store s2 phase E: prove that live queries hold"). `close` removes abandoned queries (crates/frt-store/src/reader.rs:400-423).

### F-002 · Medium · An app can get `Revoked` although it has lost nothing

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-store` / R-05
- **Location:** `crates/frt-store/src/reader.rs:540`

**Issue.** The last two attempts of `read` should not fail because of a change of rights. But the guard from `keep_rights` ends between them.
1. The third attempt holds the guard, finds an outdated statement and forgets it. Then it releases the guard.
2. Another query with the same number prepares the statement again.
3. A waiting `change_rights` for any other app runs now. The new statement is outdated again.
4. The fourth attempt finds this statement and gets `RightsChanged`. No attempt is left, so the app gets `Revoked`.

Before this commit, one guard covered both attempts, and `Checker::check` still does it that way. The results say that only the first of the two attempts can find something old. That is not true for queries. The chance is small, but the exit check of phase A forbids this answer.

**Evidence.** crates/frt-store/src/reader.rs:539-552 (the guard lives for one pass of the loop) → crates/frt-store/src/app.rs:262-275 (`prepared` takes what another query stored) → crates/frt-store/src/answer.rs:69-72. Compare crates/frt-store/src/app.rs:344-364 and the comment at app.rs:26-30.

**Fix.** Hold the guard over both attempts, or always prepare the statement again in the last one.

**Test.** Add a hook between the attempts. It stores a fresh statement and then changes the rights of another app. The query must still return its rows.

**At HEAD.** Fixed in `6cc6b18` ("store implement phase C of step S1"). The last attempt always prepares again (crates/frt-store/src/reader.rs:836, 911-915).

### F-003 · Medium · Queued rows still reach an app after it has lost its rights

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-store` / R-05
- **Location:** `crates/frt-store/src/reader.rs:674`

**Issue.** A thread computes batches in advance and puts them into `unread`. `next_batch` hands them out without looking at the rights. Each query can have 1 MiB and one more batch there, and an app can have four such queries.
1. An app allows many bytes and reads slowly.
2. The host calls `change_grant` or `remove`, and the call returns.
3. `next_batch` still returns the queued rows, also those of tables and columns that the app may no longer see.

This also happens if the app has not received any batch yet. The plan wants a silent restart in that case. The comment at reader.rs:597-599 promises that no batch is handed out if the rights have changed since it was computed.

**Evidence.** crates/frt-store/src/reader.rs:401-407 (queue) → crates/frt-store/src/own.rs:210-214 (rights change, nobody tells the reader) → reader.rs:672-688 (`pop_front` without a check). `a_change_of_rights_ends_a_query_that_has_begun` (crates/frt-store/src/query_tests.rs:527-560) allows one byte, so nothing is queued when the rights change.

**Fix.** Keep the version of the rights with each batch. Drop queued batches whose version is old, and restart or end the query as for a batch that was not computed yet.

**Test.** Allow `u64::MAX` bytes, wait until 1 MiB is queued, and remove the app. `next_batch` must return `Revoked` and no rows.

**At HEAD.** Still present for `QueryRows` (crates/frt-store/src/reader.rs:1015-1031). Streams over channels compare the rights since `5a9e716` ("store s2 phase D: regions and channels").

### F-004 · Medium · A panic in the log of the host ends a query thread for good

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `concurrency` / `sub:frt-store` / R-06
- **Location:** `crates/frt-store/src/reader.rs:455`

**Issue.** `compute` catches a panic and then writes to the log outside of `catch_unwind`. If the log itself panics, the query thread ends. The default log uses `eprintln!`, which panics if stderr is a pipe that nobody reads anymore.
1. A query fails, for example with a division by zero. `write_log` panics inside the query, and `compute` catches that.
2. `compute` calls `write_text` for this panic. It panics again, and now nothing catches it.
3. The thread is gone. The query stays `Running`, so its receiver waits for ever, and no count is reduced.

After four such queries, all further queries of this app wait for ever. Two apps can stop seven of the eight threads, and a third one the last. Before this commit, such a panic only reached the caller of the query.

**Evidence.** crates/frt-store/src/reader.rs:523 → 441 (caught) → 453-455 (not caught) → 380 in `work`, which skips 389-420. Counts: 132, 137, 162-165. Default log: crates/frt-store/src/store.rs:40.

**Fix.** Catch panics inside `write_text`, so that no log can end a thread.

**Test.** Use a log that panics. Let four queries of one app fail. Each must return an error, and a fifth query must return its rows.

**At HEAD.** Still present (crates/frt-store/src/reader.rs:741, crates/frt-store/src/app.rs:686-688). The broker also logs with `eprintln!` (crates/frt-broker/src/store_host.rs:169).

### F-005 · Low · The log can name an older error of the session

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-store` / -
- **Location:** `crates/frt-store/src/app.rs:306`

**Issue.** `write_log` prefers `last_original_error` of the session. This commit uses sessions again for later queries, and fdb at this revision never clears that error. If a cancelled stream ends without an error, `next_batch` makes its own `Cancelled`. The log then shows, for example, a division by zero of an earlier query instead of the time limit.

**Evidence.** crates/frt-store/src/reader.rs:529-531 (`put_back`) → 587-593 (own `Cancelled`) → 523 → crates/frt-store/src/app.rs:305-311. fdb `39a6bf6` src/rights/errors.rs:349 sets the error and never clears it. The test only counts the lines (crates/frt-store/src/query_tests.rs:295).

**Fix.** Always log the current error, and add the original one only if it belongs to it.

**Test.** Let a query fail, then let another one exceed its time in the same session. The second line must name the time limit.

**At HEAD.** Fixed in `6bda8c4` ("FDB2 B: use recovery, writable space and checkpoint outcomes from fdb"). The log has the current error first (crates/frt-store/src/app.rs:671-684), and fdb clears the old one.

### F-006 · Low · After a failed removal, old handles can work with the rights of a new app

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `security` / `sub:frt-store` / -
- **Location:** `crates/frt-store/src/store.rs:132`

**Issue.** This commit adds the flag `removed`, so that old `App` handles stop working. `Store::remove` sets it only if `own.remove` succeeds completely.
1. `own.remove` drops the user in fdb. Then deleting the row in `frt_apps` fails, for example because the database is full.
2. `remove` returns the error. The flag is not set, and the old `Shared` stays in `apps`.
3. Somebody installs an app with the same number. `own.install` first finishes the old removal, and `open_app` takes the old `Shared` again.

Old `App` handles now open sessions with the rights of the new app. The new app also gets the old limits for time and memory.

**Evidence.** crates/frt-store/src/own.rs:295-302 (user dropped, then `delete_app` fails) → crates/frt-store/src/store.rs:132-135 skipped → own.rs:360 and 318-323 → store.rs:112 → crates/frt-store/src/app.rs:238-246.

**Fix.** Set the flag and remove the entry from `apps` before or whatever `own.remove` returns.

**Test.** Let the removal fail at `Moment::RightsChanged`. Install the same number with other rights. The old handle must get `Revoked`.

**At HEAD.** Still present (crates/frt-store/src/store.rs:317-322, 283-288).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-003 (Queued rows still reach an app after it has lost its rights); F-006 (After a failed removal, old handles can work with the rights of a new app)
- `sub:frt-store`: F-004 (A panic in the log of the host ends a query thread for good)

Nothing to do at HEAD: F-001, F-002, F-005

## 6. High-leverage tests to add

- Mix start, `allow`, `next_batch`, drop, `change_grant`, `remove` and closing at random. Compare each delivered row with the rights at that moment, and open the same directory again at the end.
- Let fdb panic while a stream is open. The planted panic (crates/frt-store/src/query_tests.rs:574) comes before the query runs, so no test unwinds through a session and its stream.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- Whether one app can take the query memory from all others. Four queries with 64 MiB each are as much as the default `memory_limit_bytes` of 256 MiB. Most operators of fdb use the disk instead, and I did not follow how much a paused join keeps.
