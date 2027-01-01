# Audit of `5f7bdd7` · app implement phase D: views in the app over live queries and staged changes

Commit of 2026-12-26, range `5f7bdd7^..5f7bdd7`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 6 Low

The commit adds `LocalViewSet`, which moves live queries and the views over them to the next version together. Staged changes lie on top of the saved rows, and a second thread can compute new parameters. This works for the normal cases, and the random runs compare 14 views with fdb. Two defects appear when staged changes are unusual: a staged duplicate ends a view for good (F-001), and one staged row that cannot be computed makes a committed change count twice (F-002). The other findings are small: a missing call after a panic (F-003), values and limits that are checked too late (F-004), F-005, a macro check that is too strict (F-006), and two gaps in the tests (F-007), F-008. All of them are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A staged change that is never saved ends a view for good | `crates/frt-app/src/local.rs:284` |
| F-002 | Medium | One staged row that cannot be computed makes a committed change count twice | `crates/frt-app/src/source.rs:139` |
| F-003 | Low | After a panic on the second thread, `ready` is never called | `crates/frt-app/src/views.rs:794` |
| F-004 | Low | One invalid staged value removes all staged changes of a list | `crates/frt-app/src/source.rs:123` |
| F-005 | Low | A memory limit that is not allowed is accepted until the rows arrive | `crates/frt-app/src/local.rs:166` |
| F-006 | Low | `local_view!` refuses a `WITH` name that equals a table | `crates/frt-app-macros/src/query.rs:238` |
| F-007 | Low | The random runs accept every refused change of parameters | `crates/frt-sim/src/app_views.rs:1159` |
| F-008 | Low | No caller and no test can ever see a cancelled computation | `crates/frt-app/src/local.rs:42` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app+frt-sim+glue-bundle` | `crates/frt-app/src/background.rs` (5)<br>`crates/frt-app/src/lib.rs` (12)<br>`crates/frt-app/src/local.rs` (301)<br>`crates/frt-app/src/macros.rs` (4)<br>`crates/frt-app/src/overlay.rs` (220)<br>`crates/frt-app/src/query.rs` (32)<br>`crates/frt-app/src/source.rs` (374)<br>`crates/frt-app/src/table.rs` (44)<br>`crates/frt-app/src/views.rs` (862)<br>`crates/frt-app/tests/compile_fail.rs` (9)<br>`crates/frt-app/tests/views.rs` (697)<br>`crates/frt-sim/src/app_views.rs` (1355)<br>`crates/frt-sim/src/app_views.sql` (18)<br>`crates/frt-sim/src/main.rs` (12)<br>`crates/frt-app-macros/src/query.rs` (41)<br>`crates/frt-app-schema/src/lib.rs` (5)<br>`crates/frt-app-schema/src/staged.rs` (161)<br>`crates/frt-store/src/answer.rs` (1)<br>`crates/frt-sync/src/errors.rs` (3) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:deps` (low risk) | `Cargo.lock` (4) | claims and pins |
| `sub:docs` (low risk) | `plans/app_a1_plan.md` (7)<br>`plans/app_a1_results.md` (39)<br>`specs/frt_app.md` (9) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/app_a1_plan.md, section "8. D — Runtime `LocalViewTable` (DBSP in the app)", as of 5f7bdd7^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) `LocalViewTable<R>` wraps `fdb_query::local::LocalQuery`, `fdb_query::local::LocalView`, `LiveTable<R>` (its output), `LocalLimits` (default 32 MiB, >= 1 MiB), and a per-input **effective-row map** for staged overlays. | `sub:frt-app+frt-sim+glue-bundle` | Met | F-005 | crates/frt-app/src/local.rs:95-103 wraps `LocalQuery`, `LocalView` and `LiveTable`. The map of effective rows is `ViewSource::shown` (crates/frt-app/src/source.rs:56-62), one per live query instead of one per view. The memory limit is checked late |
| R-02 | (step 1) **Bootstrap (`create`):** loads initial rows from each source `LiveTable` (applying any currently staged edits on top!) into `LocalView::create`, drains `LocalView::rows()` into the output `LiveTable<R>`, and drops `LocalChanges` immediately. | `sub:frt-app+frt-sim+glue-bundle` | Partial | F-002 | crates/frt-app/src/local.rs:113-130 and crates/frt-app/src/source.rs:220-229 load the rows with the staged changes and drop `LocalChanges`. `add_source` loses the error of staged changes (crates/frt-app/src/views.rs:428-429) |
| R-03 | (step 1) **Incremental update (`apply`):** - Accepts base deltas from source `LiveTable`s and/or staged key-edit changes from open `Stage`s. - Computes exact net Z-set deltas (`-1` only for rows currently present in the effective input, `+1` for new/updated rows; cancelling base-commit + stage-drop emits nothing!). - Calls `LocalView::ap | `sub:frt-app+frt-sim+glue-bundle` | Partial | F-002, F-004 | crates/frt-app/src/source.rs:133-217 computes exact net changes, and a commit cancels out with the end of its staging area. The rows are wrong while staged changes cannot be computed |
| R-04 | (step 1) **Error handling and rebuild:** if `LocalView::apply` fails (e.g. `MemoryLimitExceeded`, division by zero), leaves the output `LiveTable<R>` at its previous version, marks `stale = true`, reports the error, and refuses to apply further deltas until `rebuild()` creates a fresh `LocalView` from the current source snapshots. If `cr | `sub:frt-app+frt-sim+glue-bundle` | Partial | F-001 | crates/frt-app/src/local.rs:264-287 and crates/frt-app/src/views.rs:263-312, 701-764 keep the rows and refuse further changes until `rebuild`. A duplicate that is only staged also ends the view |
| R-05 | (step 1) **Parameter updates (`set_params`):** builds a new `LocalView` with the new parameter values (supporting an `Arc<AtomicBool>` cancel token so typing a new search letter cancels an in-flight background rebuild for a slow join). | `sub:frt-app+frt-sim+glue-bundle` | Met | F-003 | crates/frt-app/src/views.rs:714-851, the cancel flag is at 181-185 and 791-792 |
| R-06 | (step 1) **Multiple views in one frame:** `LocalViewSet` updates all views in topological order for one `Version` so a list and its local sum/filter always show the same version. | `sub:frt-app+frt-sim+glue-bundle` | Met | — | crates/frt-app/src/views.rs:388-412 and 551-583. An input must exist before the view that reads it, so the order of the numbers is the order of the updates |
| R-07 | Exit check: Filter, `ILIKE` search, `GROUP BY` sum, `LIMIT`, join, and view-over-view `LocalViewTable`s match real `fdb` SQL results across random inserts, updates, deletes, staged edits, staged commits, staged cancels and parameter changes. Exceeding `LocalLimits` or triggering division by zero returns an error without corrupting the displayed rows, and `rebuild()` restores agreement with `fdb`. Cancelling a background rebuild stops cleanly with `Error::Cancelled`. | `sub:frt-app+frt-sim+glue-bundle` | Partial | F-007, F-008 | crates/frt-sim/src/app_views.rs:1213-1310 compares with fdb. crates/frt-app/tests/views.rs:330-396 covers division by zero and memory, 544-572 covers cancelling. No test sees `Error::Cancelled`, and refused parameters are not checked |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 5f7bdd7^:plans/app_a1_plan.md`) | `sub:frt-app+frt-sim+glue-bundle` | Met | — | plans/app_a1_results.md section D names its open points, and the plan states openly that a view can no longer name a table of `schema.sql`. Nobody can check the counts of runs and planted mistakes by reading |

## 4. Canonical findings

### F-001 · Medium · A staged change that is never saved ends a view for good

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app+frt-sim+glue-bundle` / R-04
- **Location:** `crates/frt-app/src/local.rs:284`

