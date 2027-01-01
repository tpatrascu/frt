# Audit of `1b85cdf` · app a2 phase B: what a program needs

Commit of 2026-12-29, range `1b85cdf^..1b85cdf`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 2 High, 2 Medium, 1 Low

The build finds the rights that a program needs, and this works for the usual commands. If a table has a column named `value`, the generated `new` stores the value of the column before it, without any error (F-001). A command that reads a row, runs SQL and then deletes the row is always refused once the app is installed, although all tests pass (F-002). Both are still open, as are F-003 and F-004, which have the same cause: tests run with all rights and not with those of the package.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | `NewX::new` stores the wrong value for a column named `value` | `crates/frt-app-macros/src/schema.rs:267` |
| F-002 | High | Read, SQL, then delete needs an update right nobody lists | `crates/frt-app/src/stage.rs:168` |
| F-003 | Medium | Replacing a row by delete and insert fails once installed | `crates/frt-app-schema/src/needs.rs:220` |
| F-004 | Medium | `NotGiven` misses new rows that SQL creates or changes | `crates/frt-app/src/stage.rs:236` |
| F-005 | Low | The profile that ships is never tested | `crates/frt-cli/tests/needs.rs:255` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app-macros+frt-app-schema+frt-app+frt-cli-etc` | `crates/frt-app-macros/Cargo.toml` (3)<br>`crates/frt-app-macros/src/command.rs` (70)<br>`crates/frt-app-macros/src/query.rs` (45)<br>`crates/frt-app-macros/src/schema.rs` (271)<br>`crates/frt-app-macros/src/source.rs` (10)<br>`crates/frt-app-macros/src/tests.rs` (2)<br>`crates/frt-app-macros/src/types.rs` (17)<br>`crates/frt-app-schema/Cargo.toml` (2)<br>`crates/frt-app-schema/src/dml.rs` (48)<br>`crates/frt-app-schema/src/lib.rs` (7)<br>`crates/frt-app-schema/src/needs.rs` (322)<br>`crates/frt-app-schema/src/needs_tests.rs` (115)<br>`crates/frt-app-schema/src/params.rs` (14)<br>`crates/frt-app-schema/src/query.rs` (76)<br>`crates/frt-app-schema/src/schema.rs` (5)<br>`crates/frt-app-schema/src/used.rs` (125)<br>`crates/frt-app-schema/src/used_tests.rs` (112)<br>`crates/frt-app/Cargo.toml` (1)<br>`crates/frt-app/src/backend.rs` (6)<br>`crates/frt-app/src/command.rs` (12)<br>`crates/frt-app/src/lib.rs` (6)<br>`crates/frt-app/src/macros.rs` (17)<br>`crates/frt-app/src/marks.rs` (141)<br>`crates/frt-app/src/overlay.rs` (9)<br>`crates/frt-app/src/source.rs` (2)<br>`crates/frt-app/src/stage.rs` (40)<br>`crates/frt-app/src/staging.rs` (67)<br>`crates/frt-app/src/store_backend.rs` (189)<br>`crates/frt-app/tests/compile_fail.rs` (47)<br>`crates/frt-app/tests/in_process.rs` (129)<br>`crates/frt-app/tests/queries.rs` (30)<br>`crates/frt-app/tests/views.rs` (21)<br>`crates/frt-cli/Cargo.toml` (3)<br>`crates/frt-cli/src/build.rs` (51)<br>`crates/frt-cli/src/main.rs` (1)<br>`crates/frt-cli/src/program.rs` (178)<br>`crates/frt-cli/templates/tasks/tests/tasks.rs` (9)<br>`crates/frt-cli/tests/build.rs` (27)<br>`crates/frt-cli/tests/common/mod.rs` (6)<br>`crates/frt-cli/tests/needs.rs` (419)<br>`crates/frt-items/Cargo.toml` (6)<br>`crates/frt-items/src/lib.rs` (316)<br>`crates/frt-items/src/program.rs` (174)<br>`crates/frt-items/src/read.rs` (196)<br>`crates/frt-items/src/tests.rs` (178)<br>`Cargo.toml` (2)<br>`crates/frt-package/Cargo.toml` (1)<br>`crates/frt-package/src/items.rs` (108)<br>`crates/frt-package/src/lib.rs` (1)<br>`crates/frt-package/tests/items.rs` (89)<br>`crates/frt-sim/examples/app_times.rs` (2)<br>`crates/frt-sim/src/app_views.rs` (10)<br>`crates/frt-test/src/lib.rs` (11)<br>`crates/frt/src/app.rs` (4) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:deps` (low risk) | `Cargo.lock` (36) | claims and pins |
| `sub:docs` (low risk) | `plans/app_a2_results.md` (27)<br>`plans/implementation_order.md` (2)<br>`specs/frt_app.md` (31) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/app_a2_plan.md, section "6. B — What a program needs", as of 1b85cdf^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **First: do entries work without `#[used]`?** The trial of [section 2] again, with queries: used directly, in a closure, in a generic function, only in a library, and never. A release build must keep exactly those that are used, and the program must find the same list at its start. If not, decide how to go on before anything els | `sub:frt-app-macros+frt-app-schema+frt-app+frt-cli-etc` | Partial | F-005 | The trial is claimed in plans/app_a2_results.md. The only lasting test calls queries directly or from a library (crates/frt-cli/tests/needs.rs:302-309), never from a closure or generic function |
| R-02 | **Items** (`.frt.items`): one entry per query, live query and SQL statement, with name, text, parameters, place in the source. The code that runs a query refers to its entry. | `sub:frt-app-macros+frt-app-schema+frt-app+frt-cli-etc` | Met | — | crates/frt-items/src/lib.rs:93-142, crates/frt-app-macros/src/query.rs `item()`, crates/frt-app-macros/src/command.rs:330-339. One section `frt_items` instead of two, disclosed in the results |
| R-03 | **Marks** (`.frt.needs`): each generated function refers to its own. \| Function \| Mark \| \| --- \| --- \| \| `task.title()` on a row from `get` \| Read `title` \| \| `t.title(…)` in `update`, `add` \| Update `title`, read `title` \| \| `NewTask::new(…)` and its setters \| Insert these columns \| \| `delete(id)` \| Delete \| \| A live query, a q | `sub:frt-app-macros+frt-app-schema+frt-app+frt-cli-etc` | Partial | F-002, F-003, F-004 | Marks exist for every function in the table (crates/frt-app-macros/src/schema.rs). The derived rights are too few for three command shapes that the library accepts |
| R-04 | **`items.rs`** reads them with a small ELF reader. The program can come from a stranger's build, so the reader checks every length, like all our formats. | `sub:frt-app-macros+frt-app-schema+frt-app+frt-cli-etc` | Met | — | crates/frt-package/src/items.rs:40-108, crates/frt-items/src/read.rs:28-196. All lengths are checked |
| R-05 | **The query for reading one row** contains the key and only the columns that some command reads. `get` returns a row whose other columns cannot be asked for, because no code does. | `sub:frt-app-macros+frt-app-schema+frt-app+frt-cli-etc` | Met | — | crates/frt-items/src/program.rs:136-165, crates/frt-app/src/store_backend.rs `get` |
| R-06 | **`SELECT *` is refused** by the macros in queries of an app, if it is not already. A column that is added later would otherwise become a need by itself. | `sub:frt-app-macros+frt-app-schema+frt-app+frt-cli-etc` | Met | — | crates/frt-app-schema/src/query.rs:92. A `NATURAL JOIN` in parentheses is not looked at, but I found no binding of nested joins in fdb's binder |
| R-07 | The profile `frt-package` is release with `lto = "fat"`, one unit, `strip`. If the marks and the queries do not fit together, the build stops: that means another linker or profile. | `sub:frt-app-macros+frt-app-schema+frt-app+frt-cli-etc` | Met | — | crates/frt-cli/src/program.rs:19-24, 35-37, 50-56 |
| R-08 | Exit check: For the app of the tests, the needs are exactly the list that I wrote by hand. In 50 variants with one more or one less setter, getter or query, exactly this need changes. A query that nobody calls, in the app or in a library, changes neither the needs nor `queries.sql`. Two queries with the same text and other parameter types get two numbers. The same program built twice in different folders gives the same list, and with D3 the same numbers. | `sub:frt-app-macros+frt-app-schema+frt-app+frt-cli-etc` | Met | F-005 | crates/frt-cli/tests/needs.rs:326-407. One program with 52 tables instead of 50 programs, disclosed |
| R-09 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 1b85cdf^:plans/app_a2_plan.md`) | `sub:frt-app-macros+frt-app-schema+frt-app+frt-cli-etc` | Partial | F-004 | The results say late values fail "with every grant". That is untrue once SQL touches the new row |

## 4. Canonical findings

### F-001 · High · `NewX::new` stores the wrong value for a column named `value`

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-app-macros+frt-app-schema+frt-app+frt-cli-etc` / R-03
- **Location:** `crates/frt-app-macros/src/schema.rs:267`

