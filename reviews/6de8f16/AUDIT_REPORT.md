# Audit of `6de8f16` · app a2 phase E: shuffling

Commit of 2026-12-29, range `6de8f16^..6de8f16`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 4 Low

Tests with devices now run many times with random disturbances, and a failing run is shortened and told as a story. The same seed gives the same run, by reading. The promised minute for 1,000 runs is reached only in a release build, and `frt test` cannot start one (F-001). Four small findings concern the shortening and its tests.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | `frt test` cannot reach the promised minute for 1,000 runs | `crates/frt-cli/src/test.rs:44` |
| F-002 | Low | Shortening can use all its time without shortening anything | `crates/frt-test/src/shrink.rs:27` |
| F-003 | Low | Errors from `?` show a line of the library, and count as the same failure | `crates/frt-test/src/run.rs:50` |
| F-004 | Low | No test notices if break, repeat or restart does nothing | `crates/frt-test/tests/shuffling.rs, crates/frt-test/tests/mistakes.rs` |
| F-005 | Low | A later match can overwrite an earlier one while shortening | `crates/frt-test/src/shrink.rs:83` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-test+glue-bundle` | `crates/frt-test/Cargo.toml` (1)<br>`crates/frt-test/src/choice.rs` (255)<br>`crates/frt-test/src/lib.rs` (11)<br>`crates/frt-test/src/run.rs` (448)<br>`crates/frt-test/src/shrink.rs` (173)<br>`crates/frt-test/src/story.rs` (194)<br>`crates/frt-test/src/test.rs` (19)<br>`crates/frt-test/src/world.rs` (260)<br>`crates/frt-test/tests/app/mod.rs` (46)<br>`crates/frt-test/tests/app/schema.sql` (7)<br>`crates/frt-test/tests/mistakes.rs` (336)<br>`crates/frt-test/tests/shuffling.rs` (284)<br>`Cargo.toml` (6)<br>`crates/frt-app-macros/src/test.rs` (31)<br>`crates/frt-cli/src/main.rs` (5)<br>`crates/frt-cli/src/test.rs` (203)<br>`crates/frt-cli/templates/tasks/Cargo.toml` (6)<br>`crates/frt-cli/tests/new.rs` (35)<br>`crates/frt/src/lib.rs` (4) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:deps` (low risk) | `Cargo.lock` (1) | claims and pins |
| `sub:docs` (low risk) | `plans/app_a2_plan.md` (2)<br>`plans/app_a2_results.md` (29)<br>`plans/implementation_order.md` (4)<br>`specs/frt_app.md` (21) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/app_a2_plan.md, section "9. E — Shuffling", as of 6de8f16^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **First: is it repeatable?** All random numbers, times and orders come from `choice.rs`. A store must not decide anything by which of its threads is faster. The run writes down each message with its hash. The same seed 1,000 times has to give the same list. | `sub:frt-test+glue-bundle` | Met | — | crates/frt-test/src/choice.rs:80-106, crates/frt-test/src/story.rs (hash per message), crates/frt-test/tests/shuffling.rs `repeated`. The 1,000 repetitions are an ignored test, and I did not run it |
| R-02 | **If that fails** because of threads in the store: the test waits after each message until the store has nothing left to do. That is slower, but always possible. | `sub:frt-test+glue-bundle` | Met | — | crates/frt-test/src/world.rs `collect` waits for `sync_is_quiet` after each message |
| R-03 | **Choices:** which message is next, delay, repeat, break and reconnect (what was on its way is lost), end a store at a point between two messages and open it again, a clock that is wrong by up to a day, a store that is slow. Some runs disturb a lot, most only a little. | `sub:frt-test+glue-bundle` | Met | F-004 | crates/frt-test/src/choice.rs:32-40, crates/frt-test/src/world.rs:703-742. "A store that is slow" is modelled as later messages to it. Break, repeat and restart have no direct test |
| R-04 | **Making it short:** if a run fails, leave out disturbances, one half first, until each remaining one is necessary. At most 10 s. | `sub:frt-test+glue-bundle` | Partial | F-002, F-003 | crates/frt-test/src/shrink.rs:19-57. It tries each disturbance alone before halves, which the results document says |
| R-05 | **The story:** ```text two_people_claim_the_same_task failed in run 317 of 1000 Ana claim_task(id: 1) saved as 2 Bob claim_task(id: 1) saved as 1, not connected Bob connects Ana -> Bob log 2 arrives twice Bob ends and starts again assertion failed: left: 2, right: 1 tests/claims.rs:14 Repeat: FRT_SEED=0x3f9a21 cargo test two_peo | `sub:frt-test+glue-bundle` | Partial | F-003 | crates/frt-test/src/run.rs:336-365. Wrong place for tests that return an error |
| R-06 | **Several processes:** `frt test` splits the runs. The result does not depend on their number. | `sub:frt-test+glue-bundle` | Met | — | crates/frt-test/src/run.rs:243-299, crates/frt-cli/src/test.rs, test `helpers_find_the_same` |
| R-07 | Exit check: The example passes in 1,000 runs in less than a minute. Ten apps, each with one typical mistake (reads without checking, counts by reading and writing, expects the order of messages, takes its own change for confirmed, …), are found within 1,000 runs, 9 of them within 100. The story of each has at most 10 lines. | `sub:frt-test+glue-bundle` | Partial | F-001 | Ten mistakes and at most 10 lines are asserted in crates/frt-test/tests/mistakes.rs. The time holds only in a release build |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 6de8f16^:plans/app_a2_plan.md`) | `sub:frt-test+glue-bundle` | Met | — | The results document gives both times (23 s release, 95 s debug) and the changed order of shortening |

