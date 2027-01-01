# Audit of `41d12c0` · store phase C: stop further mutations after a fatal write error

Commit of 2026-12-26, range `41d12c0^..41d12c0`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 1 Low

This commit makes every path of the store that writes check the stop flag first and report a fatal result of fdb. Typed errors are handled correctly in saves, previews, host statements, creating a space and housekeeping. One case is missing: a panic inside fdb while a space is created or during maintenance does not stop the store (F-001). The tests only simulate the error pair of a user session, so the line that reads the real one is never tested (F-002). Both are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A panic while creating a space or in maintenance never requests reopening | `crates/frt-store/src/own.rs:902` |
| F-002 | Low | No test reads the original error of a real user session | `crates/frt-store/src/own.rs:419` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-sync` | `crates/frt-store/src/app.rs` (5)<br>`crates/frt-store/src/housekeeping.rs` (5)<br>`crates/frt-store/src/lib.rs` (2)<br>`crates/frt-store/src/own.rs` (186)<br>`crates/frt-store/src/reopen_tests.rs` (437)<br>`crates/frt-store/src/store.rs` (16)<br>`crates/frt-store/src/write_tests.rs` (25)<br>`crates/frt-store/src/writer.rs` (13)<br>`crates/frt-sync/src/tx_fdb.rs` (3) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `plans/improvements_for_fdb1_plan.md` (8)<br>`plans/improvements_for_fdb1_results.md` (46)<br>`specs/improvements_for_fdb1.md` (10) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb1_plan.md, section "4. C — Cover every write path", as of 41d12c0^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Check before admitting each mutation and record the result before converting it to text, retrying or returning. A call already inside fdb may finish. Allow required rollback and cleanup. No later mutation may start after the stop is observed. | `sub:frt-store+frt-sync` | Partial | F-001 | Checks before writes: crates/frt-store/src/own.rs:399-434, 902-927, 1035-1063, 1144-1157; crates/frt-store/src/writer.rs:197-211, 291-293, 455-462; crates/frt-store/src/housekeeping.rs:362, 509, 529. A panic outside a batch is not recorded as a result |
| R-02 | Extend the [write hooks] with test-only injection at the other boundaries. Inject recovery and unknown outcomes where possible, including a failure outside the writer while jobs are queued. Count subsequent write attempts. Verify no new writes, a usable read, and one notification. Repeat with ordinary I/O and the other nonfatal cases and verify a later write succeeds. Reopen on the same files and  | `sub:frt-store+frt-sync` | Met | F-002 | crates/frt-store/src/reopen_tests.rs:84, 107, 151, 190, 229, 287, 350, 396. Replay for both unknown outcomes: crates/frt-store/src/write_tests.rs:1389-1411. The pair of a user session is simulated |
| R-03 | Exit check: every phase leaves all checks passing | `sub:frt-store+frt-sync` | Partial | — | plans/improvements_for_fdb1_results.md records one failure of `a_hostile_app_does_not_stop_another_one` in the parallel run (limit 800 ms). Alone it took 510 ms |
| R-04 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 41d12c0^:plans/improvements_for_fdb1_plan.md`) | `sub:frt-store+frt-sync` | Met | — | The results agree with the code and the eight tests, and they say that the `Withheld` pair is simulated. The table in specs/improvements_for_fdb1.md names a panic only for the save |

## 4. Canonical findings

### F-001 · Medium · A panic while creating a space or in maintenance never requests reopening

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-store+frt-sync` / R-01
- **Location:** `crates/frt-store/src/own.rs:902`

**Issue.** The plan stops all writes after a panic during a save, and this phase has to cover every write path. Only `OwnTx::save` sets the `doubtful` guard, and only the handler for batches turns it into a request to reopen. This happens if fdb panics during the commit of `create_space`:
1. The writer catches the panic and drops it.
2. The caller gets `Unknown`. Its documentation says that the database must be opened again before anything else.
3. `needs_reopening()` stays false, `on_reopen` is never called, and the writer goes on with the next batch.

Maintenance has the same gap. A panic there only becomes a text in `last_error`, or the index is tried again later. The trigger is a mistake inside fdb, so this is rare.

**Evidence.** `Store::create_space` (crates/frt-store/src/store.rs:245) → `Own::create_space` (crates/frt-store/src/own.rs:902-913) → the commit in fdb can resume a panic (fdb `312142a`, src/db/txn.rs:1256) → `observe_write` is skipped → crates/frt-store/src/writer.rs:144 `let _ = catch_unwind(job)` → the loop at writer.rs:132 goes on. The same gap is in `maintain` (own.rs:1035), `written` (own.rs:1052) and crates/frt-store/src/housekeeping.rs:344. Only own.rs:1154 sets the guard, and only writer.rs:264 handles it.

**Fix.** Put a guard around the calls in `create_space`, `maintain` and `written` that calls `request_reopen` while the thread unwinds.

**Test.** Let the write hook panic at `Point::Commit` during `create_space`, and the mutation hook at `Mutation::DropIndex`. Expect one signal, a set `reopen_reason()` and no later write.

**At HEAD.** Still present (crates/frt-store/src/own.rs:1153, 1441 and 1461 have no guard, and crates/frt-store/src/sync.rs:1061 only asks `is_doubtful`).

### F-002 · Low · No test reads the original error of a real user session

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-store+frt-sync` / R-02
- **Location:** `crates/frt-store/src/own.rs:419`

**Issue.** In a user session, fdb hides `RecoveryRequired` behind `Withheld` and keeps the original. `Own::trying` must read `session.last_original_error()` to notice that the store has to stop. In tests, the injection at own.rs:409-418 returns before that line and passes an original of its own. If somebody replaces the closure by `|| None`, every test still passes. The store would then go on writing after a fatal error in a preview. The code itself is correct.

**Evidence.** own.rs:409-418 (test branch with a simulated pair) → own.rs:419 (real lookup) → own.rs:428-434 uses the original only for `Withheld`. No test in `crates/frt-store` produces a real `Withheld` from `RecoveryRequired`.

**Fix.** Inject the failure inside fdb, or let the test hook run after the real call, so that line 419 is part of the test.

**Test.** Bring a table into the state that needs recovery and try a statement of an app on it. Expect `Closed` and one request to reopen.

**At HEAD.** Still present (crates/frt-store/src/own.rs:680-690).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-store`: F-001 (A panic while creating a space or in maintenance never requests reopening)
- `dom:testing`: F-002 (No test reads the original error of a real user session)

## 6. High-leverage tests to add

- Random order of host changes, batches, previews and housekeeping with one fatal error. Check that nothing is written after the stop, that there is one signal, and that the state is consistent after reopening.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- I did not go through every way in which a panic can leave the commit of fdb. A later batch may also panic and then stop the store, which would limit (F-001).
- I ran no tests. I cannot say why the timing test with the limit of 800 ms failed in the parallel run.