**Issue.** `fail` sets `ViewState::Ended` after every `BundleError::DuplicateKey`, also if only staged rows cause the duplicate. An ended view ignores all later changes and snapshots, and `rebuild` refuses it with `ViewError::Ended`. Views that read it wait for ever. The `key:` of such a view can be right for everything that the store can contain.
Example with crates/frt-app/tests/schema.sql, where `lists` has `UNIQUE (space, name)`:
1. A view joins the open tasks with the lists of one space on `name = title`, with `key: id`. Names are unique in the store, so each task appears at most once.
2. A form renames a list. While the user types, the text equals the name of another list for a moment.
3. The overlay now has two lists with that name. The join gives one task twice, and the view ends.
4. The next letter, or cancelling the form, does not bring the view back. It shows old rows from then on.
Only `set_params` or `prepare_params` revive the view, even with the same parameters, because `build` does not check for `Ended`. This contradicts the comment of `ViewError::Ended`, which says that building it again would not help. The decision in the results ("it is the same mistake after a change") does not consider staged changes.

**Evidence.** crates/frt-app/src/views.rs:290 (`apply`) → crates/frt-app/src/local.rs:271-274 → 284 (`Ended`) → crates/frt-app/src/views.rs:277 (ignores everything, also `Replaced`) and 703-705 (`rebuild` refuses). The way back: crates/frt-app/src/views.rs:714-728 → 751-754 → crates/frt-app/src/local.rs:250-255. The macro accepts such a key of a join, because it cannot know better (crates/frt-app-schema/src/key.rs:100-102).

