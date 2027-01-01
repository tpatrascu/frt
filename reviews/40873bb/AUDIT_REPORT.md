# Audit of `40873bb` · plans and specs: decisions for Y3 and Y4

Commit of 2026-12-29, range `40873bb^..40873bb`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium

The commit brings the decisions for Y3 and Y4 into the specifications: leaving, moving the home without the old one, signed receipts, and long absence. What is not built is marked. A device that comes back after a long time takes a copy from any member and replaces its own rows with it, although such a copy is not proven (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A returning device lets any member replace its rows | `specs/frt_sync.md:348` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/implementation_order.md` (5)<br>`plans/sync_y3_plan.md` (15)<br>`plans/sync_y4_plan.md` (14)<br>`specs/frt_app.md` (2)<br>`specs/frt_design_v1.md` (10)<br>`specs/frt_sync.md` (78) | R-01, R-02, R-03, R-04 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The decisions are in all specifications that they change | `sub:docs` | Met | — | specs/frt_sync.md, specs/frt_app.md, specs/frt_design_v1.md |
| R-02 | What is decided and not built is marked | `sub:docs` | Met | — | "(Y4)" in specs/frt_sync.md, and its status line |
| R-03 | A hostile member gains nothing by the new rules | `sub:docs` | Partial | F-001 | receipts are signed; copies are not |
| R-04 | References are valid | `sub:docs` | Met | — | 337 links and anchors, none broken |

## 4. Canonical findings

### F-001 · Medium · A returning device lets any member replace its rows

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-03
- **Location:** `specs/frt_sync.md:348`

**Issue.** After 30 days, or when it is 100 MB behind, a device gets a new copy "as when joining", from a partner that has one. It compares it with its own and writes what is different. The checkpoint of the home proves the log and not the rows, members or roles. So a member who can only read can wait until the laptop of somebody else has been off for a month, and give it a copy with changed rows and roles. Until now, only new devices were open to this. The same way is used after moving the home and to repair a copy. Section 12 still says that every device refuses a change without the role.

**Evidence.** specs/frt_sync.md:348 ("gets a new copy, as when joining … writes only what is different") → `f92446a` F-001, where a changed role in a copy was reproduced

**Fix.** Let the home sign a digest of rows, members and devices with each checkpoint, and check a copy against it before anything is written.

**Test.** A reader gives a returning device a copy with one changed row and one changed role. Nothing may be written.

**At HEAD.** Still present in the specification. Y4 is not built, so this can be solved before.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (A returning device lets any member replace its rows)

## 6. High-leverage tests to add

A returning device and a hostile partner, as in F-001, should be an exit check of Y4.

## 7. Validation results and unverified areas

This commit was audited by the orchestrator alone, because it is small: the complete diff, the places that it refers to, and all links and anchors in the changed documents, which a script checked. Nothing was built or tested.

**Not verified:**

- The numbers of the simulation with 1,000 devices.