## 4. Canonical findings

### F-001 · Medium · `frt test` cannot reach the promised minute for 1,000 runs

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `missing-req` / `sub:frt-test+glue-bundle` / R-07
- **Location:** `crates/frt-cli/src/test.rs:44`

**Issue.** The exit check asks for 1,000 runs of the example in less than a minute. By the results document this took 95 s in a debug build, and 23 s in a release build with 14 processes. `frt test` always runs a plain `cargo test` and refuses `--release`. `cargo test --release` alone uses one process, because only `frt test` sets `FRT_PROCESSES`. So no documented command reaches the target.

**Evidence.** `run` → `cargo.arg("test").args(options.name)`; `Options::read` returns "frt test has no option --release"; crates/frt-test/src/run.rs:87 defaults to 1 process

All places: crates/frt-cli/src/test.rs:44-72

**Fix.** Add `--release`, or use an optimized test profile from some number of runs on.

**Test.** `Options::read(&["--release"])` is accepted and passed to cargo.

**At HEAD.** Still present (crates/frt-cli/src/test.rs has only `--runs` and `--seed`)

**Checked.** `Options::read` accepts only `--runs` and `--seed` (test.rs:58-70), and only `frt test` sets `FRT_PROCESSES` (test.rs:20). The results name both times, 23 s and 95 s. Whoever knows the variable can set it by hand, but no document names it.

### F-002 · Low · Shortening can use all its time without shortening anything

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-test+glue-bundle` / R-04
- **Location:** `crates/frt-test/src/shrink.rs:27`

**Issue.** With up to 100 disturbances, each is first tried alone. A failure that needs two of them gains nothing from this. At about 0.3 s per debug run (6 s for 20 runs), 100 tries take about 7.5 s on 4 free cores, and longer next to other tests. After 10 s, `return (all, false)` gives back the complete set before any half was tried. The developer sees the last 40 lines of an unshortened story.

**Evidence.** `shorten` :27 → `first` :80 `TimeOver` → :31

All places: crates/frt-test/src/shrink.rs:27-35

**Fix.** Give the single tries only a part of the time, then go on with halves.

**Test.** 100 keys, two necessary, a `still_fails` that sleeps, and little time: the result must be smaller than the input.

**At HEAD.** `first` is unchanged; `shorten` itself not checked

### F-003 · Low · Errors from `?` show a line of the library, and count as the same failure

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-test+glue-bundle` / R-05
- **Location:** `crates/frt-test/src/run.rs:50`

