# Audit of `c9f0007` · design: every entry that takes away a right names the last messages that count

Commit of 2027-01-01, range `c9f0007^..c9f0007`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The commit extends a rule of the design for merged data. Every entry that takes away a right now names the last message of each device that still counts, also if a writer becomes a reader. So all devices decide the same way, no matter in which order they get the entry and the messages. I found nothing wrong. Nothing of it is built, and the commit says so.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `specs/frt_design_v1.md` (2) | R-01 to R-02 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-008 of `3719d76` (Medium) is corrected completely, for every way that the finding names: Merged data differs after a member becomes a reader | Met | — | specs/frt_design_v1.md:799 covers the removal of a member, the removal of a device, the change to a reader, and getting the right back |
| R-02 | The new text fits the code of today and the rest of the specifications, or says clearly that it is not built, and no other passage contradicts it | Met | — | The passage belongs to the merged data of Y5, and no other passage contradicts it |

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
