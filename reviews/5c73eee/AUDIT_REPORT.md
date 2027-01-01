# Audit of `5c73eee` · app implement phase A: CountedBTree, LiveTable, prepared updates and windows

Commit of 2026-12-26, range `5c73eee^..5c73eee`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 2 Medium, 4 Low

The commit adds the crate `frt-app` with `CountedBTree`, `LiveTable`, updates from a second thread and ranges of long lists. It also adds random runs in `frt-sim`. The tree, the grouping of changes, the copying of small batches and the release of batches do what the plan asks. I found no defect in them that shows wrong rows.
The preparation on the second thread has two holes. If a snapshot is prepared while an older update is still open, the older update wins and the snapshot is lost (F-001). A change that arrives during a preparation is thrown away, and the table does not ask for a snapshot (F-002). The ranges of long lists have no upper limit, so one scroll can request a whole table (F-003).
All findings except F-006 are still open today. The only user of prepared updates, `frame.rs` in `frt-ui`, fetches no bundle while an update is being prepared, so it does not reach F-001 and F-002.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A snapshot prepared after another update is lost, and the table stays wrong | `crates/frt-app/src/background.rs:146` |
| F-002 | Medium | A change that arrives during a preparation is lost without a sign | `crates/frt-app/src/table.rs:247` |
| F-003 | Medium | One scroll or jump can request nearly the whole table | `crates/frt-app/src/window.rs:191` |
| F-004 | Low | `is_large` counts inserted and removed rows only once | `crates/frt-app/src/bundle.rs:110` |
| F-005 | Low | At each end of a list, about 38 requests bring no new rows | `crates/frt-app/src/window.rs:179` |
| F-006 | Low | A row with weight 0 can take the place of an equal row | `crates/frt-app/src/table.rs:665` |
| F-007 | Low | The smallest possible weight causes a panic instead of an error | `crates/frt-app/src/table.rs:647` |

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
| R-01 | Create `crates/frt-app` (depending on `fdb-query`, `arrow-array`, `arrow-buffer`, `arrow-data`, `arrow-schema`; no `fdb` dependency). | `sub:frt-app+frt-sim+glue` | Met | — | `crates/frt-app/Cargo.toml` has `arrow-array`, `arrow-schema` and `fdb-query`, and no `fdb`. `arrow-buffer` and `arrow-data` are not needed, and `plans/app_a1_results.md` names the real list |
| R-02 | (step 2) `insert(key, val)`, `remove(&key)`, `get_at(pos: usize) -> Option<(&K, &V)>`, `position_of(&key) -> Option<usize>`, `range(...)`, `len()`. | `sub:frt-app+frt-sim+glue` | Met | — | `crates/frt-app/src/btree.rs:88`, `:97`, `:160`, `:210`, `:214`, `:262` |
| R-03 | (step 2) Keys are ordered by `(OrderKey, RowKey)` using a total order (`OrdValue` wrapper: `NULL` sorts consistently, floats use `f32::total_cmp` / `f64::total_cmp` so `-0.0` and `NaN` never panic). | `sub:frt-app+frt-sim+glue` | Met | — | `crates/frt-app/src/row.rs:182-273`: `NULL` last, `total_cmp`, hash by bits. The key of the tree is `(OrderKey, Key)` in `crates/frt-app/src/table.rs:65` |
| R-04 | (step 2) Debug/test invariant checker verifying every node's subtree count, sorted order and fill factor. | `sub:frt-app+frt-sim+glue` | Met | — | `crates/frt-app/src/btree.rs:285-351` checks counts, splits, order, size of blocks and depth |
| R-05 | (step 3) `Row` trait: `Key`, `OrderKey`, `Borrowed<'a>`, column count, `borrow(batch: &'a RecordBatch, row: usize) -> Self::Borrowed<'a>`, `key_at`, `order_key_at`, `changed_columns(old_batch, old_row, new_batch, new_row) -> ColumnMask`. | `sub:frt-app+frt-sim+glue` | Met | — | `crates/frt-app/src/row.rs:30-65`. The column count is the length of `COLUMNS` |
| R-06 | (step 3) **Chunks and memory management:** - `SMALL_BATCH_BYTES = 64 * 1024`: incoming batches smaller than 64 KiB are copied into an owned app-memory chunk at once and their `BatchId` is placed straight into `released_batches` for the next `Take`. Larger batches stay as `Arc<RecordBatch>` zero-copy chunks. - Tracks `live_rows` and `tota | `sub:frt-app+frt-sim+glue` | Met | F-006 | `crates/frt-app/src/chunk.rs:13`, `:194-255`, `crates/frt-app/src/table.rs:575-618`. A batch is released when its last reader drops it (`crates/frt-app/src/chunk.rs:37-42`) |
| R-07 | (step 3) **Bundle application (`apply_bundle(&mut self, bundle) -> ChangeSummary`):** - `Snapshot` / `Reset`: replaces all chunks, rebuilds `by_key` and `order`, marks all prior chunk `BatchId`s released. - `Delta(ExecBatch)`: groups `-1` and `+1` rows by `R::Key` regardless of row order within the batch so `-1 old, +1 new` always produc | `sub:frt-app+frt-sim+glue` | Met | F-006, F-007 | `crates/frt-app/src/table.rs:385-561` and `:623-693`. Ending the query after a key that occurs twice is left to the code that feeds the table, and the results say so |
| R-08 | Write `background.rs`: for bundles with `> 1,000` changed rows or snapshots with `> 10,000` rows, `prepare_update` builds the next `by_key` / `order` on a worker thread while the old `LiveTable` remains readable, returning a `PreparedUpdate` swapped in O(1) via `commit_prepared`. | `sub:frt-app+frt-sim+glue` | Partial | F-001, F-002, F-004 | `crates/frt-app/src/background.rs:99-158` and `crates/frt-app/src/bundle.rs:92-114`. A single preparation works. A preparation that is overtaken by another one does not |
| R-09 | Write `window.rs`: `WindowedLiveTable<R>` for `window:` queries on `large` tables — tracks the active range `[low, high]` around the requested visible viewport + prefetch margin, emits range changes on scroll, and pairs with the companion total-count value. | `sub:frt-app+frt-sim+glue` | Partial | F-003, F-005 | `crates/frt-app/src/window.rs:104-253`. The range follows the visible rows, but it does not stay around them |
| R-10 | Exit check: `CountedBTree` matches a sorted `Vec` across 100,000 random insert/remove/position operations and passes its structural invariant check at every step. `LiveTable` matches a reference `BTreeMap` across random `Snapshot`, `Delta` (including unordered `-1`/`+1`, cancelling edits, `NULL`s, `-0.0`, `NaN`) and `Reset` sequences; batches `< 64 KiB` release their `BatchId` immediately; chunks below 25% live compact and release; background swap produces identical state to synchronous apply; a snapshot with a key that occurs twice is reported as such and leaves the rows as they were; a `compile_fail` doctest confirms a `Row<'a>` cannot outlive `apply_bundle`. | `sub:frt-app+frt-sim+glue` | Met | — | `crates/frt-app/src/btree.rs:602-611` checks 100,000 steps one by one. `crates/frt-sim/src/app_table.rs:285-509` covers the random bundles, `crates/frt-app/src/table_tests.rs:180-197` the double key, and `crates/frt-app/src/table.rs:30-37` the borrowed row. I read these tests and ran nothing |
| R-11 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 5c73eee^:plans/app_a1_plan.md`) | `sub:frt-app+frt-sim+glue` | Partial | F-001, F-003 | The commit does not change the plan. Two sentences of `plans/app_a1_results.md` are wrong: line 27 about overtaken updates, and line 30 about a range that only doubles |

## 4. Canonical findings

### F-001 · High · A snapshot prepared after another update is lost, and the table stays wrong

- **Severity / Confidence / Category / Slice / Req:** High / high / `concurrency` / `sub:frt-app+frt-sim+glue` / R-08, R-11
- **Location:** `crates/frt-app/src/background.rs:146`

**Issue.** `commit_prepared` recognizes an update only by the address of its base state. Two updates that are prepared one after the other have the same base. So the table accepts the older one and refuses the newer one:
1. The table shows version 1. `prepare_update` gets a change to version 2.
2. Before it is committed, `prepare_update` gets a snapshot of version 3. The documentation of the function allows this and says that the first update is then outdated.
3. The worker finishes the jobs in order. `commit_prepared` accepts version 2, and the status becomes `Current`.
4. `commit_prepared` refuses version 3 with `Outdated`. The documentation says that an outdated update changes nothing, so a caller has no reason to react.
5. `needs_snapshot()` is `false`, and the table accepts the change to version 4 on top of the rows of version 2.

Rows that only the snapshot added or removed stay wrong until a later change happens to contradict them. If the first update fails instead, its error sets `NeedsSnapshot`, and the valid snapshot is refused as well.

**Evidence.** `admit` refuses only a `Delta` during a preparation (`crates/frt-app/src/table.rs:244-256`). `prepare_update` takes `Arc::clone(&self.state)` as base and sets `Preparing` again (`crates/frt-app/src/background.rs:108`, `:131`). For the first update, `ptr_eq` and the status both fit (`:146`), and the state is replaced (`:151-155`). For the second one, the base is different now (`:146-148`). The next change passes the check of the version (`crates/frt-app/src/table.rs:248`). This contradicts `crates/frt-app/src/background.rs:93-95` and `plans/app_a1_results.md:27`.

**Fix.** Give each preparation a number in `LiveTable`, and let `commit_prepared` accept only the latest one. A direct snapshot, a reset and an error also have to make the number invalid.

**Test.** Prepare a change, prepare a snapshot, and commit both in this order. Expect `Outdated` for the first and the rows of the snapshot after the second. Today, `crates/frt-app/src/table_tests.rs:449-461` and `crates/frt-sim/src/app_table.rs:479-502` overtake an update only with a direct `apply_bundle`, which replaces the base.

**At HEAD.** Still present (`crates/frt-app/src/background.rs:151`). `crates/frt-ui/src/frame.rs` is the only caller outside of tests and does not prepare two updates of one table at once.

### F-002 · Medium · A change that arrives during a preparation is lost without a sign

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app+frt-sim+glue` / R-08
- **Location:** `crates/frt-app/src/table.rs:247`

