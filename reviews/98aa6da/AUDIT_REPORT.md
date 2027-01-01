# Audit of `98aa6da` · plans: accept the decisions of Y3 and say what other plans can build on

Commit of 2026-12-28, range `98aa6da^..98aa6da`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The commit accepts the decisions of Y3 and says which calls, messages and states other plans can rely on. One of the fixed calls, leaving a space, had no design at that time (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Leaving is promised to other plans without a design | `plans/sync_y3_plan.md:166` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/implementation_order.md` (4)<br>`plans/sync_y3_plan.md` (65) | R-01, R-02, R-03 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Accepted decisions are recorded everywhere | `sub:docs` | Met | — | plans/sync_y3_plan.md, plans/implementation_order.md |
| R-02 | What is fixed can be built | `sub:docs` | Partial | F-001 | plans/sync_y3_plan.md, section 3.1 |
| R-03 | What is not fixed is named | `sub:docs` | Met | — | last paragraph of section 3.1 |

## 4. Canonical findings

### F-001 · Low · Leaving is promised to other plans without a design

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:docs` / R-02
- **Location:** `plans/sync_y3_plan.md:166`

**Issue.** `Leave(space)` is in the list of calls that "Y3 delivers in this form". But a removal begins a new epoch, and its author makes the key. A device that removes itself would know the key that shuts it out. U2 and B4 were to be planned on this call.

**Evidence.** plans/sync_y3_plan.md:166 → a removal creates the key (section "B", number 2). See also `a152c14` F-002.

**Fix.** A signed request that a device of an owner carries out.

**At HEAD.** Fixed: D11 since `40873bb`, built in `ded3cbc`.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:architecture`: F-001 (Leaving is promised to other plans without a design)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by the orchestrator alone, because it is small: the complete diff, the places that it refers to, and all links and anchors in the changed documents, which a script checked. Nothing was built or tested.

**Not verified:** nothing further.