**Issue.** `new()` emits `let value: T = <argument>; row.set(..)` for each required column, all in one scope. The argument identifiers have the same call-site hygiene, so they are shadowed.
- Table `settings(space BIGINT UNSIGNED, id BIGINT UNSIGNED, value BIGINT UNSIGNED NOT NULL, PRIMARY KEY (space, id))`: `NewSetting::new(1, 2, 99)` expands to `let value = space; … let value = id; … let value: u64 = value;`. It silently stores 2 instead of 99.
- This happens whenever the previous required column has the same type. With another type, the app does not compile.
- A column named `row` never compiles, because `let mut row` shadows its argument.
- Before this commit, a struct literal was generated, and both names worked.

**Evidence.** schema.rs:248-258 `argument` → :264-271 `set` → :310-315 `new`; the column identifier comes from `ident(.., Span::call_site())` (names.rs:90-102)

**Fix.** Write `row.set(#position, ToValue::to_value(&{ let v: #owned = #value; v }))` with `Span::mixed_site()` for all locals.

**Test.** `schema!` with required columns `row` and `value`, both the same type as the column before them. Assert `NewRow::values()`.

**At HEAD.** Still present (crates/frt-app-macros/src/schema.rs:267, 291, 312-313)

**Checked.** All names in the generated body come from `quote!` and `Span::call_site()` (schema.rs:267, names.rs:90), so `let value` hides the argument `value` for every column after it. The code is unchanged today.

