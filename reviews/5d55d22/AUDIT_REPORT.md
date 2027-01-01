# Audit of `5d55d22` · specs: live_query! checks keys, the store merges changes by the whole row

Commit of 2026-12-26, range `5d55d22^..5d55d22`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The specifications and the plan agree that `live_query!` checks the keys and that the store merges changes by the whole row.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/app_a1_plan.md` (21)<br>`specs/frt_design_v1.md` (4)<br>`specs/frt_store.md` (17) | R-01 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Specs and plan describe the same division of work | `sub:docs` | Met | — | specs/frt_store.md:158 |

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

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** how the uniqueness rule treats `-0.0` and `0.0` in fixed floating-point columns.
