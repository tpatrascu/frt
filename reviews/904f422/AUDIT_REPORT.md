# Audit of `904f422` · app implement phase B: schema.sql parser, named parameters, split and DML checks

Commit of 2026-12-26, range `904f422^..904f422`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Medium, 4 Low

The parser for `schema.sql` refuses what it does not understand, and the split of live queries is compared with fdb on many cases.

The checks at compile time are meant to accept exactly what the store accepts. In three cases they accept more: parameters whose type the store does not know (F-001), tables that are not shared (F-002) and lengths written as `TEXT(100)` that are dropped (F-003). F-001 and F-003 are still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Checks accept statements that the store refuses when it opens the app | `crates/frt-app-schema/src/dml.rs:142` |
| F-002 | Medium | Statements on tables that are not shared pass the check | `crates/frt-app-schema/src/dml.rs:113` |
| F-003 | Medium | The length of `TEXT(100)` is dropped without a message | `crates/frt-app-schema/src/parse.rs:106` |
| F-004 | Low | A batch-only function hides wrong types in the same statement | `crates/frt-app-schema/src/dml.rs:145` |
| F-005 | Low | A total with a qualified name is not recognised | `crates/frt-app-schema/src/split.rs:327` |
| F-006 | Low | Tests for refused statements accept any parser error | `crates/frt-app-schema/src/dml_tests.rs:160` |
| F-007 | Low | Results name an fdb revision that the lock file does not use | `plans/app_a1_results.md:4` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app-schema+glue` | `crates/frt-app-schema/Cargo.toml` (15)<br>`crates/frt-app-schema/src/dml.rs` (391)<br>`crates/frt-app-schema/src/dml_tests.rs` (175)<br>`crates/frt-app-schema/src/error.rs` (106)<br>`crates/frt-app-schema/src/lib.rs` (25)<br>`crates/frt-app-schema/src/params.rs` (333)<br>`crates/frt-app-schema/src/params_tests.rs` (153)<br>`crates/frt-app-schema/src/parse.rs` (410)<br>`crates/frt-app-schema/src/parse_tests.rs` (329)<br>`crates/frt-app-schema/src/schema.rs` (142)<br>`crates/frt-app-schema/src/split.rs` (338)<br>`crates/frt-app-schema/src/split_tests.rs` (301)<br>`crates/frt-app-schema/src/sql.rs` (80)<br>`crates/frt-app-schema/src/test_schema.rs` (23)<br>`crates/frt-app-schema/tests/same_as_store.rs` (365)<br>`crates/frt-app-schema/tests/schema.sql` (31)<br>`Cargo.toml` (3) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10 |
| `sub:deps` (low risk) | `Cargo.lock` (10) | claims and pins |
| `sub:docs` (low risk) | `plans/app_a1_results.md` (29) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/app_a1_plan.md, section "6. B — `schema.sql` parser and query analyzer", as of 904f422^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Create `crates/frt-app-schema` (depends on `fdb-query` and `sqlparser` 0.64). | `sub:frt-app-schema+glue` | Met | — | Cargo.toml:4,31-34; crates/frt-app-schema/Cargo.toml:8-15 |
| R-02 | (step 2) Parses `schema.sql` with `sqlparser` (`PostgreSqlDialect`). | `sub:frt-app-schema+glue` | Met | — | src/parse.rs:21-50, src/sql.rs:318 |
| R-03 | (step 2) Extracts each table's columns, `fdb_query::types::DataType`, `nullable`, `PRIMARY KEY`, `UNIQUE`, `DEFAULT`, max text length (`VARCHAR(N)`), and `WITH (sync = 'ordered' \| 'merge:counter' \| 'merge:set' \| 'merge:field' \| 'merge:text' \| 'app' \| 'none', large = true \| false)`. | `sub:frt-app-schema+glue` | Partial | F-003 | src/parse.rs:87-114, 133-189, 309-352 |
| R-04 | (step 2) Refuses unsupported table constructs (missing primary key, shared table whose primary key does not start with `space`, unknown sync mode, duplicate table/column names) with errors pointing at the table/column name. | `sub:frt-app-schema+glue` | Met | — | src/parse.rs:42-45, 218-220, 249-257, 354-406 |
| R-05 | (step 2) Converts `AppSchema` into `Vec<fdb_query::local::LocalTable>` for `LocalQuery::new`. | `sub:frt-app-schema+glue` | Met | — | src/schema.rs:109-112, 133-141 |
| R-06 | Write `params.rs`: - Uses `sqlparser::tokenizer::Tokenizer` to find named parameters (`$name`, `$struct.field`) outside string literals and comments, replacing them deterministically with positional `$1`, `$2`, ... and verifying every declared parameter is valid and mapped to a `DataType`. | `sub:frt-app-schema+glue` | Met | — | src/params.rs:74-106, 207-254 |
| R-07 | Write `split.rs`: - Inspects `WHERE` predicates in a `live_query!` to record which parameterized conditions the store can take out (`col = $i`, `col IN (...)`, `col BETWEEN $i AND $j`, or grouping by `col` in a total, as in [store section 4.2]), refusing parameters in disallowed live-query positions (such as inside a `JOIN` cond | `sub:frt-app-schema+glue` | Partial | F-005, F-001 | src/split.rs:82-300 |
| R-08 | Write `dml.rs`: - Parses `INSERT`, `UPDATE` and `DELETE` strings from `tx.sql(...)` against `AppSchema` using the exact refusal rules of `frt-store/src/statement.rs` (`MERGE`, `TRUNCATE`, `ON CONFLICT`, `UPDATE ... FROM`, `DELETE ... USING`, `WITH`, `RETURNING`, changing a key column, multiple statements), and validates all refe | `sub:frt-app-schema+glue` | Partial | F-001, F-002, F-004 | src/dml.rs:44-272 |
| R-09 | Exit check: Valid `schema.sql` files parse into `LocalTable`s that bind in `LocalQuery::new`. Named parameters inside string literals (`'cost is $10'`) are untouched, while `$list.space` translates cleanly. Disallowed live-query parameter positions, missing `space` in shared primary keys, unknown columns in `tx.sql(...)` and every refused DML kind produce clear, specific errors. | `sub:frt-app-schema+glue` | Partial | F-001, F-002 | unknown columns, missing `space` and refused kinds give specific errors. "Same as the store" does not hold |
| R-10 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 904f422^:plans/app_a1_plan.md`) | `sub:frt-app-schema+glue` | Partial | F-001, F-002, F-004, F-007 | plans/app_a1_results.md |

