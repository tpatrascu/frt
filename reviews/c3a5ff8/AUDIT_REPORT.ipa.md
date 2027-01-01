# Audit of `c3a5ff8` · FDB2 A: pin the paired P5 crates and update recovery fixtures

Commit of 2026-12-27, range `c3a5ff8^..c3a5ff8`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

A new version of fdb. The payload of `RecoveryRequired` has changed, and only two tests build this error themselves. The code matches `RecoveryRequired(_)` everywhere.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-sync` | `crates/frt-store/src/reopen_tests.rs` (2)<br>`crates/frt-sync/src/errors.rs` (2) | R-01 |
| `sub:deps` (low risk) | `Cargo.lock` (4) | claims and pins |
| `sub:docs` (low risk) | `plans/improvements_for_fdb2_results.md` (18) | R-02 |

## 3. Requirement compliance matrix

Source: `specs/improvements_for_fdb2.md`, section 1 "Build and update the affected tests". The plan was only added in `b4f0a21`.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | `fdb` and `fdb-query` come from the same commit, and the two tests follow | `sub:frt-store+frt-sync` | Met | — | crates/frt-store/src/reopen_tests.rs:21, crates/frt-sync/src/errors.rs:235. Both crates are at `aaaf375` |
| R-02 | The results name what was checked in fdb | `sub:docs` | Met | — | plans/improvements_for_fdb2_results.md, "A — Dependency pair" |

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

- The checks named in the results were not repeated.
