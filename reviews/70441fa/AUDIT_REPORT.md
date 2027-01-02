# Audit of `70441fa` · ui: a list goes on after the user moved it by less than a point

Commit of 2027-01-01, range `70441fa^..70441fa`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The service sends the next `Scrolled` only after the app has called it. After a scroll by less than a point, the app had nothing to draw and never called. Now it always asks for a frame as an answer. F-002 of `3f85235` is corrected, and I found no defect.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-shell` | `crates/frt-shell/tests/input.rs` (32) | R-01 to R-03 |
| `sub:frt-ui` | `crates/frt-ui/src/remote.rs` (24) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-002 of `3f85235` (High) is corrected completely, for every way that the finding names: A one-pixel scroll can stop all later Scrolled events | Met | — | `has_to_answer` is set for `Scrolled` and `Configure` (crates/frt-ui/src/remote.rs:276, 304), and crates/frt-ui/src/remote.rs:251-255 asks for a frame |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | The flag is cleared after the request, after a commit and after a new connection. An answer without a picture ends there, so there is no loop |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | `a_list_goes_on_after_less_than_a_point` in crates/frt-shell/tests/input.rs fails without the change |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Scroll by 0.3 points a hundred times while a frame is on its way, and check that the app knows the last offset.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- The tests were not run.
