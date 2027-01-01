# Audit of `f40f15c` · app implement phase E: commands, a staging area and a real store in the same process

Commit of 2026-12-26, range `f40f15c^..f40f15c`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 3 Low

The commit adds commands: `#[command]` turns a function into a type with plain data, a `Stage` collects its changes, and a `CommandRunner` saves them. What a command has read becomes a condition, so that a faster change by somebody else leads to a conflict. This works for changes by key. If the command changes the row only with `tx.sql`, the condition is dropped without a sign, and the other change is overwritten (F-001). Two statements with the same text and different types of values could not both be used (F-002). F-002 is fixed today, while F-001 and the three small findings are still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A row that only `tx.sql` changes loses the conditions of what was read | `crates/frt-app/src/stage.rs:182` |
| F-002 | Medium | Statements with the same text and other value types share one number | `crates/frt-app/src/store_backend.rs:113` |
| F-003 | Low | A command that `#[cfg]` switches off does not compile | `crates/frt-app-macros/src/command.rs:96` |
| F-004 | Low | `$id.type` in a statement does not compile | `crates/frt-app-macros/src/command.rs:322` |
| F-005 | Low | A statement before a deletion makes the command need the right to update | `crates/frt-app/src/stage.rs:145` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app-macros+frt-app+frt-app-schema` | `crates/frt-app-macros/Cargo.toml` (3)<br>`crates/frt-app-macros/src/command.rs` (405)<br>`crates/frt-app-macros/src/lib.rs` (11)<br>`crates/frt-app-macros/src/names.rs` (5)<br>`crates/frt-app-macros/src/schema.rs` (6)<br>`crates/frt-app-macros/src/tests.rs` (94)<br>`crates/frt-app-macros/src/types.rs` (5)<br>`crates/frt-app/Cargo.toml` (6)<br>`crates/frt-app/src/backend.rs` (232)<br>`crates/frt-app/src/command.rs` (236)<br>`crates/frt-app/src/lib.rs` (16)<br>`crates/frt-app/src/macros.rs` (48)<br>`crates/frt-app/src/stage.rs` (437)<br>`crates/frt-app/src/store_backend.rs` (336)<br>`crates/frt-app/tests/commands.sql` (20)<br>`crates/frt-app/tests/compile_fail.rs` (169)<br>`crates/frt-app/tests/in_process.rs` (959)<br>`crates/frt-app-schema/src/params.rs` (22) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:deps` (low risk) | `Cargo.lock` (2) | claims and pins |
| `sub:docs` (low risk) | `plans/app_a1_plan.md` (1)<br>`plans/app_a1_results.md` (41)<br>`specs/frt_app.md` (16) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/app_a1_plan.md, section "9. E — `Stage`, `#[command]` and the command runner", as of f40f15c^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) `Stage` collects key steps (`Insert`, `Update`, `Delete`, `Add`) and registered SQL steps (`sql(statement_id, params)`) for one space. | `sub:frt-app-macros+frt-app+frt-app-schema` | Met | — | crates/frt-app/src/stage.rs:234-238 and 364-416; the store checks that there is only one space |
| R-02 | (step 1) **Automatic read-set -> `expect`:** `tx.tasks().get(id)` reads through `Backend::get` (or earlier staged changes to that key in the same `Stage`) and returns a `TrackedRow` whose column accessors record `(table, key, column, observed_value)` whenever called. | `sub:frt-app-macros+frt-app+frt-app-schema` | Met | — | crates/frt-app/src/stage.rs:74-81, 240-258 and 323-362 |
| R-03 | (step 1) When `commit()` (or `preview()`) builds a `ChangeBatch`: - For every modified (`Update` / `Delete`) row, only the columns that the command actually read become `expect` entries (never unread columns, and `add` columns are not put into `expect` unless explicitly read!). - Rows that were only read (never modified) do not emit `Op: | `sub:frt-app-macros+frt-app+frt-app-schema` | Partial | F-001, F-005 | crates/frt-app/src/stage.rs:136-192 is right for changes by key; rows that only a statement changes lose their conditions |
| R-04 | (step 1) `ensure!(cond, msg)` macro returns `Err(CommandError::Ensure(msg))` and drops the `Stage` without submitting anything. | `sub:frt-app-macros+frt-app+frt-app-schema` | Met | — | crates/frt-app/src/command.rs:127-136; the test `a_failed_check_never_reaches_the_store` counts the batches |
| R-05 | Add `#[command]` to `frt-app-macros`: - Parses `#[command]`, `#[command(done_when = Saved \| Confirmed \| Received \| Agreed)]`, and `#[command(retry)]`. - Generates the plain-data command struct from the function's arguments after `tx: &mut Stage`, implements `Command`, and compile-time checks every `tx.sql("...", params)` literal | `sub:frt-app-macros+frt-app+frt-app-schema` | Met | F-003, F-004 | crates/frt-app-macros/src/command.rs:71-129 and 249-336 |
| R-06 | Write `command.rs` in `frt-app`: - `CommandRunner` executes commands sequentially on one background worker thread (sleeping on a condvar with 0 wakeups when idle). - On `Submitted::Conflict`: if `allow_retry()` is true (`#[command(retry)]`), re-runs the command with fresh reads up to **3 times** before returning `Conflict`; if f | `sub:frt-app-macros+frt-app+frt-app-schema` | Met | — | crates/frt-app/src/command.rs:142-218; the thread sleeps in a channel instead of on a condvar, with the same effect |
| R-07 | Write `store_backend.rs` behind `feature = "in-process-store"`: implements `Backend` on top of `frt_store::app::App` (`get`, `submit`, `preview`, one-off `query`). | `sub:frt-app-macros+frt-app+frt-app-schema` | Partial | F-002 | crates/frt-app/src/store_backend.rs:196-240 implements `Backend`; equal text with other types fails |
| R-08 | Exit check: `CompleteTask` and `ClaimTask` from [section 8 of the runtime design] and [section 5 of the app spec] run end-to-end against a real `frt-store`: concurrent edits to unrelated columns succeed without conflict, concurrent claims on the same task conflict (`owner` was read), `add` increments never conflict, `ensure!` drops the stage without touching the store, `preview()` leaves the database byte-identical, `#[command(retry)]` retries at most 3 times while non-retry commands never retry, and `tx.sql` with a bad column or refused SQL fails to compile. | `sub:frt-app-macros+frt-app+frt-app-schema` | Partial | — | 16 tests in crates/frt-app/tests/in_process.rs and the programs in crates/frt-app/tests/compile_fail.rs. That `preview()` leaves the database identical byte by byte is only tested with the rows and the version, and the results say so |
| R-09 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show f40f15c^:plans/app_a1_plan.md`) | `sub:frt-app-macros+frt-app+frt-app-schema` | Met | — | plans/app_a1_results.md, part E, matches the code and names the open points. The plan only gets a remark about `?` |

## 4. Canonical findings

### F-001 · Medium · A row that only `tx.sql` changes loses the conditions of what was read

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app-macros+frt-app+frt-app-schema` / R-03
- **Location:** `crates/frt-app/src/stage.rs:182`