**Issue.** `apply_bundle` and `prepare_update` take the bundle by value. During a preparation, they drop a change and return `Preparing`. The table does not remember that it has missed something:
1. An update to version 2 is being prepared.
2. `apply_bundle` gets the change to version 3 and returns `Preparing`. The bundle is gone.
3. `commit_prepared` shows version 2 and sets the status to `Current`.
4. The change to version 4 concerns another row, and the table accepts it. The change of version 3 is missing for good.

The documentation of `LiveTable` promises the opposite: after an error, the table needs a snapshot and refuses other changes until then. A caller cannot help itself with a copy of the bundle either. `admit` has already released the batches, so the store may write over their shared memory. The caller must know from its own `Preparation` that it has to wait, because the table has no function that tells.

**Evidence.** `crates/frt-app/src/table.rs:205` calls `admit`, which wraps the batches in leases (`:233-243`) and returns without changing the status (`:247`). Dropping a lease reports the batch as released (`crates/frt-app/src/chunk.rs:37-42`). `commit_prepared` sets `Current` without looking for a missed change (`crates/frt-app/src/background.rs:151-154`). The next change is only compared with the shown version (`crates/frt-app/src/table.rs:248`). The promise is in `crates/frt-app/src/table.rs:39-40`.

**Fix.** Return the bundle together with the error, before its batches are released. Or remember the refusal, and let `commit_prepared` end in `NeedsSnapshot`.

