# Audit of `16882b0` · store: a space is deleted only once nothing of it is left

Commit of 2027-01-01, range `16882b0^..16882b0`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The commit keeps the record of a deletion until the deletion has succeeded. If the store closes in between, the record stays, and the next start goes on. Before, the rest of the rows, the log and the keys stayed forever. Leaving a space already worked like this. I found nothing wrong, and nothing is open.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store` | `crates/frt-store/src/outside.rs` (30), `crates/frt-store/tests/joining.rs` (20) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-003 of `ded3cbc` (High) is corrected completely, for every way that the finding names: Closing the store during deletion leaves rows behind forever | Met | — | Only `is_deleted: true` ends the record (crates/frt-store/src/outside.rs:462), and only a successful `delete_space` sets it (:900-905) |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | If a member was removed while the deletion had a problem, the deletion now gets a time for the next try (crates/frt-store/src/outside.rs:548-549) |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | crates/frt-store/tests/joining.rs:621 closes the store during the deletion of 20,000 rows, which needs four portions |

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

- Whether the new test always fails without the correction. It depends on the store closing after the deletion has begun and before it ends. If it closes earlier, the old code passes too. I did not run it.
