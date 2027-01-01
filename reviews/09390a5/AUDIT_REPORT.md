# Audit of `09390a5` · sync implement phase B

Commit of 2026-12-24, range `09390a5^..09390a5`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 1 Low

The commit implements the trait `Tx` on fdb, sorts the errors of fdb into problems of the device and mistakes in our code, and compares both databases with random scripts. It does this as planned: the rows and the store's own tables are written in one transaction, and a row found through an index is always read and compared. The most important finding is F-001: an ordinary index on a long column makes a valid change of another device look like a mistake in our code, and that stops the space. Apps can no longer create such an index through `frt-store`, but the check in `frt-sync` itself is unchanged. F-002 is a small mistake in the status line of the design, and it is still there.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | An ordinary index on a long column stops the space at a valid change | `crates/frt-sync/src/tx_fdb.rs:226` |
| F-002 | Low | The design says that nothing is implemented, although two phases are | `specs/frt_design_v1.md:3` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-sync+glue` | `crates/frt-sim/Cargo.toml` (1)<br>`crates/frt-sim/src/crash_copy.rs` (56)<br>`crates/frt-sim/src/main.rs` (33)<br>`crates/frt-sim/src/reference.rs` (4)<br>`crates/frt-sim/src/run.rs` (185)<br>`crates/frt-sim/src/store.rs` (79)<br>`crates/frt-sim/tests/fdb_facts.rs` (283)<br>`crates/frt-sync/Cargo.toml` (3)<br>`crates/frt-sync/src/apply.rs` (25)<br>`crates/frt-sync/src/change.rs` (88)<br>`crates/frt-sync/src/errors.rs` (182)<br>`crates/frt-sync/src/lib.rs` (3)<br>`crates/frt-sync/src/rows.rs` (9)<br>`crates/frt-sync/src/tx.rs` (101)<br>`crates/frt-sync/src/tx_fdb.rs` (661)<br>`crates/frt-sync/src/tx_mem.rs` (127)<br>`crates/frt-sync/src/tx_tests.rs` (692)<br>`Cargo.toml` (2) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:deps` (low risk) | `Cargo.lock` (682) | claims and pins |
| `sub:docs` (low risk) | `plans/sync_two_stores_plan.md` (45)<br>`plans/sync_two_stores_results.md` (58)<br>`specs/frt_app.md` (9)<br>`specs/frt_design_v1.md` (61)<br>`specs/frt_ipc.md` (2)<br>`specs/frt_store.md` (43)<br>`specs/frt_sync.md` (2)<br>`specs/frt_ui.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_two_stores_plan.md, section 5 "B", at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Test schema `lists`, `tasks` (unique title), `samples` (every type); keys and unique indexes begin with `space`; tables frt_space, frt_outbox, frt_log, frt_seen as specified | `sub:frt-sim+frt-sync+glue` | Met | — | crates/frt-sim/src/tables.rs:12-63 defines the three tables. crates/frt-sync/src/schema.rs:201-224 checks that keys and unique indexes begin with the space. crates/frt-sync/src/tx_fdb.rs:80-130 creates the four own tables |
| R-02 | `next_number` is stored, never derived from the outbox | `sub:frt-sim+frt-sync+glue` | Met | — | `next_number` is a column of `frt_space` (crates/frt-sync/src/tx_fdb.rs:87) and a field of `Meta` (crates/frt-sync/src/tx.rs:32-34). Nothing computes it from the outbox |
| R-03 | `tx_fdb.rs`: `write` is one `apply_zset` with one delta per table plus the store's own tables in the SAME transaction; no user, so no rights checks | `sub:frt-sim+frt-sync+glue` | Met | — | crates/frt-sync/src/tx_fdb.rs:418-445 builds one delta per table and calls `apply_zset` once. :462-522 writes the own tables, and :637-646 commits both together. No user is set |
| R-04 | A row found through an index is always read and its key compared (index_get can return invisible rows) | `sub:frt-sim+frt-sync+glue` | Met | — | `find` reads the row and compares it (crates/frt-sync/src/tx_fdb.rs:331-348, used by :369-372). `own_rows` (:375-395) reads the visible row, and the keys of these tables never change |
| R-05 | `errors.rs`: one function, no wildcard; device problem vs. mistake in our code; there is no third class "does not apply" | `sub:frt-sim+frt-sync+glue` | Partial | F-001 | `class` has no wildcard and no third class (crates/frt-sync/src/errors.rs:53-145). One problem that only this device has is reported as our mistake (:93, :154) |
| R-06 | Exit check: cases of A give same rows/results on fdb; a simulated problem at every call leaves nothing behind; a view dividing by zero is a device problem and the same call succeeds after the view is dropped | `sub:frt-sim+frt-sync+glue` | Met | — | crates/frt-sim/src/run.rs:86-116 compares both databases. crates/frt-sync/src/tx_tests.rs:300-323 lets the calls fail in turn, and :339-359 covers the view that divides by zero. The number of runs in the results was not checked |

## 4. Canonical findings

### F-001 · Medium · An ordinary index on a long column stops the space at a valid change

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-sync+glue` / R-05
- **Location:** `crates/frt-sync/src/tx_fdb.rs:226`

