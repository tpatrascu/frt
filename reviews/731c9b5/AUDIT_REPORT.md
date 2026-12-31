# Audit of `731c9b5` · app fix the comparison with the store: DeviceKey instead of DeviceId

Commit of 2026-12-26, range `731c9b5^..731c9b5`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The commit does what its message says. The changed code was read completely, and nothing was found.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app-schema` | `crates/frt-app-schema/tests/same_as_store.rs` (4) | R-01, R-02 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | `same_as_store` compiles again after `DeviceId` was replaced | `sub:frt-app-schema` | Met | — | tests/same_as_store.rs:18, 280; `DeviceKey::from_u64_id` exists at crates/frt-sync/src/crypto.rs:263; no `DeviceId` is left in `crates` |
| R-02 | The comparison itself is not weakened | `sub:frt-app-schema` | Met | — | only the import and the identity value changed |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

none

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** not compiled or run
