# Audit of `d502054` · app implement phase C: schema!, live_query!, query!, local_view! and queries!

Commit of 2026-12-26, range `d502054^..d502054`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Medium, 9 Low

The commit adds the macros `schema!`, `live_query!`, `query!`, `local_view!` and `queries!`, which check the SQL of an app while it is compiled. They do what the plan asks, the check of keys covers joins, constants and `UNIQUE` columns, and every mistake that the exit check names has a program that must not compile.

The weakest part is the quality of errors: in `query!`, the shown line and mark are often wrong (F-001). The check of keys reads `DISTINCT ON` differently than fdb, so it accepts some wrong keys and refuses some right ones (F-002). The usual query for the newest row of each group is refused with a hint that leads to other rows (F-003). The other findings are small. All of them are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Errors of `query!` show the wrong line and mark the wrong place | `crates/frt-app-schema/src/query.rs:103` |
| F-002 | Medium | Keys of `DISTINCT` queries with numbers, aliases or `row_number()` are judged wrongly | `crates/frt-app-schema/src/key.rs:92` |
| F-003 | Medium | The newest row of each group is refused with a misleading hint | `crates/frt-app-macros/src/query.rs:116` |
| F-004 | Low | `query!` removes `OFFSET` and `FETCH` before the check | `crates/frt-app-schema/src/query.rs:107` |
| F-005 | Low | A right key is refused if an expression is written in two ways | `crates/frt-app-schema/src/key.rs:291` |
| F-006 | Low | The mark points to the first column with the same name | `crates/frt-app-schema/src/query.rs:283` |
| F-007 | Low | A column named `default` stops the whole schema from compiling | `crates/frt-app-macros/src/schema.rs:349` |
| F-008 | Low | A table or column named `gen` stops the whole schema from compiling | `crates/frt-app-macros/src/names.rs:89` |
| F-009 | Low | A `WITH` name is taken for another query of the app | `crates/frt-app-macros/src/query.rs:199` |
| F-010 | Low | A standalone view over a `query!` compiles without a check of its key | `crates/frt-app/src/check.rs:21` |
| F-011 | Low | `QueryInfo::table()` changes letters that the macro leaves alone | `crates/frt-app/src/query.rs:104` |
| F-012 | Low | `from_array` returns an invented value for `NULL` instead of failing | `crates/frt-app/src/value.rs:51` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app-macros+frt-app-schema` | `crates/frt-app-macros/Cargo.toml` (16)<br>`crates/frt-app-macros/src/input.rs` (245)<br>`crates/frt-app-macros/src/lib.rs` (57)<br>`crates/frt-app-macros/src/names.rs` (135)<br>`crates/frt-app-macros/src/query.rs` (766)<br>`crates/frt-app-macros/src/schema.rs` (396)<br>`crates/frt-app-macros/src/source.rs` (87)<br>`crates/frt-app-macros/src/tests.rs` (222)<br>`crates/frt-app-macros/src/types.rs` (189)<br>`crates/frt-app-schema/src/key.rs` (298)<br>`crates/frt-app-schema/src/key_tests.rs` (407)<br>`crates/frt-app-schema/src/lib.rs` (8)<br>`crates/frt-app-schema/src/params.rs` (16)<br>`crates/frt-app-schema/src/query.rs` (312)<br>`crates/frt-app-schema/src/query_tests.rs` (188)<br>`crates/frt-app-schema/src/scope.rs` (146)<br>`crates/frt-app-schema/src/split.rs` (6) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:frt-app+glue` | `crates/frt-app/Cargo.toml` (1)<br>`crates/frt-app/src/check.rs` (67)<br>`crates/frt-app/src/lib.rs` (25)<br>`crates/frt-app/src/macros.rs` (161)<br>`crates/frt-app/src/query.rs` (123)<br>`crates/frt-app/src/staging.rs` (95)<br>`crates/frt-app/src/value.rs` (283)<br>`crates/frt-app/tests/compile_fail.rs` (489)<br>`crates/frt-app/tests/queries.rs` (560)<br>`crates/frt-app/tests/schema.sql` (40)<br>`Cargo.toml` (3) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:deps` (low risk) | `Cargo.lock` (12) | claims and pins |
| `sub:docs` (low risk) | `plans/app_a1_results.md` (38)<br>`specs/frt_app.md` (23)<br>`specs/frt_design_v1.md` (4) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/app_a1_plan.md, section "7. C — Proc-macros (`schema!`, `queries!`, `live_query!`, `query!`, `local_view!`)", as of d502054^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Create `crates/frt-app-macros` (proc-macro crate depending on `frt-app-schema`, `fdb-query`, `syn`, `quote`, `proc-macro2`). | `sub:frt-app-macros+frt-app-schema`, `sub:frt-app+glue` | Met | — | crates/frt-app-macros/Cargo.toml:8-16. `Cargo.toml` adds the member, `crates/frt-app-macros/Cargo.toml:8-16` has only the named dependencies. |
| R-02 | `schema!("schema.sql")`: - Reads `schema.sql` relative to `CARGO_MANIFEST_DIR` and emits `const _: &[u8] = include_bytes!(...);` so Cargo recompiles whenever `schema.sql` changes. - Emits typed key structs, table descriptors, and typed `Stage` accessors (`tx.tasks().get(id)`, `.insert(...)`, `.update(id, \|t\| ...)`, `.add(id, \|t\| | `sub:frt-app-macros+frt-app-schema`, `sub:frt-app+glue` | Partial | F-007, F-008 | crates/frt-app-macros/src/source.rs:41 emits `include_bytes!`, crates/frt-app-macros/src/schema.rs:25-113 the key structs, descriptors and accessors. Two legal names do not compile. `crates/frt-app/src/staging.rs:27-56`, `crates/frt-app/tests/queries.rs:511-560`. `crates/frt-app-macros/src/source.rs:40-44` tracks the file with `include_bytes!`. |
| R-03 | (step 3) **`live_query!`:** - Translates named parameters, runs `LocalQuery::new` against `schema.sql` tables. - If SQL contains top-level `ORDER BY` without `LIMIT`, emits a tailored compile error: `"ORDER BY without LIMIT is not allowed in live_query!; use `order: <column>` instead"`. - Requires `key: (...)`; verifies every `key:`, `or | `sub:frt-app-macros+frt-app-schema`, `sub:frt-app+glue` | Partial | F-002, F-003, F-005, F-009 | crates/frt-app-macros/src/query.rs:106-167 and 372-484, crates/frt-app-schema/src/key.rs:36-142. The exception from `window:` for totals and `LIMIT` is documented |
| R-04 | (step 3) **`query!`:** validates one-off `SELECT`s (allowing `ORDER BY` without `LIMIT` by appending a synthetic `LIMIT 1` during `LocalQuery::new` type-checking) and generates params + `Row<'a>`. | `sub:frt-app-macros+frt-app-schema`, `sub:frt-app+glue` | Partial | F-001, F-004 | crates/frt-app-schema/src/query.rs:103-117 adds `LIMIT 1`, crates/frt-app-macros/src/query.rs:147-155 generates parameters and row. Positions are wrong, and `OFFSET` and `FETCH` are not checked |
| R-05 | (step 3) **`local_view!`:** - Inside `queries! { ... }`, automatically receives the output `LocalTable`s of all preceding `live_query` and `local_view` declarations in addition to `schema.sql` tables, checking `FROM OpenTasks` and views-over-views at compile time via `LocalQuery::new`. - Standalone `local_view!` checks against `schema.sq | `sub:frt-app-macros+frt-app-schema`, `sub:frt-app+glue` | Partial | F-010, F-011 | crates/frt-app-macros/src/query.rs:178-237 (sources in a block and with `from`), 251-291 (comparison with the named query), 386-406 (key of a view alone). `crates/frt-app/tests/compile_fail.rs:204-254`, `crates/frt-app/tests/queries.rs:382-434` cover views in and outside of `queries!`, except for the kind of the source. |
| R-06 | Error quality ([spec section 9.1]): point every compile error directly at the offending SQL literal or identifier span, naming both the cause and how to fix it. | `sub:frt-app-macros+frt-app-schema`, `sub:frt-app+glue` | Partial | F-001, F-002, F-003, F-006 | The errors point to the SQL text or the identifier and name a cause. The line, column and mark inside the SQL are wrong in several cases. Every case checks the place of the literal and the text. `wrong_column_in_query` (`crates/frt-app/tests/compile_fail.rs:45-50`) does not check the position inside the SQL, and that position is wrong. |
| R-07 | Exit check: Example queries from [frt_app.md] (`OpenTasks`, `AllEvents` with `window:`, `Found` local view over `OpenTasks`) compile cleanly and generate working `Row<'a>` types. `tests/compile_fail.rs` verifies compile errors (with helpful messages) for: wrong table name, wrong column name, wrong parameter type, `ORDER BY` without `LIMIT`, missing `key:`, a `key:` that is not unique (one table without `space`, and a total without one of its grouping columns), missing `window:` on a `large` table, parameter alone in `ORDER BY` in `live_query!`, and schema drift in standalone `local_view!`. A key with a fixed column, one from a `UNIQUE`, and one of a join compile. | `sub:frt-app-macros+frt-app-schema`, `sub:frt-app+glue` | Met | — | 33 cases at `crates/frt-app/tests/compile_fail.rs:21-327`, the correct program at 330-360 |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show d502054^:plans/app_a1_plan.md`) | `sub:frt-app-macros+frt-app-schema`, `sub:frt-app+glue` | Partial | F-001, F-002 | The counts of 33 programs, 35 proven and 24 refused keys are correct. Two statements are not |

## 4. Canonical findings

### F-001 · Medium · Errors of `query!` show the wrong line and mark the wrong place

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app-macros+frt-app-schema` / R-04, R-06
- **Location:** `crates/frt-app-schema/src/query.rs:103`

**Issue.** `query!` checks a changed copy of the query. `with_limit` prints the parsed query again, which puts everything into one line and replaces each named parameter by its number. The position of an error belongs to this copy, but the message shows the text of the developer. For `"SELECT id,\n  titel FROM tasks"`, the macro reports line 1, column 12, and puts the mark behind `SELECT id,`. The mistake is in line 2. In `"SELECT id FROM tasks WHERE space = $space AND poss = 1"`, the mark is 4 columns too far left, because `$space` became `$1`. This also happens if the query already has a `LIMIT`.

**Evidence.** crates/frt-app-macros/src/query.rs:114 calls `with_limit`, and line 122 binds the result. crates/frt-app-schema/src/query.rs:114 prints the whole query in every case. `rewritten` (crates/frt-app-schema/src/params.rs:152-162) sets `replaced` to an empty list. `explain` (crates/frt-app-schema/src/query.rs:271-285) finds the word in the printed text, and `original` (crates/frt-app-schema/src/params.rs:165) cannot map it back. `excerpt` (crates/frt-app-macros/src/source.rs:69-87) then marks this position in the text of the developer. The tests miss it: the case `wrong_column_in_query` (crates/frt-app/tests/compile_fail.rs:46-50) expects no position, and `an_error_shows_its_line` (crates/frt-app-macros/src/tests.rs:135) uses only `live_query!`.

**Fix.** Look for the word in the original `Translated`, not in the printed one. Or append `LIMIT 1` to the original text without printing the rest again.

**Test.** A `query!` with two lines, a named parameter in the first and a wrong column in the second. Expect the exact line, column and mark.

**At HEAD.** Still present (crates/frt-app-schema/src/query.rs:251, used in crates/frt-app-macros/src/query.rs:127 and 135).

**Checked.** The results document promises the opposite: `plans/app_a1_results.md:95` says that the message shows the line and marks the place.

### F-002 · Medium · Keys of `DISTINCT` queries with numbers, aliases or `row_number()` are judged wrongly

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app-macros+frt-app-schema` / R-03, R-06
- **Location:** `crates/frt-app-schema/src/key.rs:92`

**Issue.** The check reads each expression of `DISTINCT ON` as an expression over table columns. fdb first reads a number as the position of an output column, and then a name as an alias. First case: `SELECT DISTINCT ON (1) list, title FROM tasks` with `key: title` is accepted as proven. fdb keeps one row for each list, so two lists can have a row with the same title. The live query compiles and ends while the app runs. Second case: `SELECT DISTINCT space, row_number() OVER (PARTITION BY space) AS n FROM tasks` with `key: space` is also accepted, although each space has many rows. Third case: `SELECT DISTINCT ON (t) upper(title) AS t, id FROM tasks` with `key: t` is right but refused. The message says to add `t` to SELECT and to `key:`, which the developer has already done.

**Evidence.** crates/frt-app-schema/src/key.rs:91-99 passes the expressions to `determines`. `determines` (lines 277-293) says yes if it finds no unknown column name. That holds for the number 1 and for a window function over known columns. For an alias, `scope.column` finds nothing, so it says no, and `refuse` (lines 157-167) does not find the output either. fdb `40fd52c`, crates/fdb-query/src/sql/binder/query.rs:2084-2088, resolves a position first, then an alias. fdb views support `DISTINCT ON` and `row_number()` (docs/SQL.md:1225-1226). crates/frt-app-schema/src/key_tests.rs:229-235 has only plain columns.

**Fix.** Replace numbers and aliases in `DISTINCT ON` by the output that they mean before checking. Treat an expression with `OVER` as determined only if it is itself in the key.

**Test.** Add the three queries to the tables in key_tests.rs, where the keys are compared with random rows.

**At HEAD.** Still present (crates/frt-app-schema/src/key.rs:92 and 277-293).

**Checked.** The results document says that a key is accepted exactly if it is unique (`plans/app_a1_results.md:71`), and its "Open" section does not name this case.

### F-003 · Medium · The newest row of each group is refused with a misleading hint

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app-macros+frt-app-schema` / R-03, R-06
- **Location:** `crates/frt-app-macros/src/query.rs:116`

**Issue.** `SELECT DISTINCT ON (list) list, title, due FROM tasks ORDER BY list, due DESC` returns the newest task of each list. fdb views support it, because this `ORDER BY` decides which row stays. `live_query!` and `local_view!` refuse it and say to use `order:` instead. A developer who follows the hint removes `ORDER BY`. The query then compiles, but `order:` sorts only the finished rows, so each list shows some other task without any message.

**Evidence.** `is_only_sorted` (crates/frt-app-schema/src/query.rs:95-99) asks only for `order_by` and a missing `LIMIT`. crates/frt-app-macros/src/query.rs:116-118 then returns the error of `only_sorted` (lines 298-306). fdb `40fd52c`, crates/fdb-query/src/local.rs:16-17, allows `ORDER BY` together with `LIMIT` or `DISTINCT ON`, and crates/fdb-query/src/local/tests.rs:71 tests such a view. The plan asks for an error for `ORDER BY` without `LIMIT`, but its reason, that a view cannot contain it, does not hold here.

**Fix.** Let `is_only_sorted` return `false` for a query with `DISTINCT ON`. fdb then checks the rest.

**Test.** This query must compile in both macros, and a `LocalView` of it must return the newest row of each list.

**At HEAD.** Still present (crates/frt-app-schema/src/query.rs:243, crates/frt-app-macros/src/query.rs:129).

### F-004 · Low · `query!` removes `OFFSET` and `FETCH` before the check

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-macros+frt-app-schema` / R-04
- **Location:** `crates/frt-app-schema/src/query.rs:107`

**Issue.** Without a `LIMIT`, `with_limit` drops `FETCH` and replaces the whole limit clause, including `OFFSET`. So nobody checks them. `SELECT id FROM tasks ORDER BY id OFFSET $skip` with `skip: String` compiles and fails only while the app runs. `SELECT id FROM tasks ORDER BY pos FETCH FIRST 5 ROWS ONLY` compiles too, but fdb ignores `FETCH` in a query, so the app gets all rows instead of 5. The test even counts this query as right.

**Evidence.** crates/frt-app-schema/src/query.rs:106-113. fdb `40fd52c` checks the type of `OFFSET` in `bind_row_count` (crates/fdb-query/src/sql/binder/query.rs:1599), and its binder reads `fetch` only to recognize a plain select (line 3092). crates/frt-app-schema/src/query_tests.rs:109 expects that the query with `FETCH` can be checked.

**Fix.** Keep `OFFSET` when adding the limit. Refuse `FETCH` with the advice to use `LIMIT`.

**Test.** Both queries must not compile.

**At HEAD.** Still present (crates/frt-app-schema/src/query.rs:254-261).

### F-005 · Low · A right key is refused if an expression is written in two ways

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-macros+frt-app-schema` / R-03
- **Location:** `crates/frt-app-schema/src/key.rs:291`

**Issue.** The check compares expressions as text trees. `SELECT UPPER(title) AS t, count(*) AS n FROM tasks GROUP BY upper(title)` with `key: t` is right, and fdb accepts the query. The macro refuses the key, because `UPPER` and `upper` differ. The same happens with `upper(t.title)` and `upper(title)`. The message says to add `upper(title)` to SELECT and to `key:`, which does not help.

**Evidence.** crates/frt-app-schema/src/key.rs:291 and 153 compare `Expr` values with `contains` and `==`. Only a plain column goes through `scope.column`.

**Fix.** Bring both expressions into one form before comparing them: names of functions in lowercase, and columns replaced by their position in the table.

**Test.** Add both queries to the accepted keys in key_tests.rs.

**At HEAD.** Still present (crates/frt-app-schema/src/key.rs:291).

### F-006 · Low · The mark points to the first column with the same name

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-macros+frt-app-schema` / R-06
- **Location:** `crates/frt-app-schema/src/query.rs:283`

**Issue.** `explain` drops the table in front of a wrong column and marks the first word with this name. In `SELECT t.title, l.title FROM tasks t JOIN lists l ON l.id = t.list`, `lists` has no `title`. The message names `l.title`, but the mark is below the right `t.title`.

**Evidence.** crates/frt-app-schema/src/query.rs:266-285 keeps only the part behind the last dot and takes the first matching token. fdb `40fd52c`, crates/fdb-query/src/sql/binder/scope.rs:1183, names the table in its error.

**Fix.** If the error names a table, look for this table, a dot and the column.

**Test.** This query in `live_query!`, with the expected column of the mark.

**At HEAD.** Still present (crates/frt-app-schema/src/query.rs:431).

### F-007 · Low · A column named `default` stops the whole schema from compiling

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-macros+frt-app-schema` / R-02
- **Location:** `crates/frt-app-macros/src/schema.rs:349`

**Issue.** Each column outside of the key becomes a function of the type for changes. A column `"default"` becomes `TaskChange::default(&mut self, value)`. This function hides the `default()` of the derived trait, which the generated `update` calls without arguments. The compiler reports missing arguments at `schema!` and does not name the column.

**Evidence.** crates/frt-app-macros/src/schema.rs:254-263 creates the function, and line 349 calls `#change::default()`.

**Fix.** Write `<#change as ::core::default::Default>::default()`.

**Test.** Compile a schema with a column named `"default"`.

**At HEAD.** Still present (crates/frt-app-macros/src/schema.rs:503).

### F-008 · Low · A table or column named `gen` stops the whole schema from compiling

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-macros+frt-app-schema` / R-02
- **Location:** `crates/frt-app-macros/src/names.rs:89`

**Issue.** `gen` is a reserved word in edition 2024, which the workspace uses. `ident` asks `syn` whether a name is a keyword, and `syn` 2.0.119 does not know this one. So a column `gen` is written without `r#`, and the compiler refuses the generated code of `schema!`.

**Evidence.** crates/frt-app-macros/src/names.rs:89-91 returns the plain identifier if `syn` can parse it. The list in src/ident.rs:69-71 of `syn` 2.0.119 has no `gen`. Cargo.toml:20 sets edition 2024.

**Fix.** Treat `gen` like the other keywords and return `r#gen`.

**Test.** `ident("gen")` must give `r#gen` in `only_possible_names_are_used`.

**At HEAD.** Still present (crates/frt-app-macros/src/names.rs:94).

### F-009 · Low · A `WITH` name is taken for another query of the app

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-macros+frt-app-schema` / R-03
- **Location:** `crates/frt-app-macros/src/query.rs:199`

**Issue.** In a `queries!` block with a query `Open`, a later `live_query!` cannot use `WITH open AS (SELECT id FROM tasks) SELECT id FROM open`. The macro says that `open` is another query and that only `local_view!` can read it. But `open` is defined in the query itself, and the query is right.

**Evidence.** `reads` (crates/frt-app-schema/src/query.rs:69-90) collects all relation names and ignores those from `WITH`. crates/frt-app-macros/src/query.rs:199-207 compares them with the earlier queries.

**Fix.** Leave out the names that `WITH` defines in `reads`.

**Test.** This block must compile.

**At HEAD.** Still present (crates/frt-app-macros/src/query.rs:214).

### F-010 · Low · A standalone view over a `query!` compiles without a check of its key

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app+glue` / R-05
- **Location:** `crates/frt-app/src/check.rs:21`

**Issue.** A `local_view!` outside of `queries!` names its source with `from`. The compiler then checks the columns and the key of this source. A `query!` has no key, so `has_key_in` has nothing to compare and always returns true. `has_column` and `has_key_in` do not look at `QueryInfo::kind`.
1. `query! { Export() -> E = "SELECT title, votes FROM tasks" }` can return the same title twice.
2. `local_view! { Found() from Export(title: String, votes: i64) -> FoundRow { key: title } = "SELECT title FROM Export" }` compiles, although titles repeat.
Inside `queries!` the same view is refused. The view can never get rows, because nothing follows a `query!`. So the developer sees an empty view instead of an error.

**Evidence.** `crates/frt-app/src/query.rs:54-55` (the key is empty for a query that is not followed) → `crates/frt-app/src/check.rs:21-35` (the loop ends at once) → `crates/frt-app-macros/src/query.rs:397-405` (the only check of the key). In `queries!`, `Block::expand` returns at `crates/frt-app-macros/src/query.rs:154` for `Kind::Single`, before `self.results.push` at 165, so the name is unknown there.

**Fix.** Also assert that the kind of the source is not `Single`, with a message that names `live_query!`.

**Test.** A case in `compile_fail.rs` with the two declarations above. `cargo check` must report one error at `Export`.

**At HEAD.** Still present (crates/frt-app/src/check.rs:21, crates/frt-app-macros/src/query.rs:420). `check.rs` has not changed.

### F-011 · Low · `QueryInfo::table()` changes letters that the macro leaves alone

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app+glue` / R-05
- **Location:** `crates/frt-app/src/query.rs:104`

**Issue.** `QueryInfo::table()` uses `to_lowercase()`, which also changes letters outside of ASCII. The macro and fdb change only ASCII letters. For a query named `Übersicht`, `INFO.table()` has the name `übersicht`, but a view over it has the source `Übersicht`. Code that connects the two by name does not find the table.

**Evidence.** `crates/frt-app/src/query.rs:102-105` against `table_name` in `crates/frt-app-macros/src/query.rs:72` and `normalize_ident` in fdb 40fd52c `crates/fdb-query/src/sql/types.rs:174-180`.

**Fix.** Use `to_ascii_lowercase()`.

**Test.** A view over `Übersicht` in `queries!`, where `INFO.table().name()` of the query equals the name in `sources` of the view.

**At HEAD.** Still present (crates/frt-app/src/query.rs:126). `crates/frt-app/src/views.rs:482` uses the ASCII rule, so I know of no caller that fails today.

### F-012 · Low · `from_array` returns an invented value for `NULL` instead of failing

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app+glue` / -
- **Location:** `crates/frt-app/src/value.rs:51`

**Issue.** The comment of the public trait `FromColumn` says that `from_array` fails for `NULL` if the type cannot hold it. The implementations for numbers, `bool`, `Timestamp`, text and bytes never look whether the place is valid. They return what is stored there, usually 0 or an empty text. Only the check of each batch in `LiveTable` prevents this. Whoever reads a batch directly gets wrong values without a sign.

**Evidence.** `crates/frt-app/src/value.rs:67-69, 96-98, 115-117, 134-136` read `value(row)` without `is_valid`. Only `Option<T>` checks it (192-194).

**Fix.** Correct the comment, or add an assertion with `column.is_valid(row)`.

**Test.** Read a `NULL` as `u64` and as `&str`. Both must fail.

**At HEAD.** Still present (crates/frt-app/src/value.rs:51).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-app-schema`: F-001 (Errors of `query!` show the wrong line and mark the wrong place); F-002 (Keys of `DISTINCT` queries with numbers, aliases or `row_number()` are judged wrongly); F-004 (`query!` removes `OFFSET` and `FETCH` before the check); F-005 (A right key is refused if an expression is written in two ways); F-006 (The mark points to the first column with the same name)
- `sub:frt-app-macros`: F-003 (The newest row of each group is refused with a misleading hint); F-007 (A column named `default` stops the whole schema from compiling); F-008 (A table or column named `gen` stops the whole schema from compiling); F-009 (A `WITH` name is taken for another query of the app)
- `sub:frt-app`: F-010 (A standalone view over a `query!` compiles without a check of its key); F-011 (`QueryInfo::table()` changes letters that the macro leaves alone); F-012 (`from_array` returns an invented value for `NULL` instead of failing)

## 6. High-leverage tests to add

- Put a wrong name at a random place of a query with several lines and named parameters, for all three macros. The reported line and column must be those of this name.
- Generate queries with `DISTINCT ON` over numbers, aliases and aliases that hide a column, and compare the judgement about the key with random rows.
- Compile `schema!` with all keywords of Rust 2024 and with `default`, `clone`, `new` and `set` as names of columns.
- Put a wrong name at random places of an SQL text with several lines and named parameters, for all three macros. The reported line and column must be that name.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by 2 reviewers, each with a part of the files, at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The 38 planted mistakes of the results document leave no trace in the repository.
- I did not compile anything. That the program of F-010 compiles follows from the code of the macro.
