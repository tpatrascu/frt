# Audit of `6775145` · app: only the last prepared update of a table is shown

Commit of 2027-01-01, range `6775145^..6775145`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The commit gives each prepared update of a table a number, and the table takes only the last one. So an older update that is ready later can no longer replace a newer snapshot. Errors of older updates are ignored too. The tests and the random runs cover prepared snapshots. I found nothing wrong, and nothing is open.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app` | `crates/frt-app/src/background.rs` (31), `crates/frt-app/src/table.rs` (4), `crates/frt-app/src/table_tests.rs` (21) | R-01 to R-03 |
| `sub:frt-sim` | `crates/frt-sim/src/app_table.rs` (18) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `5c73eee` (High) is corrected completely, for every way that the finding names: A snapshot prepared after another update is lost, and the table stays wrong | Met | — | crates/frt-app/src/background.rs:169-172 compares the base and the number, and answers `Outdated` for everything older |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | A direct update or a failed one also makes older ones outdated, so no older result can win |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | crates/frt-app/src/table_tests.rs:492 tests the overtaking snapshot, and crates/frt-sim/src/app_table.rs prepares half of the snapshots |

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

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- Nothing further.
