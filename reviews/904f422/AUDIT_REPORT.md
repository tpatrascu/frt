# Audit of `904f422` · app implement phase B: schema.sql parser, named parameters, split and DML checks

Commit of 2026-12-26, range `904f422^..904f422`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 3 Medium, 3 Low

The commit adds the crate `frt-app-schema`. It reads `schema.sql`, translates named parameters, finds the conditions of live queries, and checks `INSERT`, `UPDATE` and `DELETE` while the app is compiled. The parser refuses what it does not understand, and most rules match those of the store.
The central proof is missing in this commit: the test that compares the compiler checks with a real store does not compile (F-001). `731c9b5` (app fix the comparison with the store: DeviceKey instead of DeviceId) repairs it.
The checks also accept statements that the store refuses: on tables that are not shared (F-002) and with a parameter next to an `INTERVAL` (F-003). The length in `TEXT(100)` is ignored without a message (F-004).
F-003 to F-007 are still open. F-002 is now caught for whole programs, but not by `dml::check` itself.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | The comparison with the store does not compile and breaks all workspace checks | `crates/frt-app-schema/tests/same_as_store.rs:19` |
| F-002 | Medium | Statements on tables with `sync = 'none'` pass, but the store refuses them | `crates/frt-app-schema/src/dml.rs:113` |
| F-003 | Medium | The checks know parameter types that the store does not know | `crates/frt-app-schema/src/dml.rs:144` |
| F-004 | Medium | The length of `TEXT(100)` and `VARBYTES(32)` is ignored without a message | `crates/frt-app-schema/src/parse.rs:110` |
| F-005 | Low | `random()` hides wrong types in the same statement | `crates/frt-app-schema/src/dml.rs:147` |
| F-006 | Low | A total with a qualified name is not recognised | `crates/frt-app-schema/src/split.rs:327` |
| F-007 | Low | The test for refusals accepts any error of the parser | `crates/frt-app-schema/src/dml_tests.rs:161` |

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
| R-01 | Create `crates/frt-app-schema` (depends on `fdb-query` and `sqlparser` 0.64). | `sub:frt-app-schema+glue` | Met | — | crates/frt-app-schema/Cargo.toml:8-15, Cargo.toml:4 and :27-33 |
| R-02 | (step 2) Parses `schema.sql` with `sqlparser` (`PostgreSqlDialect`). | `sub:frt-app-schema+glue` | Met | — | crates/frt-app-schema/src/parse.rs:21-50, crates/frt-app-schema/src/sql.rs:12 and :31 |
| R-03 | (step 2) Extracts each table's columns, `fdb_query::types::DataType`, `nullable`, `PRIMARY KEY`, `UNIQUE`, `DEFAULT`, max text length (`VARCHAR(N)`), and `WITH (sync = 'ordered' \| 'merge:counter' \| 'merge:set' \| 'merge:field' \| 'merge:text' \| 'app' \| 'none', large = true \| false)`. | `sub:frt-app-schema+glue` | Partial | F-004 | crates/frt-app-schema/src/parse.rs:87-189 and :309-352: all parts are extracted, but the length of `TEXT(N)` and `VARBYTES(N)` is lost |
| R-04 | (step 2) Refuses unsupported table constructs (missing primary key, shared table whose primary key does not start with `space`, unknown sync mode, duplicate table/column names) with errors pointing at the table/column name. | `sub:frt-app-schema+glue` | Met | — | crates/frt-app-schema/src/parse.rs:42-45, :218-220, :249-257, :354-406 |
| R-05 | (step 2) Converts `AppSchema` into `Vec<fdb_query::local::LocalTable>` for `LocalQuery::new`. | `sub:frt-app-schema+glue` | Met | — | crates/frt-app-schema/src/schema.rs:109-112 and :133-141 |
| R-06 | Write `params.rs`: - Uses `sqlparser::tokenizer::Tokenizer` to find named parameters (`$name`, `$struct.field`) outside string literals and comments, replacing them deterministically with positional `$1`, `$2`, ... and verifying every declared parameter is valid and mapped to a `DataType`. | `sub:frt-app-schema+glue` | Met | — | crates/frt-app-schema/src/params.rs:74-106 and :207-254 |
| R-07 | Write `split.rs`: - Inspects `WHERE` predicates in a `live_query!` to record which parameterized conditions the store can take out (`col = $i`, `col IN (...)`, `col BETWEEN $i AND $j`, or grouping by `col` in a total, as in [store section 4.2]), refusing parameters in disallowed live-query positions (such as inside a `JOIN` cond | `sub:frt-app-schema+glue` | Partial | F-006 | crates/frt-app-schema/src/split.rs:82-300: the conditions are found and other positions are refused, but a total with a qualified name is missed |
| R-08 | Write `dml.rs`: - Parses `INSERT`, `UPDATE` and `DELETE` strings from `tx.sql(...)` against `AppSchema` using the exact refusal rules of `frt-store/src/statement.rs` (`MERGE`, `TRUNCATE`, `ON CONFLICT`, `UPDATE ... FROM`, `DELETE ... USING`, `WITH`, `RETURNING`, changing a key column, multiple statements), and validates all refe | `sub:frt-app-schema+glue` | Partial | F-002, F-003, F-005 | crates/frt-app-schema/src/dml.rs:44-272: all listed kinds are refused, but some statements pass that the store refuses or cannot run |
| R-09 | Exit check: Valid `schema.sql` files parse into `LocalTable`s that bind in `LocalQuery::new`. Named parameters inside string literals (`'cost is $10'`) are untouched, while `$list.space` translates cleanly. Disallowed live-query parameter positions, missing `space` in shared primary keys, unknown columns in `tx.sql(...)` and every refused DML kind produce clear, specific errors. | `sub:frt-app-schema+glue` | Partial | F-001, F-007 | crates/frt-app-schema/src/dml_tests.rs:30-165 and the other unit tests cover the exit check, but the comparison with the store does not compile, and the reasons of refusals are checked loosely |
| R-10 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 904f422^:plans/app_a1_plan.md`) | `sub:frt-app-schema+glue` | Partial | F-001, F-002, F-003, F-005 | plans/app_a1_results.md:4, :10 and :23: the comparison, its "only differences" and the database revision are not as described |

## 4. Canonical findings

### F-001 · High · The comparison with the store does not compile and breaks all workspace checks

- **Severity / Confidence / Category / Slice / Req:** High / high / `test-gap` / `sub:frt-app-schema+glue` / R-09, R-10
- **Location:** `crates/frt-app-schema/tests/same_as_store.rs:19`

**Issue.** The test imports `frt_sync::tx::DeviceId` and uses `DeviceId(1)`. This type no longer exists in the parent commit. `a3cd554` (sync y2 implement phase C: governance log entries, role checks and DeviceKey migration) replaced it by `DeviceKey`. So two things are wrong in this commit:
- `cargo test --locked --all-targets` and `cargo clippy --locked --all-targets` fail for the whole workspace. The plan says that every phase leaves everything passing.
- The results document says that the compiler checks and a real store refuse the same statements. Nothing in this commit can show that.
The cause is that the commit was written on an older base and moved without running the checks again. The document shows the same: it names fdb `c29dba3`, but the lock file already pins the newer `40fd52c`.
The next five commits have the same problem.

**Evidence.** crates/frt-app-schema/tests/same_as_store.rs:19 and :280; crates/frt-store/src/own.rs:50-56 (`device: DeviceKey`); no definition of `DeviceId` exists in `crates`; plans/app_a1_plan.md section 12 (checks and "leaves everything passing"); plans/app_a1_results.md:4 and :10; Cargo.lock:397 in the parent commit.

**Fix.** Use `DeviceKey` in the test. Run the checks again after a commit was moved to another base.

**Test.** `cargo test --locked -p frt-app-schema --test same_as_store` must build and pass in every commit.

**At HEAD.** Fixed in `731c9b5` (it uses `DeviceKey::from_u64_id(1)`). The test is now crates/frt-store/tests/same_as_store.rs. plans/app_a1_results.md:4 still names `c29dba3` for this phase.

### F-002 · Medium · Statements on tables with `sync = 'none'` pass, but the store refuses them

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:frt-app-schema+glue` / R-08, R-10
- **Location:** `crates/frt-app-schema/src/dml.rs:113`

**Issue.** `Checker::table` accepts every table of `schema.sql`. The store knows only the shared ones. With `"Windows"` declared as `sync = 'none'`, `DELETE FROM "Windows"` compiles. Opening the app then fails with "there is no shared table 'Windows'". A subquery that reads such a table has the same problem. The results document does not name this difference. The comparison leaves these tables out and has no statement about one, so it cannot find it.

**Evidence.** crates/frt-app-schema/src/dml.rs:114-125 has no check of `sync`; :28 promises "the store will accept"; crates/frt-store/src/statement.rs:288-296 refuses; crates/frt-app-schema/src/dml_tests.rs:26 asserts that it is accepted; crates/frt-app-schema/tests/same_as_store.rs:64-70 filters the tables; plans/app_a1_results.md:10 names only three type errors as differences.

**Fix.** Refuse tables that are not shared, and say that the store does not have them yet.

**Test.** Add `UPDATE "Windows" SET width = 1`, and a `DELETE FROM tasks` with a subquery over `"Windows"`, to the statements of the comparison.

**At HEAD.** Fixed in `1b85cdf` (app a2 phase B: what a program needs) for whole programs: crates/frt-app-schema/src/needs.rs:285 refuses such a table. `dml::check` alone still accepts it (crates/frt-app-schema/src/dml.rs:136, crates/frt-app-schema/src/dml_tests.rs:26).

### F-003 · Medium · The checks know parameter types that the store does not know

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:frt-app-schema+glue` / R-08, R-10
- **Location:** `crates/frt-app-schema/src/dml.rs:144`

**Issue.** `bind` gives `LocalQuery::new` the declared type of each parameter. The store prepares the same query without types, and fdb then refuses some expressions.
- `DELETE FROM events WHERE at < $now - INTERVAL '30 days'` with a `TIMESTAMP` parameter compiles. The store refuses it with "ambiguous parameter in INTERVAL subtraction; add an explicit CAST". `SET due = $start + INTERVAL '1 day'` behaves in the same way.
- The opposite side is a wrong type instead of an error. For `SELECT id, $n AS n FROM tasks` with a `BIGINT` parameter, `Translated::bind` reports a `BIGINT` column, and the store returns `VARCHAR`.
So an app compiles and cannot be installed, although the document names only three type errors as differences.

**Evidence.** crates/frt-app-schema/src/dml.rs:142-150 and crates/frt-app-schema/src/params.rs:146-148 pass the types. crates/frt-store/src/app.rs:440 and :387 call `prepare` with the text only. fdb `40fd52c`: crates/fdb-query/src/sql/binder/scope.rs:47 (`parameters: None`), crates/fdb-query/src/sql/binder/expr.rs:486-495, :639-647 and :718-726, and docs/SQL.md section 3.2 ("`SELECT $1` is a `VARCHAR`"). No statement of the comparison contains an `INTERVAL`.

**Fix.** Let both sides use the same information. The store knows the declared types, so it can write `CAST($1 AS type)` into the query or pass the types to fdb.

**Test.** Add both statements to the comparison, and compare the column types of a query with a parameter in its `SELECT` list.

**At HEAD.** Still present (crates/frt-app-schema/src/dml.rs:167, crates/frt-store/src/app.rs:648; the pinned fdb `6b7bcbc` still has these errors).

### F-004 · Medium · The length of `TEXT(100)` and `VARBYTES(32)` is ignored without a message

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app-schema+glue` / R-03
- **Location:** `crates/frt-app-schema/src/parse.rs:110`

**Issue.** sqlparser reads `TEXT(100)` and `VARBYTES(32)` as `DataType::Custom` with the length as a modifier. fdb accepts the name and ignores the modifier. `max_bytes` has no case for it and returns `None`. The check for forgotten parts does not help, because the type is printed with its length again.
- `title TEXT(3) DEFAULT 'four'` is accepted, and the column has no limit.
- A key with `name TEXT(100)` is refused with "needs a maximum length", although it has one.

**Evidence.** sqlparser 0.64 src/parser/mod.rs:13845-13853 and :14044-14051; fdb `40fd52c` crates/fdb-query/src/sql/types.rs:256-268; crates/frt-app-schema/src/parse.rs:110 (`_ => None`), :142 (the type is printed), :177-182 (the length of the default is not checked), :394-402 (error for keys).

**Fix.** Read a single number as the length, and refuse every other modifier.

**Test.** `TEXT(3) DEFAULT 'four'` must fail. `TEXT(100)` and `VARBYTES(32)` in a key must give 100 and 32.

**At HEAD.** Still present (crates/frt-app-schema/src/parse.rs:110).

### F-005 · Low · `random()` hides wrong types in the same statement

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-schema+glue` / R-08, R-10
- **Location:** `crates/frt-app-schema/src/dml.rs:147`

**Issue.** `bind` treats `ViewNotIncremental` as success. The comment and the results document say that fdb checks all names and types before it returns this error. That is true only for what the binder checks. The remaining type check runs in the same pass and ends at the first operator that a view cannot contain. So `UPDATE tasks SET due = done` is refused, but `UPDATE tasks SET pos = random(), due = done` passes. The second one fails whenever it runs.

**Evidence.** fdb `40fd52c` crates/fdb-query/src/sql/opt/stats.rs:847-852 marks the whole projection; crates/fdb-query/src/dbsp/circuit/validate.rs:139-141 returns before :257-260 checks its expressions; crates/frt-app-schema/src/dml.rs:145-147; plans/app_a1_results.md:23.

**Fix.** Get a type check from fdb that does not depend on views, or correct the comment and the document.

**Test.** The second statement above must be refused.

**At HEAD.** Still present (crates/frt-app-schema/src/dml.rs:169-171).

### F-006 · Low · A total with a qualified name is not recognised

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-schema+glue` / R-07
- **Location:** `crates/frt-app-schema/src/split.rs:327`

**Issue.** `Functions` compares the whole printed name with the list of totals. fdb uses only the last part of a name. So fdb computes `SELECT x.count(*) FROM tasks WHERE list = $a` as a total, but `extraction` returns `Filter`. The store would then follow single rows for a query that is a total. Nobody writes such a name by accident, so the impact is small.

**Evidence.** crates/frt-app-schema/src/split.rs:327-330 and :280-282; fdb `40fd52c` crates/fdb-query/src/sql/types.rs:184-193 (`normalize_object_name` takes the last part), crates/fdb-query/src/sql/binder/query.rs:2974.

**Fix.** Compare the last identifier, with the rules of `name_of`.

**Test.** `x.count(*)` must not give `Extraction::Filter`.

**At HEAD.** Still present (crates/frt-app-schema/src/split.rs:429-430).

### F-007 · Low · The test for refusals accepts any error of the parser

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-app-schema+glue` / R-09
- **Location:** `crates/frt-app-schema/src/dml_tests.rs:161`

**Issue.** The test passes if the error contains the expected reason or the word "Expected". The second part is meant for statements that the parser refuses itself, but it applies to all cases. A typing mistake in the SQL, or a reason that is no longer reached, stays unnoticed. The exit check asks for clear and specific errors.

**Evidence.** crates/frt-app-schema/src/dml_tests.rs:157-164.

**Fix.** List the cases that the parser refuses separately, with the text of the parser.

**Test.** Break the SQL of one case on purpose. The test must fail.

**At HEAD.** Still present (crates/frt-app-schema/src/dml_tests.rs:161).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-app-schema`: F-003 (The checks know parameter types that the store does not know); F-004 (The length of `TEXT(100)` and `VARBYTES(32)` is ignored without a message); F-005 (`random()` hides wrong types in the same statement); F-006 (A total with a qualified name is not recognised)
- `dom:testing`: F-007 (The test for refusals accepts any error of the parser)

Nothing to do at HEAD: F-001, F-002

## 6. High-leverage tests to add

- Give `dml::check` and the store every operator of fdb with a parameter on one side, for each type and for an `INTERVAL`. Both must agree.
- For every type name that fdb accepts, with and without a length: `max_bytes` is this length, or the parser returns an error.
- Run the accepted statements with real values. The comparison passes only `NULL` (crates/frt-app-schema/tests/same_as_store.rs:347), so it never converts a parameter.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The document says that 23 planted mistakes were all found. The repository does not contain them.
- `Extraction::Group` compares the names in `GROUP BY` with the columns of the conditions. I did not find out whether fdb prefers an output alias with the same name. `a6fd515` (app allow parameters everywhere in live queries, as decided for store step S2) changed this code.
- The limit of 4,064 bytes for indexes is not checked. The results document says so, so it is not a finding.
