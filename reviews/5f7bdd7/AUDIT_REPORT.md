# Audit of `5f7bdd7` · app implement phase D: views in the app over live queries and staged changes

Commit of 2026-12-26, range `5f7bdd7^..5f7bdd7`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 6 Low

Views in the app move together to one version, and staged changes lie on top of the saved rows. Random runs compare the result with fdb.

One row with a staged change that cannot be computed makes saved changes of the same list count twice (F-001). The other findings concern rare inputs and one gap in the tests.
A
B
C
D
E
F
G

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | One uncomputable staged row makes committed changes count twice | `crates/frt-app/src/source.rs:139` |
| F-002 | Low | New parameters bring an ended view back | `crates/frt-app/src/views.rs:714` |
| F-003 | Low | A panic on the worker never calls `ready` | `crates/frt-app/src/views.rs:794` |
| F-004 | Low | Random runs ignore refused parameter changes | `crates/frt-sim/src/app_views.rs:1151` |
| F-005 | Low | A wrong memory limit is accepted until rows arrive | `crates/frt-app/src/local.rs:166` |
| F-006 | Low | `local_view!` refuses a `WITH` name equal to a table | `crates/frt-app-macros/src/query.rs:231` |
| F-007 | Low | One invalid staged value removes all staged changes of a list | `crates/frt-app/src/source.rs:123` |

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
| R-01 | (step 1) `LocalViewTable<R>` wraps `fdb_query::local::LocalQuery`, `fdb_query::local::LocalView`, `LiveTable<R>` (its output), `LocalLimits` (default 32 MiB, >= 1 MiB), and a per-input **effective-row map** for staged overlays. | `sub:frt-app+frt-sim+glue-bundle` | Met | F-005 | crates/frt-app/src/local.rs:95-103, crates/frt-app/src/source.rs:56-62 (`shown` is the effective-row map); limit is checked late |
| R-02 | (step 1) **Bootstrap (`create`):** loads initial rows from each source `LiveTable` (applying any currently staged edits on top!) into `LocalView::create`, drains `LocalView::rows()` into the output `LiveTable<R>`, and drops `LocalChanges` immediately. | `sub:frt-app+frt-sim+glue-bundle` | Partial | F-001 | crates/frt-app/src/views.rs:451-473, crates/frt-app/src/source.rs:220-229; the staged error of `add_source` is lost |
| R-03 | (step 1) **Incremental update (`apply`):** - Accepts base deltas from source `LiveTable`s and/or staged key-edit changes from open `Stage`s. - Computes exact net Z-set deltas (`-1` only for rows currently present in the effective input, `+1` for new/updated rows; cancelling base-commit + stage-drop emits nothing!). - Calls `LocalView::ap | `sub:frt-app+frt-sim+glue-bundle` | Partial | F-001 | crates/frt-app/src/source.rs:145-216 nets correctly; wrong rows when staged changes cannot be computed |
| R-04 | (step 1) **Error handling and rebuild:** if `LocalView::apply` fails (e.g. `MemoryLimitExceeded`, division by zero), leaves the output `LiveTable<R>` at its previous version, marks `stale = true`, reports the error, and refuses to apply further deltas until `rebuild()` creates a fresh `LocalView` from the current source snapshots. If `cr | `sub:frt-app+frt-sim+glue-bundle` | Partial | F-002 | crates/frt-app/src/local.rs:264-287, crates/frt-app/src/views.rs:276-311; "ended" is not final |
| R-05 | (step 1) **Parameter updates (`set_params`):** builds a new `LocalView` with the new parameter values (supporting an `Arc<AtomicBool>` cancel token so typing a new search letter cancels an in-flight background rebuild for a slow join). | `sub:frt-app+frt-sim+glue-bundle` | Met | F-003 | crates/frt-app/src/views.rs:714-851 |
| R-06 | (step 1) **Multiple views in one frame:** `LocalViewSet` updates all views in topological order for one `Version` so a list and its local sum/filter always show the same version. | `sub:frt-app+frt-sim+glue-bundle` | Met | — | crates/frt-app/src/views.rs:551-583, 586-599 |
| R-07 | Exit check: Filter, `ILIKE` search, `GROUP BY` sum, `LIMIT`, join, and view-over-view `LocalViewTable`s match real `fdb` SQL results across random inserts, updates, deletes, staged edits, staged commits, staged cancels and parameter changes. Exceeding `LocalLimits` or triggering division by zero returns an error without corrupting the displayed rows, and `rebuild()` restores agreement with `fdb`. Cancelling a background rebuild stops cleanly with `Error::Cancelled`. | `sub:frt-app+frt-sim+glue-bundle` | Met | F-004 | frt-sim/src/app_views.rs, frt-app/tests/views.rs:330-396, 543-572. The cancel test shows that the job stops within 1 s; no test asserts `Error::Cancelled` |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 5f7bdd7^:plans/app_a1_plan.md`) | `sub:frt-app+frt-sim+glue-bundle` | Met | F-002 | The plan change (no `schema.sql` tables in `local_view!`) is disclosed. The results say a view "ends for good", see F-002 |

## 4. Canonical findings

### F-001 · Medium · One uncomputable staged row makes committed changes count twice

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app+frt-sim+glue-bundle` / R-02, R-03
- **Location:** `crates/frt-app/src/source.rs:139`

