# Audit of `6cc6b18` · store implement phase C of step S1

Commit of 2026-12-25, range `6cc6b18^..6cc6b18`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 4 Medium, 2 Low

One thread saves the batches of all apps in turn, a repeated batch is recognised, and constraints and rights are checked before a row is written.

The time limit does not cover the longest part, the writing of the rows. One app can hold up all others for seconds (F-001). The project's own later measurement confirms it, and the writer at HEAD checks the time there too. Three Medium findings concern wrong answers under memory pressure, hidden columns and unknown commits.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | The time limit does not cover the writing of rows and the commit | `crates/frt-store/src/writer.rs:332` |
| F-002 | Medium | Memory used by other apps makes a valid batch fail as `TooLarge` | `crates/frt-store/src/writer.rs:269` |
| F-003 | Medium | An app near its limit learns the size of hidden columns and cannot make room | `crates/frt-store/src/writer.rs:337` |
| F-004 | Medium | An unknown commit outside of a batch does not stop the writer | `crates/frt-store/src/own.rs:569` |
| F-005 | Medium | The size check counts empty texts as nothing | `crates/frt-store/src/batch.rs:162` |
| F-006 | Low | Delete and insert of the same row gets around a missing right to update | `crates/frt-store/src/batch.rs:203` |
| F-007 | Low | The room check ignores the rows in the outbox | `crates/frt-store/src/writer.rs:351` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-store+glue+frt-sync` | `crates/frt-sim/Cargo.toml` (3)<br>`crates/frt-sim/src/apps.rs` (1219)<br>`crates/frt-sim/src/main.rs` (17)<br>`crates/frt-sim/src/reference.rs` (5)<br>`crates/frt-store/src/app.rs` (317)<br>`crates/frt-store/src/batch.rs` (382)<br>`crates/frt-store/src/crash_tests.rs` (5)<br>`crates/frt-store/src/grant.rs` (70)<br>`crates/frt-store/src/lib.rs` (7)<br>`crates/frt-store/src/limits.rs` (54)<br>`crates/frt-store/src/own.rs` (350)<br>`crates/frt-store/src/query_tests.rs` (4)<br>`crates/frt-store/src/reader.rs` (18)<br>`crates/frt-store/src/rights_tests.rs` (32)<br>`crates/frt-store/src/seen.rs` (143)<br>`crates/frt-store/src/store.rs` (84)<br>`crates/frt-store/src/test_store.rs` (13)<br>`crates/frt-store/src/write_tests.rs` (1250)<br>`crates/frt-store/src/writer.rs` (593)<br>`Cargo.toml` (1)<br>`crates/frt-sync/src/apply.rs` (45)<br>`crates/frt-sync/src/errors.rs` (18)<br>`crates/frt-sync/src/ordered.rs` (44)<br>`crates/frt-sync/src/tx_fdb.rs` (85) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11 |
| `sub:deps` (low risk) | `Cargo.lock` (3) | claims and pins |
| `sub:docs` (low risk) | `plans/store_s1_plan.md` (7)<br>`plans/store_s1_results.md` (49) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/store_s1_plan.md, sections 3, 4 and 7 "C", at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | frt-sync: `Member::local` split in compute and write; extra store rows in the same transaction; `write` returns the commit version | `sub:frt-sim+frt-store+glue+frt-sync` | Met | — | frt-sync/src/ordered.rs:99-148, tx_fdb.rs:594-624, errors.rs:186-198 |
| R-02 | `batch.rs` maps names to numbers, fills defaults; a column the app cannot read in set/add/expect is an error like an unknown column | `sub:frt-sim+frt-store+glue+frt-sync` | Met | — | batch.rs:256-258, 309-350; hidden and unknown columns give the same answer |
| R-03 | What the app cannot see does not exist; "taken" only if the app may insert the row at all (order of checks) | `sub:frt-sim+frt-store+glue+frt-sync` | Met | — | seen.rs:105-122; writer.rs:319-331, 450-470; fdb checks the policy before it probes keys (src/ingest/view.rs:386). Hidden sizes near 32 MB are disclosed as open (results:140) |
| R-04 | Role check in `own.rs`: readers and non-members change nothing | `sub:frt-sim+frt-store+glue+frt-sync` | Met | — | own.rs:631-640, writer.rs:309 |
| R-05 | `check_zset` with the difference limited to readable columns | `sub:frt-sim+frt-store+glue+frt-sync` | Met | — | app.rs:477-503 |
| R-06 | Queue: at most 32 waiting batches per app, round-robin between apps/sync/housekeeping; ten batches of one app never delay another by more than one | `sub:frt-sim+frt-store+glue+frt-sync` | Partial | F-001 | writer.rs:34, 72-83 take turns correctly. There is no housekeeping source (44-48), disclosed as open for E. A turn has no real time bound |
| R-07 | Answer table as specified (Committed after disk sync, Conflict only visible columns, Rejected reasons, Busy, Full, unknown result -> reopen and look up) | `sub:frt-sim+frt-store+glue+frt-sync` | Partial | F-002, F-004 | writer.rs:259-284. The store does not reopen itself after an unknown commit; apps get `Closed` (disclosed) |
| R-08 | Repeating: answer row in the same transaction, last 64 per session, last 32 sessions per app; refused batches not saved; exactly once after a crash | `sub:frt-sim+frt-store+glue+frt-sync` | Met | — | own.rs:130-157, 661-712; writer.rs:303-307. A batch resent after its session was evicted (32 newer ones) is applied again; app.rs:217-223 does not say so |
| R-09 | Used bytes: added minus removed rows (visible columns only) + encoded change; refusal at nine tenths; delete-only batches always allowed | `sub:frt-sim+frt-store+glue+frt-sync` | Partial | F-003, F-007 | writer.rs:336-344, 386-391 |
| R-10 | A batch may use the writer 0.5 s; one batch changes one space | `sub:frt-sim+frt-store+glue+frt-sync` | Partial | F-001, F-005 | One space: batch.rs:224. The 0.5 s end before the write |
| R-11 | Exit check: rows/outbox/hashes equal the reference; crash at every write/commit then resend; a test for each table row | `sub:frt-sim+frt-store+glue+frt-sync` | Met | F-002, F-003 | frt-sim/src/apps.rs, write_tests.rs:1020, 1062 |

## 4. Canonical findings

### F-001 · High · The time limit does not cover the writing of rows and the commit

- **Severity / Confidence / Category / Slice / Req:** High / high / `concurrency` / `sub:frt-sim+frt-store+glue+frt-sync` / R-10
- **Location:** `crates/frt-store/src/writer.rs:332`

**Issue.** The deadline is last checked before `tx.save`. Writing rows, outbox effect and commit has no time limit. An app sends 2,000 one-column updates on rows with 7.5 KB of text, which it need not see. That is about 30 MB before and after, under the 32 MB limit. The writer is held for seconds, turn after turn, and all other apps wait.

**Evidence.** Timer at writer.rs:254-255 → last check at 332 → own.rs:661-697 takes no token → tx_fdb.rs:594-611. The project's later results give 2.5 of 2.9 s in the write (HEAD plans/store_s1_results.md, "Long rows").

All places: writer.rs:332-346

**Fix.** Pass the token into `save`, write in portions, check between them and before the commit.

**Test.** 2,000 long hidden rows with a 0.5 s limit; another app's batch waits less than about 0.8 s.

**At HEAD.** Fixed (writer.rs:476)

**Checked.** `plans/store_s1_results.md` at HEAD, "Long rows", reports 2.5 of 2.9 s in the write. The check at HEAD is in `writer.rs:476`.

### F-002 · Medium · Memory used by other apps makes a valid batch fail as `TooLarge`

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-store+glue+frt-sync` / R-07
- **Location:** `crates/frt-store/src/writer.rs:269`