**Issue.** A test with ` → frt::Result<()>`, the form that the specification shows, fails at some `?`. The panic comes from `Outcome::check`, so the story ends with `.../frt-test/src/run.rs:54`, not with a place in the test. `explain` compares only file and line, so all returned errors are the same failure. A run that fails with one error can be shortened to a run with a different one.

**Evidence.** `once` → `check()` :54 → hook → `Failed::new` (location run.rs:54) → `place_of` :319 → `fails` :323

All places: crates/frt-test/src/run.rs:50-56, 319-325

**Fix.** Mark returned errors as such, leave out the place, and compare the text of the error too.

**Test.** A test that returns error A with two disturbances and error B with one of them. The story must tell A, without a path in `frt-test`.

**At HEAD.** Still present (crates/frt-test/src/run.rs:54)

### F-004 · Low · No test notices if break, repeat or restart does nothing

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `test-gap` / `sub:frt-test` / R-03
- **Location:** `crates/frt-test/tests/shuffling.rs, crates/frt-test/tests/mistakes.rs`

**Issue.** If `arrive` (crates/frt-test/src/world.rs:703-742) no longer acted on `Break`, `Repeat` or `Restart`, no assertion names them. No test looks for "the connection breaks", "arrives twice" or "ends and starts again" in a real story. The four planted mistakes in the results document do not include this either.

**Evidence.** A search for these texts finds only world.rs and a unit test of the formatting in crates/frt-test/src/story.rs

**Fix.** One small test per kind whose failure needs exactly that kind.

**Test.** For `Restart`, a rule that notices the restart of Bob's store. The story must have one disturbance with "ends and starts again".

**At HEAD.** There is still no such text in a test. Whether the later random runs (`app-world`) cover it was not checked

### F-005 · Low · A later match can overwrite an earlier one while shortening

- **Severity / Confidence / Category / Slice / Req:** Low / high / `concurrency` / `sub:frt-test+glue-bundle` / R-04
- **Location:** `crates/frt-test/src/shrink.rs:83`

**Issue.** `has_earlier()` releases the lock before the result is written. Thread 5 checks and finds nothing, thread 3 writes 3, then thread 5 writes 5. The result then depends on which thread is faster, although the comment at :18 excludes that. The window is very small, and the only effect is another, still valid story.

**Evidence.** `first` → `!has_earlier()` :84 → second `lock()` :86

All places: crates/frt-test/src/shrink.rs:83-87

**Fix.** Compare and write under one lock.

**Test.** A unit test of a helper that keeps the smaller number, called in both orders.

**At HEAD.** Still present (`first` in crates/frt-test/src/shrink.rs)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-test+glue-bundle`: F-001 (`frt test` cannot reach the promised minute for 1,000 runs)

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-002 (Shortening can use all its time without shortening anything); F-005 (A later match can overwrite an earlier one while shortening)
- `sub:frt-test+glue-bundle`: F-003 (Errors from `?` show a line of the library, and count as the same failure)
- `dom:testing`: F-004 (No test notices if break, repeat or restart does nothing)

## 6. High-leverage tests to add

1. One test per kind of disturbance that fails only because of it (see F-004).
2. Shortening with little time and two necessary disturbances (see F-002).
3. Differential test of `explain`: the shortened run must have the same message as the first one, also for returned errors (see F-003).

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- All times (23 s, 95 s, 0.3 s per run) come from the results document. I ran nothing.
- A test that catches an expected panic itself and fails later: `get_or_insert_with` (crates/frt-test/src/run.rs:444) keeps the first panic, so the story would show the wrong message. I found no test in the repository that does this.
