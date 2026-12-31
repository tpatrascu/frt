# Audit of `d502054` · app implement phase C: schema!, live_query!, query!, local_view! and queries!

Commit of 2026-12-26, range `d502054^..d502054`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Medium, 7 Low

The macros check the SQL of an app while it is compiled, and wrong names, missing keys and wrong types are refused with a message at the SQL text.

The main weakness is that some messages point to the wrong place (F-001) and that some correct queries are refused or, in one case, a query whose key is not unique is accepted (F-002). That query ends later while the app runs. All findings are still present at HEAD.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The marked place in `query!` errors is often wrong | `crates/frt-app-schema/src/query.rs:103` |
| F-002 | Medium | `DISTINCT ON` with a number or an alias is judged wrongly | `crates/frt-app-schema/src/key.rs:91` |
| F-003 | Medium | "Newest row of each group" is refused with a misleading hint | `crates/frt-app-macros/src/query.rs:115` |
| F-004 | Low | A wrong `OFFSET` in `query!` is not checked | `crates/frt-app-schema/src/query.rs:106` |
| F-005 | Low | The mark goes to the first column with the same name | `crates/frt-app-schema/src/query.rs:267` |
| F-006 | Low | A column called `default` breaks the whole schema | `crates/frt-app-macros/src/schema.rs:252` |
| F-007 | Low | A table or column called `gen` breaks the whole schema | `crates/frt-app-macros/src/names.rs:89` |
| F-008 | Low | A `WITH` name is confused with another query of the app | `crates/frt-app-macros/src/query.rs:199` |
| F-009 | Low | Table names are made lowercase in a different way than in the macro | `crates/frt-app/src/query.rs:104` |
| F-010 | Low | The documentation of a public trait promises an error that never comes | `crates/frt-app/src/value.rs:51` |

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
| R-01 | Create `crates/frt-app-macros` (proc-macro crate depending on `frt-app-schema`, `fdb-query`, `syn`, `quote`, `proc-macro2`). | `sub:frt-app-macros+frt-app-schema`, `sub:frt-app+glue` | Met | — | crates/frt-app-macros/Cargo.toml:8-16 |
| R-02 | `schema!("schema.sql")`: - Reads `schema.sql` relative to `CARGO_MANIFEST_DIR` and emits `const _: &[u8] = include_bytes!(...);` so Cargo recompiles whenever `schema.sql` changes. - Emits typed key structs, table descriptors, and typed `Stage` accessors (`tx.tasks().get(id)`, `.insert(...)`, `.update(id, \|t\| ...)`, `.add(id, \|t\| | `sub:frt-app-macros+frt-app-schema`, `sub:frt-app+glue` | Partial | F-006, F-007 | crates/frt-app-macros/src/source.rs:41, crates/frt-app-macros/src/schema.rs:25-75; some legal column names do not compile |
| R-03 | (step 3) **`live_query!`:** - Translates named parameters, runs `LocalQuery::new` against `schema.sql` tables. - If SQL contains top-level `ORDER BY` without `LIMIT`, emits a tailored compile error: `"ORDER BY without LIMIT is not allowed in live_query!; use `order: <column>` instead"`. - Requires `key: (...)`; verifies every `key:`, `or | `sub:frt-app-macros+frt-app-schema`, `sub:frt-app+glue` | Partial | F-002, F-003, F-008 | crates/frt-app-macros/src/query.rs:106-167, 372-483, crates/frt-app-schema/src/key.rs:36; the exemption of totals and `LIMIT` from `window:` deviates from the plan but is documented |
| R-04 | (step 3) **`query!`:** validates one-off `SELECT`s (allowing `ORDER BY` without `LIMIT` by appending a synthetic `LIMIT 1` during `LocalQuery::new` type-checking) and generates params + `Row<'a>`. | `sub:frt-app-macros+frt-app-schema`, `sub:frt-app+glue` | Partial | F-001, F-004 | crates/frt-app-schema/src/query.rs:103-117 |
| R-05 | (step 3) **`local_view!`:** - Inside `queries! { ... }`, automatically receives the output `LocalTable`s of all preceding `live_query` and `local_view` declarations in addition to `schema.sql` tables, checking `FROM OpenTasks` and views-over-views at compile time via `LocalQuery::new`. - Standalone `local_view!` checks against `schema.sq | `sub:frt-app-macros+frt-app-schema`, `sub:frt-app+glue` | Met | — | crates/frt-app-macros/src/query.rs:178-237, 251-291, 386-406 |
| R-06 | Error quality ([spec section 9.1]): point every compile error directly at the offending SQL literal or identifier span, naming both the cause and how to fix it. | `sub:frt-app-macros+frt-app-schema`, `sub:frt-app+glue` | Partial | F-001, F-002, F-005 | Spans are right, but the line, column and `^` inside the SQL are often wrong |
| R-07 | Exit check: Example queries from [frt_app.md] (`OpenTasks`, `AllEvents` with `window:`, `Found` local view over `OpenTasks`) compile cleanly and generate working `Row<'a>` types. `tests/compile_fail.rs` verifies compile errors (with helpful messages) for: wrong table name, wrong column name, wrong parameter type, `ORDER BY` without `LIMIT`, missing `key:`, a `key:` that is not unique (one table without `space`, and a total without one of its grouping columns), missing `window:` on a `large` table, parameter alone in `ORDER BY` in `live_query!`, and schema drift in standalone `local_view!`. A key with a fixed column, one from a `UNIQUE`, and one of a join compile. | `sub:frt-app-macros+frt-app-schema`, `sub:frt-app+glue` | Met | — | compile_fail.rs is in the other slice. I read it: every case checks message and place, so none passes for another reason |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show d502054^:plans/app_a1_plan.md`) | `sub:frt-app-macros+frt-app-schema`, `sub:frt-app+glue` | Partial | F-001, F-002 | results:95 "The message shows the line and marks the place" is false for `query!` (A). results:71 "accepted exactly if it is unique" is false for `DISTINCT ON` (B). The counts 33/35/24 are correct |

## 4. Canonical findings

### F-001 · Medium · The marked place in `query!` errors is often wrong

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app-macros+frt-app-schema` / R-04, R-06, R-08
- **Location:** `crates/frt-app-schema/src/query.rs:103`

**Issue.** Every name error of a `query!` is reported at a position in the reprinted SQL, but shown on the developer's text. `"SELECT title,\n donee FROM tasks WHERE space = $space"` gives "line 1, column 15", with `^` past the end of `SELECT title,`. On a single line, `$space`→`$1` alone shifts the mark by 4 columns.

**Evidence.** crates/frt-app-macros/src/query.rs:114 `with_limit` (also when a LIMIT exists) → `printed` puts all on one line → `rewritten` clears `replaced` (crates/frt-app-schema/src/params.rs:152-162) → `explain` searches the token in the new text (crates/frt-app-schema/src/query.rs:271-284) → `original` changes nothing → crates/frt-app-macros/src/source.rs:64-86 cuts the excerpt from the developer's SQL.

All places: crates/frt-app-schema/src/query.rs:103-117

**Fix.** Look up the token in the original `Translated`, or append `LIMIT 1` to the text without reprinting.

**Test.** A two-line `query!` with a wrong column on line 2; assert line, column and caret. `wrong_column_in_query` (compile_fail.rs:46) checks only the text.

**At HEAD.** Still present (crates/frt-app-schema/src/query.rs:251)

### F-002 · Medium · `DISTINCT ON` with a number or an alias is judged wrongly

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app-macros+frt-app-schema` / R-03, R-06
- **Location:** `crates/frt-app-schema/src/key.rs:91`

**Issue.** `DISTINCT ON` items are read as table columns. fdb takes a number as a position first, then an output alias (fdb binder/query.rs:2084-2088).
1. Wrong refusal: `SELECT DISTINCT ON (t) upper(title) AS t, id FROM tasks` with `key: t` is unique, but is refused with "Missing: `t`. … add `t` to SELECT and to `key:`", which is already done.
2. Wrong acceptance: `SELECT DISTINCT ON (1) list, title FROM tasks` with `key: title` is `Proven`. There is one row per list, so titles can repeat, and the live query ends at runtime.

**Evidence.** (1) `scope.column(t)` is None → `determines` breaks → `refuse` (key.rs:128-129). (2) A literal contains no name → `determines` is true → nothing is missing → Proven.

All places: crates/frt-app-schema/src/key.rs:91-98, 277-293

**Fix.** Map numbers and aliases to `outputs[no]` before `missing`.

**Test.** Add both queries to key_tests.rs with `can_repeat`.

**At HEAD.** Still present (crates/frt-app-schema/src/key.rs:91)

### F-003 · Medium · "Newest row of each group" is refused with a misleading hint

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-app-macros+frt-app-schema` / R-03
- **Location:** `crates/frt-app-macros/src/query.rs:115`

**Issue.** `SELECT DISTINCT ON (list) list, title, due FROM tasks ORDER BY list, due DESC` (latest per group) is refused in `live_query!` and `local_view!` with "use `order:` instead". fdb views support it, because this ORDER BY picks the surviving row (fdb-query local.rs:16, local/tests.rs:71). Following the hint compiles, but silently returns another row per list: without ORDER BY, fdb picks by the selected columns.

**Evidence.** `is_only_sorted` checks only `order_by` and `limit` → `only_sorted` error.

All places: crates/frt-app-macros/src/query.rs:115-118, crates/frt-app-schema/src/query.rs:95-99

**Fix.** Exempt `Distinct::On` in `is_only_sorted`.

**Test.** This query compiles, and its `LocalView` returns the latest row.

**At HEAD.** Still present (crates/frt-app-macros/src/query.rs:129, crates/frt-app-schema/src/query.rs:243)

### F-004 · Low · A wrong `OFFSET` in `query!` is not checked

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-macros+frt-app-schema` / R-04
- **Location:** `crates/frt-app-schema/src/query.rs:106`

**Issue.** Without a LIMIT, the whole limit clause is replaced, including `OFFSET`. `query! { Page(skip: String) → R = "SELECT id FROM tasks ORDER BY id OFFSET $skip" }` compiles, although nothing checked the OFFSET. fdb would refuse the type (`bind_row_count`, binder/query.rs:1599).

**Evidence.** `limit_of` is None → `offset: None` → bind sees only `LIMIT 1`.

All places: crates/frt-app-schema/src/query.rs:106-112

**Fix.** Keep `offset`.

**Test.** This query must not compile.

**At HEAD.** Still present (crates/frt-app-schema/src/query.rs:251-262)

### F-005 · Low · The mark goes to the first column with the same name

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-macros+frt-app-schema` / R-06
- **Location:** `crates/frt-app-schema/src/query.rs:267`

**Issue.** The mark goes to the first token with the same last name. In `SELECT t.title, l.title FROM tasks t JOIN lists l …`, the error is "unknown column 'l.title'" (fdb scope.rs:1183), but `^` points to the correct `t.title`.

**Evidence.** All places: crates/frt-app-schema/src/query.rs:267-284

**Fix.** Match `qualifier . name` when the error has a qualifier.

**Test.** This query, asserting the column.

**At HEAD.** Still present (crates/frt-app-schema/src/query.rs:431)

### F-006 · Low · A column called `default` breaks the whole schema

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-macros+frt-app-schema` / R-02
- **Location:** `crates/frt-app-macros/src/schema.rs:252`

**Issue.** A non-key column `"default"` creates an inherent `TaskChange::default(&mut self, …)`, which hides the derived `Default::default`. The generated `#change::default()` then fails with E0061 at `schema!`, so the whole schema does not compile and the message does not name the column.

**Evidence.** All places: crates/frt-app-macros/src/schema.rs:252-278, 349

**Fix.** Write `<#change as ::core::default::Default>::default()`.

**Test.** Compile a schema with this column.

**At HEAD.** Still present (crates/frt-app-macros/src/schema.rs:503)

### F-007 · Low · A table or column called `gen` breaks the whole schema

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-macros+frt-app-schema` / R-02
- **Location:** `crates/frt-app-macros/src/names.rs:89`

**Issue.** Syn 2.0.119 does not list `gen` as a keyword, but it is reserved in edition 2024, which the workspace uses. A table or column `gen` is emitted without `r#`, so `schema!` fails with a syntax error in generated code.

**Evidence.** All places: crates/frt-app-macros/src/names.rs:89-91

**Fix.** Treat `gen` as a keyword.

**Test.** `ident("gen")` == `r#gen`.

**At HEAD.** Still present (crates/frt-app-macros/src/names.rs:90)

### F-008 · Low · A `WITH` name is confused with another query of the app

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-macros+frt-app-schema` / R-03
- **Location:** `crates/frt-app-macros/src/query.rs:199`

**Issue.** `reads` also returns CTE names. After a query `Open` in the same `queries!`, `live_query! { … = "WITH open AS (SELECT … FROM tasks) SELECT … FROM open" }` is refused with "'open' is another query".

**Evidence.** `pre_visit_relation` (crates/frt-app-schema/src/query.rs:74) ignores WITH → 'open' matches `self.results` and is not in the schema → error.

All places: crates/frt-app-macros/src/query.rs:199-208

**Fix.** Leave out CTE names in `reads`.

**Test.** This block compiles.

**At HEAD.** Still present (crates/frt-app-macros/src/query.rs:214)

### F-009 · Low · Table names are made lowercase in a different way than in the macro

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app+glue` / R-05
- **Location:** `crates/frt-app/src/query.rs:104`

**Issue.** `QueryInfo::table()` folds the name with Unicode `to_lowercase()`. The macro (crates/frt-app-macros/src/query.rs:72) and fdb (40fd52c `sql/types.rs:179`) use `to_ascii_lowercase()`. For `ÖffneTasks`, the view's source is "Öffnetasks", but `INFO.table()` is named "öffnetasks", so a runtime that joins the two by name does not find the table.

**Evidence.** query.rs:102-105 → `LocalTable::new("öffnetasks")`, against `sources[].name` from `table_name()`.

**Fix.** `to_ascii_lowercase()`.

**Test.** A view over a query with a non-ASCII name, where `INFO.table().name()` equals `sources[0].name`.

**At HEAD.** Still present (crates/frt-app/src/query.rs:126; views.rs:482 uses the ASCII form). I found no caller in the tree that fails today.

### F-010 · Low · The documentation of a public trait promises an error that never comes

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app+glue` / —
- **Location:** `crates/frt-app/src/value.rs:51`

**Issue.** The public trait says `from_array` "fails" on `NULL` where the type cannot hold it. In fact `u64::from_array` returns the raw slot (normally 0) and `&str` returns "", both silently. Only the check in `LiveTable` hides this. Direct users of `Query::item` get invented values.

**Evidence.** value.rs:68 `as_primitive().value(row)` never looks at the null bitmap.

All places: crates/frt-app/src/value.rs:51, 67-69, 96-98, 134-136

**Fix.** Assert `is_valid(row)`, or correct the comment.

**Test.** A non-`Option` read of a null slot must panic.

**At HEAD.** Still present (value.rs:51). The in-tree `query!` reader (rows.rs) now checks batches first.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-app-macros+frt-app-schema`: F-001 (The marked place in `query!` errors is often wrong); F-002 (`DISTINCT ON` with a number or an alias is judged wrongly); F-003 ("Newest row of each group" is refused with a misleading hint); F-004 (A wrong `OFFSET` in `query!` is not checked); F-005 (The mark goes to the first column with the same name); F-006 (A column called `default` breaks the whole schema); F-007 (A table or column called `gen` breaks the whole schema); F-008 (A `WITH` name is confused with another query of the app)
- `sub:frt-app+glue`: F-009 (Table names are made lowercase in a different way than in the macro); F-010 (The documentation of a public trait promises an error that never comes)

## 6. High-leverage tests to add

1. Position property: put a wrong name at a random place in multi-line SQL with named parameters, for all three macros. The reported line and column must be that token.
2. Extend the `can_repeat` differential test with generated `DISTINCT ON`: numbers, aliases, aliases that hide a column, and ORDER BY.
3. Compile `schema!` with every Rust 2024 keyword and with `default`, `clone`, `new`, `set` as column names.
1. A compile-fail case where a `&str` from a row is held across `apply_bundle` (the main zero-copy promise is not tested).
2. Null slots read through non-`Option` types.
3. Non-ASCII and raw-identifier query names through `queries!` and `INFO.table()`.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - `FETCH FIRST n ROWS ONLY`: I found no use of it in the fdb binder except `is_plain_select`, so fdb may ignore it silently. The macros accept it, also in `live_query!`.
- `SELECT DISTINCT space, row_number() OVER () AS n` with `key: space`: `determines` finds no names and would call it Proven. Not checked whether an fdb view accepts this window.
- The numbers of planted mistakes in the results document cannot be checked from the repository.
- Nothing was compiled or run.
- Macro code generation was read only as far as it touches these files.
