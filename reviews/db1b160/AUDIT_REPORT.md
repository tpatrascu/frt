# Audit of `db1b160` · store spec: lists count the references to their parts

Commit of 2027-01-01, range `db1b160^..db1b160`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The commit corrects how the store finds objects that nobody needs. It now counts the references from lists to their parts too, and the waiting time of an import begins when the import ends. So the parts of a large object are no longer deleted while the object is in use. I found nothing wrong, and nothing is open. Nothing of it is built yet.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `specs/frt_store.md` (2) | R-01 to R-02 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-006 of `2254ec2` (Medium) is corrected completely, for every way that the finding names: Parts of a raw object count as unused and are deleted | Met | — | specs/frt_store.md:450 covers the parts that only a list names, and the import that takes more than a day |
| R-02 | The new text fits the code of today and the rest of the specifications, or says clearly that it is not built, and no other passage contradicts it | Met | — | The text belongs to S5, which is not built, and agrees with the rest of the section |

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