**Issue.** The documentation promises that what a command reads becomes a condition for the rows that it changes. That is not true if the change is a statement. Example:
1. The command reads `let t = tx.tasks().get(id)?` and checks `ensure!(t.owner().is_none(), "already taken")`.
2. It then runs `tx.sql("UPDATE tasks SET owner = $me WHERE space = $id.space AND id = $id.id")`.
3. Somebody else claims the task before the batch is saved.
4. The batch contains only the statement. The store runs it, and the first claim is overwritten without a conflict.

The same command with `tx.tasks().update(..)` ends with a conflict. The author gets neither an error nor a warning. The example of `#[command]` has this pattern too: it checks `task.done()` and then changes the row, and is only safe because it also calls `add` by key.

**Evidence.**

- `batch` takes the conditions of a row only for a `Staged::Row` (crates/frt-app/src/stage.rs:163-177). What is left is sent only if `is_checked` is set, which only `expect_unchanged` does (181-185).
- Promises: crates/frt-app/src/macros.rs:188-189, specs/frt_app.md:172 ("never a wrong write"), and the sentence that this commit adds at specs/frt_app.md:176 ("Conditions for a row that a statement might change are checked before it").
- The results do not name this case, neither under the decisions nor under the open points.

**Fix.** If an area contains a statement that changes a table, also send the conditions of all rows that were read from this table, in a step before it. The macro knows the table. If the right to update is missing, return an error that names `expect_unchanged`.

**Test.** `ClaimTask` with `tx.sql` instead of `update`, and another claim exactly between the command and its commit. It must end with a conflict.

**At HEAD.** Still present (crates/frt-app/src/stage.rs:213-217, specs/frt_app.md:285 and 289).

