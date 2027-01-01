# Audit of `4e9ea25` · app a2 phase D: tests with two devices

Commit of 2026-12-29, range `4e9ea25^..4e9ea25`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 2 Medium, 3 Low

A test can now run an app on several devices with real stores, and the exchange between them is the same as in real life. At this commit, only one person could join from the same home, because the copy was never reported as complete (F-001). That was fixed in `2fc5586`. Two findings are still in the code of today: an app without the right to a column silently reads NULL (F-002), and rows with NaN or negative zero are compared wrongly (F-003).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | The second invitation from the same home always fails | `crates/frt-test/src/world.rs:783` |
| F-002 | Medium | Columns without a read right silently become NULL | `crates/frt-test/src/rights.rs:131` |
| F-003 | Medium | Comparing rows is wrong for NaN and negative zero | `crates/frt-test/src/world.rs:895` |
| F-004 | Low | Somebody who is disconnected can still join and get all rows | `crates/frt-test/src/world.rs:714` |
| F-005 | Low | No test shows that endless sending is reported | `crates/frt-test/src/world.rs:534` |
| F-006 | Low | Changing frt.toml does not rebuild the tests | `crates/frt-app-macros/src/test.rs:105` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-test+glue-bundle` | `crates/frt-test/Cargo.toml` (6)<br>`crates/frt-test/src/conflict.rs` (135)<br>`crates/frt-test/src/device.rs` (103)<br>`crates/frt-test/src/lib.rs` (225)<br>`crates/frt-test/src/rights.rs` (245)<br>`crates/frt-test/src/run.rs` (43)<br>`crates/frt-test/src/test.rs` (220)<br>`crates/frt-test/src/world.rs` (964)<br>`crates/frt-test/tests/app/mod.rs` (52)<br>`crates/frt-test/tests/app/schema.sql` (17)<br>`crates/frt-test/tests/two_devices.rs` (421)<br>`crates/frt-app-macros/src/app.rs` (2)<br>`crates/frt-app-macros/src/lib.rs` (10)<br>`crates/frt-app-macros/src/library.rs` (40)<br>`crates/frt-app-macros/src/test.rs` (180)<br>`crates/frt-cli/templates/tasks/tests/tasks.rs` (24)<br>`crates/frt-cli/tests/new.rs` (2)<br>`crates/frt-store/src/own.rs` (3)<br>`crates/frt-store/src/store.rs` (14)<br>`crates/frt-store/src/sync.rs` (18)<br>`crates/frt-sync/src/apply.rs` (135)<br>`crates/frt-sync/src/ordered.rs` (57)<br>`crates/frt-sync/src/tx.rs` (8)<br>`crates/frt-sync/src/tx_fdb.rs` (32)<br>`crates/frt-sync/src/tx_mem.rs` (9)<br>`crates/frt-sync/src/tx_tests.rs` (4)<br>`crates/frt/src/lib.rs` (18) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:deps` (low risk) | `Cargo.lock` (4) | claims and pins |
| `sub:docs` (low risk) | `plans/app_a2_plan.md` (2)<br>`plans/app_a2_results.md` (25)<br>`plans/implementation_order.md` (4)<br>`specs/frt_app.md` (27)<br>`specs/frt_sync.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/app_a2_plan.md, section "8. D — Tests with two devices", as of 4e9ea25^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **`world.rs`:** a store per device in a folder of its own, in memory, without `fsync`. Keys, spaces and roles as in Y3, through the same calls as the broker. | `sub:frt-test+glue-bundle` | Partial | F-001, F-004 | One real, unsynced store per device in its own folder (crates/frt-test/src/world.rs:276, 951). Spaces go through `create_test_space` and joins through invite/admit/copy. A second join from the same home fails. "In memory" holds only where `temp_dir()` is a tmpfs (crates/frt-test/src/world.rs:954). |
| R-02 | **`Device`** gives an app the same `Backend` as always. So a test uses commands and live tables, not something similar. | `sub:frt-test+glue-bundle` | Met | — | Same `Backend` and `execute` (crates/frt-test/src/world.rs:646). `table()` is a one-time snapshot in a `LiveTable`, as its comment says (crates/frt-test/src/device.rs:42-52). |
| R-03 | **`settle`:** no message in the queue, no store with work, no timer that is due. The clock then jumps to the next timer. After 10,000 steps without rest, the test fails and says who keeps sending. | `sub:frt-test+glue-bundle` | Met | F-005 | crates/frt-test/src/world.rs:504-559; crates/frt-store/src/sync.rs:500 |
| R-04 | **`conflicts`** returns the command with its values and the reason, not just a number. `Submit` gives the number of the change, and the test library remembers which command it was. | `sub:frt-test+glue-bundle` | Met | — | crates/frt-test/src/world.rs:642-692; crates/frt-test/src/conflict.rs:51. The number comes from comparing `own_last` before and after a command, not from `Submit`. The results document says so. |
| R-05 | **`same_everywhere`** compares all tables of the space, after `settle`. It runs at the end of each test by itself. A test can switch that off. | `sub:frt-test+glue-bundle` | Partial | F-003 | crates/frt-test/src/test.rs:199; crates/frt-test/src/world.rs:820. Float columns are compared wrongly. |
| R-06 | **Several apps** on one device, with different needs, are possible: `t.app::<Reports>(&ana)`. That is how a developer notices a missing right. | `sub:frt-test+glue-bundle` | Partial | F-002 | crates/frt-test/src/rights.rs:84-139. Missing rights for rows read by key are not reported. |
| R-07 | Exit check: The example passes. Without `settle`, reading shows the older state, as in real life. A test with three people, one of them only a reader, passes too. 100 tests in parallel do not disturb each other. | `sub:frt-test+glue-bundle` | Met | F-001 | crates/frt-test/tests/two_devices.rs:52, 99, 163, 397. The three-person test has only one join. |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 4e9ea25^:plans/app_a2_plan.md`) | `sub:frt-test+glue-bundle` | Partial | F-002 | plans/app_a2_results.md says "Everything else fails with `Denied`, and the output names the missing right". That is not true for row reads. |

