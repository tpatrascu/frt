# Audit of `83db3c8` · ui: a click on a hidden part of a row hits nothing else

Commit of 2027-01-01, range `83db3c8^..83db3c8`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The commit computes the shift of a click from rects that are not cut off at the edges of the list. It drops a click whose new place is outside of the list. Both cases of F-001 of `b1a8e58` are corrected. I found no defect.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ui` | `crates/frt-ui/src/frame.rs` (20), `crates/frt-ui/tests/toolkit.rs` (60) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `b1a8e58` (High) is corrected completely, for every way that the finding names: Click on a partly hidden row hits the next row or another element | Met | — | crates/frt-ui/src/frame.rs:957-963 checks that the list contains the moved point, and `current_row_rect` (crates/frt-ui/src/frame.rs:581) returns the uncut row and the list |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | A `Down` or `Move` without a visible target is dropped. An `Up` still arrives, so no button stays pressed |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | `a_click_on_the_hidden_part_of_a_row_hits_nothing_else` in crates/frt-ui/tests/toolkit.rs covers the top and the bottom edge, and fails with cut rects |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Use random scroll positions that are not whole rows, and compare the key in the command with the row that was visible. The random runs only scroll to whole rows.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- The moved point is not compared with menus that are drawn inside the pane. In the shell, a click while a popup is open only closes the popup, so I found no way to reach this.
