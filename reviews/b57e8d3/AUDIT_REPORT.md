# Audit of `b57e8d3` · store phase E: read the transaction version directly from the session

Commit of 2026-12-26, range `b57e8d3^..b57e8d3`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass** · no findings

`Own::start_reading` now begins one transaction and asks the session for its version, instead of comparing the latest commit before and after. The commit does this correctly: in the fdb of this commit, `BEGIN` takes the version of the last published commit, so a query still sees everything that was saved before it started. The test now uses several independent writers and compares the keys of each result with its version. I found no defect.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store` | `crates/frt-store/src/own.rs` (36)<br>`crates/frt-store/src/query_tests.rs` (375) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `plans/improvements_for_fdb1_plan.md` (4)<br>`plans/improvements_for_fdb1_results.md` (28)<br>`specs/improvements_for_fdb1.md` (6) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb1_plan.md, section "6. E — Read the transaction version directly", as of b57e8d3^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | In `Own::start_reading`, use the existing transaction helper for one successful `BEGIN`, then `session.read_ts()`. Treat `None` as an internal error and clean up the session. Keep `end_reading` on retries and completion. Retain `latest_commit_ts()` in `Own::version` where a database-wide commit position is needed. | `sub:frt-store` | Met | — | crates/frt-store/src/own.rs:351-367 has one `BEGIN`, `read_ts()` and the cleanup for `None`. `end_reading` stays at crates/frt-store/src/reader.rs:555, 633 and 674, and `latest_commit_ts()` at crates/frt-store/src/own.rs:946. The error becomes `Internal` (crates/frt-store/src/answer.rs:101) |
| R-02 | Extend `a_query_knows_its_version` with independent concurrent writers. Record each insert's **returned commit timestamp** with its key. Compare each snapshot to the keys committed through its reported version after joining the writers. Sampling the global version after an insert can pick up another writer's commit. Include empty, single-batch and paused multi-batch results. | `sub:frt-store` | Met | — | crates/frt-store/src/query_tests.rs:145-469 has four writers that record the returned commit number, and compares after joining them. It covers empty results, one batch, and several batches with a pause. The case `None` is at 472 |
| R-03 | Exit check: every phase leaves all checks passing | `sub:frt-store` | Unverified | — | Builds and tests were not allowed. The results list all checks as passed |
| R-04 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show b57e8d3^:plans/improvements_for_fdb1_plan.md`) | `sub:frt-store` | Met | — | plans/improvements_for_fdb1_results.md, part E, matches the code. The plan and the specification are only marked as done |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- After a batch is saved as version N, a query that starts at once must report at least N, while other writers go on.
- Force one repeated attempt with a commit in between. The reported version must be that of the second transaction.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The numbers of passed tests in the results, because nothing was run.
