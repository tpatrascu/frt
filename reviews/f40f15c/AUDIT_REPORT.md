# Audit of `f40f15c` · app implement phase E: commands, a staging area and a real store in the same process

Commit of 2026-12-26, range `f40f15c^..f40f15c`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 1 Low

Commands become types with plain data, their SQL is checked while the app is compiled, and what a command has read becomes a condition of its batch.

Two statements with the same text but different parameter types share one number, so one of them runs with the wrong types (F-001).
A
B

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Statements with equal text but other parameter types share one number | `crates/frt-app/src/store_backend.rs:112` |
| F-002 | Low | `#[cfg]` below `#[command]` leaves an impl without its type | `crates/frt-app-macros/src/command.rs:96` |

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
| R-01 | (step 1) `Stage` collects key steps (`Insert`, `Update`, `Delete`, `Add`) and registered SQL steps (`sql(statement_id, params)`) for one space. | `sub:frt-app-macros+frt-app+frt-app-schema` | Met | — | crates/frt-app/src/stage.rs:44-53, 272-316 |
| R-02 | (step 1) **Automatic read-set -> `expect`:** `tx.tasks().get(id)` reads through `Backend::get` (or earlier staged changes to that key in the same `Stage`) and returns a `TrackedRow` whose column accessors record `(table, key, column, observed_value)` whenever called. | `sub:frt-app-macros+frt-app+frt-app-schema` | Met | — | stage.rs:74-81, 241-258, 323-362 |
| R-03 | (step 1) When `commit()` (or `preview()`) builds a `ChangeBatch`: - For every modified (`Update` / `Delete`) row, only the columns that the command actually read become `expect` entries (never unread columns, and `add` columns are not put into `expect` unless explicitly read!). - Rows that were only read (never modified) do not emit `Op: | `sub:frt-app-macros+frt-app+frt-app-schema` | Met | — | stage.rs:118-122, 125-133, 136-192, 419-427 |
| R-04 | (step 1) `ensure!(cond, msg)` macro returns `Err(CommandError::Ensure(msg))` and drops the `Stage` without submitting anything. | `sub:frt-app-macros+frt-app+frt-app-schema` | Met | — | crates/frt-app/src/command.rs:128-136, 148-149 |
| R-05 | Add `#[command]` to `frt-app-macros`: - Parses `#[command]`, `#[command(done_when = Saved \| Confirmed \| Received \| Agreed)]`, and `#[command(retry)]`. - Generates the plain-data command struct from the function's arguments after `tx: &mut Stage`, implements `Command`, and compile-time checks every `tx.sql("...", params)` literal | `sub:frt-app-macros+frt-app+frt-app-schema` | Met | F-002 | crates/frt-app-macros/src/command.rs:32-129, 249-303 |
| R-06 | Write `command.rs` in `frt-app`: - `CommandRunner` executes commands sequentially on one background worker thread (sleeping on a condvar with 0 wakeups when idle). - On `Submitted::Conflict`: if `allow_retry()` is true (`#[command(retry)]`), re-runs the command with fresh reads up to **3 times** before returning `Conflict`; if f | `sub:frt-app-macros+frt-app+frt-app-schema` | Met | — | command.rs:142-164, 179-230. The thread blocks on an mpsc receive, not on its own condvar; the effect is the same |
| R-07 | Write `store_backend.rs` behind `feature = "in-process-store"`: implements `Backend` on top of `frt_store::app::App` (`get`, `submit`, `preview`, one-off `query`). | `sub:frt-app-macros+frt-app+frt-app-schema` | Partial | F-001 | crates/frt-app/src/store_backend.rs:196-240 |
| R-08 | Exit check: `CompleteTask` and `ClaimTask` from [section 8 of the runtime design] and [section 5 of the app spec] run end-to-end against a real `frt-store`: concurrent edits to unrelated columns succeed without conflict, concurrent claims on the same task conflict (`owner` was read), `add` increments never conflict, `ensure!` drops the stage without touching the store, `preview()` leaves the database byte-identical, `#[command(retry)]` retries at most 3 times while non-retry commands never retry, and `tx.sql` with a bad column or refused SQL fails to compile. | `sub:frt-app-macros+frt-app+frt-app-schema` | Partial | — | crates/frt-app/tests/in_process.rs:389-959, compile_fail.rs. "Byte-identical" after `preview()` is only tested as equal rows and version (in_process.rs:573-598). The results document says so openly |
| R-09 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show f40f15c^:plans/app_a1_plan.md`) | `sub:frt-app-macros+frt-app+frt-app-schema` | Met | — | No hidden gap found in plans/app_a1_results.md, section E |

## 4. Canonical findings

### F-001 · Medium · Statements with equal text but other parameter types share one number

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app-macros+frt-app+frt-app-schema` / R-07
- **Location:** `crates/frt-app/src/store_backend.rs:112`