## 4. Canonical findings

### F-001 · Medium · Checks accept statements that the store refuses when it opens the app

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:frt-app-schema+glue` / R-08
- **Location:** `crates/frt-app-schema/src/dml.rs:142`

**Issue.** The checks bind parameters with their declared types. The store prepares the same query with parameters that have no type, and fdb treats the two differently.
Scenario 1: `DELETE FROM events WHERE at < $now - INTERVAL '30 days'` or `UPDATE tasks SET due = $start + INTERVAL '1 day'`, with a TIMESTAMP parameter. `dml::check` accepts it, so the app compiles. `open_app` then fails with "ambiguous parameter in INTERVAL subtraction/addition; add an explicit CAST".
Scenario 2: for `SELECT id, $n AS n ...` with `$n` BIGINT, `Translated::bind` reports a BIGINT column. The store returns VARCHAR (fdb docs/SQL.md section 3.2 says so).

**Evidence.** dml.rs:144 `LocalQuery::new(.., types, ..)` → fdb binder/expr.rs:480-495 typed → TsAdd/TsSub ok (sql/expr.rs:1631-1639). Store: frt-store/src/app.rs:440 `fdb.prepare(&statement.query)` → binder/scope.rs:47 `parameters: None` → binder/expr.rs:630-650 and 710-727 error. Plain queries: app.rs:387.
This contradicts tests/same_as_store.rs:1-2 and the results document ("The only differences are three type errors").

All places: crates/frt-app-schema/src/dml.rs:142-150 (also params.rs:146)

**Fix.** Have the store write `CAST($n AS type)` or prepare with declared types. Alternatively, refuse at compile time what fails untyped.

**Test.** Add both statements to `STATEMENTS` in same_as_store.rs.

**At HEAD.** Still present (dml.rs:165-176; frt-store/src/app.rs:648; same errors in fdb 6b7bcbc). No INTERVAL case in the HEAD comparison test.

### F-002 · Medium · Statements on tables that are not shared pass the check

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:frt-app-schema+glue` / R-08
- **Location:** `crates/frt-app-schema/src/dml.rs:113`

**Issue.** `Checker::table` accepts tables with `sync = 'none'`, but the store only knows shared tables. `DELETE FROM "Windows"` compiles, and `open_app` answers "there is no shared table 'Windows'". A subquery that reads such a table has the same problem.

**Evidence.** dml.rs:116 `schema.table()` has no `is_shared` check → Ok. Store: statement.rs:290-296 refuses. The comparison test drops these tables (same_as_store.rs:64-70) and has no statement on one. dml_tests.rs:26 even asserts `Ok(Delete)`. The doc at dml.rs:28 says "the store will accept".

All places: crates/frt-app-schema/src/dml.rs:113-125

**Fix.** Refuse tables that are not shared, with a clear reason.

**Test.** `UPDATE "Windows" SET width = 1` in same_as_store.rs.

**At HEAD.** Fixed for packages (needs.rs:285, commit 1b85cdf). `dml::check` alone still accepts it.