## 4. Canonical findings

### F-001 · High · The second invitation from the same home always fails

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-test+glue-bundle` / R-01
- **Location:** `crates/frt-test/src/world.rs:783`

**Issue.** The test calls `t.invite(space, "Cem", ..)` and then `t.invite(space, "Dana", ..)`. The second call panics with "the home does not give a copy". The same happens if Cem joins a second space of the same home. So a test cannot have two joined people unless the home restarts or an hour of test time passes in between.

**Evidence.** - `copy` ends its loop as soon as `receiver.is_complete()` (crates/frt-test/src/world.rs:783).
- It never sends the last request. That request tells the donor that everything has arrived (crates/frt-sync/src/snapshot.rs:498-511).
- The donor drops its copy only on that request (crates/frt-sync/src/snapshot.rs:217-220), or after an hour (snapshot.rs:247).
- The next device gets `NotNow` (crates/frt-sync/src/snapshot.rs:194-195), and the store sends nothing for that (crates/frt-store/src/copies.rs, `give`).
- `has_part` stays false, so the assertion at crates/frt-test/src/world.rs:809 fails.

**Fix.** Send one more request after the copy is complete.

**Test.** Three people join one after another.

**At HEAD.** Fixed in 2fc5586, with the test `several_people_join_one_after_another`

**Checked.** `copy` stops as soon as everything has arrived (world.rs:783), and only one more request would make the donor close its copy (snapshot.rs:217-220). Until then, every other device gets `NotNow` (snapshot.rs:194), which `give` does not answer (copies.rs:164). Today the loop sends that last request.

### F-002 · Medium · Columns without a read right silently become NULL

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-test+glue-bundle` / R-06, R-08
- **Location:** `crates/frt-test/src/rights.rs:131`

**Issue.** An `OtherApp` needs `read tasks(space, id, title)` plus rights to read and insert `names`. It runs a command that checks `tx.tasks().get(id)?.owner().is_none()` and then inserts a name.
- `owner` has a value in the store, but the command sees `None`, passes its check and saves. The test passes although the app lacks a right.
- For a NOT NULL column such as `done`, the getter panics with "has another type: Null" instead of returning `Denied`.
- If the app has no right to the table at all, the row query is dropped without an entry in `refused`. If nothing else was refused, the error is `NotFound` and no right is named.

**Evidence.** - `restrict` removes columns and tables and records nothing (crates/frt-test/src/rights.rs:133-136).
- The lookup query selects only the columns that are left (crates/frt-items/src/program.rs:154-165).
- `TableInfo::row` fills the others with `Value::Null` (crates/frt-app/src/backend.rs:205).
- `Stage::batch` sends conditions only for rows that are changed or checked (crates/frt-app/src/stage.rs:213-217), so the store never sees the wrong read.
- `explain` changes only `NotFound`, and only if `refused` is not empty (crates/frt-test/src/device.rs:95).

All places: crates/frt-test/src/rights.rs:131-139

**Fix.** Keep the removed columns and tables with the app. Return `Denied` and name the column when a command reads one.

**Test.** An app without the right to `owner` runs a command that reads `owner` and inserts into `names`. It must fail with `Denied`.

**At HEAD.** Still present (crates/frt-test/src/rights.rs:131-139)

**Checked.** `restrict` removes tables and columns without a note in `refused` (rights.rs:131-139), and `row` fills every column that was not read with `Value::Null` (backend.rs:205). The panic for a column that cannot be NULL was not checked separately.

