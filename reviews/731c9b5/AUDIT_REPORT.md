# Audit of `731c9b5` · app fix the comparison with the store: DeviceKey instead of DeviceId

Commit of 2026-12-26, range `731c9b5^..731c9b5`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass** · no findings

The commit repairs the test `same_as_store`, which still used the removed type `DeviceId`. It now uses `DeviceKey::from_u64_id(1)` in the two affected places. The statements, the expected results and the assertions are unchanged. I found no defect.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app-schema` | `crates/frt-app-schema/tests/same_as_store.rs` (4) | R-01, R-02 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | `same_as_store` compiles again after `DeviceId` was replaced | `sub:frt-app-schema` | Met | — | crates/frt-app-schema/tests/same_as_store.rs:18, 280. `DeviceKey::from_u64_id` is public and always compiled (crates/frt-sync/src/crypto.rs:263), `Identity.device` is a `DeviceKey` (crates/frt-store/src/own.rs:53), `Store::create_space` takes one (crates/frt-store/src/store.rs:224), and no `DeviceId` is left in `crates` |
| R-02 | The comparison itself is not weakened | `sub:frt-app-schema` | Met | — | Only the import and the value of the identity changed. All statements and assertions of the test are the same |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- None.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- I did not compile or run the test, because the audit is read only.
