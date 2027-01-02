# Audit of `4202a47` · shell: a drop that ends does not end the next one

Commit of 2027-01-01, range `4202a47^..4202a47`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

Each drag over a window now has its own number. What was dropped is kept apart from what is over the window now, and the end of a slow drop ends only this one. F-001 of `9209d91` is corrected for drags from other programs and for tabs. I found no defect.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-shell` | `crates/frt-shell/src/desk.rs` (56), `crates/frt-shell/src/typing.rs` (57), `crates/frt-shell/tests/compositor/user.rs` (28), `crates/frt-shell/tests/input.rs` (32) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `9209d91` (High) is corrected completely, for every way that the finding names: A finished drop ends whichever drag is current now | Met | — | `Drop` moves the offer into `heard.dropped`, and `end_drop` (crates/frt-shell/src/desk.rs) removes only the one with its number. `Why::Drop` and `Why::Files` carry this number |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | Every way out of `on_dropped` in crates/frt-shell/src/typing.rs ends the drop: no target, own content, no pipe, and too many threads. An offer that was not accepted is destroyed without `finish` |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | `a_drop_ends_only_itself` in crates/frt-shell/tests/input.rs:579 starts a second drag while the first drop still hangs, and fails without the change |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Drag a tab over the window while a slow drop is open, and check that the tab still arrives.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- Whether a real desktop allows a new drag before the last drop is finished was not tried.
