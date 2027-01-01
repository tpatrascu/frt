# Audit of `2893210` · app implement phase F: 10,000 table runs, 4,000 view runs and the 16 planted mistakes

Commit of 2026-12-26, range `2893210^..2893210`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass** · no findings

The commit records long random runs of the app library and corrects the one mistake that they found. A row with weight 0 could count as the place of an equal row in `LiveTable`, and so the wrong batch counted as used. `net` now ignores such rows in both of its loops. The correction is complete and has a test that fails without it. I found no defect.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app` | `crates/frt-app/src/table.rs` (4)<br>`crates/frt-app/src/table_tests.rs` (21) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:docs` (low risk) | `plans/app_a1_results.md` (18) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/app_a1_plan.md, section "10. F — Prove that it holds", as of 2893210^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Random `LiveTable` runs (`frt-sim --test app-table`).** 10,000 seeded runs of random `Snapshot`, `Delta` (unordered `-1`/`+1`, cancelling rows, duplicate sort keys, `NULL`s, `-0.0`, `NaN`, mixed small `<64 KiB` and large `>=64 KiB` batches) and `Reset` sequences, including background updates and `WindowedLiveTable` scrolling.  | `sub:frt-app` | Met | — | crates/frt-sim/src/app_table.rs and crates/frt-sim/src/app_window.rs cover all named kinds of bundles, and crates/frt-sim/src/app_table.rs:73 fails if one is rare. The number of runs is only in plans/app_a1_results.md, section F |
| R-02 | **Random `LocalViewTable` vs real `fdb` (`frt-sim --test app-views`).** 2,000 seeded runs of random queries (filters, `ILIKE`, `GROUP BY` aggregates, `LIMIT`, 2-table joins, views over views) with random parameter changes, random base deltas, and interleaved staged edits (edit, edit again, commit, cancel, concurrent base change) | `sub:frt-app` | Met | — | crates/frt-sim/src/app_views.rs:33-150 has all named kinds of views, compared with fdb. The queries are fixed, and only their values, rows and changes are random. plans/app_a1_results.md:131 says so openly |
| R-03 | **Compile-fail suite (`tests/compile_fail.rs`).** Runs automatically in `cargo test` covering all macro failure cases and verifying diagnostic clarity. | `sub:frt-app` | Met | — | crates/frt-app/tests/compile_fail.rs:606 runs in `cargo test` and checks message and place of each case |
| R-04 | **Planted mistakes.** Build each into an isolated copy with its own `CARGO_TARGET_DIR` (plus an unaltered control copy). Every one must fail the tests or random runs: \| # \| Mistake \| \| --- \| --- \| \| 1 \| `CountedBTree` fails to update subtree count on split or merge \| \| 2 \| `LiveTable` processes `+1` and `-1` in batch order witho | `sub:frt-app` | Unverified | — | Only plans/app_a1_results.md:182 tells about the 16 mistakes in 22 variants |
| R-05 | Exit check: 10,000 `app-table` runs, 2,000 `app-views` runs against real `fdb`, all `compile_fail` tests, and all `in_process` store tests pass. All 16 planted mistakes are found, and the unaltered control copy has zero findings. | `sub:frt-app` | Unverified | — | The tests exist, among them 16 in crates/frt-app/tests/in_process.rs. I did not run anything |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 2893210^:plans/app_a1_plan.md`) | `sub:frt-app` | Met | — | The described mistake is the one that crates/frt-app/src/table.rs:710-713 corrects. The commit changes neither plan nor specs |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Call `net` with the same row in three batches, in every order and with weights 0, 1 and -1. The batch that counts as used must be the one of the first place with a weight other than 0.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The seeds, steps, comparisons and planted mistakes in the results document, because the audit runs nothing.
