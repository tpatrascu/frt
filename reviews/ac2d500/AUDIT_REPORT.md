# Audit of `ac2d500` · store spec: additions do not expect the old value

Commit of 2027-01-01, range `ac2d500^..ac2d500`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The commit corrects a rule about SQL statements that add to a number. A column that is only used for the addition no longer counts as a condition, so two people who vote at the same time do not conflict. The code already worked like this. I found nothing wrong, and nothing is open.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `specs/frt_store.md` (2) | R-01 to R-02 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-007 of `2254ec2` (Low) is corrected completely, for every way that the finding names: Adding to a counter also expects its old value | Met | — | specs/frt_store.md:284 makes the exception for columns that only an addition uses |
| R-02 | The new text fits the code of today and the rest of the specifications, or says clearly that it is not built, and no other passage contradicts it | Met | — | crates/frt-store/src/statement.rs:113-175 adds a condition only for columns that `WHERE` or `SET` really read |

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
