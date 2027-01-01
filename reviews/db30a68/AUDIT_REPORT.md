# Audit of `db30a68` · broker: kill the closed app that never saves, and do not let it leave

Commit of 2026-12-28, range `db30a68^..db30a68`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The test uses an app now that only the kill can end, so it no longer passes because the app left by itself.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/tests/b3.rs` (6) | R-01, R-02 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Only the kill can end the app that never saves | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b3.rs:984; `spin` never returns (crates/frt-broker/src/bin/frt-b1-app.rs:401), while `hold` ends with the channel (694) |
| R-02 | A failure names the launch and its status | `sub:frt-broker` | Met | — | b3.rs:1008-1009 |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. Assert that the status of launches 1 and 2 is exactly SIGKILL, not just "no success".

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- "14 of 240" and "passed 480 times".
