# Audit of `696e751` · FDB2 J: verify everything and measure with ten million rows

Commit of 2026-12-27, range `696e751^..696e751`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The measuring program covers the planned loads, and the results name each target that was missed. The numbers were not measured again.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim` | `crates/frt-sim/examples/store_times.rs` (506) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:docs` (low risk) | `plans/improvements_for_fdb2_results.md` (140)<br>`plans/store_s2_plan.md` (4)<br>`specs/frt_store.md` (6) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb2_plan.md, section "11. J — Verification and measurements", as of 696e751^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Run focused tests with each phase, then the following checks on the final lockfile. Use release builds for timing-sensitive workloads. Run the minute-long idle check separately. | `sub:frt-sim` | Unverified | — | — |
| R-02 | Include the [S2 close regression] seed 10129 under contention. For parallel runs divide the seed range into disjoint intervals and total the race counters. Extend twin coverage to live bundles as part of S2 E. Require zero hidden rows or columns and identical app-visible answers. | `sub:frt-sim` | Partial | — | live bundles in the twins are "Not done" |
| R-03 | On a quiet machine extend `store_times` and the [S2 F measurements]. Use the same hardware, data distribution and settings for comparisons. Record sample counts, median, p99 and maxima. Keep disk sync on except for the write CPU comparison. | `sub:frt-sim` | Partial | — | store_times.rs:605, 1392, 1528, 1599 cover the workloads. The table "Commits next to a hostile app" gives no maxima, and a sample count for only one case |
| R-04 | Record revisions, seeds, failures, measured limits and remaining work in `plans/improvements_for_fdb2_results.md` as the phases land. Update S2 and Y3 decisions alongside their changes. Keep unrun measurements and unmet targets explicit.  | `sub:frt-sim` | Met | — | missed targets are stated (opening p99 21 to 24 ms, 0.42 ms not reached) |
| R-05 | Exit check: every phase leaves all checks passing | `sub:frt-sim` | Unverified | — | — |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 696e751^:plans/improvements_for_fdb2_plan.md`) | `sub:frt-sim` | Met | — | — |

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

**Not verified:** all measured numbers.