**Issue.** If `edits()` fails, the old edits stay and are applied to newer saved rows.
- Live query `SELECT space, id, votes, 100 / votes AS share FROM tasks`, key (space, id).
- Area A stages votes +1 on task 1 (saved value 1). Area B then inserts a task with votes = 0. `edits()` fails with division by zero, and A's edit is kept.
- F-001 commits: the bundle brings votes = 2, and the overlay now has only B. `edits()` fails again, so A's +1 stays. Views and totals show 3 instead of 2 until B is dropped or corrected.
- The error is in `report.staged`, but that doc says only that views "still show the ones before".
Same cause:
- `change_source`: if `edits()` fails for the new parameters, staged rows of the old list appear in views of the new list after its snapshot.
- `add_source` discards the error and says "A failure shows with the next update". An update without `staged` never computes the edits again, so nothing is reported.

**Evidence.** crates/frt-app/src/views.rs:401 → crates/frt-app/src/source.rs:122 → 140 → 306 → 353 (`LocalView::create` fails for all new rows together) → 142 (old `self.edits` kept) → 157 (bundle applied) → 170/237-238 (+1 on the new row) → 192-216

All places: crates/frt-app/src/source.rs:139-144 (also crates/frt-app/src/views.rs:429, 661-673)

**Fix.** After an error, drop edits that are no longer in the overlay or belong to another query, and keep only the failing row out. Remember the failure so the next update tries again and reports it.

**Test.** The sequence above; the sum must be 2 after the commit. Also `change_source` with a failing insert in the new list.

**At HEAD.** Still present (crates/frt-app/src/source.rs:139-144, crates/frt-app/src/views.rs:429)

### F-002 · Low · New parameters bring an ended view back

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app+frt-sim+glue-bundle` / R-04
- **Location:** `crates/frt-app/src/views.rs:714`

**Issue.** A view ends after `DuplicateKey`, and `rebuild` refuses with `Ended`. `set_params` with values that leave out the duplicate makes it `Current` again, until the next duplicate. This contradicts the plan ("is not built again"), `ViewState::Ended` and the results.

**Evidence.** set_params:721 (state is not Waiting) → build:751-754 → crates/frt-app/src/local.rs:251-255 (`state = Current`). The same through finish_params:842.

All places: crates/frt-app/src/views.rs:714-728, 772-810

**Fix.** Return `ViewError::Ended` in `set_params` and `prepare_params`, or document that new parameters are a new attempt.

**Test.** End a view with parameters, then call `set_params` with values without duplicates.

**At HEAD.** Still present (same lines)

### F-003 · Low · A panic on the worker never calls `ready`

- **Severity / Confidence / Category / Slice / Req:** Low / high / `concurrency` / `sub:frt-app+frt-sim+glue-bundle` / R-05
- **Location:** `crates/frt-app/src/views.rs:794`

**Issue.** `ready` is promised "also after an error". If `Built::new` panics, unwinding drops the sender and `ready` uncalled. An app that waits for `ready` never calls `finish_params`, so it never sees `ViewError::Worker`, and the search keeps its old parameters. `prepare_update` catches this case (background.rs:116-127). The comment at background.rs:27 ("A job reports its own panic") is now wrong.

**Evidence.** crates/frt-app/src/views.rs:800 panics → background.rs:28 catches → 801 is skipped

All places: crates/frt-app/src/views.rs:794-802

**Fix.** `catch_unwind` around `built()`, send `ViewError::Worker`, then call `ready`.

**Test.** A job that panics must still signal `ready`.

**At HEAD.** Still present (same lines)

### F-004 · Low · Random runs ignore refused parameter changes

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-app+frt-sim+glue-bundle` / R-07
- **Location:** `crates/frt-sim/src/app_views.rs:1151`

**Issue.** The comment says that a refusal "must only happen if fdb fails too", but `.ok()?` drops every error without asking fdb. The counter rises before the call. If `set_params` always failed, or failed only for stale views, these runs would still pass. Errors of `prepare_params` are ignored too. Unit tests cover only the simple cases.

