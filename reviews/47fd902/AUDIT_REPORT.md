# Audit of `47fd902` · app implement phase G: times of live tables, views and commands

Commit of 2026-12-26, range `47fd902^..47fd902`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 3 Low

The commit adds the program `app_times`, which measures live tables, views and commands, and it writes the results into `plans/app_a1_results.md` and appendix A of the specification. The program measures what the plan asks for, except program size and compile time. One limit of the plan is exceeded: a search that finds most rows takes 5.5 ms instead of 5 ms. The document says so openly, but the proposed way out is not measured and does not cover opening a search (F-001). The rest are small mistakes in documents and in one measurement (F-002, F-003, F-004). All four are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The way out for slow searches is unmeasured and does not cover opening one | `plans/app_a1_results.md:202` |
| F-002 | Low | The specification keeps old numbers that the new measurements contradict | `specs/frt_app.md:168` |
| F-003 | Low | Program size and compile time cannot be measured again | `plans/app_a1_results.md:189` |
| F-004 | Low | Times for a staged edit mostly measure an edit that changes nothing | `crates/frt-sim/examples/app_times.rs:458` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim` | `crates/frt-sim/Cargo.toml` (1)<br>`crates/frt-sim/examples/app_times.rs` (734)<br>`crates/frt-sim/examples/measure/app_times.sql` (17) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11 |
| `sub:docs` (low risk) | `plans/app_a1_results.md` (36)<br>`specs/frt_app.md` (60) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/app_a1_plan.md, section "11. G — Measure and decide", as of 47fd902^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **`LiveTable` on real Arrow columns** (key `(u64, u64)`, `Utf8View` title, `bool`, `i64` sort key): - Build from snapshot and apply 1, 100, 1,000 and 10,000 changed/moved rows in tables of 2,000, 10,000, 100,000 and 1,000,000 rows, plus `at(pos)` and `position_of(key)` lookup times and chunk compaction cost. - Compare with the i | `sub:frt-sim` | Met | — | crates/frt-sim/examples/app_times.rs:281-383 measures snapshots, changes, lookups and compaction. The comparison is in plans/app_a1_results.md:209-211 |
| R-02 | **`LocalViewTable` over 10,000 rows:** create and single-row apply (including draining into `LiveTable`) for `ILIKE` search, filter, `GROUP BY` sum, `LIMIT 50`, join with 50 lists, view-over-view, and staged edit overlay. | `sub:frt-sim` | Partial | F-004 | crates/frt-sim/examples/app_times.rs:386-540 covers all views. The times for a staged edit mostly measure no change in the view |
| R-03 | **Command path:** `Stage` read + update/add/SQL + submit against in-process `frt-store` (without disk sync, isolating app-library overhead). | `sub:frt-sim` | Met | — | crates/frt-sim/examples/app_times.rs:585-724, with and without a store |
| R-04 | **Binary size and compile time:** release binary size of a small example app linking `frt-app` (spec estimates ~15 MB added by `fdb-query`), and incremental compile time of `frt-app-macros` when `schema.sql` changes. | `sub:frt-sim` | Partial | F-003 | The numbers are in specs/frt_app.md:344-346, but nothing in the commit produces them |
| R-05 | Write `app_a1_results.md`, and update [frt_app.md] wherever anything differed. | `sub:frt-sim` | Partial | F-002 | Results and appendix A are written. Sections 4.1 and 5.1 of the specification keep old numbers |
| R-06 | (step 6) updating 1,000 changed rows in a 100,000-row `LiveTable` with real Arrow columns takes more than **4 ms** (or 100 rows more than **0.5 ms**), | `sub:frt-sim` | Met | — | 1.5 ms for 1,000 rows and 0.2 ms for 100 rows, plans/app_a1_results.md:193-194. I did not repeat the measurement |
| R-07 | (step 6) creating an `ILIKE` search `LocalViewTable` over 10,000 rows takes more than **5 ms** or applying one changed row takes more than **0.2 ms**, | `sub:frt-sim` | Partial | F-001 | One changed row takes 0.05 ms. Creating the search takes 5.5 ms, and the decision about it is open, plans/app_a1_results.md:195-205 |
| R-08 | (step 6) any random `LocalViewTable` diverges from real `fdb`, or | `sub:frt-sim` | Unverified | — | plans/app_a1_results.md:197 says that no view differed in 4,000 random runs. I did not run them |
| R-09 | (step 6) a compile-fail check compiles. | `sub:frt-sim` | Unverified | — | plans/app_a1_results.md:198 says that no program with a mistake compiles. I did not run the checks |
| R-10 | Exit check: every phase leaves all checks passing | `sub:frt-sim` | Unverified | — | I ran no checks |
| R-11 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 47fd902^:plans/app_a1_plan.md`) | `sub:frt-sim` | Partial | F-001, F-003 | The exceeded limit is named openly. The claims about the way out and about the source of the numbers are not right |

## 4. Canonical findings

### F-001 · Medium · The way out for slow searches is unmeasured and does not cover opening one

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `perf` / `sub:docs` / R-07, R-11
- **Location:** `plans/app_a1_results.md:202`

