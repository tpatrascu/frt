# Audit of `310f1c2` · agents: only the user starts the long random runs

Commit of 2026-12-31, range `310f1c2^..310f1c2`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The commit adds the rule that only the user starts the long random runs, and what to do if a plan asks for them. The results of Y3 link to it.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `AGENTS.md` (7)<br>`plans/sync_y3_results.md` (2) | R-01, R-02 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The rule says which runs it means and which are allowed | `sub:docs` | Met | — | AGENTS.md, "Long random runs" |
| R-02 | Exit checks of plans do not contradict it | `sub:docs` | Met | — | AGENTS.md: "This also applies if the exit check of a plan asks for them" |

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

This commit was audited by the orchestrator alone, because it is small: the complete diff, the places that it refers to, and all links and anchors in the changed documents, which a script checked. Nothing was built or tested.

**Not verified:** nothing further.
