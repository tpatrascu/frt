# Audit of `8098b67` · FDB2 I: find rows by key and write them without batches in between

Commit of 2026-12-27, range `8098b67^..8098b67`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

Rows are found by key and written without batches in between, and the rights are checked as before. One comment sits on the wrong function (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Doc comment of the rights measurement sits on the wrong function | `crates/frt-sim/examples/store_times.rs:749` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-store+frt-sync` | `crates/frt-sim/examples/store_times.rs` (93)<br>`crates/frt-sim/tests/fdb_facts.rs` (96)<br>`crates/frt-store/src/app.rs` (138)<br>`crates/frt-store/src/own.rs` (4)<br>`crates/frt-store/src/rights_tests.rs` (57)<br>`crates/frt-sync/src/tx_fdb.rs` (69) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:docs` (low risk) | `plans/improvements_for_fdb2_results.md` (65)<br>`specs/frt_store.md` (2)<br>`specs/frt_sync.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb2_plan.md, section "10. I — Change the write path where profiling justifies it (FI-38)", as of 8098b67^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Replace `KnownTable::by_key` and `Checker::read`'s prepared lookup in [app.rs] with the app session's `get_by_key`. Use `get_many_by_key` only for independent keys sharing a snapshot. Preserve readable-column order, hidden-row absence, the bit-exact key check, rights invalidation and bounded retries. Compare results with paramet | `sub:frt-sim+frt-store+frt-sync` | Met | — | app.rs:662 (exact key check kept). `get_many_by_key` is not used |
| R-02 | Feed weighted row slices to `check_zset_rows` for checking and `apply_zset_rows` for provisional writes through `Own::apply` and durable writes in `FdbTx::write_portion`. The app sees only its visible columns. Sync writes complete rows. Preserve old/new weights, unique-value swaps within one portion, rollback, cancellation, faul | `sub:frt-sim+frt-store+frt-sync` | Met | — | app.rs:781, own.rs `apply`, tx_fdb.rs:306, 361, 951 |
| R-03 | Reuse the checker's existing target cache with session validity checks. Cache sync targets separately by table and database. On a miss or invalidation resolve the target and run `check_unique` before caching. Skip repeated `list_indexes` only if validity covers all relevant index changes. Still handle `IngestTargetInvalid` betwe | `sub:frt-sim+frt-store+frt-sync` | Partial | — | sync targets are not cached (tx_fdb.rs `targets`). The results give the remaining cost as about 1 µs of 270 |
| R-04 | Compare old and new results for preview, submit, conflicts, duplicates that cancel, additional unique indexes, index churn, hidden columns and revoked rights. Run write, statement, crash and twin tests. Record any deferred change with its profile and remaining cost.  | `sub:frt-sim+frt-store+frt-sync` | Met | — | rights_tests.rs:415, fdb_facts.rs:119 |
| R-05 | Exit check: every phase leaves all checks passing | `sub:frt-sim+frt-store+frt-sync` | Unverified | — | — |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 8098b67^:plans/improvements_for_fdb2_plan.md`) | `sub:frt-sim+frt-store+frt-sync` | Met | — | — |

## 4. Canonical findings

### F-001 · Low · Doc comment of the rights measurement sits on the wrong function

- **Severity / Confidence / Category / Slice / Req:** Low / Confidence / `architecture` / `sub:frt-sim+frt-store+frt-sync` / —
- **Location:** `crates/frt-sim/examples/store_times.rs:749`

**Issue.** "The same change on every way through the store, without waiting for the disk." now begins the doc of `worked()`, which reads CPU time. Readers get a wrong description. Behaviour is not affected.

**Evidence.** `worked` was inserted between the old comment and `fn rights` (:749-751).

**Fix.** Delete line 749.

**Test.** None needed.

**At HEAD.** Still present (crates/frt-sim/examples/store_times.rs:779)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:architecture`: F-001 (Doc comment of the rights measurement sits on the wrong function)

## 6. High-leverage tests to add

build or drop an index between `targets` and `apply_zset_rows`, and check that the write is repeated and correct.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** the 9 % gain.
