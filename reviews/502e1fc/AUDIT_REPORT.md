# Audit of `502e1fc` · store spec: a derived database checks the rights without an event too

Commit of 2027-01-01, range `502e1fc^..502e1fc`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The commit says that a derived database checks its rights also when no event comes, at least once a second. The store also ends all subscriptions of an app when it takes a right away. So an app can no longer read the copy only because nobody changes the original. I found nothing wrong, and nothing is open. Nothing of it is built yet.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `specs/frt_store.md` (1) | R-01 to R-02 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-002 of `48e6c11` (Medium) is corrected completely, for every way that the finding names: Taking away a right has no effect while the original is quiet | Met | — | specs/frt_store.md:463 covers the quiet original in two ways |
| R-02 | The new text fits the code of today and the rest of the specifications, or says clearly that it is not built, and no other passage contradicts it | Met | — | The passage belongs to a part that is not built, and fits `slot_rights` in the same section |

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