**Test.** Run the four steps above. At the end, either the change of version 3 is in the table, or `needs_snapshot()` is `true`. The present test (`crates/frt-app/src/table_tests.rs:455-461`) applies a snapshot right after the refusal, which hides the loss.

**At HEAD.** Still present (`crates/frt-app/src/table.rs:291`). `crates/frt-ui/src/frame.rs` fetches no bundle while an update is being prepared.

### F-003 · Medium · One scroll or jump can request nearly the whole table

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-app+frt-sim+glue` / R-09, R-11
- **Location:** `crates/frt-app/src/window.rs:191`

**Issue.** `scroll_to` and `jump_to` estimate the new range from the average distance of the loaded rows. Nothing limits how many rows the new range contains. Two cases lead to far too many:
- **The density changes.** A list has 100 old rows, one per day, and then 1,000,000 rows within one day. The margin is 50, the old rows are loaded, and 10 of them are left below the visible part. `scroll_to` asks for 40 more days, because 40 rows are missing and the average distance is one day. This range contains all 1,000,000 new rows. `jump_to` uses the same estimate for a place with another density.
- **The loaded range is empty.** Then `values_per_row` returns the width of the whole range, as if it had one row. Take one row per second, a margin of 100 and a jump into a gap of 10 minutes. The jump asks for 100 s on both sides and gets nothing. The next `scroll_to` adds 200 s times 100 on each side, which is 5.5 hours. That is about 40,000 rows where a few hundred are enough. If this range is empty too, the next step is about 400 times as large.

The store then computes and sends all these rows, and the app builds its indexes for them. The next `scroll_to` gives most of them back, because more than four margins are loaded. `window:` exists to avoid exactly this. The results say that the range "grows twice as far each time", which is not true for an empty range.

**Evidence.** `scroll_to` calls `reach`, which is `values_per_row` times the missing rows times the factor for misses (`crates/frt-app/src/window.rs:191-207`). The average comes from the first and the last loaded row (`:241-246`), and for an empty table from the ends of the range (`:247-252`). `jump_to` uses it at `:225`. The result goes to the caller without a limit (`:212-218`). The range is only made smaller by a later call (`:187-208`).

**Fix.** Let the query for a range also have a limit of rows, counted from the visible part, or ask for the number of rows before loading a much larger range. For an empty range, keep the last known distance between rows and only double the width.

**Test.** Use a list whose density changes by a factor of 10,000, and jump into a gap. Check in every step that not more than some margins of rows are loaded. Today, `crates/frt-sim/src/app_window.rs:233-246` and `crates/frt-app/src/window_tests.rs:80-94` only check that enough rows are there. The one upper limit (`crates/frt-app/src/window_tests.rs:73`) is for evenly spaced rows.

**At HEAD.** Still present (`crates/frt-app/src/window.rs:191` and `:240-253`, the file is unchanged). No app uses `WindowedLiveTable` yet.

### F-004 · Low · `is_large` counts inserted and removed rows only once

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-app+frt-sim+glue` / R-08
- **Location:** `crates/frt-app/src/bundle.rs:110`

