# Audit of `490c2b6` · FDB2 F: give live views more time during bulk sync, within limits

Commit of 2026-12-27, range `490c2b6^..490c2b6`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium

Large transactions with changes of others give live views more time, with a fixed maximum. The threshold of 2,000 rows was chosen for lists only. According to the measurements of this commit, sums and joins need more than the usual 50 ms with fewer rows as well (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Catch-up just below 2,000 rows still ends healthy grouped live queries | `crates/frt-sync/src/tx_fdb.rs:45` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sync+frt-sim` | `crates/frt-sync/src/bulk_tests.rs` (316)<br>`crates/frt-sync/src/join.rs` (3)<br>`crates/frt-sync/src/lib.rs` (2)<br>`crates/frt-sync/src/ordered.rs` (19)<br>`crates/frt-sync/src/ordered_tests.rs` (12)<br>`crates/frt-sync/src/tx.rs` (12)<br>`crates/frt-sync/src/tx_fdb.rs` (30)<br>`crates/frt-sync/src/tx_tests.rs` (7)<br>`crates/frt-sim/tests/fdb_facts.rs` (103) | R-01, R-02, R-03, R-04, R-05 |
| `sub:docs` (low risk) | `plans/improvements_for_fdb2_results.md` (54)<br>`plans/store_s2_plan.md` (4)<br>`plans/sync_y3_plan.md` (2)<br>`specs/frt_store.md` (1)<br>`specs/frt_sync.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb2_plan.md, section "7. F — Bound the work of bulk sync (FI-33)", as of 490c2b6^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | In [tx_fdb.rs] centralize the decision to call `txn.set_view_step_limits(Some(bulk_per_view), Some(bulk_per_user))`. Use finite, nonzero durations. Start with the existing 5,000-row join portion as the bulk test case. Measure healthy workloads to choose the threshold and both durations. Keep ordinary app commits at S2 D7's 50 ms | `sub:frt-sync+frt-sim` | Partial | F-001 | tx_fdb.rs:45, 58. The decision is central and finite, but the threshold does not fit the commit's own measurements |
| R-02 | Apply the policy to each qualifying `insert_shared_portion` transaction, including replacement transactions on retry. For catch-up, carry the origin from [ordered.rs] through [Tx] to `FdbTx::write_with`. Decide once for the whole transaction from the actual row difference. A single commit may contain several `write_portion` call | `sub:frt-sync+frt-sim` | Met | — | tx_fdb.rs:306, 362, 1018; ordered.rs:659, 774, 895; join.rs:1025 |
| R-03 | Test ordinary, below-threshold and bulk commits with healthy views in one app and several individually cheap views exceeding the aggregate limit in another. Also run a single slow view. Assert the right eviction reason and owner, a successful commit, exact healthy deltas and normal limits again on the next transaction. Record th | `sub:frt-sync+frt-sim` | Partial | F-001 | bulk_tests.rs:196, 255, 273. Healthy views below the threshold are never tested at the real 50 ms |
| R-04 | Exit check: every phase leaves all checks passing | `sub:frt-sync+frt-sim` | Unverified | — | — |
| R-05 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 490c2b6^:plans/improvements_for_fdb2_plan.md`) | `sub:frt-sync+frt-sim` | Met | — | the document publishes the numbers behind A |

## 4. Canonical findings

### F-001 · Medium · Catch-up just below 2,000 rows still ends healthy grouped live queries

- **Severity / Confidence / Category / Slice / Req:** Medium / Confidence / `bug` / `sub:frt-sync+frt-sim` / R-01, R-03
- **Location:** `crates/frt-sync/src/tx_fdb.rs:45`

**Issue.** The threshold was chosen for lists only. The commit's own table says 20 grouped sums need 100 ms, and five self-joins 250 ms, for 2,000 rows (plans/improvements_for_fdb2_results.md:244-245). A device that was offline receives 100 log entries of 15 to 19 rows in one transaction, so 1,500 to 1,900 rows. That transaction keeps the 50 ms limit for the whole app. The sums exceed it, and the app's live queries end with `Timeout`. The comment on `limit_views` says this is what the policy should prevent ("only because this device was offline for long").

**Evidence.** ordered.rs:884 (at least 100 entries per portion) → tx_fdb.rs:1018 `limit_views(.., difference.len())` → :58 does nothing below 2,000 → store.rs:140 user limit of 50 ms → fdb `UserTooSlow` → answer.rs:63 `Timeout` → follow.rs:409 `source_failed` ends the query. Nothing opens it again at this commit.

**Fix.** Let the time grow with the number of rows from others, for example from 50 ms up to the present maximum. Or lower the threshold until the measured sums and joins pass below it.

**Test.** 20 grouped sums at the real 50 ms limit, then `receive` with 1,900 changed rows of others. No view may be given up.

**At HEAD.** The threshold is still present (crates/frt-sync/src/tx_fdb.rs:48, 62). What follows an eviction was reworked there and was not traced.

**Checked.** The table in the results names 100 ms for 20 sums and 250 ms for 5 joins with 2,000 rows (improvements_for_fdb2_results.md:244), and below the threshold `limit_views` does nothing (tx_fdb.rs:59). That fewer rows also exceed 50 ms is concluded from this and was not measured.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sync+frt-sim`: F-001 (Catch-up just below 2,000 rows still ends healthy grouped live queries)

## 6. High-leverage tests to add

1. The test of F-001.
2. A sweep over 500, 1,000, 1,999 and 2,000 rows for lists, sums and joins.
3. Compare the content of healthy deltas in a bulk commit, not only the row count (bulk_tests.rs `read`).

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** the timing in A comes from the author's table at 2,000 rows. I did not measure 1,900.