**Fix.** While staged changes lie on an input, treat a duplicate as `Stale` and compute the view again when the staged changes are different. End the view only if the saved rows alone have the duplicate. Let `rebuild` and `set_params` follow the same rule.

**Test.** Stage a rename to a name that is taken, then take the staged change back. The view must be `Current` again and equal the SQL in fdb.

**At HEAD.** Still present (crates/frt-app/src/local.rs:284, crates/frt-app/src/views.rs:277 and 703).

### F-002 · Medium · One staged row that cannot be computed makes a committed change count twice

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app+frt-sim+glue-bundle` / R-02, R-03
- **Location:** `crates/frt-app/src/source.rs:139`

**Issue.** `edits` computes all new staged rows of a live query together. If one of them fails, the whole call fails, and the live query keeps its previous edits. It then applies them to newer saved rows.
Example with a live query that selects `votes` and `100 / votes`:
1. Area 1 adds 1 to `votes` of a task. The saved value is 1, so the views show 2.
2. Area 2 inserts a task with `votes = 0`. `edits` fails with a division by zero, and the edit of area 1 stays.
3. Area 1 commits. The bundle brings `votes = 2`, and the overlay now contains only area 2. `edits` fails again, so the old edit adds 1 once more. The views and their totals show 3 until area 2 is corrected or dropped.
The report of the update contains an error, but `SourceReport::staged` only promises that the views still show the changes before. Two more effects have the same cause:
- After `change_source`, staged rows of the old list appear in the views of the new list, if the new staged rows fail for the new parameters.
- `add_source` drops the error. Its comment says that a failure shows with the next update, but an update without `staged` does not compute the edits again and reports nothing.

**Evidence.** crates/frt-app/src/source.rs:139-144 (keeps `self.edits`) ← 305-312 ← 341-357 (`LocalView::create` over all new rows). Then 157 (the bundle is applied) → 170 → 237-238 (the old `add` on the new row) → 190-212 (the wrong difference goes to the views). Also crates/frt-app/src/views.rs:428-429 and 661-673.

**Fix.** Compute each new row alone after a failure and leave out only the one that fails. Drop every edit that is no longer in the overlay or belongs to other parameters. Remember the failure, so that the next update tries again and reports it.

**Test.** Run the example above. After the commit, the sum of `votes` must contain 2 for the first task. Do the same with `change_source` while an insert fails for the new parameters.

**At HEAD.** Still present (crates/frt-app/src/source.rs:139-144, crates/frt-app/src/views.rs:429).

### F-003 · Low · After a panic on the second thread, `ready` is never called

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app+frt-sim+glue-bundle` / R-05
- **Location:** `crates/frt-app/src/views.rs:794`

**Issue.** `prepare_params` promises that the worker calls `ready` when it is done, also after an error. If `Built::new` panics, the closure ends before `ready`. `Worker` catches the panic and goes on without a sign. An app that waits for `ready` never calls `finish_params`, so it never gets `ViewError::Worker`. The search keeps showing the rows of the old letters. `prepare_update` in the same crate handles this case.

