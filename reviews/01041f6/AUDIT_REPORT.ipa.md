# Audit of `01041f6` · FDB2 H: keep computing one batch ahead, and test why

Commit of 2026-12-27, range `01041f6^..01041f6`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The plan wanted to stop computing one batch ahead if fdb announces the last batch of every query. It does not for scans whose remaining rows do not match. So the store stays as it was, as the plan demands in this case. One new test shows the reason, and another one that such queries end without more credit.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-sim` | `crates/frt-sim/tests/fdb_facts.rs` (44)<br>`crates/frt-store/src/query_tests.rs` (43)<br>`crates/frt-store/src/reader.rs` (5) | R-01 to R-03 |
| `sub:docs` (low risk) | `plans/improvements_for_fdb2_results.md` (42) | R-04 |

## 3. Requirement compliance matrix

Source: `plans/improvements_for_fdb2_plan.md`, section "9. H — Deliver the last batch without extra credit".

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Remove the second batch only if the end is always announced | `sub:frt-store+frt-sim` | Met | — | crates/frt-sim/tests/fdb_facts.rs:397-430 has 7 queries that announce it and 3 that do not. If fdb changes, the test fails and names what can go |
| R-02 | A filtered scan with nothing at its end completes without `allow` | `sub:frt-store+frt-sim` | Met | — | crates/frt-store/src/query_tests.rs:1338-1375, with exact credit and with credit that the last batch exceeds. It also checks that the place is free before the receiver asks again |
| R-03 | The other cases of the exit check | `sub:frt-store+frt-sim` | Met | — | Zero rows, exact and oversized last batches, cancelling and revoking are covered by the tests of part 5 in the same file, which the commit leaves unchanged |
| R-04 | The decision is written down | `sub:docs` | Met | — | plans/improvements_for_fdb2_results.md, "H" |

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

- The tests were not run.