### F-002 · High · Read, SQL, then delete needs an update right nobody lists

- **Severity / Confidence / Category / Slice / Req:** High / high / `integration` / `sub:frt-app-macros+frt-app-schema+frt-app+frt-cli-etc` / R-03
- **Location:** `crates/frt-app/src/stage.rs:168`

**Issue.** A command does `let t = tx.tasks().get(id)?; ensure!(t.done()); tx.sql("INSERT INTO history …")?; tx.tasks().delete(id)`.
- After SQL, the delete cannot carry its conditions, so `batch()` adds an empty `Updated` step with `expect`. The store requires some update right on `tasks` for that step.
- The marks give only read and delete, and the build stops only for `expect_unchanged`.
- If no other command updates `tasks`, the installed app always gets `Denied`. `frt-test` grants everything, so all tests pass.

**Evidence.** stage.rs:159-171 → `check` :147-158 → store_backend.rs:282 (`Op::Update`, empty set) → frt-store/src/batch.rs:396-399 `!allowed.update.is_empty()` → `Reject::Denied`; full rights at frt-test/src/lib.rs:133-150

All places: crates/frt-app/src/stage.rs:168-172; crates/frt-app-schema/src/needs.rs:293

**Fix.** Let the store accept a pure check with only the read right. Otherwise let the delete step carry the condition, or stop the build for this case.

**Test.** Run exactly this command with a grant made from `needs()`.

**At HEAD.** Still present (crates/frt-app/src/stage.rs:198-200, crates/frt-store/src/batch.rs:403)

**Checked.** `check` adds `Updated` with empty lists (stage.rs:152), and the store wants any right to update for `Op::Update` (batch.rs:398, today batch.rs:403).

