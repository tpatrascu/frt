# Audit of `fbe6050` · shell: no picture is shown from outside of its buffer

Commit of 2027-01-01, range `fbe6050^..fbe6050`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

A layer that is a little smaller than one point could get a source rectangle outside of its buffer, and the desktop may end the connection for that. Now the length is never larger than the buffer. F-003 of `3f85235` is corrected, and I found no defect.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-shell` | `crates/frt-shell/src/place.rs` (39) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-003 of `3f85235` (High) is corrected completely, for every way that the finding names: Rounding tolerance lets a source rectangle leave its buffer | Met | — | crates/frt-shell/src/place.rs:78-79 limits the length first and then the start, so the sum stays inside |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | Normal layers get the same numbers as before. `wayland-scanner` cuts off after 1/256, so rounding cannot pass the edge either |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | `a_picture_never_leaves_its_buffer` in crates/frt-shell/src/place.rs tries many sizes and offsets in steps of 1/256, and fails without the limit |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Let the test desktop refuse a source outside of the buffer, and scroll a very small layer.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- I did not check how each real desktop reacts.
