# Audit of `74f56e3` · update fdb to ef91c6e

Commit of 2026-12-28, range `74f56e3^..74f56e3`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

A new version of fdb with one new error, `TopKNeedsRows`. Both places that sort errors have no wildcard, so the build required a decision. If the error ever arrives, it counts as a problem of this device while committing, and as `Internal` for an app. Neither stops a space for good.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-sync` | `crates/frt-store/src/answer.rs` (2)<br>`crates/frt-sync/src/errors.rs` (2) | R-01 |
| `sub:deps` (low risk) | `Cargo.lock` (8) | claims and pins |

## 3. Requirement compliance matrix

Source: the commit message.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | `TopKNeedsRows` has a meaning in sync and in the store | `sub:frt-store+frt-sync` | Met | — | crates/frt-sync/src/errors.rs:141 (`Class::View`), crates/frt-store/src/answer.rs:124 |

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

- That fdb always handles the error itself, and the 0.2 MB for `LIMIT 20` over 10 million rows. The commit has no test for either.
