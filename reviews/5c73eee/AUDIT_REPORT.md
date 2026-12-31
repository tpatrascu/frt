# Audit of `5c73eee` · app implement phase A: CountedBTree, LiveTable, prepared updates and windows

Commit of 2026-12-26, range `5c73eee^..5c73eee`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 2 Medium, 2 Low

The table that shows a live query applies changes without copying unchanged rows, and random runs compare it with a simple model.

The way updates are prepared in the background has a hole. If a large snapshot is prepared while an older update is still being computed, the older one is shown and the snapshot is thrown away, and the table then takes further changes on the wrong rows (F-001). F-002 loses a change in a similar way. Both are still in the library at HEAD; `frame.rs`, the only user, avoids them by its order of calls.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A snapshot prepared after another update is lost, and the table stays wrong | `crates/frt-app/src/background.rs:146` |
| F-002 | Medium | A change that arrives during a preparation is lost | `crates/frt-app/src/table.rs:247` |
| F-003 | Medium | A jump into an empty range loads far too many rows | `crates/frt-app/src/window.rs:240` |
| F-004 | Low | A row without weight can take the place of an equal row | `crates/frt-app/src/table.rs:665` |
| F-005 | Low | The smallest weight causes an overflow | `crates/frt-app/src/table.rs:647` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app+frt-sim+glue` | `crates/frt-app/Cargo.toml` (11)<br>`crates/frt-app/src/background.rs` (159)<br>`crates/frt-app/src/btree.rs` (648)<br>`crates/frt-app/src/bundle.rs` (197)<br>`crates/frt-app/src/chunk.rs` (283)<br>`crates/frt-app/src/lib.rs` (31)<br>`crates/frt-app/src/row.rs` (383)<br>`crates/frt-app/src/table.rs` (703)<br>`crates/frt-app/src/table_tests.rs` (521)<br>`crates/frt-app/src/test_rows.rs` (144)<br>`crates/frt-app/src/window.rs` (254)<br>`crates/frt-app/src/window_tests.rs` (139)<br>`crates/frt-sim/Cargo.toml` (6)<br>`crates/frt-sim/src/app_table.rs` (850)<br>`crates/frt-sim/src/app_window.rs` (260)<br>`crates/frt-sim/src/main.rs` (15)<br>`Cargo.toml` (2) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11 |
| `sub:deps` (low risk) | `Cargo.lock` (11) | claims and pins |
| `sub:docs` (low risk) | `plans/app_a1_results.md` (31) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/app_a1_plan.md, section "5. A — `CountedBTree` and `LiveTable`", as of 5c73eee^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Create `crates/frt-app` (depending on `fdb-query`, `arrow-array`, `arrow-buffer`, `arrow-data`, `arrow-schema`; no `fdb` dependency). | `sub:frt-app+frt-sim+glue` | Met | — | `crates/frt-app/Cargo.toml` has no `fdb`. `arrow-buffer` and `arrow-data` are left out as unneeded, and the results say so |
| R-02 | (step 2) `insert(key, val)`, `remove(&key)`, `get_at(pos: usize) -> Option<(&K, &V)>`, `position_of(&key) -> Option<usize>`, `range(...)`, `len()`. | `sub:frt-app+frt-sim+glue` | Met | — | btree.rs:97, 160, 210, 214, 262, 88 |
| R-03 | (step 2) Keys are ordered by `(OrderKey, RowKey)` using a total order (`OrdValue` wrapper: `NULL` sorts consistently, floats use `f32::total_cmp` / `f64::total_cmp` so `-0.0` and `NaN` never panic). | `sub:frt-app+frt-sim+glue` | Met | — | row.rs:182-273 (`NULL` last, `total_cmp`, hash by bits). Matches fdb's ascending default (`nulls_first = !asc`) |
| R-04 | (step 2) Debug/test invariant checker verifying every node's subtree count, sorted order and fill factor. | `sub:frt-app+frt-sim+glue` | Met | — | btree.rs:285-351 checks counts, splits, order, fill and depth |
| R-05 | (step 3) `Row` trait: `Key`, `OrderKey`, `Borrowed<'a>`, column count, `borrow(batch: &'a RecordBatch, row: usize) -> Self::Borrowed<'a>`, `key_at`, `order_key_at`, `changed_columns(old_batch, old_row, new_batch, new_row) -> ColumnMask`. | `sub:frt-app+frt-sim+glue` | Met | — | row.rs:30-65 |
| R-06 | (step 3) **Chunks and memory management:** - `SMALL_BATCH_BYTES = 64 * 1024`: incoming batches smaller than 64 KiB are copied into an owned app-memory chunk at once and their `BatchId` is placed straight into `released_batches` for the next `Take`. Larger batches stay as `Arc<RecordBatch>` zero-copy chunks. - Tracks `live_rows` and `tota | `sub:frt-app+frt-sim+glue` | Met | F-004 | chunk.rs:13, 194-255; table.rs:575-618. Leases are released after the rows are dropped (chunk.rs:45-50, 110-118) |
| R-07 | (step 3) **Bundle application (`apply_bundle(&mut self, bundle) -> ChangeSummary`):** - `Snapshot` / `Reset`: replaces all chunks, rebuilds `by_key` and `order`, marks all prior chunk `BatchId`s released. - `Delta(ExecBatch)`: groups `-1` and `+1` rows by `R::Key` regardless of row order within the batch so `-1 old, +1 new` always produc | `sub:frt-app+frt-sim+glue` | Met | F-004, F-005 | table.rs:385-561, 623-693. Ending the query on `DuplicateKey` is openly deferred |
| R-08 | Write `background.rs`: for bundles with `> 1,000` changed rows or snapshots with `> 10,000` rows, `prepare_update` builds the next `by_key` / `order` on a worker thread while the old `LiveTable` remains readable, returning a `PreparedUpdate` swapped in O(1) via `commit_prepared`. | `sub:frt-app+frt-sim+glue` | Partial | F-001, F-002 | background.rs:99-158; bundle.rs:92-114 |
| R-09 | Write `window.rs`: `WindowedLiveTable<R>` for `window:` queries on `large` tables — tracks the active range `[low, high]` around the requested visible viewport + prefetch margin, emits range changes on scroll, and pairs with the companion total-count value. | `sub:frt-app+frt-sim+glue` | Partial | F-003 | window.rs:104-253. The range moves, but growth from an empty range is not bounded to the margin |
| R-10 | Exit check: `CountedBTree` matches a sorted `Vec` across 100,000 random insert/remove/position operations and passes its structural invariant check at every step. `LiveTable` matches a reference `BTreeMap` across random `Snapshot`, `Delta` (including unordered `-1`/`+1`, cancelling edits, `NULL`s, `-0.0`, `NaN`) and `Reset` sequences; batches `< 64 KiB` release their `BatchId` immediately; chunks below 25% live compact and release; background swap produces identical state to synchronous apply; a snapshot with a key that occurs twice is reported as such and leaves the rows as they were; a `compile_fail` doctest confirms a `Row<'a>` cannot outlive `apply_bundle`. | `sub:frt-app+frt-sim+glue` | Partial | F-001 | btree.rs:602-611; frt-sim app_table.rs:285-509; table.rs:30-37. The prepared-overtakes-prepared case is never tested. I ran nothing |
| R-11 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 5c73eee^:plans/app_a1_plan.md`) | `sub:frt-app+frt-sim+glue` | Partial | F-001, F-003 | The plan is not changed by this commit. Two statements in the results are not what the code does (see F-001 and F-003) |

## 4. Canonical findings

### F-001 · High · A snapshot prepared after another update is lost, and the table stays wrong

- **Severity / Confidence / Category / Slice / Req:** High / high / `concurrency` / `sub:frt-app+frt-sim+glue` / R-08
- **Location:** `crates/frt-app/src/background.rs:146`

**Issue.** An update is identified only by the address of its base state. Two updates prepared one after the other share that base, so the older one commits and the newer snapshot is thrown away.
1. The table is at v1. `prepare_update(delta v2)` runs.
2. The user changes the query's range, and `prepare_update(large snapshot v3)` is accepted.
3. The worker finishes v2 first, and `commit_prepared(v2)` succeeds with status `Current`.
4. `commit_prepared(v3)` returns `Outdated`, and the snapshot is lost.
5. `needs_snapshot()` is false and delta v4 is accepted on the v2 rows, so the table is silently wrong.
This contradicts the doc comment at background.rs:93-95 and the results ("A snapshot or a reset is accepted, and the prepared update is then outdated").

**Evidence.** prepare_update background.rs:106 → admit table.rs:244-256 (only deltas are gated) → base = self.state, status = Preparing (background.rs:108, 131) → commit v2: `ptr_eq` and `Preparing` both hold (146), state replaced (151-155) → commit v3: base differs → `Outdated` (146-148).

**Fix.** Number each preparation in `LiveTable` and commit only the latest one.

**Test.** Prepare a delta, prepare a snapshot, commit both in order; expect `Outdated` and then the snapshot's rows. Today table_tests.rs:449-461 and app_table.rs:479-502 overtake only with a direct `apply_bundle`.

**At HEAD.** Still present (crates/frt-app/src/background.rs:151). The only non-test caller, frt-ui `frame.rs`, pulls no bundle while an update is being prepared, so it does not reach this.

**Checked.** Confirmed by reading: `admit` refuses only a `Delta` while the status is `Preparing` (`table.rs:244-256`), and `commit_prepared` accepts every update with the same base (`background.rs:146`).

### F-002 · Medium · A change that arrives during a preparation is lost

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app+frt-sim+glue` / R-08
- **Location:** `crates/frt-app/src/table.rs:247`

