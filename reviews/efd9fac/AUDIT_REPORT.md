# Audit of `efd9fac` · store phase B: remember and signal the first reason to reopen

Commit of 2026-12-26, range `efd9fac^..efd9fac`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The store remembers the first reason why it must be opened again, and tells the host exactly once. No mistake was found in the code or in its tests.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-sync` | `crates/frt-store/src/errors.rs` (4)<br>`crates/frt-store/src/housekeeping.rs` (6)<br>`crates/frt-store/src/own.rs` (140)<br>`crates/frt-store/src/store.rs` (23)<br>`crates/frt-store/src/write_tests.rs` (193)<br>`crates/frt-store/src/writer.rs` (56)<br>`crates/frt-sync/src/errors.rs` (34) | R-01, R-02, R-03, R-04, R-05 |
| `sub:docs` (low risk) | `plans/improvements_for_fdb1_plan.md` (6)<br>`plans/improvements_for_fdb1_results.md` (45)<br>`specs/improvements_for_fdb1.md` (16) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb1_plan.md, section "3. B — Decide once when to reopen", as of efd9fac^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Give [Own] a permanent flag for this open database. A single helper records the transition and signals it once. Separate this from the transient `doubtful` guard around `write_with`. A successful save must never clear another thread's request. A normal save in progress must never trigger a restart. | `sub:frt-store+frt-sync` | Met | — | crates/frt-store/src/own.rs:856-862 (first cause wins), 1012-1015 (separate guard); crates/frt-store/src/writer.rs:262-275 |
| R-02 | Expose that decision via `Store::needs_reopening()` and an optional callback in [Settings]. The callback only signals. Never join threads, drop the store or call back into store methods under a lock. Observe CDC degradation even where `written` or `committed` converts the result to success. | `sub:frt-store+frt-sync` | Met | — | store.rs:52, 246; crates/frt-store/src/writer.rs:120-124 (signal after the queue is released); own.rs `check_cdc`, also at opening (278) |
| R-03 | Test two simultaneous causes, a normal save in progress, panic before and during saving, and a successful save racing another failure. Assert one notification and a flag that stays set until a fresh open. A degraded commit must remain visible after reopen.  | `sub:frt-store+frt-sync` | Met | — | write_tests.rs: `two_failures_wake_an_idle_writer_once`, `a_save_in_progress_neither_requests_nor_clears_a_reopen`, `a_degraded_commit_keeps_its_version_and_survives_reopen`, `a_panic_ends_only_one_batch_unless_it_was_being_saved` |
| R-04 | Exit check: every phase leaves all checks passing | `sub:frt-store+frt-sync` | Unverified | — | - |
| R-05 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show efd9fac^:plans/improvements_for_fdb1_plan.md`) | `sub:frt-store+frt-sync` | Met | — | The remaining paths are listed for phase C |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. `needs_reopening()` as the first one to notice a degraded change log while the writer is idle: exactly one signal.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - The recorded test results.
