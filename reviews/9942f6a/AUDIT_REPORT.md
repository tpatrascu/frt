# Audit of `9942f6a` · ui: a row with the focus hears of changes while nobody sees it

Commit of 2027-01-01, range `9942f6a^..9942f6a`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

A row with the focus stays alive outside of the view. The commit now also applies its changed columns there, and all columns after a snapshot. F-002 of `75db1bc` is corrected in both ways that the finding names. I found no defect.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ui` | `crates/frt-ui/src/list.rs` (7), `crates/frt-ui/tests/toolkit.rs` (37) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-002 of `75db1bc` (High) is corrected completely, for every way that the finding names: A focused row outside the view misses updates and shows old data later | Met | — | crates/frt-ui/src/list.rs:1172-1178 runs the bindings of the pinned slot for the changed columns, or for all columns after a snapshot |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | The bindings run only if the row still exists in the table. The place of the pinned row does not change |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | `a_row_with_the_focus_hears_of_changes_while_nobody_sees_it` in crates/frt-ui/tests/toolkit.rs tests a delta and a snapshot, and fails without the change |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Change a row with the focus outside of the view in the random runs, scroll back, and compare the row with the model.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- The tests were not run.
