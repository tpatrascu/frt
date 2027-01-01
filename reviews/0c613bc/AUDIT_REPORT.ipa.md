# Audit of `0c613bc` · store s1: enable regressions and record verification

Commit of 2026-12-27, range `0c613bc^..0c613bc`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

fdb now does what four ignored tests were waiting for, so they run again. The twin test loses its exception for calculations that failed in one store only. This makes the checks stricter: a hidden row that changes an answer is a failure again.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-sim` | `crates/frt-sim/src/twins.rs` (57)<br>`crates/frt-store/src/housekeeping_tests.rs` (1)<br>`crates/frt-store/src/limits.rs` (16)<br>`crates/frt-store/src/query_tests.rs` (1)<br>`crates/frt-store/src/write_tests.rs` (1)<br>`crates/frt-store/tests/hostile.rs` (1)<br>`crates/frt-store/tests/idle.rs` (6) | R-01 to R-04 |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/store_s1_plan.md` (5)<br>`plans/store_s1_results.md` (48)<br>`plans/store_s2_plan.md` (2)<br>`specs/frt_store.md` (4) | R-05 |

## 3. Requirement compliance matrix

Source: `plans/store_s1_plan.md` and the open points in `plans/store_s1_results.md`.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The tests that waited for fdb run again | `sub:frt-store+frt-sim` | Met | — | crates/frt-store/src/housekeeping_tests.rs, src/query_tests.rs, src/write_tests.rs:651, tests/hostile.rs:653. Only `#[ignore]` was removed, no check became weaker |
| R-02 | The twins have no exception left | `sub:frt-store+frt-sim` | Met | — | crates/frt-sim/src/twins.rs: `is_known` and its counter are gone, and different answers are an error |
| R-03 | The test of the deadlines does not depend on time | `sub:frt-store+frt-sim` | Met | — | crates/frt-store/src/limits.rs:213-226 waits until the thread has nothing to look at, then expects no more looks. The bound of 100 looks for 1,000 cancelled timers is gone, so waking up too often while registering would no longer be noticed. That is no fault of the product |
| R-04 | The idle test measures only the store | `sub:frt-store+frt-sim` | Met | — | crates/frt-store/tests/idle.rs:47-57 leaves out the main thread, where the test program prints its progress. The threads of the store have other numbers |
| R-05 | The documents record what was verified | `sub:docs` | Met | — | plans/store_s1_results.md |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

None beyond those in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading, directly by the orchestrator because it is small. It was neither built nor tested.

**Not verified:**

- The tests that run again were not run here.
- The results of the long runs in plans/store_s1_results.md were not repeated.