**Evidence.** crates/frt-app/src/views.rs:800 panics → crates/frt-app/src/background.rs:23-29 catches it → crates/frt-app/src/views.rs:801 is skipped. Compare crates/frt-app/src/background.rs:115-128.

**Fix.** Put `catch_unwind` around `built()`, send `ViewError::Worker`, and then always call `ready`.

**Test.** Let the computation panic. `ready` must still arrive, and `finish_params` must return `ViewError::Worker`.

**At HEAD.** Still present (crates/frt-app/src/views.rs:794-802).

### F-004 · Low · One invalid staged value removes all staged changes of a list

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app+frt-sim+glue-bundle` / R-03
- **Location:** `crates/frt-app/src/source.rs:123`

**Issue.** `StageOverlay::change` is public and accepts any `Value`. An `Updated` with `NULL` for a column that is `NOT NULL` passes `edits` unchecked and fails only in `show`. `update` then clears all edits of this live query, so the views lose the valid changes of every other row too. The comment of `SourceReport::staged` says the opposite: the views still show the changes before. The set itself keeps the overlay, but nothing tries it again until the next update with `staged`.

**Evidence.** crates/frt-app/src/source.rs:170 → 237-238 → 264 (`LocalTable::batch` checks each value and returns `NotNullViolation`) → 123-129 (clears `edits` and `shown`). The wrong comment is at 69.

**Fix.** Check the values in `edits`, before anything is replaced, and leave out only the row that is wrong. Correct the comment.

**Test.** Stage a valid change and one with `NULL` in a `NOT NULL` column. The valid one must stay visible, and the report must name the other one.

**At HEAD.** Still present (crates/frt-app/src/source.rs:123-129). Whether the typed functions of today can produce such a value was not checked.

### F-005 · Low · A memory limit that is not allowed is accepted until the rows arrive

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app+frt-sim+glue-bundle` / R-01
- **Location:** `crates/frt-app/src/local.rs:166`

**Issue.** `add_view_with` documents a limit from 1 MiB to 4 GiB, but checks nothing itself. With 1,024 bytes and a live query that still waits for its snapshot, the call returns `Ok`. When the snapshot arrives, fdb refuses the limit, and the view becomes `Stale`. No `rebuild` can help, because the limit of a view never changes. With rows at hand, the same call fails at once, so the mistake can stay hidden in a test.

**Evidence.** crates/frt-app/src/views.rs:459 (no check) → 463 (not ready, so nothing is built) → 302-307 (the snapshot fails) → `LocalView::create` in fdb `9f8750c` (`InvalidConfig`).

**Fix.** Check the range in `LocalViewTable::new`.

**Test.** Add a view with 1,024 bytes over a live query without rows. The call must fail.

**At HEAD.** Still present (crates/frt-app/src/local.rs:166, crates/frt-app/src/views.rs:459).

### F-006 · Low · `local_view!` refuses a `WITH` name that equals a table

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-app+frt-sim+glue-bundle` / -
- **Location:** `crates/frt-app-macros/src/query.rs:238`

**Issue.** The new check refuses a view that names a table of `schema.sql`. It uses `reads`, which collects the names of all relations in the SQL, also those that `WITH` defines. So `WITH tasks AS (SELECT id, title FROM Open) SELECT id, title FROM tasks` does not compile, although it reads only the live query `Open`. The message says that the app does not have the rows of `tasks`, which misleads the developer. Another name after `WITH` avoids the problem.

**Evidence.** crates/frt-app-macros/src/query.rs:231-245 → crates/frt-app-schema/src/query.rs:70-91 (`pre_visit_relation` takes every name).

**Fix.** Leave out the names that `WITH` defines in the scope of the relation.

**Test.** The view above must compile. A view that really reads `tasks` inside of such a `WITH` must still fail.

**At HEAD.** Still present (crates/frt-app-macros/src/query.rs:249).

### F-007 · Low · The random runs accept every refused change of parameters

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-app+frt-sim+glue-bundle` / R-07
- **Location:** `crates/frt-sim/src/app_views.rs:1159`

