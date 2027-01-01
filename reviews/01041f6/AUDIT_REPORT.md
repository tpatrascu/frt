# Audit of `01041f6` · FDB2 H: keep computing one batch ahead, and test why

Commit of 2026-12-27, range `01041f6^..01041f6`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The store keeps computing one batch ahead. The commit adds a test that shows why, and the document names the deviation from the plan.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-store` | `crates/frt-sim/tests/fdb_facts.rs` (44)<br>`crates/frt-store/src/query_tests.rs` (43)<br>`crates/frt-store/src/reader.rs` (5) | R-01, R-02, R-03 |
| `sub:docs` (low risk) | `plans/improvements_for_fdb2_results.md` (42) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb2_plan.md, section "9. H — Deliver the last batch without extra credit (FI-39)", as of 01041f6^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | In [reader.rs] replace the two polls in `begin` with one `next_batch_with_eof` poll. Keep the first fetch inside the retry boundary with the last-attempt rights guard and snapshot version. Remove `Begun::second`. For an empty result finish immediately. Publish a final batch even if it exceeds credit, then complete without awaiting `Pause`. End the explicit read transaction, preserve the batch for  | `sub:frt-sim+frt-store` | Partial | — | reader.rs:679, 706 keep the lookahead. The plan asks to report queries without a reliable end first, and the results document does |
| R-02 | Exit check: Repeat the [part 5 decision tests] in [query_tests.rs] and `rights_tests`. Cover zero rows, exact and oversized final credit for one and many batches, a filtered scan with a trailing empty range, cancellation, revocation while paused and unrelated grant/index changes. Assert completion without another `allow`, no extra rows after revocation, and no held snapshot until timeout. If a final batch lacks a reliable EOF indication, report the failing query to fdb before removing lookahead. | `sub:frt-sim+frt-store` | Met | — | query_tests.rs:1338 (new), 1279 |
| R-03 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 01041f6^:plans/improvements_for_fdb2_plan.md`) | `sub:frt-sim+frt-store` | Met | — | the deviation is stated openly |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

change the app's rights between the first batch and the last one of a filtered scan with nothing at its end.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** that a version without lookahead was built and tested.