**Issue.** `is_large` compares the larger one of the added and the removed rows with the limit of 1,000. That is right for updated rows, which occur with both weights. But 1,000 inserted rows and 1,000 other removed rows are 2,000 changed rows, and `is_large` returns `false`. Changes like this are normal for a range that moves: rows leave on one side and arrive on the other. The UI thread then does up to twice the work that the limit allows.

**Evidence.** `crates/frt-app/src/bundle.rs:98-110` adds up both kinds and takes `added.max(removed)`. The plan names more than 1,000 changed rows as the limit for the second thread.

**Fix.** Use the sum of both with a limit that fits updated rows, or count the different keys.

**Test.** A change with 1,000 inserted and 1,000 other removed rows is large. Today, `crates/frt-app/src/table_tests.rs:412-427` only uses updated rows.

**At HEAD.** Still present (`crates/frt-app/src/bundle.rs:110`).

### F-005 · Low · At each end of a list, about 38 requests bring no new rows

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-app+frt-sim+glue` / R-09
- **Location:** `crates/frt-app/src/window.rs:179`

**Issue.** The library does not know where a list begins or ends. At the first row, `scroll_to` asks for an earlier range again and again, until the range begins at the smallest possible value. For times in microseconds, one row per second and a margin of 50, these are about 38 requests one after the other. None of them brings a row. The same happens at the last row, which is where a list of events usually opens. The total number does not help, because it only says that not all rows are loaded. When the user scrolls away from the end, the range is cut to the margin, so coming back costs the same again.

**Evidence.** `wants` is only `false` at `low == 0`, at the last value, or if all rows of the list are loaded (`crates/frt-app/src/window.rs:175-181`). Each miss doubles the distance (`:193`, `:209-211`), and only one request is open at a time (`:167`). The cut is at `:199-207`. `crates/frt-app/src/window_tests.rs:86` expects that the range reaches `i64::MIN`.

**Fix.** Let the companion query also return the smallest and the largest value of the column, and stop there.

**Test.** Show the first rows of a list with 10,000 rows and real times, and limit the number of requests to a few.

**At HEAD.** Still present (`crates/frt-app/src/window.rs:179`, the file is unchanged).

### F-006 · Low · A row with weight 0 can take the place of an equal row

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app+frt-sim+glue` / R-06, R-07
- **Location:** `crates/frt-app/src/table.rs:665`

