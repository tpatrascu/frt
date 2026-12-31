# Audit of `47fd902` · app implement phase G: times of live tables, views and commands

Commit of 2026-12-26, range `47fd902^..47fd902`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Low

The commit adds programs that measure live tables, views and commands. One missed target, 5.5 ms instead of 5 ms, is named openly. Only two mistakes in documents were found.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Specification still says 0.03 ms for a read, measured 0.09 ms | `specs/frt_app.md:168` |
| F-002 | Low | Program size and compile time cannot be repeated from the commit | `plans/app_a1_results.md:189` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim` | `crates/frt-sim/Cargo.toml` (1)<br>`crates/frt-sim/examples/app_times.rs` (734)<br>`crates/frt-sim/examples/measure/app_times.sql` (17) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11 |
| `sub:docs` (low risk) | `plans/app_a1_results.md` (36)<br>`specs/frt_app.md` (60) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/app_a1_plan.md, section "11. G — Measure and decide", as of 47fd902^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **`LiveTable` on real Arrow columns** (key `(u64, u64)`, `Utf8View` title, `bool`, `i64` sort key): - Build from snapshot and apply 1, 100, 1,000 and 10,000 changed/moved rows in tables of 2,000, 10,000, 100,000 and 1,000,000 rows, plus `at(pos)` and `position_of(key)` lookup times and chunk compaction cost. - Compare with the i | `sub:frt-sim` | Met | — | crates/frt-sim/examples/app_times.rs:281-383 |
| R-02 | **`LocalViewTable` over 10,000 rows:** create and single-row apply (including draining into `LiveTable`) for `ILIKE` search, filter, `GROUP BY` sum, `LIMIT 50`, join with 50 lists, view-over-view, and staged edit overlay. | `sub:frt-sim` | Met | — | app_times.rs:386-548 |
| R-03 | **Command path:** `Stage` read + update/add/SQL + submit against in-process `frt-store` (without disk sync, isolating app-library overhead). | `sub:frt-sim` | Met | — | app_times.rs:585-724 |
| R-04 | **Binary size and compile time:** release binary size of a small example app linking `frt-app` (spec estimates ~15 MB added by `fdb-query`), and incremental compile time of `frt-app-macros` when `schema.sql` changes. | `sub:frt-sim` | Partial | F-002 | Numbers are in specs/frt_app.md:344-346, but nothing in the commit produces them |
| R-05 | Write `app_a1_results.md`, and update [frt_app.md] wherever anything differed. | `sub:frt-sim` | Partial | F-001 | specs/frt_app.md:168 was not updated |
| R-06 | (step 6) updating 1,000 changed rows in a 100,000-row `LiveTable` with real Arrow columns takes more than **4 ms** (or 100 rows more than **0.5 ms**), | `sub:frt-sim` | Met | — | results, section G |
| R-07 | (step 6) creating an `ILIKE` search `LocalViewTable` over 10,000 rows takes more than **5 ms** or applying one changed row takes more than **0.2 ms**, | `sub:frt-sim` | Unverified | — | results, section G |
| R-08 | (step 6) any random `LocalViewTable` diverges from real `fdb`, or | `sub:frt-sim` | Unverified | — | results, section F |
| R-09 | (step 6) a compile-fail check compiles. | `sub:frt-sim` | Unverified | — | - |
| R-10 | Exit check: every phase leaves all checks passing | `sub:frt-sim` | Unverified | — | - |
| R-11 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 47fd902^:plans/app_a1_plan.md`) | `sub:frt-sim` | Partial | F-002 | plans/app_a1_results.md:189 |

## 4. Canonical findings

### F-001 · Low · Specification still says 0.03 ms for a read, measured 0.09 ms

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:docs` / R-05
- **Location:** `specs/frt_app.md:168`

**Issue.** The plan asks to update the specification wherever a measurement differs. Section 5.1 still says `get` takes "about 0.03 ms per call". The new appendix says 0.09 ms, three times as long. Whoever plans a command with many reads from section 5.1 is wrong by a factor of three.

**Evidence.** `Nothing` (app_times.rs:87) does one `get` and submits nothing → "read one row" in `commands()` → spec:338. The library itself needs only 1 µs, so the rest is the read.

**Fix.** Put the measured value in section 5.1.

**Test.** None, documentation only.

**At HEAD.** Still present (specs/frt_app.md:281 against 495)

### F-002 · Low · Program size and compile time cannot be repeated from the commit

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:docs` / R-04, R-11
- **Location:** `plans/app_a1_results.md:189`

**Issue.** The text says that all numbers in appendix A come from `app_times.rs`. The sizes (0.35, 5.3 and 21.2 MB) and compile times (0.2 s and 5.6 s) do not: that program measures neither, and no command, example app or script for them is given. A later growth cannot be compared.

**Evidence.** `main` (app_times.rs:726) calls only `first_view`, `live_tables`, `compaction`, `views` and `commands`.

**Fix.** Correct the sentence, and add the small app or the exact commands.

**Test.** None.

**At HEAD.** Still present (plans/app_a1_results.md:189)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:docs`: F-001 (Specification still says 0.03 ms for a read, measured 0.09 ms); F-002 (Program size and compile time cannot be repeated from the commit)

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

None (a measuring program).

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - All times. The "Snapshot" time also contains dropping the previous table (`table = { .. }` inside the timed closure, app_times.rs:295-299), while `compaction` deliberately leaves that out. I do not know how much it changes the numbers.
