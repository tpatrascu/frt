# Audit of `2a0e6ce` · update fdb to ceda72d

Commit of 2026-12-28, range `2a0e6ce^..2a0e6ce`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The new errors of fdb have a meaning in store and sync, native functions stay off, and only the sandbox of the store allows `sync_file_range`.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:glue-bundle` | `crates/frt-app-schema/src/dml.rs` (2)<br>`crates/frt-app-schema/src/params.rs` (2)<br>`crates/frt-app-schema/src/parse.rs` (6)<br>`crates/frt-app-schema/src/split_tests.rs` (4)<br>`crates/frt-app/src/query.rs` (2)<br>`crates/frt-broker/src/store_host.rs` (48)<br>`crates/frt-sandbox/src/profiles.rs` (7)<br>`crates/frt-sim/tests/fdb_facts.rs` (24)<br>`crates/frt-store/src/answer.rs` (5)<br>`crates/frt-store/src/app_schema.rs` (2)<br>`crates/frt-store/src/reader.rs` (47)<br>`crates/frt-store/src/shape.rs` (5)<br>`crates/frt-store/src/shape_tests.rs` (2)<br>`crates/frt-sync/src/errors.rs` (6) | R-01, R-02, R-03, R-04, R-05 |
| `sub:deps` (low risk) | `Cargo.lock` (19) | claims and pins |
| `sub:docs` (low risk) | `plans/improvements_for_fdb2_results.md` (75)<br>`specs/frt_sandbox.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The reader uses `look_ahead` | `sub:glue-bundle` | Met | — | reader.rs:692. fdb checks rights and cancellation again when it hands out the kept batch (fdb src/sql/executor.rs `next_batch_inner`) |
| R-02 | Queries are checked without native functions | `sub:glue-bundle` | Met | — | every changed `LocalQuery::new` call passes `None` |
| R-03 | New errors have a meaning in sync and store | `sub:glue-bundle` | Met | — | answer.rs:56, 124-125; errors.rs:140-142, 165 |
| R-04 | The store sandbox allows `sync_file_range` | `sub:glue-bundle` | Met | — | profiles.rs:613, only in the store's extra entries |
| R-05 | The self-test writes enough to notice a refusal | `sub:glue-bundle` | Met | — | store_host.rs:934, 1073 |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

a store sandbox test that refuses `sync_file_range` and expects the self-test to fail.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** that a checkpoint in the self-test really exceeds 64 changed pages. The document cites `strace`.
