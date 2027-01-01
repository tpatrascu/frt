# Audit of `8733b8d` · store s2: closing the store can no longer miss the follower thread

Commit of 2026-12-27, range `8733b8d^..8733b8d`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The flag for closing and the flag for waking are one atomic value now, so closing cannot be missed. A panic ends only its own group.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store` | `crates/frt-store/src/follow.rs` (72)<br>`crates/frt-store/src/follow_tests.rs` (52)<br>`crates/frt-store/src/inbox.rs` (80)<br>`crates/frt-store/src/lib.rs` (2)<br>`crates/frt-store/src/live.rs` (3)<br>`crates/frt-store/src/live_tests.rs` (35)<br>`crates/frt-store/src/store.rs` (5) | R-01, R-02, R-03, R-04, R-05 |
| `sub:docs` (low risk) | `plans/store_s2_plan.md` (29)<br>`plans/store_s2_results.md` (40)<br>`specs/frt_store.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Closing is never missed | `sub:frt-store` | Met | — | crates/frt-store/src/inbox.rs:21-71, follow.rs `work` |
| R-02 | The thread is known before anybody can wake it | `sub:frt-store` | Met | — | follow.rs `start` |
| R-03 | A panic ends only this group, with `Internal`, and is not repeated for ever | `sub:frt-store` | Met | — | crates/frt-store/src/follow.rs:273-295, crates/frt-store/src/inbox.rs:224-228 |
| R-04 | Regression tests | `sub:frt-store` | Met | — | follow_tests.rs, live_tests.rs `a_panic_ends_only_this_group` |
| R-05 | The results are truthful | `sub:frt-store` | Met | — | They say that the cause of the original hang is likely but not proven, and that the second test also passed without the fix |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. A panic while a view is being opened: no view and no group may remain.
2. A panic in the callback of `take_with`.
3. Closing during a panic.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The reported runs (10,000 repetitions, 10,008 simulations) were not repeated.