**Issue.** The comment of `set_params` says that a refusal must only happen if fdb fails too. The code drops the error with `.ok()?` and never asks fdb. The counter of new parameters rises before the call, so the printed numbers look right as well. If `set_params` failed for every view that is `Stale`, or always, the runs would still pass. `prepare` ignores errors of `prepare_params` in the same way. `rebuild` a few lines below does compare with fdb.

**Evidence.** crates/frt-sim/src/app_views.rs:1036-1050 (`None` gives `Ok(())`), 1151-1162, and 1174 for `prepare_params`. The counters are at 1038 and 1055.

**Fix.** After an error, run the SQL with the new values in fdb. Accept the error only if fdb fails too or if rows are missing. Count only successes.

**Test.** Let `set_params` return `ViewError::Stale` for every view that is `Stale`. The runs must find it.

**At HEAD.** Still present (crates/frt-sim/src/app_views.rs:1161 and 1176).

### F-008 · Low · No caller and no test can ever see a cancelled computation

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-app+frt-sim+glue-bundle` / R-07
- **Location:** `crates/frt-app/src/local.rs:42`

**Issue.** The exit check asks that cancelling ends with `Error::Cancelled`. The crate sets the flag only when it drops the result or when the result is outdated. In the first case, nobody reads the error. In the second case, `finish_params` returns `ViewError::Outdated` instead. So the public function `ViewError::is_cancelled` can never return true. The test only waits until the job ends within a second. It would also pass if the job had ended with another error.

**Evidence.** crates/frt-app/src/views.rs:181-185 and 228-232 (the only places that set the flag), 829-831 (`Outdated`), and crates/frt-app/tests/views.rs:567-571.

**Fix.** Test `Built::new` with a flag inside the crate and require `Error::Cancelled`. Remove `is_cancelled`, or return the error to the caller.

**Test.** Set the flag while `Built::new` computes a large join, and compare the error.

**At HEAD.** Still present (crates/frt-app/src/local.rs:43, which nothing calls).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-app`: F-001 (A staged change that is never saved ends a view for good); F-002 (One staged row that cannot be computed makes a committed change count twice); F-003 (After a panic on the second thread, `ready` is never called); F-004 (One invalid staged value removes all staged changes of a list); F-005 (A memory limit that is not allowed is accepted until the rows arrive)
- `sub:frt-app-macros`: F-006 (`local_view!` refuses a `WITH` name that equals a table)
- `dom:testing`: F-007 (The random runs accept every refused change of parameters); F-008 (No caller and no test can ever see a cancelled computation)

## 6. High-leverage tests to add

- Random runs with a live query whose computed column fails for some staged rows, through commit, cancel and `change_source`. Once the failing row is gone, every view must equal fdb.
- Call `rebuild`, `set_params` and `prepare_params` from each `ViewState`, also after staged duplicates are gone. Success or failure must match fdb and the documented state.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

F-001 and F-002 were reproduced with the code of `d656ee4`, in temporary tests next to `crates/frt-app/tests/views.rs`:
- F-001: two open tasks had different titles, and the view has the title as its key. A staged change gave both the same title, and the view was `Ended`. It stayed so after the staged change was taken back, and also after a new snapshot without duplicates. `rebuild` returned `ViewError::Ended`.
- F-002: one task had 1 vote, and a first area added 1. With a second area that failed with a division by zero, the sum was 3 after the first area had been saved. Without the second area it was 2, which is right.

**Not verified:**

- The numbers in the results (2,000 runs, 398,233 comparisons, 27 planted mistakes). Nothing was run.
- crates/frt-app/src/source.rs:149: if `copy_row` failed before `apply_bundle`, the bundle would be lost while the table stays current. No realistic input was found that makes the copy fail.
- The cost of staged changes. Each update computes, copies and compares every staged row again, also for live queries without news (crates/frt-app/src/source.rs:147-151 and 190-212). This matters only with thousands of staged rows, and nobody has measured it.
- The cost of `prepare_params` on the calling thread. It collects all input rows there and copies those in shared memory (crates/frt-app/src/views.rs:789), so a large list can still cost part of a frame per letter. Nobody has measured it.
- The batches that `missed` keeps while a second thread computes have no limit (crates/frt-app/src/views.rs:212-237). It was not measured how much can gather.