**Evidence.** set_params:1159 → `None` → 1047-1049 `Ok(())`

All places: crates/frt-sim/src/app_views.rs:1151-1162, 1174; counters at 1038 and 1055

**Fix.** On an error, run the SQL with the new values in fdb and require that it fails, or that rows are missing. Count successes.

**Test.** Plant `set_params` returning `Err(Stale)`; the runs must find it.

**At HEAD.** Still present (app_views.rs:1161, 1176)

### F-005 · Low · A wrong memory limit is accepted until rows arrive

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app+frt-sim+glue-bundle` / R-01
- **Location:** `crates/frt-app/src/local.rs:166`

**Issue.** `add_view_with(query, inputs, 1024)` before the first snapshot returns `Ok`. When the snapshot comes, the build fails with `InvalidConfig`. The view is then stale, and no `rebuild` can help.

**Evidence.** crates/frt-app/src/views.rs:459 (no check) → 463 (not ready) → later 304 → fdb crates/frt-app/src/local.rs:411

All places: crates/frt-app/src/local.rs:166-175, crates/frt-app/src/views.rs:451-473

**Fix.** Check the range from 1 MiB to 4 GiB in `LocalViewTable::new`.

**Test.** 1024 bytes over a waiting source must be refused at once.

**At HEAD.** Still present

### F-006 · Low · `local_view!` refuses a `WITH` name equal to a table

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-app+frt-sim+glue-bundle` / —
- **Location:** `crates/frt-app-macros/src/query.rs:231`

**Issue.** `WITH tasks AS (SELECT id, title FROM Open) SELECT id, title FROM tasks` reads only `Open`. `reads` collects every relation name, also those of `WITH`, so the macro says that 'tasks' is a table of schema.sql. This check is new in this commit.

**Evidence.** query.rs:238 → frt-app-schema/src/query.rs:74-86

All places: crates/frt-app-macros/src/query.rs:231-245

**Fix.** Leave out names that `WITH` defines, or decide with `bound.inputs()`.

**Test.** This view must compile.

**At HEAD.** Still present

### F-007 · Low · One invalid staged value removes all staged changes of a list

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app+frt-sim+glue-bundle` / —
- **Location:** `crates/frt-app/src/source.rs:123`

**Issue.** `StageOverlay::change` (public) takes any `Value`. An `Updated` with NULL for a `NOT NULL` column fails in `show()`. All edits of the source are cleared and the views show only saved rows, although the doc says that they "still show the ones before". The set keeps the overlay, so a list added later behaves differently.

**Evidence.** 238 → 264 `batch` → `NotNullViolation` → 170 `?` → 123-128

All places: crates/frt-app/src/source.rs:123-129, 264; doc at 69

**Fix.** Check values in `edits()`, before anything is replaced.

**Test.** A valid and an invalid edit together; the valid one must stay visible.

**At HEAD.** Still present; whether typed setters can cause it was not checked

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-app+frt-sim+glue-bundle`: F-001 (One uncomputable staged row makes committed changes count twice); F-002 (New parameters bring an ended view back); F-005 (A wrong memory limit is accepted until rows arrive); F-006 (`local_view!` refuses a `WITH` name equal to a table); F-007 (One invalid staged value removes all staged changes of a list)
- `dom:concurrency-perf`: F-003 (A panic on the worker never calls `ready`)
- `dom:testing`: F-004 (Random runs ignore refused parameter changes)

## 6. High-leverage tests to add

1. Random runs with a live query whose computed column can fail for staged rows, through commit, cancel and `change_source`. After the failing row is gone, everything must equal fdb.
2. Differential test for `set_params`, `prepare_params` and `rebuild` from every `ViewState`: success or error must match fdb and the documented state.
3. Small random memory limits in `app-views`: after `MemoryLimitExceeded` rows stay the same, and `rebuild` agrees with fdb once rows are removed.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - The numbers in the results (2,000 runs, 398,233 comparisons, 27 planted mistakes): nothing was run.
- crates/frt-app/src/source.rs:149: if `copy_row` failed before `apply_bundle`, the bundle would be lost while the table stays `Current`. I found no realistic input that makes the copy fail.
- crates/frt-app/src/views.rs:374-378: a second `bundle()` for the same source, or an `Update` dropped without `finish`, drops shared batches without releasing their `BatchId`. I did not check whether the store ever sends two in one version. `remove_source` also returns no released IDs.
- crates/frt-app/src/source.rs:347 parses and plans the live query again on each staged update that contains a new row. Its cost per keystroke was not measured.
