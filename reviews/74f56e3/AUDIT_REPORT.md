# Audit of `74f56e3` · update fdb to ef91c6e

Commit of 2026-12-28, range `74f56e3^..74f56e3`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The new error of fdb has a meaning in store and sync, and the paths that were read in fdb handle it themselves.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-sync` | `crates/frt-store/src/answer.rs` (2)<br>`crates/frt-sync/src/errors.rs` (2) | R-01, R-02, R-03 |
| `sub:deps` (low risk) | `Cargo.lock` (8) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | `TopKNeedsRows` has a meaning in store and sync | `sub:frt-store+frt-sync` | Met | — | crates/frt-store/src/answer.rs:124 (`Internal`), crates/frt-sync/src/errors.rs:141 (`View`) |
| R-02 | fdb handles it itself | `sub:frt-store+frt-sync` | Met | — | fdb ef91c6e src/db/views.rs:908 and 1053 (fills again), src/db/view_replication.rs `repair` (expires the epoch) |
| R-03 | LIMIT views keep only a prefix; 0.2 MB with 10 million rows | `sub:frt-store+frt-sync` | Unverified | — | - |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. A live `ORDER BY ... LIMIT` query while commits delete more top rows than the spare ones, compared with a fresh query after each bundle.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The memory figure, and the handling in fdb's src/db/view_recovery.rs:315, which I did not read in full.