**Issue.** The plan says that the design must change if a search takes more than 5 ms to create. It takes 5.5 ms here, and 6 to 11 ms in single measurements. The document recommends `prepare_params` and claims that then "no frame is late". Two things speak against this claim.
1. `prepare_params` works only for a view that exists already. A search field usually starts with an empty text, which finds all rows. `add_view` computes this most expensive case on the calling thread. The document names this gap only for joins (line 216).
2. `finish_params` updates all views that read the search, on the calling thread again. Nobody measured this. `app_times` never calls `prepare_params` or `finish_params`.

**Evidence.** `add_view` → `add_view_with` → `node.build` on the calling thread (crates/frt-app/src/views.rs:442-473). `finish_params` → `after` → `update_views` with `InputChange::Replaced` (817-845, 586-599). `app_times.rs` measures only `add_view` (crates/frt-sim/examples/app_times.rs:386-402 and 525-533).

**Fix.** Offer `add_view` on the second thread too. Measure the time that `prepare_params` and `finish_params` need on the thread of the UI, also with a view on top. Then make the decision and write it down.

**Test.** Measure both calls in `app_times` for a search that finds 8,000 of 10,000 rows, with a total on top, and compare with the limit.

**At HEAD.** Still present (plans/app_a1_results.md:202-205 and crates/frt-app/src/views.rs:451-473). `prepare_params` is used only in tests and in `frt-sim`, and the decision is still open.

### F-002 · Low · The specification keeps old numbers that the new measurements contradict

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:docs` / R-05
- **Location:** `specs/frt_app.md:168`

**Issue.** The plan asks to update the specification wherever a measurement differs. These places were missed:
1. Section 5.1 says that `get` takes about 0.03 ms. Appendix A says 0.09 ms for reading a row (line 338). An author who plans a command with many reads is wrong by a factor of three.
2. Section 4.1 says that finding the position of a row takes "about the same" as 0.16 µs, and that a lookup by key was not measured alone (lines 93 to 95). The appendix has 0.25 µs and 0.13 µs for 100,000 rows, and the program measures the lookup by key too.
3. The appendix says that each number is the median of 20 to 500 rounds (line 309). The snapshot of 1,000,000 rows has only 5 rounds.
4. One section gives 5 to 8 ms for a search that finds most rows (line 142) and 2 to 6 ms for any search (line 147).

**Evidence.** `Nothing` does one `get` and writes nothing (crates/frt-sim/examples/app_times.rs:86-90, 660-665), and the library itself needs only 1 µs (specs/frt_app.md:342); rounds at app_times.rs:290; lookup by key at 346.

**Fix.** Put the measured numbers into sections 4.1 and 5.1, and correct the number of rounds and the range for a search.

**Test.** None, because these are only documents.

**At HEAD.** Still present (specs/frt_app.md:206-208, 255, 260, 281 and 466).

### F-003 · Low · Program size and compile time cannot be measured again

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:docs` / R-04, R-11
- **Location:** `plans/app_a1_results.md:189`

**Issue.** The document says that all numbers come from `app_times.rs`. The program sizes (0.35, 5.3 and 21.2 MB), the compile times (0.2 s and 5.6 s) and the share of 85 % for `LocalView::create` do not. The commit has no small app, script or command for them. So nobody can check them, or notice later that a program has grown. The running time differs too: the document says about 10 seconds, and the head of the program says about a minute.

**Evidence.** `main` calls only `first_view`, `live_tables`, `compaction`, `views` and `commands` (crates/frt-sim/examples/app_times.rs:726-734). The head of the program is at line 3.

**Fix.** Correct the sentence, and add the small app and the exact commands.

**Test.** None, because these are only documents.

**At HEAD.** Still present (plans/app_a1_results.md:189, crates/frt-sim/examples/app_times.rs:3).

### F-004 · Low · Times for a staged edit mostly measure an edit that changes nothing

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim` / R-02
- **Location:** `crates/frt-sim/examples/app_times.rs:458`

**Issue.** The program always stages a new title "Buy milk" with a number for the same row 7. Only the search for "milk", the filter and the join can show this title. The search for "call" loses the row in the first round, and every later round changes nothing in it. The sums and the total of the search do not read the title. So their numbers, such as 0.02 ms and 0.03 ms, do not say what a visible staged edit costs. The case that the specification wants, a total that includes the present form, is not measured.

**Evidence.** `stage` sets only column 3 of the row with id 7 (crates/frt-sim/examples/app_times.rs:452-479) → `view` uses it for all seven views (535) → the table in specs/frt_app.md:324-332.

**Fix.** Stage a change that each view shows, for example other `votes` for the sums and a title with "call" for the second search.

**Test.** Check in the program that each staged edit reports at least one changed row of the view.

**At HEAD.** Still present (crates/frt-sim/examples/app_times.rs:452-479).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:docs`: F-002 (The specification keeps old numbers that the new measurements contradict); F-003 (Program size and compile time cannot be measured again)

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (The way out for slow searches is unmeasured and does not cover opening one)
- `sub:frt-sim`: F-004 (Times for a staged edit mostly measure an edit that changes nothing)

## 6. High-leverage tests to add

- None beyond those above, because the commit only adds a program that measures.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- I repeated no measurement, so all times and the results of the random runs are unconfirmed.
- The time for a snapshot also contains dropping the previous table (crates/frt-sim/examples/app_times.rs:295-299), while the measurement of the compaction leaves this out. I do not know how much it adds.
