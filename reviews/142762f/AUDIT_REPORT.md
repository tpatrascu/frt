# Audit of `142762f` · store implement phase G of step S1

Commit of 2026-12-25, range `142762f^..142762f`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 2 Low

The commit adds a program that measures the store with up to ten million rows. It writes the numbers into the results and the spec, and lowers the limit of rows per batch of an app from 10,000 to 2,000. The program has a mode for every item of the plan.
The new limit has a hole: an app can still change up to 3,999 rows in one batch (F-001). One conclusion about moving tables compares two different parts of the table (F-002). A method for measurements is an ordinary public method of the library (F-003).
All three are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A batch can change 3,999 rows although the limit is 2,000 | `crates/frt-store/src/writer.rs:448` |
| F-002 | Low | Two speeds for moving a table are compared over different rows | `crates/frt-sim/examples/store_times.rs:659` |
| F-003 | Low | A public method hands out the database without any protection | `crates/frt-store/src/store.rs:257` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-store` | `crates/frt-sim/examples/measure/mod.rs` (100)<br>`crates/frt-sim/examples/store_times.rs` (1040)<br>`crates/frt-sim/examples/times.rs` (82)<br>`crates/frt-store/src/app.rs` (5)<br>`crates/frt-store/src/batch.rs` (9)<br>`crates/frt-store/src/housekeeping_tests.rs` (8)<br>`crates/frt-store/src/own.rs` (8)<br>`crates/frt-store/src/query_tests.rs` (56)<br>`crates/frt-store/src/statement.rs` (8)<br>`crates/frt-store/src/statement_tests.rs` (11)<br>`crates/frt-store/src/store.rs` (8)<br>`crates/frt-store/src/write_tests.rs` (6)<br>`crates/frt-store/src/writer.rs` (8)<br>`crates/frt-store/tests/hostile.rs` (4)<br>`crates/frt-store/tests/idle.rs` (3)<br>`crates/frt-store/tests/memory.rs` (153) | R-01, R-02, R-03 |
| `sub:deps` (low risk) | `Cargo.lock` (4) | claims and pins |
| `sub:docs` (low risk) | `plans/store_s1_plan.md` (19)<br>`plans/store_s1_results.md` (113)<br>`specs/frt_design_v1.md` (16)<br>`specs/frt_store.md` (119) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/store_s1_plan.md, section 11 "G", at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Measured: change comes back at 100,000 and 10M rows, by key and SQL, 0 and 100 outbox entries, with 4 expensive queries; copy/index/move of 10M rows; cost of rights; largest batch | `sub:frt-sim+frt-store` | Partial | F-002 | crates/frt-sim/examples/store_times.rs has a mode for every item. The comparison of the two portions for moving does not cover the same rows |
| R-02 | Results and spec corrections match the code (rows per app batch lowered to 2,000, etc.) | `sub:frt-sim+frt-store` | Partial | F-001, F-002 | The spec and the results say that a batch has at most 2,000 rows (specs/frt_store.md:293, 406; plans/store_s1_results.md:369). The code allows more. The advice for S3 is not backed by the measurement |
| R-03 | Library changes in this commit keep the limits, fairness and rights of phases A to F | `sub:frt-sim+frt-store` | Partial | F-001, F-003 | Rights and turns are unchanged, and changes from other devices keep 10,000 steps (crates/frt-sync/src/change.rs:31). The lower limit does not hold for every order of steps |

## 4. Canonical findings

### F-001 · Medium · A batch can change 3,999 rows although the limit is 2,000

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-store` / R-02, R-03
- **Location:** `crates/frt-store/src/writer.rs:448`

**Issue.** `work_out` counts the rows only directly after an SQL step. Row steps behind the last SQL step are not counted again.
1. An app sends a batch with one SQL step and then 1,999 row steps. These are 2,000 steps, so `is_too_large` accepts the batch.
2. The SQL step finds 2,000 rows. The check allows exactly 2,000.
3. The loop adds the 1,999 row steps without a check.
4. `Change::new` checks the sum, but its limit is still 10,000.

Before this commit, both limits were the same number, so `Change::new` closed this hole. Now an app can hold the writer for about twice the time that the results allow. In their measurement, 2,000 rows that are far apart already took up to 0.70 s. `preview` uses the same path.

**Evidence.** crates/frt-store/src/batch.rs:21 and 242-262 → crates/frt-store/src/writer.rs:430 (pushes only), 447-450 (the only check), 458 (`apply` without a check) → crates/frt-store/src/batch.rs:314 → crates/frt-sync/src/change.rs:31, 134. `statements_have_limits_for_rows_and_time` tries 2,001 rows of one statement, and a row step only before the statement.

**Fix.** Check `steps.len() > MAX_ROWS` once more after the loop, or after every step.

**Test.** Send a statement that finds 2,000 rows, followed by one row step. `submit` and `preview` must both answer `Rejected(TooLarge)`.

**At HEAD.** Still present (crates/frt-store/src/writer.rs:555 and 565).

### F-002 · Low · Two speeds for moving a table are compared over different rows

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:frt-sim+frt-store` / R-01, R-02
- **Location:** `crates/frt-sim/examples/store_times.rs:659`

**Issue.** With portions of 50,000 rows, the program moves all ten million rows. With portions of 5,000, it moves only the first million into an empty table. The results compare 215 s for ten million with 21 s for one million and say "just as fast". They compare the average of a long run with the cheap beginning of another one. The new table also has a unique index on the title, which gets slower to fill as it grows. So the measurement cannot show whether small portions are slower. The results and the spec still tell S3 to use them.

**Evidence.** crates/frt-sim/examples/store_times.rs:658-663 and 671. Claims: plans/store_s1_results.md:314, 386 and specs/frt_store.md:126.

**Fix.** Print the time for the first million rows of the large run too, or move the same rows in both runs.

**Test.** None. Repeat the measurement.

**At HEAD.** Still present (crates/frt-sim/examples/store_times.rs:727-731, plans/store_s1_results.md:386, specs/frt_store.md:159). The later measurement in the results has the same two ranges.

### F-003 · Low · A public method hands out the database without any protection

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-sim+frt-store` / R-03
- **Location:** `crates/frt-store/src/store.rs:257`

**Issue.** `Store::run_unlimited` is an ordinary public method. It promises that nobody else writes meanwhile, but it gives the job an `&Arc<Database>` that the job can clone and keep. The measuring program does that. It then changes rights and creates a view outside of the writer thread. The spec says that no other thread writes rows, and that whatever breaks this rule breaks the rights. Only a comment says that the method is for measurements. Apps cannot reach it, only the host can.

**Evidence.** crates/frt-store/src/store.rs:255-259. crates/frt-sim/examples/store_times.rs:263-280 (`Arc::clone` leaves the job, then `change_rights` and `CREATE MATERIALIZED VIEW`). specs/frt_store.md:173.

**Fix.** Put the method behind a feature that only `frt-sim` turns on, and pass `&Database` instead of the `Arc`.

**Test.** A test that must not compile, in which the job returns the database.

**At HEAD.** Still present (crates/frt-store/src/store.rs:568). Its comment now also allows "demo setup".

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-store`: F-001 (A batch can change 3,999 rows although the limit is 2,000)
- `sub:frt-sim`: F-002 (Two speeds for moving a table are compared over different rows)
- `dom:architecture`: F-003 (A public method hands out the database without any protection)

## 6. High-leverage tests to add

- A change from another device with 10,000 steps still applies on a store whose apps may only change 2,000 rows.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- All measured numbers, because I ran nothing.