**Issue.** `MemoryLimitExceeded` always becomes `Rejected(TooLarge)`, also when other apps' queries hold the shared 256 MiB. App A runs four 64 MiB queries; app B's one-row batch is then refused as too large, an answer that says repeating is useless. Phase B fixed this for queries only (reader.rs:513, 636-641).

**Evidence.** app.rs:499 `check_zset` → fdb src/sql/settings.rs:612 (child of the shared budget) → src/exec/spill/memory.rs:723-737 returns the parent's error → writer.rs:263-269.

All places: writer.rs:269, answer.rs:60-63

**Fix.** Use the `is_shortage` test in the writer and answer `Busy`.

**Test.** Hold all but a few bytes with `hold_query_memory`, submit one row, expect `Busy`.

**At HEAD.** Fixed (answer.rs:70-75)

### F-003 · Medium · An app near its limit learns the size of hidden columns and cannot make room

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-sim+frt-store+glue+frt-sync` / R-09
- **Location:** `crates/frt-store/src/writer.rs:337`

**Issue.** Used bytes count complete rows, including hidden columns. An app near `app_bytes` deletes a visible row whose hidden `secret` is N bytes long, then finds by trial which insert still fits. That reveals N. It breaks the goal that nothing hidden can be learned.

**Evidence.** `RowChange` holds complete rows (seen.rs:105) → `row_bytes` over all columns (387) → `next` (338) → `Full` (341-343). The simulator's model copies the rule (frt-sim/src/apps.rs:670-684), so it cannot find this.

All places: writer.rs:337, 386-391

**Fix.** Count `rights.visible(...)` for the app's limit and complete rows only for `has_room`.

**Test.** Two stores that differ only in hidden length must give the same answers around the limit.

**At HEAD.** Fixed (writer.rs:570-572, 657-668)

### F-004 · Medium · An unknown commit outside of a batch does not stop the writer

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-sim+frt-store+glue+frt-sync` / R-07
- **Location:** `crates/frt-store/src/own.rs:569`

