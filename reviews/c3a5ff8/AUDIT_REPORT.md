# Audit of `c3a5ff8` · FDB2 A: pin the paired P5 crates and update recovery fixtures

Commit of 2026-12-27, range `c3a5ff8^..c3a5ff8`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

Both crates of fdb have the same revision, and the changed errors of the recovery have a meaning in store and sync.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-sync` | `crates/frt-store/src/reopen_tests.rs` (2)<br>`crates/frt-sync/src/errors.rs` (2) | R-01, R-02, R-03, R-04, R-05 |
| `sub:deps` (low risk) | `Cargo.lock` (4) | claims and pins |
| `sub:docs` (low risk) | `plans/improvements_for_fdb2_results.md` (18) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb2_plan.md, section "2. A — Verify each dependency update", as of HEAD.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | At each new upstream milestone run `cargo update fdb` and inspect [Cargo.lock]. Require `fdb` and `fdb-query` at the same commit, record the SHA and check the actual signatures against the plan. Use `--locked` thereafter. | `sub:frt-store+frt-sync` | Met | — | Cargo.lock: both crates at aaaf375 |
| R-02 | Keep `RecoveryRequired(RecoveryCause::PriorSyncFailure)` in [reopen_tests.rs] and [errors.rs]. Check both direct conversion and commit conversion. Keep production matches exhaustive. | `sub:frt-store+frt-sync` | Met | — | crates/frt-store/src/reopen_tests.rs:21, crates/frt-sync/src/errors.rs:235-238 (direct and commit conversion) |
| R-03 | Run the checks in §11. Run the two libraries explicitly because selecting `--test fdb_facts` alone skips their unit tests. Leave the pre-P6 WAL expectations in place until G. Change both WAL tests and the index test with that bump.  | `sub:frt-store+frt-sync` | Partial | — | The results of this commit name only formatting, check and Clippy. Test runs on this lockfile are first recorded in 6bda8c4 and 76def4c |
| R-04 | Exit check: every phase leaves all checks passing | `sub:frt-store+frt-sync` | Unverified | — | — |
| R-05 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show c3a5ff8^:plans/improvements_for_fdb2_plan.md`) | `sub:frt-store+frt-sync` | Met | — | It refers to a "verification below" that only later commits add |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- Test results at this revision.
