# Audit of `db30a68` · broker: kill the closed app that never saves, and do not let it leave

Commit of 2026-12-28, range `db30a68^..db30a68`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

In one case of a test, the app could end by itself just before the kill arrived. It now uses `spin`, so only the kill can end it. The check of the exit status stays as strict, and its message is better.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/tests/b3.rs` (6) | R-01 |

## 3. Requirement compliance matrix

Source: the commit message.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The app that never saves can only end by being killed | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b3.rs:984-985. `hold` ends when the channel closes (src/bin/frt-b1-app.rs:694), `spin` does not (:612) |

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

- The 480 runs named in the message were not repeated.
