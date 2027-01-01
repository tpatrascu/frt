# Audit of `865f38a` · broker: save enough rows to outlast twenty dead stores

Commit of 2026-12-28, range `865f38a^..865f38a`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The test that kills 20 stores now saves 1,000 rows, so that the app is still busy at the last kill. This corrects F-001 of `c896782`. It checks as much as before.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/tests/b3.rs` (5) | R-01 |

## 3. Requirement compliance matrix

Source: the commit message.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The app is still saving at the last kill, and every row is there once | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b3.rs:512-528. If saving is ever faster than the kills, the test says "saved too fast" instead of waiting |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

None beyond those in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading, directly by the orchestrator because it is small. It was neither built nor tested.

**Not verified:**

- Whether 1,000 rows always fit into the time limit of the app on a slow computer. The test was not run.
