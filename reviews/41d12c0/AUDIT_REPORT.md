# Audit of `41d12c0` · store phase C: stop further mutations after a fatal write error

Commit of 2026-12-26, range `41d12c0^..41d12c0`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium

After a fatal write error, all paths that save something refuse further work.

A panic while a space is created or during maintenance is not treated as such an error, so the store goes on with an uncertain state (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A panic while creating a space or in maintenance never requests reopening | `crates/frt-store/src/own.rs:902` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-sync` | `crates/frt-store/src/app.rs` (5)<br>`crates/frt-store/src/housekeeping.rs` (5)<br>`crates/frt-store/src/lib.rs` (2)<br>`crates/frt-store/src/own.rs` (186)<br>`crates/frt-store/src/reopen_tests.rs` (437)<br>`crates/frt-store/src/store.rs` (16)<br>`crates/frt-store/src/write_tests.rs` (25)<br>`crates/frt-store/src/writer.rs` (13)<br>`crates/frt-sync/src/tx_fdb.rs` (3) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `plans/improvements_for_fdb1_plan.md` (8)<br>`plans/improvements_for_fdb1_results.md` (46)<br>`specs/improvements_for_fdb1.md` (10) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb1_plan.md, section "4. C — Cover every write path", as of 41d12c0^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Check before admitting each mutation and record the result before converting it to text, retrying or returning. A call already inside fdb may finish. Allow required rollback and cleanup. No later mutation may start after the stop is observed. | `sub:frt-store+frt-sync` | Partial | F-001 | Checks: crates/frt-store/src/writer.rs:132, 174, 205, 245, 291, 457; crates/frt-store/src/own.rs:399-435, 917-927, 1035-1062; crates/frt-store/src/housekeeping.rs:362, 509, 529; crates/frt-store/src/app.rs:620. Missing for panics outside batch saves |
| R-02 | Extend the [write hooks] with test-only injection at the other boundaries. Inject recovery and unknown outcomes where possible, including a failure outside the writer while jobs are queued. Count subsequent write attempts. Verify no new writes, a usable read, and one notification. Repeat with ordinary I/O and the other nonfatal cases and verify a later write succeeds. Reopen on the same files and  | `sub:frt-store+frt-sync` | Met | F-001 | crates/frt-store/src/reopen_tests.rs:83-437; replay in write_tests.rs. No case with a panic |
| R-03 | Exit check: every phase leaves all checks passing | `sub:frt-store+frt-sync` | Unverified | — | plans/improvements_for_fdb1_results.md |
| R-04 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 41d12c0^:plans/improvements_for_fdb1_plan.md`) | `sub:frt-store+frt-sync` | Partial | F-001 | "Done" for every write path, without mentioning panics |

## 4. Canonical findings

### F-001 · Medium · A panic while creating a space or in maintenance never requests reopening

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-store+frt-sync` / R-01, R-02
- **Location:** `crates/frt-store/src/own.rs:902`

**Issue.** The plan says that a panic during the actual save must stop writes until the store is reopened, and phase C must cover every write path. Only `OwnTx::save` sets the `doubtful` guard (crates/frt-store/src/own.rs:1154), and only the handler for batches turns it into a request (crates/frt-store/src/writer.rs:271). If fdb panics during the commit of `create_space`, the writer swallows the panic. The host gets `Unknown`, whose documentation says to reopen before anything else. But `needs_reopening()` stays false, `on_reopen` is never called, and the writer goes on saving batches.

**Evidence.** Store::create_space (store.rs:245) → Writer::run → own.create_space (crates/frt-store/src/own.rs:902) → commit panics; fdb resumes such panics (fdb src/db/txn.rs:1256 at 312142a) → `observe_write` is skipped → crates/frt-store/src/writer.rs:144 `let _ = catch_unwind(job)` → the loop at 132 continues → the caller sees a closed channel → `Unknown`. For index drops on the writer, the panic becomes `None` (crates/frt-store/src/housekeeping.rs:454-459): it is retried later, and `last_error` stays empty. A panic in housekeeping itself only becomes text in `last_error` (344).

All places: crates/frt-store/src/own.rs:902-913 (also `maintain` 1035, `written` 1052), crates/frt-store/src/writer.rs:144

**Fix.** Put the guard around the calls in `create_space`, `written` and `maintain`, for example a drop guard that calls `request_reopen` while unwinding.

**Test.** Let the write hook panic at `Point::Commit` and `Point::Committed` during `create_space`, and the mutation hook panic at `Role`, `DropIndex` and `Checkpoint`. Expect one signal and no later write.

**At HEAD.** Still present for creating a space (crates/frt-store/src/own.rs:1153-1169 has no guard; sync.rs:1060-1065 only asks `is_doubtful`), and for `maintain` and `written` (crates/frt-store/src/own.rs:1441, 1461). Exchange writes are covered now (crates/frt-store/src/own.rs:1401-1415).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-store+frt-sync`: F-001 (A panic while creating a space or in maintenance never requests reopening)

## 6. High-leverage tests to add

1. Panics at every `Mutation` and at `Point::Commit`/`Committed` outside batches (see F-001).
2. A real `RecoveryRequired` from fdb in a user session, so that `last_original_error()` itself is tested. Today the hook simulates the pair (crates/frt-store/src/own.rs:408-418).
3. Random interleaving of host changes, batches, previews and housekeeping with one fatal error: no write after the stop, one signal, and a consistent state after reopening.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Whether a real panic in fdb's commit leaves the outcome unknown in practice. fdb resumes panics after publishing and after a durable cancellation; I did not go through every case.
- F-001 batch that begins with an SQL statement on a table that already needs recovery gets `Internal` (the read returns `Withheld`) and does not signal by itself. The plan allows this for reads. Housekeeping should notice it at the next checkpoint or vacuum, but I did not confirm the timing.
- The recorded test results.
