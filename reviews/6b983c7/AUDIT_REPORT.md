# Audit of `6b983c7` · app: a batch that was sent twice is not saved twice

Commit of 2027-01-01, range `6b983c7^..6b983c7`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The commit closes a way in which one command could be saved twice. If a batch was sent before and the next store says that it is busy, the library now waits and sends it again with the same number. Any other refusal after the first time becomes `Closed`, which means that nobody knows whether it was saved. Both cases of the finding are closed, and the tries have an end. I found nothing wrong, and nothing is open.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app` | `crates/frt-app/src/remote.rs` (18), `crates/frt-app/tests/remote.rs` (27) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `67ab1ae` (High) is corrected completely, for every way that the finding names: A resent batch answered with Busy can be saved twice | Met | — | crates/frt-app/src/remote.rs:378-383 handles `Busy` and every other refusal once the batch was sent. Answers that come after the store has looked at the number are returned as before |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | There are at most three pauses and three lost stores for each call, so nobody waits forever. Without an earlier try, `Busy` still goes to the command, which is safe |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | crates/frt-app/tests/remote.rs:1042-1067 answers the second try with `Busy` and with `Revoked`, and compares the numbers |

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