### F-003 · Medium · Replacing a row by delete and insert fails once installed

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:frt-app-macros+frt-app-schema+frt-app+frt-cli-etc` / R-03
- **Location:** `crates/frt-app-schema/src/needs.rs:220`

**Issue.** `tx.tasks().delete(id)?; tx.tasks().insert(NewTask::new(..))` is supported and tested (in_process.rs, "A row in place of the deleted one"). The needs are delete, plus insert and read of the given columns.
- The store refuses such an insert unless the app reads every column of the table (`HiddenColumns`).
- fdb also treats the pair as an update, so changed columns need the update right.
- With a table that has any column the app does not read, the installed command always fails with `Invalid`. Tests with full rights pass.

**Evidence.** stage.rs:309-316 → frt-store/src/batch.rs:326-327 → `sees_all` :359-363; fdb src/ingest/view.rs, key in both old and new → `Action::Update` → `check_update`

All places: crates/frt-app-schema/src/needs.rs:220-225; crates/frt-app/src/stage.rs:309-316

**Fix.** Refuse the replacement in `Stage` for everybody, as `NotGiven` does, or derive the extra rights and say so in the build.

**Test.** Delete and insert the same key with a grant derived from the marks.

**At HEAD.** Still present (crates/frt-store/src/batch.rs:331; needs.rs unchanged)

### F-004 · Medium · `NotGiven` misses new rows that SQL creates or changes

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app-macros+frt-app-schema+frt-app+frt-cli-etc` / R-03, R-09
- **Location:** `crates/frt-app/src/stage.rs:236`

**Issue.** `check_new` sees only inserts made by key. Two sequences pass it:
- `tx.sql("INSERT INTO tasks (space, id, title) …")`, then `tx.tasks().update(id, |t| t.done(true))`
- `insert(NewTask::new(..))`, then `tx.sql("UPDATE tasks SET votes = 5 …")`
The store checks one finished new row, and a value other than the default needs the insert right. The needs contain only update for that column, so the installed app gets `Denied` and tests pass. This is the failure that the results and the spec say every test finds.

**Evidence.** stage.rs:236-240 (no check) → frt-store/src/writer.rs `work_out`/`apply` → `Checker::check` → fdb src/rights/policy.rs:278 `check_insert`

All places: crates/frt-app/src/stage.rs:236-240, 272-289

**Fix.** When a command has SQL that inserts into or updates a table it also changes by key, add insert for the updated columns. Or stop the build.

**Test.** Both sequences, with a grant from `needs()`.

**At HEAD.** Still present (crates/frt-app/src/stage.rs, `check_new` unchanged)

### F-005 · Low · The profile that ships is never tested

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-app-macros+frt-app-schema+frt-app+frt-cli-etc` / R-01, R-08
- **Location:** `crates/frt-cli/tests/needs.rs:255`

**Issue.** Both tests that compare needs set `opt-level = 1`. `frt build` uses the release level (3). Queries in a closure or generic function have no test either. If a compiler update changes what stays reachable at level 3 or in those shapes, the tests stay green. The results do not mention the other level.

**Evidence.** needs.rs:254-260 and build.rs:19 → profile `frt-package`, versus frt-cli/src/program.rs:19-24, which does not set `opt-level`

All places: crates/frt-cli/tests/needs.rs:255; crates/frt-cli/tests/build.rs:19

**Fix.** Build one small app through `frt build` at the real level, with a query used directly, in a closure, in a generic function, only in a library, and never.

**Test.** That app, with its needs and numbers by hand.

**At HEAD.** Still present (crates/frt-cli/tests/needs.rs:255, crates/frt-cli/tests/common/mod.rs:137)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-app-macros+frt-app-schema+frt-app+frt-cli-etc`: F-001 (`NewX::new` stores the wrong value for a column named `value`); F-002 (Read, SQL, then delete needs an update right nobody lists)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-app-macros+frt-app-schema+frt-app+frt-cli-etc`: F-003 (Replacing a row by delete and insert fails once installed); F-004 (`NotGiven` misses new rows that SQL creates or changes)
- `dom:testing`: F-005 (The profile that ships is never tested)

## 6. High-leverage tests to add

1. Differential: generate random commands from get, insert, update, add, delete, SQL and `expect_unchanged`. Run each with all rights and with the grant derived by `needs()`. Both must give the same result. This finds B, C and D.
2. Property: `schema!` over columns named like locals and methods of the generated code (`value`, `row`, `id`, `set`, `change`, `column`, `amount`, `clone`), all of one type. Check that each argument reaches its position. This finds A.
3. `used()` against the store: for random queries and statements, installing with exactly the derived columns succeeds. With any non-key column removed, it fails.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- For SQL without parameters, `LocalQuery`'s debug text has only the optimized plan (`query` is `None`). If an `EXISTS (SELECT owner …)` list is optimized away and the outer table also has `owner`, `used()` could miss the inner column. I did not trace the optimizer.
- Behaviour with `rust-lld`. The results do not say which linker was used.
- Nothing was built or run. A to D come from reading the code.