**Issue.** Only `OwnTx::save` records an unknown commit. If the commit in `create_space` ends as `Unknown`, `doubtful` stays false, so `needs_reopening()` says no and the queue goes on. That breaks the contract in frt-sync/src/errors.rs:19-21. After an unknown batch, `set_role`, `install` and `remove` still write, although results:134 says "nothing more is written".

**Evidence.** store.rs:182 → own.rs:570 → `FdbTx::write` returns `Unknown` → no store to `doubtful` → own.rs:596-602 is false → writer.rs:132 continues.

All places: own.rs:569-571, 522-541; writer.rs:132

**Fix.** Record `Unknown` in one place for every write, and refuse all host writes afterwards.

**Test.** A hook returns `Unknown` during `create_space`; expect `needs_reopening()`, and `set_role` refused.

**At HEAD.** Fixed (own.rs:1154, 1386-1392)

### F-005 · Medium · The size check counts empty texts as nothing

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `perf` / `sub:frt-sim+frt-store+glue+frt-sync` / R-10
- **Location:** `crates/frt-store/src/batch.rs:162`

**Issue.** The size check counts an empty text as 0 bytes and ignores names. One update with millions of `("title", "")` entries counts as 16 bytes and passes, though each entry takes at least 12 bytes encoded. Up to 32 such batches wait in memory. `translate` then clones and sorts each on the writer thread, with no look at the token.

**Evidence.** writer.rs:201 passes → 227 queued → 308 `translate` → batch.rs:316-325. The first time check is seen.rs:106, later.

All places: batch.rs:162-176, 309-331

**Fix.** Count a fixed size per entry plus the name, and refuse more entries than columns.

**Test.** One million empty entries get `TooLarge` before queueing.

**At HEAD.** Still present (batch.rs:286-307)

### F-006 · Low · Delete and insert of the same row gets around a missing right to update

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sim+frt-store+glue+frt-sync` / R-05
- **Location:** `crates/frt-store/src/batch.rs:203`

**Issue.** An app that sees all columns and has INSERT and DELETE but not UPDATE sends `[delete 1, insert 1 with a new title]`. Each step passes its right, but the batch gets `Denied`. With identical values it is saved.

**Evidence.** The effect is one old/new pair → fdb src/ingest/view.rs:386-387 requires UPDATE → writer.rs:264. The model has the same rule (apps.rs:465).

All places: batch.rs:203, 270-280; app.rs:477-503

**Fix.** Require UPDATE in `translate` for a replacement, with its own reason, or document it.

**Test.** That grant, with same and changed values.

**At HEAD.** Store code unchanged (batch.rs:331, writer.rs:608); newer fdb not checked

### F-007 · Low · The room check ignores the rows in the outbox

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-sim+frt-store+glue+frt-sync` / R-09
- **Location:** `crates/frt-store/src/writer.rs:351`

**Issue.** `has_room` assumes 2 x (new rows + change). Off the home, the outbox also stores old and new rows. An update with 16 MB before and after is estimated at 32 MB but writes about 96 MB, which eats into the tenth kept for other devices.

**Evidence.** writer.rs:342 → 354 → tx_fdb.rs:643-653 → frt-sync/src/change.rs:416 (`encode_effect` holds both rows).

All places: writer.rs:351-367

**Fix.** Add the encoded effect to the estimate.

**Test.** Long-row updates with a 256 MB limit; use stays under nine tenths.

**At HEAD.** Still present (writer.rs:579, 628-644)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:concurrency-perf`: F-001 (The time limit does not cover the writing of rows and the commit)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sim+frt-store+glue+frt-sync`: F-002 (Memory used by other apps makes a valid batch fail as `TooLarge`); F-004 (An unknown commit outside of a batch does not stop the writer); F-006 (Delete and insert of the same row gets around a missing right to update); F-007 (The room check ignores the rows in the outbox)
- `dom:security`: F-003 (An app near its limit learns the size of hidden columns and cannot make room)
- `dom:concurrency-perf`: F-005 (The size check counts empty texts as nothing)

## 6. High-leverage tests to add

1. Twin stores with different hidden values and lengths and a small `app_bytes`; all answers equal.
2. Random runs that inject `Unknown` at `Commit` and `Committed` for every writer (batch, space, role, grant), reopen and resend. The runs now inject only `Device`, never behind the commit (apps.rs:1123).
3. A hostile app with maximal long-row batches and memory-heavy queries, while a second app writes one row at a time: no refusal, bounded wait.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Run counts in the results (10,000 runs, 6,261 crash repeats, 30 planted mistakes): nothing was executed.
- F-004: whether retrying `create_space` in the same process fails until reopening. I expect a write conflict with the unresolved row but did not trace it.
- F-007: whether a refusal by fdb always reads as `Full`. `is_full()` (writer.rs:280, 369) measures after the rollback.
- F-005: how many entries are needed to exceed 0.5 s. A future channel limit may bound it.
