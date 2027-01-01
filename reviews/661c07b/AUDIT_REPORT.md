# Audit of `661c07b` · store s2 phase C: lists without a view

Commit of 2026-12-28, range `661c07b^..661c07b`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

Lists follow their tables without a view of their own and choose the same rows as fdb. The warning about a missing index ignores conditions with constants (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Index warning ignores conditions that compare with constants | `crates/frt-store/src/lists.rs:38` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-app-schema+frt-sim` | `crates/frt-store/examples/live_times.rs` (241)<br>`crates/frt-store/src/app.rs` (60)<br>`crates/frt-store/src/follow.rs` (25)<br>`crates/frt-store/src/lib.rs` (1)<br>`crates/frt-store/src/list_tests.rs` (142)<br>`crates/frt-store/src/lists.rs` (126)<br>`crates/frt-store/src/live.rs` (21)<br>`crates/frt-store/src/live_limit_tests.rs` (3)<br>`crates/frt-store/src/live_tests.rs` (2)<br>`crates/frt-store/src/lives.rs` (30)<br>`crates/frt-store/src/own.rs` (15)<br>`crates/frt-store/src/shape.rs` (24)<br>`crates/frt-store/src/shape_tests.rs` (129)<br>`crates/frt-store/src/source.rs` (154)<br>`crates/frt-store/src/store.rs` (8)<br>`crates/frt-store/src/waiting.rs` (8)<br>`crates/frt-app-schema/src/lib.rs` (2)<br>`crates/frt-app-schema/src/split.rs` (223)<br>`crates/frt-app-schema/src/split_tests.rs` (79)<br>`crates/frt-sim/src/live.rs` (75) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:docs` (low risk) | `plans/store_s2_plan.md` (2)<br>`plans/store_s2_results.md` (54)<br>`specs/frt_design_v1.md` (4)<br>`specs/frt_store.md` (11) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/store_s2_plan.md, section "7. C — Lists without a view", as of 661c07b^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **When:** the query reads one table and has only columns, expressions and `WHERE`. The app notices no difference. | `sub:frt-store+frt-app-schema+frt-sim` | Met | — | crates/frt-app-schema/src/split.rs:221-255, crates/frt-store/src/shape.rs:43-75, source.rs `open`/`load_list` |
| R-02 | **Take out conditions.** These are parts of `WHERE` that are connected by `AND` and have the form `column = $1`, `column IN ($1, $2)`, `BETWEEN`, `<`, `<=`, `>` or `>=`. The column must be readable and not a floating-point number. Its values are then compared in the store, with a comparison that is tested against the one of fdb. | `sub:frt-store+frt-app-schema+frt-sim` | Met | — | crates/frt-app-schema/src/split.rs:275-337, crates/frt-store/src/lists.rs:93-122; compared with fdb in shape_tests.rs `lists_choose_the_same_rows_as_fdb` |
| R-03 | Extract list filters before annotating placeholders. Keep their values on each list. Bind the remaining parameters to the `contents = none` source in positional order. Within a group, lists with the same registered query number and bit-exact remaining values share that source. Bind all parameters for each snapshot. | `sub:frt-store+frt-app-schema+frt-sim` | Met | — | crates/frt-app-schema/src/split.rs:142-218, 538-555; crates/frt-store/src/live.rs:28-30; app.rs `live_key`. All parameters are bound in `query_once` |
| R-04 | If a changed row moves from one list to another, it becomes `-1` in one and `+1` in the other. | `sub:frt-store+frt-app-schema+frt-sim` | Met | — | lives.rs `Now::add`, crates/frt-store/src/list_tests.rs:41-53 |
| R-05 | **Compare each changed row with each open list of this source.** At most 100 are possible, so an index over them would not be worth it. | `sub:frt-store+frt-app-schema+frt-sim` | Met | — | follow.rs `follow` -> lives.rs `deliver` for each query |
| R-06 | A snapshot is an ordinary query of S1, so it uses the indexes that the app asked for. The developer gets a warning at installation if a list has none for its conditions. | `sub:frt-store+frt-app-schema+frt-sim` | Partial | F-001 | Snapshots are ordinary prepared queries (source.rs `query_once`). The index warning is wrong with constants |
| R-07 | Exit check: The random runs of phase A run with both kinds of sources and give the same bundles. With one and ten million rows, opening a list of 200 rows and moving its range take the same time as with 100,000, within the noise. A source needs no memory for rows. 100 open lists of one query slow down a commit as much as one. | `sub:frt-store+frt-app-schema+frt-sim` | Met | — | frt-sim/src/live.rs `run` compares both kinds. Measurements were not repeated. The results say openly that there were 1,410 runs |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 661c07b^:plans/store_s2_plan.md`) | `sub:frt-store+frt-app-schema+frt-sim` | Met | — | No hidden unmet requirement found in the plan, results or specs |

## 4. Canonical findings

### F-001 · Low · Index warning ignores conditions that compare with constants

- **Severity / Confidence / Category / Slice / Req:** Low / Confidence / `bug` / `sub:frt-store+frt-app-schema+frt-sim` / R-06
- **Location:** `crates/frt-store/src/lists.rs:38`

**Issue.** Only conditions with parameters are known here.
(1) `WHERE space = 7 AND list = $1` with an index on `(space, list)` is reported as slow, because the index does not begin with `list`.
(2) `WHERE title = 'x'`, or a floating-point `price = $1`, has no taken-out condition. The function then returns true at once, so the developer gets no warning although each opening reads the whole table. The doc of `lists_without_index` promises the opposite.

**Evidence.** crates/frt-app-schema/src/split.rs:275-301 and 329-337 drop constants and floats → crates/frt-store/src/shape.rs:72 `parts.conditions` → crates/frt-store/src/lists.rs:39-51 → app.rs `slow_lists`.

All places: crates/frt-store/src/lists.rs:38-52

**Fix.** Collect all equality and range columns of `WHERE` for this check, separately from the conditions that are taken out.

**Test.** Extend `the_developer_learns_which_lists_have_no_index` with both queries.

**At HEAD.** Still present (crates/frt-store/src/lists.rs:38-52).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-store+frt-app-schema+frt-sim`: F-001 (Index warning ignores conditions that compare with constants)

## 6. High-leverage tests to add

1. Differential test: change the grant while `load_list` is between opening its source and `BEGIN`, and while it streams. Compare rows with a new query and search the buffers.
2. Move a range (`change`) many times within one shared source during commits that move rows across both bounds. Compare with a new query after each bundle.
3. Property test for `followed`: random safe `WHERE` rests with repeated and reordered parameters. Source plus filter must equal the original query.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The times and memory figures in the results (nothing was run).
- `shared_sources_never_fail_because_of_a_value` ignores "cannot compare" errors as the same for each row. I did not check whether fdb raises them for `NULL` too. If not, a row of one list could still end others for such odd queries.
- I suspected lost changes when the reader is ahead of the goal and nobody collects. fdb makes a commit visible to transactions before it hands changes to readers (fdb src/db/commit.rs `finish_ok`), so a later reload contains them. Not a finding.
