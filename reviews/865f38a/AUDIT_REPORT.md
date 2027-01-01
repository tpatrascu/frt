# Audit of `865f38a` · broker: save enough rows to outlast twenty dead stores

Commit of 2026-12-28, range `865f38a^..865f38a`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The test saves enough rows now to outlast twenty kills. On a faster computer it fails with a clear message instead of passing without a check.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/tests/b3.rs` (5) | R-01 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Saving outlasts twenty kills | `sub:frt-broker` | Met | — | b3.rs:513. About 30 rows per kill gives about 600 of 1,000 |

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

**Not verified:** the rate on faster computers. If saving is too fast, the assertion "saved too fast" fails visibly.
