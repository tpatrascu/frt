# Audit of `124afc0` · sync: an author whose changes are refused holds up nobody else

Commit of 2027-01-01, range `124afc0^..124afc0`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The commit lets authors take turns in a message with carried changes. An author whose changes are refused can no longer fill each message, and the next message begins with whoever had to wait. A receiver now takes as many envelopes of an author as its share allows, instead of all or none. Both ways of the finding are closed, and the own changes of the carrier take their turn too. I found nothing wrong, and nothing is open.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sync` | `crates/frt-sync/src/carry.rs` (88), `crates/frt-sync/src/carry_tests.rs` (97), `crates/frt-sync/src/exchange.rs` (57), `crates/frt-sync/src/limits.rs` (13) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `321f4fd` (High) is corrected completely, for every way that the finding names: One author whose envelopes are refused holds up the carried changes of all others | Met | — | The turns are in crates/frt-sync/src/carry.rs:85-146, and `turns` remembers who waits for each partner (crates/frt-sync/src/exchange.rs:1004). The home and a full carrier are both covered |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | Envelopes of one author stay together and in order, so the receiver can still group them. The next key is only offered if an own change is in the message |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | crates/frt-sync/src/carry_tests.rs:335, :368 and :386 test the refusing home, the rest of a share and the full carrier |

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

- Nothing further.