### F-003 · Medium · The length of `TEXT(100)` is dropped without a message

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app-schema+glue` / R-03
- **Location:** `crates/frt-app-schema/src/parse.rs:106`

**Issue.** The length of `TEXT(100)` and `VARBYTES(32)` is dropped silently. sqlparser reads both as `DataType::Custom(name, modifiers)`, fdb maps them to VarChar/VarBytes, and `max_bytes` returns `None`. `check_complete` passes because the type is printed again with its length.
Results: `title TEXT(3) DEFAULT 'four'` is accepted with no limit at all. `PRIMARY KEY (space, name)` with `name TEXT(100)` is refused because it "needs a maximum length".

**Evidence.** Sqlparser parser/mod.rs:13845-13851, 14044-14048 → fdb sql/types.rs:256-267 → parse.rs:110 → parse.rs:177 skipped, or 396.

All places: crates/frt-app-schema/src/parse.rs:106-111 (`_ => None`)

**Fix.** Read a single numeric modifier as the length, and refuse any other modifier.

**Test.** `TEXT(3) DEFAULT 'four'` must fail; `TEXT(100)` and `VARBYTES(32)` in a key must give 100 and 32.

**At HEAD.** Still present (parse.rs:110).

### F-004 · Low · A batch-only function hides wrong types in the same statement

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-schema+glue` / R-08
- **Location:** `crates/frt-app-schema/src/dml.rs:145`

**Issue.** `ViewNotIncremental` counts as "all names and types are right". That is only true for what the binder checks. The extra type check runs in the same pass and stops at the first operator a view cannot have. `UPDATE tasks SET due = done` is refused, but `UPDATE tasks SET pos = random(), due = done` is accepted and fails whenever it runs.

**Evidence.** Fdb sql/opt/stats.rs:846-851 marks the whole Project `BatchOnly` → dbsp/circuit/validate.rs:139-141 returns before `check(e)` for its expressions → dml.rs:147 Ok.

All places: crates/frt-app-schema/src/dml.rs:145-147

**Fix.** Get a type check from fdb that does not depend on view support, or bind again with `random()` replaced by a constant.

**Test.** The statement above must be refused.

**At HEAD.** Still present (dml.rs:171).

### F-005 · Low · A total with a qualified name is not recognised

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-app-schema+glue` / R-07
- **Location:** `crates/frt-app-schema/src/split.rs:327`

**Issue.** Totals are recognised by the full printed name, while fdb only uses the last part. `SELECT x.count(*) FROM tasks WHERE list = $a` binds as a total but is classified `Filter`. A source without the condition would then be invalid SQL.

**Evidence.** split.rs:327 name "x.count" is not in `TOTALS` → line 281 `Filter`. fdb binder/query.rs `expr_contains_aggregate` and aggregate.rs:1145 use `normalize_object_name` (last part).

All places: crates/frt-app-schema/src/split.rs:327-330

**Fix.** Use the last identifier with `name_of`.

**Test.** `x.count(*)` must not be `Filter`.

**At HEAD.** Still present (split.rs, `MoreRows::pre_visit_expr`).

### F-006 · Low · Tests for refused statements accept any parser error

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-app-schema+glue` / R-09
- **Location:** `crates/frt-app-schema/src/dml_tests.rs:160`

**Issue.** `err.contains(reason) || err.contains("Expected")` lets any parser error pass. A typo in the SQL, or a check that is no longer reached, stays unnoticed.

**Evidence.** All places: crates/frt-app-schema/src/dml_tests.rs:160-163

**Fix.** List explicitly which cases the parser refuses.

**At HEAD.** Still present (dml_tests.rs:161).

### F-007 · Low · Results name an fdb revision that the lock file does not use

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `missing-req` / `sub:docs` / R-10
- **Location:** `plans/app_a1_results.md:4`

**Issue.** "Checked with fdb `c29dba3`", but Cargo.lock:397 pins 40fd52c, already before this commit. c29dba3 is an older ancestor, so a `--locked` run did not use the stated revision.

**Fix.** State the locked revision.

**At HEAD.** Not checked.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:docs`: F-007 (Results name an fdb revision that the lock file does not use)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-app-schema+glue`: F-001 (Checks accept statements that the store refuses when it opens the app); F-002 (Statements on tables that are not shared pass the check); F-003 (The length of `TEXT(100)` is dropped without a message); F-004 (A batch-only function hides wrong types in the same statement); F-005 (A total with a qualified name is not recognised)
- `dom:testing`: F-006 (Tests for refused statements accept any parser error)

## 6. High-leverage tests to add

1. Differential: every operator of fdb with one parameter of each type (`param op column`, `param op INTERVAL`, `param op param`). `dml::check` and `open_app` must agree.
2. Property: for every type name fdb accepts, with and without `(N)`, either `max_bytes == N` or an error.
3. Run accepted statements with non-NULL values. same_as_store.rs:347 passes only `NULL`, so conversions of parameters are never exercised.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - `INSERT ... SELECT $1, id, title FROM tasks`: `$1` is a VARCHAR column in the store and is then cast back. I did not trace whether this works for all types at run time.
- `_row_id` in a statement: `ViewNotIncremental` makes the compiler accept it. I did not trace what the store does for a user session.
- "23 planted mistakes, all found" cannot be checked from the repository.
- The 4,064-byte index limit is not checked here. The results document says so openly, so I do not count it as a finding.
