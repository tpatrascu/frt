# Audit of `6154291` · store: a setting for native functions, off by default

Commit of 2026-12-28, range `6154291^..6154291`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

Native functions of fdb get a setting that is off by default. The test shows with an empty file whether fdb refuses because functions are off or because the file is wrong, and does so twice after opening again.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store` | `crates/frt-store/src/store.rs` (31) | R-01, R-02 |
| `sub:docs` (low risk) | `specs/frt_store.md` (1) | R-03 |

## 3. Requirement compliance matrix

Source: the commit message.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Off by default, and set for each database when it is opened | `sub:frt-store` | Met | — | crates/frt-store/src/store.rs:51-54, :81, :142 |
| R-02 | The setting is not stored in the database | `sub:frt-store` | Met | — | crates/frt-store/src/store.rs:404-427 opens the same folder with both values in turn |
| R-03 | The spec names the setting and what is still open | `sub:docs` | Met | — | specs/frt_store.md |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. When something uses the setting: a function that was added while it was on must not run after opening with it off.

## 7. Validation results and unverified areas

This commit was audited by reading, directly by the orchestrator because it is small. It was neither built nor tested.

**Not verified:**

- Only creating a function is tested, not running one that is already in the database. fdb is responsible for that.
