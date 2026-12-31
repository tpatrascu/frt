# Audit of `142762f` · store implement phase G of step S1

Commit of 2026-12-25, range `142762f^..142762f`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Low

The program measures every planned case, and the limit of 2,000 rows applies to apps only, on all three paths. One conclusion compares unlike things (F-001), and a method for measurements is public in the library (F-002).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Two speeds are compared over different parts of the table | `crates/frt-sim/examples/store_times.rs:658` |
| F-002 | Low | A public method hands out the database without protection | `crates/frt-store/src/store.rs:257` |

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
| R-01 | Measured: change comes back at 100,000 and 10M rows, by key and SQL, 0 and 100 outbox entries, with 4 expensive queries; copy/index/move of 10M rows; cost of rights; largest batch | `sub:frt-sim+frt-store` | Partial | F-001 | crates/frt-sim/examples/store_times.rs:386-1018 has a mode for every item. The 5,000-row "move" comparison is not like for like. |
| R-02 | Results and spec corrections match the code (rows per app batch lowered to 2,000, etc.) | `sub:frt-sim+frt-store` | Met | F-001 | Consistent in batch.rs:21,262, app.rs:726, statement.rs:463,724 and writer.rs:448. The move claim in the spec is not backed. |
| R-03 | Library changes in this commit keep the limits, fairness and rights of phases A to F | `sub:frt-sim+frt-store` | Met | F-002 | The limit sits only on the app path. Changes from other devices keep `MAX_STEPS`. Rights and fairness code is unchanged. |

## 4. Canonical findings

### F-001 · Low · Two speeds are compared over different parts of the table

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:frt-sim+frt-store` / R-01, R-02
- **Location:** `crates/frt-sim/examples/store_times.rs:658`

**Issue.** The 50,000-row run moves all 10M rows into a `tasks_v2` (with unique title index) that grows to 10M. The 5,000-row run moves only the first 1M rows into an empty `tasks_v2`. The results then compare 215 s / 10M with 21 s / 1M and conclude "just as fast". The cheap start of one run is compared with the average of the other. If inserts get slower as table and index grow, 5,000-row portions are slower and this program cannot show it. S3 is told to build on it.

**Evidence.** `until` at :659-663 → loop at :671. Claims: plans/store_s1_results.md:314, 386 and specs/frt_store.md:126 ("takes just as long").

All places: crates/frt-sim/examples/store_times.rs:658-663

**Fix.** Also print the time of the first 1M rows of the 50,000 run, or run both over the same range.

**Test.** None; repeat the measurement.

**At HEAD.** Still present (store_times.rs:727; plans/store_s1_results.md:386; specs/frt_store.md:159).

### F-002 · Low · A public method hands out the database without protection

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-sim+frt-store` / —
- **Location:** `crates/frt-store/src/store.rs:257`

**Issue.** `run_unlimited` is a normal public method of the library. It promises "while nobody else writes", but hands out `&Arc<Database>`, which the job can clone and keep. The measuring program does exactly that and later changes rights and creates a view outside the writer thread. Spec 6.1 says "no other thread writes any. Whatever breaks this rule breaks the rights". Only the word "measurements" in a comment protects it.

**Evidence.** store_times.rs:264-266 (`Arc::clone` escapes) → :271-280 (`change_rights`, `CREATE MATERIALIZED VIEW`).

**Fix.** Pass `&Database`, or put it behind a feature or `#[doc(hidden)]`.

**Test.** A compile-fail test that the handle cannot outlive the job.

**At HEAD.** Still present (store.rs:568; its comment now also allows "demo setup").

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sim+frt-store`: F-001 (Two speeds are compared over different parts of the table)
- `dom:architecture`: F-002 (A public method hands out the database without protection)

## 6. High-leverage tests to add

1. Exactly 2,000 and 2,001 rows from a mix of key steps and two SQL statements, through `submit` and `preview`.
2. `INSERT ... SELECT` that yields 2,001 rows, of which some conflict: must be `TooLarge`, not `Conflict`.
3. A remote change with 10,000 steps still applies on a store whose apps are limited to 2,000.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - All numbers in the results; I ran nothing.
- "With 0 or 100 changes in the outbox": the outbox grows from 100 to about 1,300 during the run (store_times.rs:410-412, 441-446). This is conservative, but not what the text says.
