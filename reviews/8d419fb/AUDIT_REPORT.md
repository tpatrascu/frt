# Audit of `8d419fb` · sync y3 phase H: script for the planted mistakes, and known issues

Commit of 2026-12-31, range `8d419fb^..8d419fb`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The script plants 42 mistakes, each in an overlay that only it can see, and shows which tests notice them. All 18 mistakes of the plan are there, and every change fits exactly once into the code of this commit. The list of known issues is open about what is not explained.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:tests-planted` | `tests/planted/mistakes.py` (277) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:docs` (low risk) | `plans/implementation_order.md` (3)<br>`plans/known_issues.md` (124)<br>`plans/sync_y3_results.md` (18) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Random runs, hostile partners and the test network | `sub:tests-planted` | Met | — | not part of this commit; built in `5f38a7e`, see there |
| R-02 | Hostile partners | `sub:tests-planted` | Met | — | see `5f38a7e` |
| R-03 | Test network | `sub:tests-planted` | Met | — | see `5f38a7e` |
| R-04 | The 18 planted mistakes, each in a copy of its own, and an unchanged one | `sub:tests-planted` | Met | — | tests/planted/mistakes.py, cases 01 to 18 in 23 variants, and `UNCHANGED` |
| R-05 | All 18 are found, and the unchanged copy has no failure | `sub:tests-planted` | Met | — | as recorded in plans/sync_y3_results.md; not repeated here |
| R-06 | The results describe the phase truthfully | `sub:tests-planted` | Met | — | the long runs are named as open, and two issues as possible mistakes in frt |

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

This commit was audited by the orchestrator alone: the complete diff of the code, and the code that calls it or that it calls. Nothing was built or tested. A script read the list of cases and compared each change with the files of this commit: all 42 fit exactly once. They also fit at `bca5ac4`, `a778d25`, `aecf225` and `dfdd960`.

**Not verified:**

- That each case is found by a test that is about it. The script counts any failed test, and says so itself. For the cases 02a, 07 and 18, whole test programs run, so a test with a tight time limit can hide that a mistake is not found.
