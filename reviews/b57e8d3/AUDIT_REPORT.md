# Audit of `b57e8d3` · store phase E: read the transaction version directly from the session

Commit of 2026-12-26, range `b57e8d3^..b57e8d3`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The commit does what its message says, as far as reading can show. No finding.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store` | `crates/frt-store/src/own.rs` (36)<br>`crates/frt-store/src/query_tests.rs` (375) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `plans/improvements_for_fdb1_plan.md` (4)<br>`plans/improvements_for_fdb1_results.md` (28)<br>`specs/improvements_for_fdb1.md` (6) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb1_plan.md, section "6. E — Read the transaction version directly", as of b57e8d3^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | In `Own::start_reading`, use the existing transaction helper for one successful `BEGIN`, then `session.read_ts()`. Treat `None` as an internal error and clean up the session. Keep `end_reading` on retries and completion. Retain `latest_commit_ts()` in `Own::version` where a database-wide commit position is needed. | `sub:frt-store` | Met | — | own.rs:351-367 (one `BEGIN`, `read_ts()`, cleanup on `None`); `end_reading` kept at reader.rs:555, 633, 674; `latest_commit_ts()` kept at own.rs:946. In the pinned fdb `66196af`, `begin()` reads at `published_commit_ts`, so a query still sees every commit that has returned. |
| R-02 | Extend `a_query_knows_its_version` with independent concurrent writers. Record each insert's **returned commit timestamp** with its key. Compare each snapshot to the keys committed through its reported version after joining the writers. Sampling the global version after an insert can pick up another writer's commit. Include empty, single-batch and paused multi-batch results. | `sub:frt-store` | Met | — | query_tests.rs:146-467 (returned commit timestamps, compared after join; empty, single-batch and paused multi-batch); `None` case at query_tests.rs:473 |
| R-03 | Exit check: every phase leaves all checks passing | `sub:frt-store` | Unverified | — | The results list all checks as passed. |
| R-04 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show b57e8d3^:plans/improvements_for_fdb1_plan.md`) | `sub:frt-store` | Met | — | The results text matches the code. Plan and spec changes only mark the phase done. |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. After a store write returns commit N, an immediately started query must report a version >= N, with concurrent writers running.
2. Force one outdated-statement retry with a commit between the attempts. The reported version must be that of the second transaction.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Test counts and pass claims (nothing was run).
