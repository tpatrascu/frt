# Audit of `0c21eca` · FDB2 G: drop indexes and begin new logs while queries are open

Commit of 2026-12-27, range `0c21eca^..0c21eca`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

Indexes can be dropped and logs begun again while queries are open, and the tests hold a reader open during each check.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-sync` | `crates/frt-store/src/housekeeping.rs` (39)<br>`crates/frt-store/src/housekeeping_tests.rs` (123)<br>`crates/frt-store/src/own.rs` (6)<br>`crates/frt-store/src/query_tests.rs` (14)<br>`crates/frt-store/src/reopen_tests.rs` (21)<br>`crates/frt-store/tests/hostile.rs` (165)<br>`crates/frt-sync/src/join.rs` (242)<br>`crates/frt-sync/src/tx_tests.rs` (3) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:deps` (low risk) | `Cargo.lock` (4) | claims and pins |
| `sub:docs` (low risk) | `plans/improvements_for_fdb2_results.md` (48)<br>`specs/frt_store.md` (4) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb2_plan.md, section "8. G — Reclaim the WAL and drop objects during reads (FI-27)", as of 0c21eca^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | In [housekeeping.rs] make `Sleep::is_over` a deadline check for `notes.log_at` and `notes.drop_at`. Remove the query check from the writer-serialized second checkpoint too. Keep `state.queries` and `state.gap` for vacuum, wakeups on writes, retry delays, idle sleep and the reopen guard. If `wal_truncated` is false, allow a later | `sub:frt-store+frt-sync` | Met | — | housekeeping.rs:70, 398, 413, 511 |
| R-02 | Update three [housekeeping tests]. Park the reader after its first batch, wait with a deadline for the actual outcome, then resume and compare the complete original snapshot including the first batch. Keep the reader open through each assertion. Avoid fixed sleeps and helpers that wait for vacuum. \| Existing test \| Evidence whil | `sub:frt-store+frt-sync` | Met | — | housekeeping_tests.rs:284, 624, 666 (reader stays paused during each assertion, whole snapshot compared) |
| R-03 | In [hostile.rs] overlap readers so at least one is always open. Drive several WAL thresholds, observe repeated truncations and an unused index disappearing, and check writer progress. After readers drain verify cleanup, idle sleep and reopen. Include an active writer that legitimately delays truncation and verify progress after  | `sub:frt-store+frt-sync` | Met | — | tests/hostile.rs:654 |
| R-04 | In [join.rs] call `drop_subscription(&sub_name, OnDrop::Drop)` in both `cleanup_partial_join` and the successful import path. Preserve the returned slot name and generation for donor cleanup and the guard for an already installed space. Delete `drop_subscription_with_retry`, its text match and sleeps. If a writer on that tempora | `sub:frt-store+frt-sync` | Met | — | join.rs `drop_join_subscription`. The retry function and its text match are gone |
| R-05 | Exit check: Repeat successful, interrupted and revoked joins with an unrelated reader and concurrent writes in another space. Check donor slots, subscriptions and temporary tables after cleanup and restart. Preserve installed data and catch-up convergence. Run the idle and fault-injection tests again. | `sub:frt-store+frt-sync` | Met | — | join.rs `a_join_that_crashed_is_cleaned_up_on_both_devices`, plus the test with a concurrent writer in space 99 and a held reader |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 0c21eca^:plans/improvements_for_fdb2_plan.md`) | `sub:frt-store+frt-sync` | Met | — | — |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. Crash after the space is installed but before the temporary subscription is dropped, then reopen and check for leftovers.
2. Drop an index while the last query closes at the same moment. Its pages must still become free.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** in the crash window of test 1, the next `join_from_donor` returns "already has space" before it cleans up. This order existed before the commit, so it is not a finding here.
