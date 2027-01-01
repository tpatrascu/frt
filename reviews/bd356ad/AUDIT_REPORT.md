# Audit of `bd356ad` · store s2 phase E: prove that live queries hold

Commit of 2026-12-28, range `bd356ad^..bd356ad`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Low

The random runs compare live queries with a model of their own, also with several apps and after crashes. Two checks can pass without having tested anything (F-001, F-002).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Live runs never check that the new events happen | `crates/frt-sim/src/main.rs:257` |
| F-002 | Low | Hostile test never checks that its 100 joins exist | `crates/frt-store/tests/hostile.rs:976` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-store` | `crates/frt-sim/src/apps.rs` (184)<br>`crates/frt-sim/src/followed.rs` (500)<br>`crates/frt-sim/src/main.rs` (9)<br>`crates/frt-sim/src/twins.rs` (139)<br>`crates/frt-store/src/follow.rs` (4)<br>`crates/frt-store/src/list_tests.rs` (14)<br>`crates/frt-store/src/live_limit_tests.rs` (106)<br>`crates/frt-store/src/live_tests.rs` (123)<br>`crates/frt-store/src/own.rs` (41)<br>`crates/frt-store/src/query_tests.rs` (24)<br>`crates/frt-store/src/reader.rs` (17)<br>`crates/frt-store/src/serve_tests.rs` (25)<br>`crates/frt-store/src/source.rs` (15)<br>`crates/frt-store/tests/closing.rs` (26)<br>`crates/frt-store/tests/hostile.rs` (172) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:docs` (low risk) | `plans/store_s2_plan.md` (2)<br>`plans/store_s2_results.md` (82) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/store_s2_plan.md, section "9. E — Prove that it holds", as of bd356ad^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Random runs** (`--test live`) with three apps in the simulation of S1: live queries, batches, changes of rights and roles, housekeeping, indexes, crashes. A simple version computes each query anew after each step. | `sub:frt-sim+frt-store` | Met | F-001 | crates/frt-sim/src/apps.rs:1244, 1332-1505, 1523; reference model in crates/frt-sim/src/followed.rs:64-190 |
| R-02 | **Twin test.** Extend the one from S1: two stores that differ only in hidden rows, hidden columns and other apps must send the same bundles. The number of a version may differ, as in S1. **New:** whether `Changed` comes must not depend on a change that the app cannot see. | `sub:frt-sim+frt-store` | Met | — | crates/frt-sim/src/twins.rs:495 (parts, IDs, weights, and "Changed" only for visible changes) |
| R-03 | **Hostile app.** Add to the test of S1: 100 expensive joins, views that are given up again and again, lists that change constantly, never calling `take`, never releasing a region. Another app has ten live queries and writes ten times per second. It must not get an error or an unwanted `Snapshot`, and no write may take longer tha | `sub:frt-sim+frt-store` | Partial | F-002 | crates/frt-store/tests/hostile.rs:823-989. The attacks run one after another. The view-failure phase makes only 2 edits, not 10 per second |
| R-04 | **Planted mistakes.** Each must be found by the runs or a test: \| # \| Mistake \| \| --- \| --- \| \| 1 \| Deliver one query up to a later version than the others \| \| 2 \| Begin to collect changes only after the snapshot \| \| 3 \| Do not drop the changes that the snapshot already contains \| \| 4 \| Merge by key and lose a row that occurs tw | `sub:frt-sim+frt-store` | Met | — | All named tests exist (waiting.rs:105/122, serve_tests.rs:336/399/490, live_tests.rs:361/391, list_tests.rs:21/145). The planted copies are not in the repository |
| R-05 | Exit check: 10,000 random runs and 100,000 twin runs without a failure, all mistakes found, and nothing in an unaltered copy. | `sub:frt-sim+frt-store` | Unverified | — | The counts exist only in plans/store_s2_results.md |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show bd356ad^:plans/store_s2_plan.md`) | `sub:frt-sim+frt-store` | Met | — | The description matches the code. No unmet requirement is hidden |

## 4. Canonical findings

### F-001 · Low · Live runs never check that the new events happen

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim+frt-store` / R-01
- **Location:** `crates/frt-sim/src/main.rs:257`

**Issue.** `--test live` now also runs `apps::run_live` and prints its counters, but passes only `live.too_rare()` to the "happened too rarely" check. If a change stops "told of a change", "live queries revoked" or "live queries after a crash" from ever occurring, 10,000 live runs still pass. `--test apps` does check these names, but only from 1,000 runs on. The results record it with 500 runs.

**Evidence.** main.rs:230 `run_live(&mut apps)` → main.rs:253-257 uses `live.too_rare()` only → threshold `options.runs >= 1_000` in the same function.

**Fix.** Also append `apps.too_rare()` for `Test::Live`.

**Test.** Force one counter to 0 and expect a 1,000-run live sweep to fail.

**At HEAD.** Still present (crates/frt-sim/src/main.rs:306)

### F-002 · Low · Hostile test never checks that its 100 joins exist

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `test-gap` / `sub:frt-sim+frt-store` / R-03
- **Location:** `crates/frt-store/tests/hostile.rs:976`

**Issue.** `Group::add` only queues a wish. The test asserts the 101st `Busy`, then edits for 3 s. If every join ended at once (`Revoked`, `Invalid`, `TooLarge`), the load would be zero and the test would still pass.

**Evidence.** hostile.rs:977 `add` → inbox.rs `add` returns before any job → no later check of views or answers.

All places: crates/frt-store/tests/hostile.rs:976-988

**Fix.** Before the timed loop, wait until the store has at least one view of app 3, and check that some still exist afterwards.

**Test.** The same assertion.

**At HEAD.** Still present (crates/frt-store/tests/hostile.rs:965-988)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (Live runs never check that the new events happen); F-002 (Hostile test never checks that its 100 joins exist)

## 6. High-leverage tests to add

1. Twins: keep the groups open across `change_grant` and compare the `Ended`/`Snapshot` parts. Today both watches are dropped first (twins.rs:1063).
2. Hostile: all four live attacks at once, with ten edits per second throughout.
3. Closing the store with queued streams and jobs in every state, then reopening it.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- All run counts, and the claim that the planted mistakes were found.
