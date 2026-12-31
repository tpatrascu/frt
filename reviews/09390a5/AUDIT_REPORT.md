# Audit of `09390a5` · sync implement phase B

Commit of 2026-12-24, range `09390a5^..09390a5`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 1 Low

The rules on fdb are implemented as planned. Rows and the store's own tables are written in one transaction that is dropped on any error, `next_number` is stored, and a row from an index is always read and its key compared. No path turns a problem of the device into "does not apply".

The sorting of errors has two gaps. The more important one lets a local index of an app stop the space for good (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | An ordinary local index on a long column makes a valid change "our mistake" and stops the space | `crates/frt-sync/src/tx_fdb.rs:226` |
| F-002 | Low | A created table with a failed change log is reported as "nothing was written" | `crates/frt-sync/src/errors.rs:154` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-sync+glue` | `crates/frt-sim/Cargo.toml` (1)<br>`crates/frt-sim/src/crash_copy.rs` (56)<br>`crates/frt-sim/src/main.rs` (33)<br>`crates/frt-sim/src/reference.rs` (4)<br>`crates/frt-sim/src/run.rs` (185)<br>`crates/frt-sim/src/store.rs` (79)<br>`crates/frt-sim/tests/fdb_facts.rs` (283)<br>`crates/frt-sync/Cargo.toml` (3)<br>`crates/frt-sync/src/apply.rs` (25)<br>`crates/frt-sync/src/change.rs` (88)<br>`crates/frt-sync/src/errors.rs` (182)<br>`crates/frt-sync/src/lib.rs` (3)<br>`crates/frt-sync/src/rows.rs` (9)<br>`crates/frt-sync/src/tx.rs` (101)<br>`crates/frt-sync/src/tx_fdb.rs` (661)<br>`crates/frt-sync/src/tx_mem.rs` (127)<br>`crates/frt-sync/src/tx_tests.rs` (692)<br>`Cargo.toml` (2) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:deps` (low risk) | `Cargo.lock` (682) | claims and pins |
| `sub:docs` (low risk) | `plans/sync_two_stores_plan.md` (45)<br>`plans/sync_two_stores_results.md` (58)<br>`specs/frt_app.md` (9)<br>`specs/frt_design_v1.md` (61)<br>`specs/frt_ipc.md` (2)<br>`specs/frt_store.md` (43)<br>`specs/frt_sync.md` (2)<br>`specs/frt_ui.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_two_stores_plan.md, section 5 "B", at this commit.

| Req ID | Requirement | Slice | Status | Findings |
| --- | --- | --- | --- | --- |
| R-01 | Test schema `lists`, `tasks` (unique title), `samples` (every type); keys and unique indexes begin with `space`; tables frt_space, frt_outbox, frt_log, frt_seen as specified | `sub:frt-sim+frt-sync+glue` | Met | — |
| R-02 | `next_number` is stored, never derived from the outbox | `sub:frt-sim+frt-sync+glue` | Met | — |
| R-03 | `tx_fdb.rs`: `write` is one `apply_zset` with one delta per table plus the store's own tables in the SAME transaction; no user, so no rights checks | `sub:frt-sim+frt-sync+glue` | Met | — |
| R-04 | A row found through an index is always read and its key compared (index_get can return invisible rows) | `sub:frt-sim+frt-sync+glue` | Met | — |
| R-05 | `errors.rs`: one function, no wildcard; device problem vs. mistake in our code; there is no third class "does not apply" | `sub:frt-sim+frt-sync+glue` | Partial | F-001, F-002 |
| R-06 | Exit check: cases of A give same rows/results on fdb; a simulated problem at every call leaves nothing behind; a view dividing by zero is a device problem and the same call succeeds after the view is dropped | `sub:frt-sim+frt-sync+glue` | Met | — |

## 4. Canonical findings

### F-001 · Medium · An ordinary local index on a long column makes a valid change "our mistake" and stops the space

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sync` / R-05
- **Location:** `crates/frt-sync/src/tx_fdb.rs:226`

**Issue.** `Column::indexable` should also cover indexes that apps add on one device, but `open_table` looks only at unique indexes. An app creates an index on `tasks.note`, which is not indexable. That works as long as the notes are short. Then a valid change of another device sets a note that is longer than an index entry may be. All other devices store it, and this one returns `Error::Bug` on every attempt, which means "stop the space and report it".

**Evidence.** `open_table` filters `index.unique` (`:226`) → `write_rows` → `apply_zset` → fdb encodes an entry for every index, not only unique ones (`src/ingest/apply.rs:144` at the pinned revision) → `IndexKeyTooLarge` → `Class::View` (`errors.rs:93`) → `Error::Bug` (`errors.rs:154`).

**Fix.** Compare all stored indexes with `indexable` when opening and before writing, and report a violation as a problem of the device that names the index.

**Test.** An index on a column that is not indexable, then a value of 10,000 bytes: expect `Device`, and success after `DROP INDEX`.

**At HEAD.** `frt-store` refuses such indexes for apps (`crates/frt-store/src/index.rs:64`). `frt-sync` itself is unchanged.

### F-002 · Low · A created table with a failed change log is reported as "nothing was written"

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sync` / R-05
- **Location:** `crates/frt-sync/src/errors.rs:154`

**Issue.** fdb returns `CommittedWithDegradedCdc` also for schema changes. If a table is created in `open` and the log for subscriptions cannot be written because the disk is full, the table exists, but `open` returns `Error::Bug`, defined as "nothing was written, stop the space".

**Evidence.** `create_table_with_indexes(..)?` (`tx_fdb.rs:213`) → fdb `append_ddl_cdc_frame` (`src/db/catalog.rs:402`, `src/db/cdc.rs:510`) → `From<Fdb>` maps `Class::Written` to `Bug`.

**Fix.** Outside of a commit, map `Class::Written` to `Device`.

**Test.** `Error::from(CommittedWithDegradedCdc { .. })` is not `Bug`.

**At HEAD.** Still present (`crates/frt-sync/src/errors.rs:207`).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sync`: F-001 (An ordinary local index on a long column makes a valid change "our mistake" and stops the space); F-002 (A created table with a failed change log is reported as "nothing was written")

## 6. High-leverage tests to add

1. The case of F-001 with a change from another device.
2. A table with the expected class for every error of fdb, while committing and outside. Only three are tested directly.
3. Two `FdbTx` on one space that both read `next_number` and then write: the second gets `Device`, and no number is used twice.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** The counts and times in the results (100,000 runs, 1,349,281 changes). Whether anything prevents using a store after `Error::Unknown`; only a comment asks for reopening it.