**Issue.** `open_table` compares only the unique indexes with the schema. Its comment says that ordinary ones may differ, because apps add them on a single device. But an ordinary index also limits the length of a value.
1. An app creates an ordinary index on `tasks.note`. This column is not marked as `indexable`, and fdb accepts the index as long as all notes are short.
2. Another device sets a note that is longer than an index entry may be. This is a valid change, and all other devices store it.
3. On this device, fdb refuses the row with `IndexKeyTooLarge`. `frt-sync` returns `Error::Bug`, which means "stop the space and report it".
Every further attempt ends in the same way, until somebody removes the index. The message blames our code and not the index.

**Evidence.** The filter `index.unique` at crates/frt-sync/src/tx_fdb.rs:226 → `write_rows` :418-445 → `apply_zset` → fdb `src/ingest/apply.rs:139-144` at `5025b4a` encodes an entry for every index of the table, not only for unique ones → `IndexKeyTooLarge` is `Class::View` (crates/frt-sync/src/errors.rs:93) → outside of a commit it becomes `Error::Bug` (:154). crates/frt-sync/src/schema.rs:157-168 limits only the columns that are marked as `indexable`.

**Fix.** Compare the columns of all stored indexes with `indexable`, both when opening and before writing. Report a violation as `Error::Device`, with the name of the index.

**Test.** Create an index on `tasks.note`, then write a row with a note of 10,000 bytes. Expect `Error::Device`, and success after `DROP INDEX`.

**At HEAD.** `frt-store` accepts only indexable columns for the indexes of apps (crates/frt-store/src/index.rs:64, since `897ce92`). The check in `frt-sync` is unchanged (crates/frt-sync/src/tx_fdb.rs:714), so it still matters for indexes that are created in another way.

### F-002 · Low · The design says that nothing is implemented, although two phases are

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / -
- **Location:** `specs/frt_design_v1.md:3`

**Issue.** The commit rewrites the status line of the design for its twelfth revision and repeats "Nothing is implemented". Phase A of the two stores was already in the repository, and this commit adds phase B. Both implement rules from section 11.5 of this design. A reader takes the whole document for a plan.

**Evidence.** specs/frt_design_v1.md:3 is a changed line of this commit. The rules are in crates/frt-sync/src/apply.rs and crates/frt-sync/src/tx_fdb.rs.

**Fix.** Name the parts that are implemented and link to their results.

**Test.** None, this is text.

**At HEAD.** Still present (specs/frt_design_v1.md:3).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sync`: F-001 (An ordinary index on a long column stops the space at a valid change)
- `sub:docs`: F-002 (The design says that nothing is implemented, although two phases are)

## 6. High-leverage tests to add

- A table with every error of fdb and the expected class, once for a commit and once for all other calls. Only a few errors are tested directly now.
- Two `FdbTx` on one space that both read `next_number` and then write. The second one must get `Error::Device`, and no number may be used twice.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

Not taken over from the earlier report:

- Low, "A created table with a failed change log is reported as "nothing was written"": FRT cannot reach this case. fdb writes a frame for a new table only if it records all tables (fdb `src/db/catalog.rs:369` and `:402` at `5025b4a`). The default is `CdcCaptureMode::Auto`, and no code of this commit changes it. Only a test creates a slot for all tables (crates/frt-sim/tests/fdb_facts.rs:140). So `create_table_with_indexes` at crates/frt-sync/src/tx_fdb.rs:213 cannot return `CommittedWithDegradedCdc`.

**Not verified:**

- The numbers in the results, such as 100,000 runs with 1,349,281 changes, and the measured times. No test was run for this audit.