**Issue.** A delta that arrives during a preparation is consumed and dropped, and the table does not remember the loss. Prepare v2; `apply_bundle(delta v3)` returns `Preparing`; commit v2, status is `Current`; delta v4 touches another row and is applied. The change of v3 is missing for good. The contract at table.rs:39-40 says that after an error the table needs a snapshot and refuses other changes. There is also no public way to ask whether an update is being prepared.

**Evidence.** apply_bundle table.rs:205 → admit 233-247 takes the bundle by value and returns without setting a status → commit_prepared background.rs:151-154 sets `Current` → admit 248 checks only `version < shown`.

**Fix.** Return the bundle with the error, or remember the refusal and require a snapshot after the commit.

**Test.** This sequence must not end with v4 applied and `needs_snapshot() == false`.

**At HEAD.** Still present (crates/frt-app/src/table.rs:291); `frame.rs` avoids it in the same way.

### F-003 · Medium · A jump into an empty range loads far too many rows

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-app+frt-sim+glue` / R-09
- **Location:** `crates/frt-app/src/window.rs:240`

**Issue.** Without loaded rows, `values_per_row` returns the width of the whole range, as if there were one row per range. Take margin 100 and a list with one row per second, and `jump_to` a time inside a gap of 10 minutes. The jump asks for ±100 s and gets 0 rows. The next `scroll_to` extends each side by 200 s × 100 = 5.5 hours, so about 40,000 rows are requested where a few hundred are needed. If that is still empty, the next step is about 400 times larger again and can cover the whole table. `window:` exists to avoid exactly this. The results say the range "grows twice as far each time".

**Evidence.** jump_to 223-231 (range = ±vpr·margin) → empty snapshot, range_loaded 159 → scroll_to 170-181 wants both sides → reach 191-197 = width·margin·2^misses → values_per_row 241-251 returns `high - low`.

All places: crates/frt-app/src/window.rs:240-252, used at 191-206

**Fix.** Keep the last known distance between rows, and only double the width while the range is empty.

**Test.** Jump into a gap in an evenly spaced list and limit the rows loaded in any step. window_tests.rs:80-94 and app_window.rs:233-246 check only that enough was loaded.

**At HEAD.** Still present (window.rs:240-251, file unchanged).

### F-004 · Low · A row without weight can take the place of an equal row

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app+frt-sim+glue` / R-06, R-07
- **Location:** `crates/frt-app/src/table.rs:665`