### F-002 · Medium · Statements with the same text and other value types share one number

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app-macros+frt-app+frt-app-schema` / R-07
- **Location:** `crates/frt-app/src/store_backend.rs:113`

**Issue.** `StorePackage::new` recognizes a statement by its text alone. The comment says that the types are then the same too, because they follow from the columns. That is wrong: they follow from the Rust types of the command. Example: one command runs `UPDATE tasks SET pos = pos + $days WHERE ..` with `days: i64`, and another one the same with `by: f64`. Both compile and both become the text `pos + $1`. Only the first one is registered, so the second one always fails with `Invalid`. For queries with the same text, the last one wins, and the first one fails.

**Evidence.**

- Types from Rust: crates/frt-app-macros/src/command.rs:272-285 and 306-336. crates/frt-app-schema/src/dml.rs:83-97 accepts both, because it converts the values.
- One number for each text: crates/frt-app/src/store_backend.rs:112-121, lookup at 183. Queries: 105-111 and 157.
- The store compares the types strictly (crates/frt-store/src/app.rs:145-165 and 450-459) and answers `Invalid`.

**Fix.** Use the text together with the types as the key, for statements and queries.

**Test.** Two commands with the same text, one with `i64` and one with `f64`. Both must run in crates/frt-app/tests/in_process.rs.

**At HEAD.** Fixed in `1b85cdf` (crates/frt-app/src/marks.rs finds statements and queries by text and types).

### F-003 · Low · A command that `#[cfg]` switches off does not compile

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-macros+frt-app+frt-app-schema` / R-05
- **Location:** `crates/frt-app-macros/src/command.rs:96`

**Issue.** The macro copies `cfg` to the new type, but not to `impl Command`. With `#[command]` above `#[cfg(feature = "x")]` and the feature switched off, the function and the type disappear, but the `impl` stays. The compiler then says that it cannot find the type. The other order works, because then the macro does not run at all.

**Evidence.** crates/frt-app-macros/src/command.rs:96-98 collects the attributes, 110 uses them for the type, and 116 has none.

**Fix.** Repeat the `cfg` attributes on the `impl`.

**Test.** A command with `#[cfg(any())]` below `#[command]` must compile.

**At HEAD.** Still present (crates/frt-app-macros/src/command.rs:104-123).

### F-004 · Low · `$id.type` in a statement does not compile

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-macros+frt-app+frt-app-schema` / R-05
- **Location:** `crates/frt-app-macros/src/command.rs:322`

**Issue.** If a column of the key has the name of a Rust keyword, for example `type`, its field is `r#type`. For `$id.type` the macro writes `id.type`, which is not valid Rust. The queries of the same crate handle this case, so the same name works there.

**Evidence.** crates/frt-app-macros/src/command.rs:322-323 uses `format_ident!`. crates/frt-app-macros/src/query.rs:608-612 uses `names::ident`, which adds `r#`.

**Fix.** Use `names::ident` here too.

**Test.** A table with a key column `type`, and a command with `$id.type` in its statement.

**At HEAD.** Still present (crates/frt-app-macros/src/command.rs:378).

### F-005 · Low · A statement before a deletion makes the command need the right to update

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-macros+frt-app+frt-app-schema` / R-03
- **Location:** `crates/frt-app/src/stage.rs:145`

**Issue.** If a statement comes before a change by key, the conditions of the row move into a step before it. This step is always an empty update. The store demands the right to update for each update, also for an empty one. An app that may only delete rows of a table then gets `Denied` for a command that reads a row, runs a statement and deletes the row. If the deletion comes first, the same command works.

**Evidence.** crates/frt-app/src/stage.rs:145-156 and 166-170. crates/frt-store/src/batch.rs, `translate`, refuses `Op::Update` without a right to update any column.

**Fix.** Send the conditions with an operation that the app may do anyway, or let the store accept a step that only checks a row if the app may delete it.

**Test.** An app with the rights to read and delete. Its command reads a row, adds a row to another table with SQL, and deletes the first row.

**At HEAD.** Still present (crates/frt-app/src/stage.rs:177-188 and 200-202).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-app`: F-001 (A row that only `tx.sql` changes loses the conditions of what was read); F-005 (A statement before a deletion makes the command need the right to update)
- `sub:frt-app-macros`: F-003 (A command that `#[cfg]` switches off does not compile); F-004 (`$id.type` in a statement does not compile)

Nothing to do at HEAD: F-002

## 6. High-leverage tests to add

- Random `insert`, `update`, `add`, `delete`, `get` and `sql` on a few rows of one `Stage`, with another commit in between. The result must be a conflict, or the same as if the command had run alone.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

F-001 was reproduced with the code of `d656ee4`, in a temporary test next to `crates/frt-app/tests/in_process.rs`. Person 7 claimed a task exactly between the command of person 5 and its commit. With `tx.tasks().update(..)`, the command ended with a conflict, and the owner was 7. With the same check and `tx.sql("UPDATE tasks SET owner = $me ..")`, it was saved without an error, and the owner was 5.

**Not verified:**

- That all tests passed and that all 28 planted mistakes were found, because nothing was run.
