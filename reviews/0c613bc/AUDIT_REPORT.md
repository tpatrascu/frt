# Audit of `0c613bc` · store s1: enable regressions and record verification

Commit of 2026-12-27, range `0c613bc^..0c613bc`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Low

The four tests that waited for fdb run by default. The new measurement misses the limit of 8 ms without expensive queries, and the plan did not present this as a decision (F-001, decided since). One test lost its only limit on wakeups (F-002).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Newly missed 8 ms gate was not put to the user | `plans/store_s1_plan.md:9` |
| F-002 | Low | Deadline test lost its only limit on wakeups | `crates/frt-store/src/limits.rs:213` |
| F-003 | Low | Comments still describe fdb defects that are fixed | `crates/frt-store/src/write_tests.rs:647` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-store` | `crates/frt-sim/src/twins.rs` (57)<br>`crates/frt-store/src/housekeeping_tests.rs` (1)<br>`crates/frt-store/src/limits.rs` (16)<br>`crates/frt-store/src/query_tests.rs` (1)<br>`crates/frt-store/src/write_tests.rs` (1)<br>`crates/frt-store/tests/hostile.rs` (1)<br>`crates/frt-store/tests/idle.rs` (6) | R-01, R-02, R-03, R-04, R-05 |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/store_s1_plan.md` (5)<br>`plans/store_s1_results.md` (48)<br>`plans/store_s2_plan.md` (2)<br>`specs/frt_store.md` (4) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The four tests that waited for fdb run by default | `sub:frt-sim+frt-store` | Met | F-003 | `#[ignore]` removed in housekeeping_tests.rs, query_tests.rs, write_tests.rs and hostile.rs |
| R-02 | The twin runs accept no known difference | `sub:frt-sim+frt-store` | Met | — | frt-sim/src/twins.rs `compare`; `is_known` and its counter are gone |
| R-03 | The minute-long idle test ignores the harness's message | `sub:frt-sim+frt-store` | Met | — | tests/idle.rs:49-67 |
| R-04 | The deadline test no longer counts during registration | `sub:frt-sim+frt-store` | Met | F-002 | limits.rs:208-228 |
| R-05 | Verification is recorded truthfully | `sub:frt-sim+frt-store` | Partial | F-001 | plans/store_s1_results.md:520-560 |

## 4. Canonical findings

### F-001 · Low · Newly missed 8 ms gate was not put to the user

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:docs` / R-05
- **Location:** `plans/store_s1_plan.md:9`

**Issue.** Line 282 says the design has to change before S2 if a change takes more than 8 ms p99. The acceptance in line 7 covers only expensive queries. This commit records 10.97 and 10.61 ms without them (3.8 ms before), yet line 9 says "Waiting on you: nothing" and the S2 plan marks its dependency "done". The old claim "Without expensive queries, the target of 8 ms holds" stays uncorrected. The miss itself is stated openly.

**Evidence.** store_s1_plan.md:282 → :7 → store_s1_results.md:538-543 against :301.

**Fix.** List the decision under "Waiting on you", and add a pointer at results line 301.

**Test.** None, documentation.

**At HEAD.** Fixed for the decision (accepted on 2026-12-28); the old sentence is still at plans/store_s1_results.md:301

### F-002 · Low · Deadline test lost its only limit on wakeups

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `test-gap` / `sub:frt-sim+frt-store` / R-04
- **Location:** `crates/frt-store/src/limits.rs:213`

**Issue.** The old test required fewer than 100 looks for 1,000 cancelled deadlines. The new one checks only that the thread settles afterwards. If `at()` woke the thread every time, which the comment at 90-91 calls a waste, no test would fail. The results explain the new starting point, but not that the limit was removed.

**Evidence.** `at` 92-95 notifies when `looks_at` is `None` → `watch` 40, 51 sets it to `None` whenever the deadline was already cancelled → the next `at` notifies again. So very short calls can each cause a wakeup.

All places: crates/frt-store/src/limits.rs:213-226

**Fix.** Bring back a limit for the normal pattern.

**Test.** Keep one deadline open, register and drop 1,000 later ones, and assert that `looks` grows by at most 2.

**At HEAD.** Still present (crates/frt-store/src/limits.rs, `the_thread_sleeps_without_deadlines`)

### F-003 · Low · Comments still describe fdb defects that are fixed

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-sim+frt-store` / R-01
- **Location:** `crates/frt-store/src/write_tests.rs:647`

**Issue.** The comment says that fdb computes `$1 + 3` before it checks the rights, so an app could find a hidden title. The test that now runs shows the opposite. A reader would assume an open leak. crates/frt-store/src/housekeeping_tests.rs:806 has the same problem.

**Evidence.** crates/frt-store/src/write_tests.rs:647-649 against the assertion that both answers are equal in the test below it.

**Fix.** Say what fdb did before and that the test guards against its return.

**Test.** None.

**At HEAD.** Still present (crates/frt-store/src/write_tests.rs:654, crates/frt-store/src/housekeeping_tests.rs:986)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:docs`: F-001 (Newly missed 8 ms gate was not put to the user)

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-002 (Deadline test lost its only limit on wakeups)
- `dom:architecture`: F-003 (Comments still describe fdb defects that are fixed)

## 6. High-leverage tests to add

1. The deadline test from B.
2. A fixed twin case with a failing calculation over an index range that holds only hidden rows, as a permanent seed.
3. `writing_goes_on_during_a_long_query` with two overlapping long queries.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- 100,000 twin runs, sync sweeps, hostile times and the phase G numbers (nothing was run).
- Whether the four enabled tests passed in a debug build at this commit. The results say that the unoptimized workspace run was stopped early.