### F-003 · Medium · Comparing rows is wrong for NaN and negative zero

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-test+glue-bundle` / R-05
- **Location:** `crates/frt-test/src/world.rs:895`

**Issue.** Two devices both have the row `(1, 1, NaN)` in a `DOUBLE PRECISION` column. `same_everywhere`, and so the automatic check at the end of a test, fails although the rows are the same. The other way round, `0.0` on one device and `-0.0` on the other passes, although the sync layer treats them as different values.

**Evidence.** - `rows` returns `fdb::Value` (crates/frt-test/src/world.rs:856-886), which derives `PartialEq` over `f64` (fdb at the locked revision, crates/fdb-query/src/types.rs:907).
- `check_value` accepts any float (crates/frt-sync/src/apply.rs:323).
- `frt_sync::value::Value` compares every bit (crates/frt-sync/src/value.rs:73, test at 103-108).

**Fix.** Compare bit by bit, for example after converting to `frt_sync::value::Value`.

**Test.** A float column with NaN on both sides passes, and `0.0` against `-0.0` fails.

**At HEAD.** Still present (crates/frt-test/src/world.rs, `compare`)

**Checked.** `compare` uses `==` on rows of `fdb::Value` (world.rs:895), which derives `PartialEq` over `f64`. The type of the sync layer compares every bit and has a test for it (value.rs:103-108).

### F-004 · Low · Somebody who is disconnected can still join and get all rows

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-test+glue-bundle` / R-01
- **Location:** `crates/frt-test/src/world.rs:714`

**Issue.** `let cem = t.device("Cem"); t.disconnect(&cem); t.invite(ana.space, "Cem", Role::Writer);` succeeds, and Cem has all rows. The same happens if the home is disconnected. The comment of `disconnect` says "The device can reach nobody anymore".

**Evidence.** `join` checks `is_in` and `stopped` (world.rs:721-722), but never `connected`. `copy` then talks to the home's store directly (world.rs:786) and bypasses `links`.

All places: crates/frt-test/src/world.rs:714-765

**Fix.** Fail with a clear text if either device is not connected.

**Test.** `invite` for a disconnected person must panic with that text.

**At HEAD.** Still present (crates/frt-test/src/world.rs:916-924)

### F-005 · Low · No test shows that endless sending is reported

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-test+glue-bundle` / R-03
- **Location:** `crates/frt-test/src/world.rs:534`

**Issue.** The plan demands a failure after 10,000 steps that names the sender. No test in this commit reaches this branch. If the limit or the count per sender broke, `settle` would hang or name the wrong device, and all tests would still pass.

**Evidence.** `MAX_STEPS` and the text occur only at crates/frt-test/src/world.rs:40 and 534-540.

All places: crates/frt-test/src/world.rs:534-541

**Fix.** Make the limit settable inside the crate.

**Test.** With a small limit, a normal exchange must fail with "Ana has sent N messages to Bob".

**At HEAD.** No test found that contains "come to rest" for frt-test

### F-006 · Low · Changing frt.toml does not rebuild the tests

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `integration` / `sub:frt-test+glue-bundle` / —
- **Location:** `crates/frt-app-macros/src/test.rs:105`

**Issue.** `[[database]]` in `frt.toml` changes its path from `a.sql` to `b.sql`, and `a.sql` stays. Cargo does not know that `tests/*.rs` depends on `frt.toml`, so an already built test keeps running with `a.sql`.

**Evidence.** `database()` reads the file with `std::fs` and emits no `include_bytes!`. `#[frt::app]` does emit one for exactly this reason (crates/frt-app-macros/src/app.rs, `databases`, `tracking`). `expand` includes only the chosen schema (test.rs:86-88).

**Fix.** Emit the same tracking constant if `frt.toml` exists.

**Test.** Check that the expansion contains it.

**At HEAD.** Still present (crates/frt-app-macros/src/test.rs:117)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-test+glue-bundle`: F-001 (The second invitation from the same home always fails)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-test+glue-bundle`: F-002 (Columns without a read right silently become NULL); F-003 (Comparing rows is wrong for NaN and negative zero); F-004 (Somebody who is disconnected can still join and get all rows); F-006 (Changing frt.toml does not rebuild the tests)
- `dom:testing`: F-005 (No test shows that endless sending is reported)

## 6. High-leverage tests to add

1. Several joins from one home: different people, and one person into two spaces, with writes in between and a comparison at the end.
2. Property test for `OtherApp`: remove each single column or action from the needs in turn. Every command that uses it must fail with `Denied`, name it, and save nothing.
3. Conflicts after `stop`/`start` of the refused device: `t.conflicts` must give the same reason, table and command as before. The results document claims this ("still known after a restart"), but no test in crates/frt-test/tests/two_devices.rs checks it.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- Whether a long test can lose messages to the flood limit. It uses the test clock (burst of 128 messages, 64 per second, crates/frt-sync/src/limits.rs:39-40), and dropped messages are not sent again by themselves. I did not find a realistic sequence that reaches it.
- The timing and pass claims in plans/app_a2_results.md. Nothing was run.
