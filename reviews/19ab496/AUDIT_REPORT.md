# Audit of `19ab496` · design: a copy only counts with the state that the home has signed

Commit of 2027-01-01, range `19ab496^..19ab496`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The commit corrects one sentence in the design. A new device may get its copy from any member, also a hostile one, so the copy only counts if it has the state that the home has signed. The code already does this check. I found nothing wrong, and nothing is open.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `specs/frt_design_v1.md` (2) | R-01 to R-02 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-006 of `3719d76` (Medium) is corrected completely, for every way that the finding names: A new device trusts the copy of any member | Met | — | specs/frt_design_v1.md:703 names the hostile member and the signed state. Changed rows and a changed list of members both change this state |
| R-02 | The new text fits the code of today and the rest of the specifications, or says clearly that it is not built, and no other passage contradicts it | Met | — | crates/frt-sync/src/join.rs:752-764 compares the hash of the received state with the signed checkpoint |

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