**Issue.** For keys in the "unusual" path, a row with weight 0 can become the place of an equal row. Batch 1 holds row X with weight 0; batch 2 holds X with weights +1, +1, -1. X is then taken from batch 1. The values are right, but the wrong batch is counted as used and released at the wrong time.

**Evidence.** Net 629 skips weight 0 only in the first pass → 660-669 pushes (place, 0) → the later equal row only adds to that sum → 680 uses the weight-0 place → store chunk.rs:217-247.

All places: crates/frt-app/src/table.rs:665-669

**Fix.** Skip weight 0 in the second pass.

**Test.** `a_row_with_weight_0_keeps_no_batch_in_use`, as added later.

**At HEAD.** Fixed in 2893210 (table.rs:710).

**Checked.** Corrected in `2893210`.

### F-005 · Low · The smallest weight causes an overflow

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app+frt-sim+glue` / R-07
- **Location:** `crates/frt-app/src/table.rs:647`

**Issue.** `weight.abs()` overflows for `i64::MIN`. With overflow checks (debug, and this workspace's release profile), `apply_bundle` panics instead of returning `UnknownRow`. The sums at 668 do saturate.

**Evidence.** Arrived::check chunk.rs:88-92 validates only length and nulls → net table.rs:628-647.

**Fix.** `!matches!(weight, 1 | -1)`.

**Test.** A delta with weight `i64::MIN` returns an error and leaves the rows.

**At HEAD.** Still present (table.rs:691).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:concurrency-perf`: F-001 (A snapshot prepared after another update is lost, and the table stays wrong)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-app+frt-sim+glue`: F-002 (A change that arrives during a preparation is lost); F-004 (A row without weight can take the place of an equal row); F-005 (The smallest weight causes an overflow)
- `dom:concurrency-perf`: F-003 (A jump into an empty range loads far too many rows)

## 6. High-leverage tests to add

1. Random interleavings of prepare, apply and commit with several open preparations, against a model that knows the newest accepted bundle (F-001, F-002).
2. An upper limit for rows loaded per step in `app_window`, including jumps into gaps (F-003).
3. Weights from {i64::MIN, -2, -1, 0, 1, 2, i64::MAX} for equal and different rows of one key across batches, also checking batch releases (F-004, F-005).

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - The numbers in the results (10,000 runs, 21 planted mistakes) were not reproduced, because this review runs nothing.
- `WindowRow` does not say that the order must be ascending. With a descending `OrderKey`, `last - first` (window.rs:243) would underflow. I found no descending `order:` in the spec or plan, so I know of no caller that reaches it.
- No defect found in B-tree split, merge, borrow, bulk build or counts, by reading. The frt-app and app_* sim files contain no `unsafe`.