**Issue.** If a key occurs several times in a bundle, `net` adds up its rows in a second pass. This pass does not skip rows with weight 0. If such a row comes first, an equal row with weight 1 only adds to its sum, and the table uses the place of the row with weight 0. The values are right, because both rows are equal. But the table can count the wrong batch as used. So one batch is released too late and the other too early. Too early is harmless, because the table does not read that batch for this row.

**Evidence.** The first pass skips weight 0 (`crates/frt-app/src/table.rs:629`), and the second one does not (`:659-671`). The place goes to `store` through `same.added` (`:680`), which counts the rows of each batch (`crates/frt-app/src/chunk.rs:217-247`).

**Fix.** Skip rows with weight 0 in the second pass too.

**Test.** One batch has a row with weight 0, and a second one has the same row with weights 1, 1 and -1. Only the second batch may be in use.

**At HEAD.** Fixed in `2893210` (`net` skips these rows at `crates/frt-app/src/table.rs:710`, with the test `a_row_with_weight_0_keeps_no_batch_in_use`).

### F-007 · Low · The smallest possible weight causes a panic instead of an error

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app+frt-sim+glue` / R-07
- **Location:** `crates/frt-app/src/table.rs:647`

**Issue.** `weight.abs()` overflows for `i64::MIN`. Debug builds and the release profile of this workspace check for overflows, so `apply_bundle` panics on the thread of the UI. It should return `UnknownRow`, as for other wrong weights. On the second thread, the panic becomes the error `Worker`. The store does not send such a weight on purpose, so this needs a damaged bundle or another mistake.

**Evidence.** `Arrived::check` looks only at the number of weights and at `NULL` (`crates/frt-app/src/chunk.rs:88-92`). `net` then computes `weight.abs()` (`crates/frt-app/src/table.rs:647`). `Cargo.toml:39` switches the checks on.

**Fix.** Write the condition as `!matches!(weight, 1 | -1)`.

**Test.** A change with the weight `i64::MIN` returns an error, and the rows stay as they were.

**At HEAD.** Still present (`crates/frt-app/src/table.rs:691`).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:concurrency-perf`: F-001 (A snapshot prepared after another update is lost, and the table stays wrong)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-app`: F-002 (A change that arrives during a preparation is lost without a sign); F-004 (`is_large` counts inserted and removed rows only once); F-005 (At each end of a list, about 38 requests bring no new rows); F-007 (The smallest possible weight causes a panic instead of an error)
- `dom:concurrency-perf`: F-003 (One scroll or jump can request nearly the whole table)

Nothing to do at HEAD: F-006

## 6. High-leverage tests to add

- Random orders of preparing, applying and committing with several open preparations, compared with a model that knows the newest accepted bundle. This finds F-001 and F-002.
- Snapshots with a key that occurs twice, also through the second thread, in the random runs. `refuse` in `crates/frt-sim/src/app_table.rs:404-464` only makes wrong changes, and one test covers the direct way.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

F-001 and F-002 were reproduced with the code of `d656ee4`, in a temporary test next to the tests of the table. F-001: the older change was accepted and the newer snapshot refused as `Outdated`. `needs_snapshot()` was `false`, and after the next change the table showed the rows 1, 2 and 4 instead of 3 and 4. F-002: the change during the preparation returned `Preparing`. Afterwards `needs_snapshot()` was `false`, the next change was accepted, and row 3 was missing.

**Not verified:**

- The numbers in `plans/app_a1_results.md` (10,000 runs, 21 planted mistakes) were not reproduced, because this review runs nothing.
- The results name fdb `c29dba3`, but `Cargo.lock` of this commit has `40fd52c`. I could not find out which version the runs used.
- When a large chunk becomes mostly unused, `tidy` copies its remaining rows in the same call, also for a change of one row. For a list of 1,000,000 rows, that can be 250,000 rows on the UI thread. I did not measure how long this takes.
- `range_loaded` does not say which range was loaded, and a `Bundle` does not either. If the rows of an older request arrive after `jump_to`, the app has to tell them apart by other means. Whether the store makes this possible is not decided in this commit.
- `WindowRow` does not say that the order must be ascending. With a descending order, `last - first` in `crates/frt-app/src/window.rs:243` would overflow. I found no such order in the specification.
