# Audit of `8733b8d` · store s2: closing the store can no longer miss the follower thread

Commit of 2026-12-27, range `8733b8d^..8733b8d`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

Closing the store could hang for ever, because the thread took the wake-up after it had looked whether it must end. Both are now bits of one number, and nothing takes the end back. The thread only sleeps while the number is zero, so there is no order of events left in which it misses the end.

After a panic, only the group of this app ends, and everybody who waits gets an answer.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store` | `crates/frt-store/src/follow.rs` (72)<br>`crates/frt-store/src/follow_tests.rs` (52)<br>`crates/frt-store/src/inbox.rs` (80)<br>`crates/frt-store/src/lib.rs` (2)<br>`crates/frt-store/src/live.rs` (3)<br>`crates/frt-store/src/live_tests.rs` (35)<br>`crates/frt-store/src/store.rs` (5) | R-01 to R-04 |
| `sub:docs` (low risk) | `plans/store_s2_plan.md` (29)<br>`plans/store_s2_results.md` (40)<br>`specs/frt_store.md` (2) | R-05 |

## 3. Requirement compliance matrix

Source: the commit message, and phase A of `plans/store_s2_plan.md`, to which this commit adds.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Closing always ends the thread | `sub:frt-store` | Met | — | crates/frt-store/src/inbox.rs:36-70, src/follow.rs:102-123. If somebody else sets a bit first, that caller wakes the thread |
| R-02 | The thread to wake is known before anybody can wake it | `sub:frt-store` | Met | — | crates/frt-store/src/follow.rs:56-57, before the follower is returned |
| R-03 | After a panic, the group answers `Internal`, its views are dropped and the thread goes on | `sub:frt-store` | Met | — | crates/frt-store/src/follow.rs:271-295, src/inbox.rs:222-228, src/live_tests.rs:375-408 |
| R-04 | A step that always panics is not repeated without end | `sub:frt-store` | Met | — | The second panic finds `closed` set and clears `jobs` and `unused`, so `is_over` (src/follow.rs:334) is true and the group is removed |
| R-05 | The documents describe the change truthfully | `sub:docs` | Met | — | plans/store_s2_results.md |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. Let the second step after a panic fail too, for example in dropping a view. The group must end, and `live_views` of the app must be empty after the app is closed.

## 7. Validation results and unverified areas

This commit was audited by reading, directly by the orchestrator because it is small. It was neither built nor tested.

**Not verified:**

- If the step after a panic fails as well, its jobs are forgotten. Whether a view that such a job still creates stays until the app closes was not followed to the end.
- The 10,000 repetitions and the 10,008 random runs were not repeated.