**Issue.** `StorePackage::new` finds duplicate statements by SQL text only. Its comment says the types "are the same too, because they follow from the columns". That is wrong: the types come from the Rust values of the command. Example: command 1 has `days: i64` with `UPDATE tasks SET pos = pos + $days WHERE space = $id.space AND id = $id.id`. Command 2 has `by: f64` with the same statement and `$by`. Both compile, because `pos` is DOUBLE and the check only casts the sum. Both become the text `... pos + $1 ...`. Only the first is registered, with Int64. Every run of command 2 fails with `Store(Invalid)`.

**Evidence.** Macros command.rs:306-336 (types from the Rust parameter) → frt-app-schema/src/dml.rs `update`/`converted` (accepts both) → store_backend.rs:116-117 `entry(statement.sql).or_insert` → frt-store/src/app.rs `check_params` → `Query::accepts` (Int64 against Float64 is false) → `Answer::Invalid`. The doc example at crates/frt-app/src/macros.rs:178 already adds an i64 to `pos`. Queries have the same problem at store_backend.rs:106-109, where the last one wins.

All places: crates/frt-app/src/store_backend.rs:112-121 (lookup at 183)

**Fix.** Use `(sql, params)` as the key for statements and queries.

**Test.** Two commands with the same text, one with i64 and one with f64, both executed in in_process.rs.

**At HEAD.** Fixed (crates/frt-app/src/marks.rs:111-113 searches by text and parameter types)

### F-002 · Low · `#[cfg]` below `#[command]` leaves an impl without its type

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-macros+frt-app+frt-app-schema` / R-05
- **Location:** `crates/frt-app-macros/src/command.rs:96`

**Issue.** The macro copies `cfg` attributes to the generated struct, but not to `impl Command`. With `#[command] #[cfg(feature = "x")] fn foo(..)` and the feature off, the function and struct disappear and the impl stays, so the app does not compile ("cannot find type `Foo`"). With `#[cfg]` above `#[command]` it works.

**Evidence.** `attributes` filter (97) → used only before the struct (110) → `impl ::frt_app::Command for #ident` (116) has none.

All places: crates/frt-app-macros/src/command.rs:96-98, 110-116

**Fix.** Repeat the `cfg` attributes on the impl.

**Test.** A command with `#[cfg(any())]` below `#[command]` in the program of compile_fail.rs that must compile.

**At HEAD.** Still present (crates/frt-app-macros/src/command.rs:105, 123)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-app-macros+frt-app+frt-app-schema`: F-001 (Statements with equal text but other parameter types share one number); F-002 (`#[cfg]` below `#[command]` leaves an impl without its type)

## 6. High-leverage tests to add

1. The same SQL text with two parameter types, through `StorePackage`.
2. Property test: random insert, update, add, delete, get and sql on one row in a `Stage`, compared with a simple model and with the committed row.
3. A disabled command (`#[cfg]` below `#[command]`) must compile.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - That all 28 planted mistakes were found, and that all tests passed (no runs allowed).
