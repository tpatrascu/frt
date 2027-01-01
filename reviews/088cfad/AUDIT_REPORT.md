# Audit of `088cfad` · app a2 phase H: measurements, and plans that follow the size of the tables

Commit of 2026-12-30, range `088cfad^..088cfad`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Low

The limits of the plan were measured, the four that were exceeded are named, and the changed limit is visible with its old value. The store now prepares its queries again when a table has grown. Three small findings: a measurement leaves out the first read of shared memory (F-001), a test counts plans instead of looking at one (F-002), and the specification gives a smaller range than the measurements (F-003).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Shared rows are read once before their applying is timed | `crates/frt-app/examples/channel_times.rs:282` |
| F-002 | Low | The regression test counts plan numbers, not the corrected plan | `crates/frt-store/src/housekeeping_tests.rs:938` |
| F-003 | Low | The specification gives a smaller range for the disk than the measurements | `specs/frt_app.md:510` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app+frt-store+frt-test` | `crates/frt-app/Cargo.toml` (4)<br>`crates/frt-app/examples/channel_times.rs` (394)<br>`crates/frt-app/tests/stores/mod.rs` (5)<br>`crates/frt-store/src/housekeeping_tests.rs` (30)<br>`crates/frt-store/src/own.rs` (35)<br>`crates/frt-test/tests/mistakes.rs` (9) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `plans/app_a2_plan.md` (6)<br>`plans/app_a2_results.md` (72)<br>`plans/implementation_order.md` (4)<br>`plans/ui_u2_plan.md` (1)<br>`specs/frt_app.md` (11)<br>`specs/frt_store.md` (2)<br>`specs/frt_ui.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/app_a2_plan.md, section "12. H — Measure and decide", as of 088cfad^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | In a release build on this computer. | `sub:frt-app+frt-store+frt-test` | Met | F-001 | All nine rows of the plan's table have a measured value in plans/app_a2_results.md, "Limits of the plan". The last three come from crates/frt-app/examples/channel_times.rs. The values themselves are only a claim |
| R-02 | Then write `app_a2_results.md` and correct the specs: [app library] (2, 9, `frt.toml`, marks), [broker] (`-- live`, reasons) and [store]. | `sub:frt-app+frt-store+frt-test` | Met | F-003 | specs/frt_store.md, section 4.1, matches crates/frt-store/src/own.rs:291-315 and :1091. `-- live`, reasons and marks were already in specs/frt_broker.md:69,101 and specs/frt_app.md:63,91 |
| R-03 | Exit check: every phase leaves all checks passing | `sub:frt-app+frt-store+frt-test` | Unverified | — | plans/app_a2_results.md, "Verification" of phase H |
| R-04 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 088cfad^:plans/app_a2_plan.md`) | `sub:frt-app+frt-store+frt-test` | Met | — | The four exceeded limits are named. The changed limit (0.2 to 0.5 ms) is visible in the plan with its old value and date |

## 4. Canonical findings

### F-001 · Low · Shared rows are read once before their applying is timed

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `perf` / `sub:frt-app+frt-store+frt-test` / R-01
- **Location:** `crates/frt-app/examples/channel_times.rs:282`

**Issue.** `copy(&change)` reads every column of the shared batch before `apply(table, bundle)` is timed. The shared rows are therefore already in the cache of this processor. The first read of memory that another process wrote is in neither `taking` nor `applying`. So "Applying rows from the shared memory takes as long as applying rows of the own process" (plans/app_a2_results.md:257) follows partly from the method, and "additional" is too low by that amount. For one changed row this is probably a few microseconds. It matters more for snapshots and for 100 rows.

**Evidence.** `next` → `copy` (:282) → `copy_rows` iterates over all columns (:144-170) → only then `apply` starts its clock (:291 or :293). The alternating order corrects only for the instruction cache, as the comment above :282 says.

All places: crates/frt-app/examples/channel_times.rs:282-293

**Fix.** Clone the `ExecBatch` handles, apply the shared bundle first, and only then make and apply the copy. Or measure the two in separate runs.

**Test.** Print the time of `copy` too, and compare `applying` with and without an earlier copy for 200 rows.

**At HEAD.** Still present (crates/frt-app/examples/channel_times.rs:285)

### F-002 · Low · The regression test counts plan numbers, not the corrected plan

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-app+frt-store+frt-test` / —
- **Location:** `crates/frt-store/src/housekeeping_tests.rs:938`

**Issue.** The mistake was that reading a row by its key scans the whole space, because of a second index that begins with `space`. The test only asserts that `plans()` grows by 1 and then by 3. If fdb chose the wrong index again after preparing (for example with statistics kept from the empty table), the test would pass while each read takes 14 ms again.

**Evidence.** Assertions at :953, :955, :960 and :962 look only at `own().plans()`. No query is asked, and no plan is looked at. An `EXPLAIN` pattern exists in the same file at :195.

All places: crates/frt-store/src/housekeeping_tests.rs:938-963

**Fix.** Prepare a read by key for an empty table with `UNIQUE (space, title)`, insert 64 rows, ask again, and require the primary key in the plan.

**Test.** As above.

**At HEAD.** Code gone. 16f2a78 removed `Grown` and this test, and leaves planning again to fdb.

### F-003 · Low · The specification gives a smaller range for the disk than the measurements

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:docs` / R-02
- **Location:** `specs/frt_app.md:510`

**Issue.** The specification says that the disk alone needs 6 to 9 ms (p99). The table of the same commit says 5.7 to 13.2 ms. Whoever reads only the specification takes the disk for faster and steadier than it was, and blames the store for the rest of a slow command.

**Evidence.** specs/frt_app.md:510 → plans/app_a2_results.md:255. The link in the specification leads to this table.

**Fix.** Use the range of the table, or say which runs the smaller one comes from.

**Test.** None needed.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (Shared rows are read once before their applying is timed)
- `dom:testing`: F-002 (The regression test counts plan numbers, not the corrected plan)
- `sub:docs`: F-003 (The specification gives a smaller range for the disk than the measurements)

## 6. High-leverage tests to add

1. A read by key after growth with a second index on `space`, checked by its plan or by rows visited, for the reader and for a `tx.sql` statement of the writer.
2. Growth only through changes of other devices (crates/frt-store/src/own.rs:1607), which the test does not cover.
3. Two apps on one database: one fills the table, and the other's next query must be prepared again.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- All measured times, and that the user made the decisions of 2026-12-30.
- specs/frt_app.md:510 says that the disk alone needs 6 to 9 ms (p99). plans/app_a2_results.md:255 says 5.7 to 13.2 ms. I could not tell which runs the narrower range comes from.
