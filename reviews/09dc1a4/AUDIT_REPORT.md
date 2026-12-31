# Audit of `09dc1a4` · store implement phase B of step S1

Commit of 2026-12-25, range `09dc1a4^..09dc1a4`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 5 Medium, 1 Low

The fair queue of the query threads, the time limits and the pausing of slow receivers follow the plan. No lost wakeup was found on the normal paths.

Rights are the weak place. Batches that are already queued are still handed out after the rights are gone (F-002), which is open today for `QueryRows`. A log of the host that panics can end all query threads (F-004), also still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Closing the store at a bad moment keeps the database open forever | `crates/frt-store/src/reader.rs:262` |
| F-002 | Medium | Queued rows are handed out after the rights are gone | `crates/frt-store/src/reader.rs:672` |
| F-003 | Medium | An app can get `Revoked` although it has lost nothing | `crates/frt-store/src/reader.rs:539` |
| F-004 | Medium | A panic in the log of the host ends a query thread for good | `crates/frt-store/src/reader.rs:452` |
| F-005 | Medium | A failed removal lets old handles work with the rights of a new app | `crates/frt-store/src/store.rs:130` |
| F-006 | Low | The log can name the wrong error | `crates/frt-store/src/app.rs:305` |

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
| R-01 | `query(number, parameters)` returns batches + version; number and types of parameters checked before fdb | `sub:frt-store` | Met | — | app.rs:90-125, 188-200; version own.rs:179-192 (fdb takes `read_ts` from `published_commit_ts`) |
| R-02 | Fixed thread pool; 4 running + 28 waiting per app, then Busy; threads take turns between apps | `sub:frt-store` | Met | F-004 | reader.rs:24-26, 128-146, 291-293; I found no lost wakeup or slot leak in normal paths |
| R-03 | Receiver allows bytes; without that the query pauses and frees its thread; at most 30 s open, pauses included | `sub:frt-store` | Met | — | reader.rs:89-91, 368-378, 402-417 |
| R-04 | One deadline thread, no wakeups when idle; time limit counts computing, not pausing | `sub:frt-store` | Met | — | limits.rs:32-60; reader.rs:438-448 |
| R-05 | Rights change before first delivered batch -> silent restart; afterwards Revoked if a needed right is lost, else Busy; always one batch ahead | `sub:frt-store` | Partial | F-002, F-003 | reader.rs:535-573, 600-626, 639-651 |
| R-06 | A panic in fdb ends only this query and the session is thrown away | `sub:frt-store` | Partial | F-004 | reader.rs:441-458; a second panic in the log kills the thread |
| R-07 | A cancelled stream is never treated as complete (token checked after every batch) | `sub:frt-store` | Met | — | reader.rs:587-593, both batches in `begin` are checked too |
| R-08 | Exit check: a test exceeding every limit; time limit within 50 ms; other app served meanwhile; no hidden values in buffers | `sub:frt-store` | Partial | — | Large sort exceeds the time limit (test ignored, query_tests.rs:300, disclosed). The exit check also names "rows", but there is no such limit or test, and the results do not say so |

## 4. Canonical findings

### F-001 · Medium · Closing the store at a bad moment keeps the database open forever

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-store` / —
- **Location:** `crates/frt-store/src/reader.rs:262`

**Issue.** `drop(rows); drop(store);` with a paused or ready query can leak the whole database. Dropping `QueryRows` marks the query abandoned and leaves its removal to a worker. If `close()` sets `closing` before a worker takes it, `close()` only sets `Over` and never removes it. The cycle Reader → queries → Call → Inner → Reader/Own stays. fdb keeps its directory lock, so opening the same path in this process fails for ever.

**Evidence.** reader.rs:723-733 (Paused → Ready, not removed) → 251 → workers leave at 347 → 265-273, no `remove`; fdb db/mod.rs:1237 `acquire_directory_lock`.

All places: crates/frt-store/src/reader.rs:262-276

**Fix.** In `close()`, remove abandoned queries.

**Test.** Pause a query, drop rows and store at once, reopen; repeat 100 times.

**At HEAD.** Fixed (bd356ad, reader.rs:415-421)

**Checked.** The cycle Reader → queries → Call → Inner → Reader is in the code, and `bd356ad` later corrected it with a comment that describes the same cycle. Lowered from High: it only has an effect if a query was dropped immediately before, and if the same process opens the database again. When the process ends, everything is released.

### F-002 · Medium · Queued rows are handed out after the rights are gone

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-store` / R-05
- **Location:** `crates/frt-store/src/reader.rs:672`

**Issue.** Batches in `unread` are handed out after the rights are gone. With `u64::MAX` allowed and a slow receiver, about 1 MiB plus one batch is queued. After `change_grant` or `remove` has returned, `next_batch()` still returns those rows, even if none was delivered before. The plan wants a restart before the first delivery and an end after it. The comment at 597-599 says that no batch is handed out if the rights have changed since. The test (query_tests.rs:527-560) always takes the first batch before the change and allows only one.

**Evidence.** Work() 401-407 queues → own.rs `change_rights` → 674 pops without any check.

All places: crates/frt-store/src/reader.rs:672-688

