# Audit of `a49c12b` · Update fdb: it plans prepared queries again as tables grow

Commit of 2026-12-31, range `a49c12b^..a49c12b`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The commit takes over a newer version of fdb that the commit before it needs. All four packages of fdb have the same version. Because of the order, `16f2a78` alone runs with an fdb that lacks what it relies on.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:deps` | `Cargo.lock` (9) | R-01, R-02 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The version exists and is the same for all packages of fdb | `sub:deps` | Met | — | `6b7bcbc` for fdb, fdb-query, fdb-udf and fdb-udf-worker |
| R-02 | Consequences for existing databases | `sub:deps` | Met | — | the source of both versions names the same formats, PAXDB001 to PAXDB004 |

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

**Not verified:**

- That the tests pass with this version. The commit does not say so.
