# Audit of `a1bb838` · shell: a real click on the banner leaves the full screen

Commit of 2027-01-01, range `a1bb838^..a1bb838`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

"Leave fullscreen" ignored real clicks, because an update between press and release computed another place below the pointer. The update now uses the same function as the pointer events. F-001 of `3e7d07e` is corrected, and I found no defect.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-shell` | `crates/frt-shell/src/input.rs` (13), `crates/frt-shell/src/screen.rs` (4), `crates/frt-shell/tests/protocol.rs` (10) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `3e7d07e` (High) is corrected completely, for every way that the finding names: "Leave fullscreen" ignores real mouse clicks | Met | — | `spot_in` (crates/frt-shell/src/input.rs:100-119) checks the edge, the prompt and the banner. `update_screen` calls it at crates/frt-shell/src/screen.rs:637 |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | `spot` only forwards to `spot_in`, so both callers get the same answer |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | crates/frt-shell/tests/protocol.rs:305-313 waits 50 ms before and after the press, and fails without the change |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Press on the edge of a window and on a button of a prompt, each with a pause before the release.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- A banner that is visible only for a limited time can disappear between press and release. This was so before the commit.
