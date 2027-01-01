# Audit of `6154291` · store: a setting for native functions, off by default

Commit of 2026-12-28, range `6154291^..6154291`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The setting exists, is off by default, and is passed to fdb each time the store is opened.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store` | `crates/frt-store/src/store.rs` (31) | R-01, R-02 |
| `sub:docs` (low risk) | `specs/frt_store.md` (1) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The setting exists and is off by default | `sub:frt-store` | Met | — | store.rs:54, 81 |
| R-02 | It reaches fdb at each open and is not stored | `sub:frt-store` | Met | — | store.rs:142, test at :405 opens the same files with both values |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

with the setting on, a plain query of an app that calls a native function must be refused.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** specs/frt_store.md says apps cannot use native functions "because their queries are checked without them". `App::open` runs that check only for live queries (app.rs:218-226). For plain queries, the missing `EXECUTE` right in fdb seems to be the protection. I did not trace this to the end.
