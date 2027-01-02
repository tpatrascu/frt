# Audit of `727207f` · sync spec: a blocked change that was not sent can be withdrawn

Commit of 2027-01-01, range `727207f^..727207f`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The commit lets the user withdraw a blocked change that was not sent to anybody yet. A change that was sent cannot be withdrawn, and the user sees that both may apply. This answers the finding. The text is marked for Y4 and says that the plan for Y4 has decided it, but that plan does not mention it (F-001). That is still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The plan for Y4 does not know that changes can be withdrawn | `specs/frt_sync.md:271` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `specs/frt_design_v1.md` (1), `specs/frt_sync.md` (2) | R-01 to R-02 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-005 of `3c79a81` (Medium) is corrected completely, for every way that the finding names: A blocked change can apply together with its replacement | Met | — | specs/frt_sync.md:271 and the diagram at specs/frt_design_v1.md:865 cover both the unsent and the sent change |
| R-02 | The new text fits the code of today and the rest of the specifications, or says clearly that it is not built, and no other passage contradicts it | Partial | F-001 | The mark "(Y4)" promises a decision in the plan, and the plan has none |

## 4. Canonical findings

### F-001 · Low · The plan for Y4 does not know that changes can be withdrawn

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-02
- **Location:** `specs/frt_sync.md:271`

**Issue.** The first lines of the specification say that everything with the mark "(Y4)" is decided in the plan for Y4. The plan has no step, decision or check for withdrawing a change. Whoever builds Y4 from the plan will leave it out, and the problem of the finding stays.

**Evidence.** The status line specs/frt_sync.md:3 refers to plans/sync_y4_plan.md. A search for "withdraw" in this plan finds nothing.

**Fix.** Add a step and a check to plans/sync_y4_plan.md, or mark the text as not planned yet.

**Test.** For Y4: a blocked change is withdrawn together with its replacement, then the old value returns. Only the replacement may apply.

**At HEAD.** Still present (specs/frt_sync.md:278, and the plan still does not mention it).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:docs`: F-001 (The plan for Y4 does not know that changes can be withdrawn)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- Nothing further.