**Fix.** Keep the version of the rights with each batch and drop queued ones once it differs.

**Test.** Queue 1 MiB unread, `remove(app)`, expect no rows, only `Revoked`.

**At HEAD.** Still present for `QueryRows` (reader.rs:1015-1030); streams to a `Sink` carry their rights

### F-003 · Medium · An app can get `Revoked` although it has lost nothing

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-store` / R-05
- **Location:** `crates/frt-store/src/reader.rs:539`

**Issue.** An app can get `Revoked` although it has lost nothing. Phase A kept one guard over the last two attempts and prepared under the lock. Now the guard ends between attempts 3 and 4, and preparing is outside the lock.
- Attempt 3 finds an old statement and forgets it. The guard ends.
- The waiting `change_grant` of another app runs.
- F-001 second query of the same number stores a statement prepared before that change.
- Attempt 4 finds it, gets `RightsChanged`, and returns `Revoked`.

**Evidence.** reader.rs:540 (block scope) → 548-549 → app.rs:268-273 → reader.rs:551 → 512-516 → answer.rs:69-72. This breaks the phase A exit check (rights_tests, 1,000 changes) with low probability.

All places: crates/frt-store/src/reader.rs:539-552; app.rs:262-275

**Fix.** In the last attempt always prepare anew under the guard.

**Test.** A hook between attempts that changes rights and stores an outdated statement.

**At HEAD.** Fixed (6cc6b18, `prepare_again`, reader.rs:835-837)

### F-004 · Medium · A panic in the log of the host ends a query thread for good

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `concurrency` / `sub:frt-store` / R-06
- **Location:** `crates/frt-store/src/reader.rs:452`

**Issue.** The log of the host is called outside `catch_unwind`. If it panics, the worker thread dies, `running` is never reduced, and the receiver waits for ever. The default log is `eprintln!`, which panics when stderr is a closed pipe. Each failing query (an app can divide by zero at will) then costs one thread, and after 8 the store answers nobody.

**Evidence.** Run() 523 `write_log` panics → caught at 441 → 455 `write_text` panics again → thread ends before 389-420 → `next_batch` 696 waits.

All places: crates/frt-store/src/reader.rs:452-457

**Fix.** Catch panics inside `write_text`.

**Test.** A log that panics; 9 failing queries, then a good one must be answered.

**At HEAD.** Still present (reader.rs:741, app.rs:686-688)

### F-005 · Medium · A failed removal lets old handles work with the rights of a new app

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:frt-store` / R-06
- **Location:** `crates/frt-store/src/store.rs:130`

**Issue.** `shared.remove()` comes after `self.own.remove(app)?`. If the user is dropped but deleting the row fails, the flag is never set and the entry stays. Installing the same number then finishes the removal and reuses this `Shared`. Old `App` handles work with the new app's rights, and the new app gets the old `query_ms` and memory limit.

**Evidence.** store.rs:132 Err → 133-135 skipped → own.rs `install` → `current` → store.rs:112 → app.rs:239 `is_removed` false.

All places: crates/frt-store/src/store.rs:130-137

**Fix.** Set the flag and drop the entry as soon as the removal is announced.

**Test.** As F-001 of 4394efc, plus a query through the old handle.

**At HEAD.** Still present (store.rs:317-322, 284-287)

### F-006 · Low · The log can name the wrong error

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-store` / —
- **Location:** `crates/frt-store/src/app.rs:305`

**Issue.** The log can name the wrong error. Sessions are reused, and fdb at this revision never clears `last_original_error`. If a cancelled stream ends without an error, `next_batch` makes its own `Cancelled`, but the log shows, for example, an earlier "division by zero" of that session.

**Evidence.** reader.rs:529-531 → 589-590 → 523 → app.rs:306.

All places: crates/frt-store/src/app.rs:305-311

**Fix.** Log the current error too, and use the original only if it belongs to it.

**Test.** A failing query, then a timeout on the same session; check the log.

**At HEAD.** Fixed (app.rs:675-684 logs both)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-store`: F-001 (Closing the store at a bad moment keeps the database open forever); F-006 (The log can name the wrong error)
- `dom:security`: F-002 (Queued rows are handed out after the rights are gone); F-005 (A failed removal lets old handles work with the rights of a new app)
- `dom:concurrency-perf`: F-003 (An app can get `Revoked` although it has lost nothing); F-004 (A panic in the log of the host ends a query thread for good)

## 6. High-leverage tests to add

1. Random interleaving of start, `allow`, `next_batch`, drop, `change_grant`, `remove` and closing the store. Then reopen the same path, and compare delivered rows with the rights at the time of delivery.
2. A panic inside fdb while a stream is open (inside `poll`), not only before it. The planted panic (query_tests.rs:574) never unwinds through the session.
3. Panicking log and slow log with all threads busy.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - 4 open queries x 64 MiB equals the default `memory_limit_bytes` of 256 MiB. One app might leave others only `Busy` for up to 30 s with paused hash joins. The test only uses sorts, which spill. I did not trace how much a paused join keeps.
- Time spent waiting in `keep_rights` counts as computing (reader.rs:438-459), so a query may get `Timeout` while another app holds the guard. Frequency not measured.
