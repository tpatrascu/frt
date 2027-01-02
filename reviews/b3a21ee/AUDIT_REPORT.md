# Audit of `b3a21ee` · ui: a list beside other elements shows its rows

Commit of 2027-01-01, range `b3a21ee^..b3a21ee`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

A list whose width or height is not a whole number drew none of its rows, because its clip was not recognised. The comparison now allows a difference of one point. What only a screen reader has to hear no longer draws the base layer again. Both parts work, and I found no new defect. The cost of scrolling from `479229b` stays and is described there.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ui` | `crates/frt-ui/src/frame.rs` (3), `crates/frt-ui/src/render.rs` (5), `crates/frt-ui/tests/toolkit.rs` (39) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the message of the commit.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | A list whose place is not a whole number shows its rows, for every rounding | Met | — | crates/frt-ui/src/render.rs:1303-1314 allows one point times the scale on each edge. Masonry rounds to whole points, so the difference is always smaller |
| R-02 | What only a screen reader has to hear does not draw the base layer again, and nothing visible is missed by that | Met | — | crates/frt-ui/src/frame.rs:1213-1214 asks for `needs_redraw` before `describe_list`. All visible changes come before this line |
| R-03 | A test fails without the correction | Met | — | `a_list_beside_something_else_shows_its_rows` in crates/frt-ui/tests/toolkit.rs fails without the change. It tests one width only |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Test widths and places with many fractions and the scales 1, 1.25, 1.5 and 2, and compare the list with a full redraw.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- That the rounding difference is always below one point follows from reading Masonry. I did not run it with other scales.
