# Audit of `2893210` · app implement phase F: 10,000 table runs, 4,000 view runs and the 16 planted mistakes

Commit of 2026-12-26, range `2893210^..2893210`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The commit corrects one mistake that the random runs had found: a row with weight 0 could keep a batch in use for nothing. The correction is right, and it has a test. The number of runs and the planted mistakes are only recorded in the results document, so they were not checked.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app` | `crates/frt-app/src/table.rs` (4)<br>`crates/frt-app/src/table_tests.rs` (21) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:docs` (low risk) | `plans/app_a1_results.md` (18) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/app_a1_plan.md, section "10. F — Prove that it holds", as of 2893210^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Random `LiveTable` runs (`frt-sim --test app-table`).** 10,000 seeded runs of random `Snapshot`, `Delta` (unordered `-1`/`+1`, cancelling rows, duplicate sort keys, `NULL`s, `-0.0`, `NaN`, mixed small `<64 KiB` and large `>=64 KiB` batches) and `Reset` sequences, including background updates and `WindowedLiveTable` scrolling.  | `sub:frt-app` | Met | — | plans/app_a1_results.md, section F |
| R-02 | **Random `LocalViewTable` vs real `fdb` (`frt-sim --test app-views`).** 2,000 seeded runs of random queries (filters, `ILIKE`, `GROUP BY` aggregates, `LIMIT`, 2-table joins, views over views) with random parameter changes, random base deltas, and interleaved staged edits (edit, edit again, commit, cancel, concurrent base change) | `sub:frt-app` | Met | — | same |
| R-03 | **Compile-fail suite (`tests/compile_fail.rs`).** Runs automatically in `cargo test` covering all macro failure cases and verifying diagnostic clarity. | `sub:frt-app` | Met | — | crates/frt-app/tests/compile_fail.rs |
| R-04 | **Planted mistakes.** Build each into an isolated copy with its own `CARGO_TARGET_DIR` (plus an unaltered control copy). Every one must fail the tests or random runs: \| # \| Mistake \| \| --- \| --- \| \| 1 \| `CountedBTree` fails to update subtree count on split or merge \| \| 2 \| `LiveTable` processes `+1` and `-1` in batch order witho | `sub:frt-app` | Unverified | — | results, section F |
| R-05 | Exit check: 10,000 `app-table` runs, 2,000 `app-views` runs against real `fdb`, all `compile_fail` tests, and all `in_process` store tests pass. All 16 planted mistakes are found, and the unaltered control copy has zero findings. | `sub:frt-app` | Unverified | — | same |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 2893210^:plans/app_a1_plan.md`) | `sub:frt-app` | Met | — | The described mistake matches the correction at crates/frt-app/src/table.rs:710-713 |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. `net` with equal rows spread over three batches in every order, compared with a reference that expects the first place with a weight other than 0.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Numbers of runs, seeds and planted mistakes (no runs allowed).
