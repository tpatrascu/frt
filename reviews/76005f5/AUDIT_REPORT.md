# Audit of `76005f5` · update fdb

Commit of 2026-12-26, range `76005f5^..76005f5`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The commit moves to a newer revision of fdb and gives its new errors a meaning in the store and in the exchange. No mistake was found. The new case `Panicked` is planned for a later step.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-sync` | `crates/frt-store/src/answer.rs` (3)<br>`crates/frt-store/src/app.rs` (4)<br>`crates/frt-store/src/housekeeping_tests.rs` (2)<br>`crates/frt-store/src/own.rs` (6)<br>`crates/frt-store/src/query_tests.rs` (22)<br>`crates/frt-store/src/rights_tests.rs` (9)<br>`crates/frt-store/src/write_tests.rs` (1)<br>`crates/frt-sync/src/errors.rs` (11) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:deps` (low risk) | `Cargo.lock` (4) | claims and pins |
| `sub:docs` (low risk) | `plans/improvements_for_fdb1_plan.md` (88)<br>`plans/store_s2_plan.md` (3)<br>`specs/frt_store.md` (2)<br>`specs/improvements_for_fdb1.md` (58) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb1_plan.md, section "2. A — Upgrade and keep the existing contracts", as of 76005f5.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Update `fdb` and `fdb-query` together in [Cargo.lock]. Keep both error matches exhaustive. A panic computing a view is a [view error in sync], so a failed commit is a device failure and never a replicated rejection. The [app answer] is `Internal`. Keep panic text in host diagnostics. | `sub:frt-store+frt-sync` | Met | — | Cargo.lock has both crates at 312142a; crates/frt-store/src/answer.rs:80; crates/frt-sync/src/errors.rs:118, 224 |
| R-02 | Change the [paused query test] to require all rows after another app's grant changes. Exercise `Busy` with a change to the querying app that still allows the query, and `Revoked` with lost access or removal. In [the stale statement test], change the same user's visible rows so an old statement really is stale. | `sub:frt-store+frt-sync` | Met | — | crates/frt-store/src/query_tests.rs:475-515; rights_tests.rs:368-381 |
| R-03 | In the [index retry test], checkpoint after the bulk delete. Otherwise the log can consume the space needed by the write that should trigger a retry. Keep the checks for an initial failure, no idle retry and eventual index creation. | `sub:frt-store+frt-sync` | Met | — | crates/frt-store/src/housekeeping_tests.rs:747. The other checks are unchanged |
| R-04 | FI-19 and FI-21 are available for [store S2]. When wiring its view readers, handle `EvictionReason::Panicked` separately from an ordinary query failure. Verify a failed in-memory view leaves other views and commits usable. FI-22 and FI-23 require no new FRT feature here. FI-26 is independent. | `sub:frt-store+frt-sync` | n/a | — | - |
| R-05 | Exit check: every phase leaves all checks passing | `sub:frt-store+frt-sync` | Unverified | — | - |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 76005f5^:plans/improvements_for_fdb1_plan.md`) | `sub:frt-store+frt-sync` | Met | — | The incompatible old database files are stated openly |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. A view that panics during a real batch save: the app gets `Internal`, the text is only in the host log, and the next batch is saved.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - The recorded test results.
