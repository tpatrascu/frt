# Audit of `6bda8c4` · FDB2 B: use recovery, writable space and checkpoint outcomes from fdb

Commit of 2026-12-27, range `6bda8c4^..6bda8c4`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The store asks fdb whether a recovery is needed, and no longer guesses. A live query can change what the log names as the original error of another query (F-001). Only the log is affected.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | A live query can change another query's logged original error | `crates/frt-store/src/app.rs:537` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store` | `crates/frt-store/src/app.rs` (31)<br>`crates/frt-store/src/own.rs` (29)<br>`crates/frt-store/src/reader.rs` (18)<br>`crates/frt-store/src/reopen_tests.rs` (3)<br>`crates/frt-store/src/rights_tests.rs` (19)<br>`crates/frt-store/src/writer.rs` (45)<br>`crates/frt-store/tests/failed_sync.rs` (5) | R-01, R-02, R-03, R-04, R-05 |
| `sub:docs` (low risk) | `plans/improvements_for_fdb2_results.md` (18) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb2_plan.md, section "3. B — Use the database's own decisions (FI-29, FI-30, FI-32, FI-40)", as of HEAD.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | In [Own::maintain] keep observing the immediate error. On `Io`, ask `db.needs_recovery()` and request reopening if set. Remove the probe checkpoint. Preserve the first reason, one notification, the stop on further mutations and the success of commits with degraded CDC. Ordinary I/O alone must allow a later write. | `sub:frt-store` | Met | — | crates/frt-store/src/own.rs:1146 (no probe checkpoint), reopen_tests.rs (log unchanged after an I/O error) |
| R-02 | In `Own::size` keep the calculation of used bytes net of free pages. Return `size.writable_bytes` as the optional admission ceiling. Delete `FDB_RESERVE_PAGES` and the reserve formula. In `Own::checkpoint` return `checkpoint_with_outcome()?.wal_truncated` through the existing maintenance guard. Keep WAL counters needed for sched | `sub:frt-store` | Met | — | crates/frt-store/src/own.rs:966, 1174. `writable_bytes` is the ceiling, as the old formula was |
| R-03 | In [reader.rs] remove only the manual post-poll token check. Keep token installation, deadlines, cancellation on close, session cleanup and the second batch until H. In [app.rs] and `own.rs` read `last_original_error()` for the failing session call before another call or rollback clears it. Drop the stale-error caveat. Keep orig | `sub:frt-store` | Partial | F-001 | The token check is safely gone: fdb's stream returns `Cancelled` itself. Originals are kept before a rollback (crates/frt-store/src/app.rs:586, 753, 761) |
| R-04 | Exit check: Run `reopen_tests`, `housekeeping_tests`, cancellation stress and a pooled-session sequence with a withheld error followed by success and a different failure. Verify no earlier cause is reported. In [failed_sync.rs] cover all 27 fatal injections (18 log, 5 data, 4 directory) and both recoverable `wal.checkpoint` failures. Check one signal without a subsequent write for fatal failures, no speculative checkpoint on I/O and correct replay after reopen. | `sub:frt-store` | Met | — | crates/frt-store/tests/failed_sync.rs:427-440, 445-462 (18+5+4 fatal, 2 recoverable), rights_tests.rs. Runs not repeated |
| R-05 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 6bda8c4^:plans/improvements_for_fdb2_plan.md`) | `sub:frt-store` | Met | — | — |

## 4. Canonical findings

### F-001 · Low · A live query can change another query's logged original error

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `concurrency` / `sub:frt-store` / R-03
- **Location:** `crates/frt-store/src/app.rs:537`

**Issue.** `follow_view` opens a reader in a pooled session, and the session goes back to the pool. In fdb the reader keeps sharing the session's slot for the last original error, and clears or sets it at each read. If a one-off query fails in that session while the follower reads the view, the log can lose the real cause, or name the view's error as "Original error". This commit removed the caveat. Only the host log is affected.

**Evidence.** crates/frt-store/src/source.rs:135 → fdb aaaf375 src/sql/mod.rs `errors()` (`Arc::clone(&self.last_original_error)`) → view_reader.rs:69, 176 clears it on the follower thread → crates/frt-store/src/reader.rs:625 → crates/frt-store/src/app.rs:537

All places: crates/frt-store/src/app.rs:537-546 (with crates/frt-store/src/source.rs:135, 198)

**Fix.** Open live readers in a session that is not pooled, or give each reader its own slot in fdb.

**Test.** Poll a live reader between a query's failure and its log line.

**At HEAD.** Still present (crates/frt-store/src/app.rs:671-680, crates/frt-store/src/source.rs:361; fdb 6b7bcbc is unchanged here)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (A live query can change another query's logged original error)

## 6. High-leverage tests to add

1. The test above.
2. `maintain` with an ordinary `Io` while `needs_recovery()` is true for another reason: one signal, first reason kept.
3. A failing rollback after a withheld error: the log names the right cause.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The reported test runs.
