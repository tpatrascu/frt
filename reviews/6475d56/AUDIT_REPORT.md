# Audit of `6475d56` · ui: everything that looks different is drawn again

Commit of 2027-01-01, range `6475d56^..6475d56`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The commit adds `Looks`. It compares the place and the state of every element with the last frame, and marks the old and the new place of everything that differs. So elements that a longer text pushes away are drawn again, and an old focus ring or hover disappears. F-001 of `ab0fac0` and F-002 of `b1a8e58` are both corrected. I found no defect.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ui` | `crates/frt-ui/src/frame.rs` (15), `crates/frt-ui/src/lib.rs` (1), `crates/frt-ui/src/looks.rs` (108), `crates/frt-ui/tests/toolkit.rs` (184) | R-01 to R-04 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `ab0fac0` (High) is corrected completely, for every way that the finding names: Widgets that move because of a layout change are not drawn again | Met | — | crates/frt-ui/src/looks.rs compares the paint box of each element and returns the old and the new area. crates/frt-ui/src/frame.rs:1232-1242 marks them |
| R-02 | F-002 of `b1a8e58` (High) is corrected completely, for every way that the finding names: Old focus ring, caret and hover stay on the screen after input | Met | — | The states are focus, hover, press and disabled. Rows are compared by state, and `touch_list` renews them. Elements that are gone or hidden mark their last place |
| R-03 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | `OUTSIDE` is 3 points and covers the ring of a checkbox in the theme of Masonry. Rows that only move are not drawn again |
| R-04 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | Three new tests in crates/frt-ui/tests/toolkit.rs compare the buffers with a full redraw: pushed elements, old focus and hover, old focus in a row |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Disable a button that has the focus, and compare the buffers with a full redraw.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- `Looks` does not see a caret that blinks. Nothing in `crates` calls the timers of Masonry, so a caret never blinks today.
- The cost of `Looks` with many elements was not measured.
