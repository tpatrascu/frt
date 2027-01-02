# Audit of `b58a8c3` · broker: agreeing to an app counts although something else has changed

Commit of 2027-01-01, range `b58a8c3^..b58a8c3`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

An offer now remembers the state that it was checked against, without the layout of the windows. So a new layout no longer makes the answer of the user invalid. If something else has changed, the broker looks at the same files again and asks again only if the page would be another one. F-001 of `c55e9b7` is corrected completely. I found no defect.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/src/bin/frt-b4-shell.rs` (2), `crates/frt-broker/src/install.rs` (4), `crates/frt-broker/src/offer.rs` (39), `crates/frt-broker/src/page.rs` (51), `crates/frt-broker/tests/shell.rs` (67) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `c55e9b7` (High) is corrected completely, for every way that the finding names: Installing fails after yes if a window layout was saved meanwhile | Met | — | `what_matters` leaves out the layout and the generation (crates/frt-broker/src/offer.rs:199-205), and `is_current` compares the rest (crates/frt-broker/src/install.rs:211-213). `install` keeps the answer while the page is the same (crates/frt-broker/src/page.rs:261-280) |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | The worker still compares the state right before it installs (offer.rs:187-193), so an answer never counts for a page that the user has not seen. At most eight looks, so this cannot go on for ever. `accept` still refuses an offer after any other change |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | `an_answer_counts_although_something_else_has_changed` (crates/frt-broker/tests/shell.rs:671) covers a new layout, another app in between, and a page that changes. It fails under the old rule |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Nothing new is needed.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- Nothing.
