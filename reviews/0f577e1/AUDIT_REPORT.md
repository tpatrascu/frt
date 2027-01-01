# Audit of `0f577e1` · sync y3 phase H: results on the current main

Commit of 2026-12-31, range `0f577e1^..0f577e1`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The commit writes down all checks of phase H on the current code, also the ones that failed. The table in the results says that one failing test "can be a real mistake", but the plans call the phase done except for the long runs (F-001). It was a real mistake.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The plans hide a failing test that showed a real mistake | `plans/implementation_order.md:31` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/implementation_order.md` (2)<br>`plans/sync_y3_plan.md` (2)<br>`plans/sync_y3_results.md` (51) | R-01, R-02, R-03 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | All checks of phase H are recorded, also those that failed | `sub:docs` | Met | — | 1,345 passed and 6 failed; 41 of 42 planted mistakes, and why the last one is not needed |
| R-02 | The state in the plans agrees with the results | `sub:docs` | Partial | F-001 | plans/implementation_order.md, plans/sync_y3_plan.md:8 |
| R-03 | References are valid | `sub:docs` | Met | — | 113 links and anchors, none broken |

## 4. Canonical findings

### F-001 · Low · The plans hide a failing test that showed a real mistake

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-02
- **Location:** `plans/implementation_order.md:31`

**Issue.** `apps_that_are_killed_leave_both_sides_equal` failed in 31 of 940 runs: both sides had different rows. That is the main promise of synchronization. The order of work and the plan of Y3 say "done, except for the long random runs" and do not name it. Whoever reads only these begins with phase I.

**Evidence.** plans/sync_y3_results.md, "Tests that fail now and then" → plans/implementation_order.md, row Y3

**Fix.** Name open failures in the state of the step, and link to them.

**At HEAD.** Solved: `a778d25` found and corrected a real cause, messages that were ignored above the limit.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:docs`: F-001 (The plans hide a failing test that showed a real mistake)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by the orchestrator alone, because it is small: the complete diff, the places that it refers to, and all links and anchors in the changed documents, which a script checked. Nothing was built or tested.

**Not verified:**

- All numbers of runs and tests. Nothing was repeated.
