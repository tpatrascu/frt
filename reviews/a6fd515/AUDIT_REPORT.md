# Audit of `a6fd515` · app allow parameters everywhere in live queries, as decided for store step S2

Commit of 2026-12-26, range `a6fd515^..a6fd515`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 1 Low

The commit allows parameters everywhere in a live query and refuses them only where a number would mean the position of a column. `split` now sorts each query into two groups: lists, whose conditions the store checks itself, and all others, which need a view for each set of values. The code, the store spec and the plan agree with each other. One rule is missing: a condition is also taken out if the rest of the query can fail for the rows that the condition kept away (F-001). A parameter with a sign in `ORDER BY` can still become a position (F-002). Both are fixed today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Conditions are taken out although the rest of the query can fail | `crates/frt-app-schema/src/split.rs:113` |
| F-002 | Low | A parameter with a sign in `ORDER BY` can become a column position | `crates/frt-app-schema/src/split.rs:311` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app-schema` | `crates/frt-app-schema/src/lib.rs` (4)<br>`crates/frt-app-schema/src/params.rs` (9)<br>`crates/frt-app-schema/src/params_tests.rs` (3)<br>`crates/frt-app-schema/src/split.rs` (347)<br>`crates/frt-app-schema/src/split_tests.rs` (397) | R-01, R-02, R-03, R-04, R-05 |
| `sub:docs` (low risk) | `plans/app_a1_plan.md` (9)<br>`plans/app_a1_results.md` (7)<br>`specs/frt_store.md` (44) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Parameters allowed everywhere in live queries, refused only alone in `ORDER BY` / `DISTINCT ON` | `sub:frt-app-schema` | Partial | F-002 | crates/frt-app-schema/src/split.rs:93-102 and 289-320 accept parameters everywhere and refuse a bare one in `ORDER BY` and `DISTINCT ON`, also in subqueries. One with a sign is not refused. Tests: crates/frt-app-schema/src/split_tests.rs:145-176 |
| R-02 | Lists: `=`, `IN`, `BETWEEN`, `<`, `<=`, `>`, `>=` with equal, non-float types are taken out without changing the result | `sub:frt-app-schema` | Partial | F-001 | crates/frt-app-schema/src/split.rs:180-242 reads all forms and compares the types. The result changes if the rest of the query can fail |
| R-03 | All other queries get `Values` and no conditions | `sub:frt-app-schema` | Met | — | crates/frt-app-schema/src/split.rs:103-108 and 126-160, 22 queries in crates/frt-app-schema/src/split_tests.rs:109-142. A total with a qualified name such as `public.count(*)` is still taken for a list, but that mistake comes from `904f422` |
| R-04 | Store spec 4.2, the plan and the code say the same | `sub:frt-app-schema` | Met | — | specs/frt_store.md:97, 114 and 116, plans/app_a1_plan.md:146-147 and 152, crates/frt-app-schema/src/split.rs:74-87 say the same |
| R-05 | Results describe the change and what is open. Relaxing the exit check follows decision D2 of store_s2_plan.md, so it hides nothing | `sub:frt-app-schema` | Met | — | plans/app_a1_results.md:24-25 name both changes, and the open part names the runtime design that is still old. plans/store_s2_plan.md:117 (D2) decides the change of the exit check |

## 4. Canonical findings

### F-001 · Medium · Conditions are taken out although the rest of the query can fail

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app-schema` / R-02
- **Location:** `crates/frt-app-schema/src/split.rs:113`

**Issue.** `split` looks only at the form and the type of a condition. It never looks at what stays in the query. Take `SELECT id, 100 / votes AS share FROM tasks WHERE votes > $n` with the value 0. The whole query never fails, because its condition keeps out all rows with `votes = 0`. The store would follow it without the condition, so fdb computes `100 / votes` for such a row too, and the division fails. fdb then gives up the view. All open lists with this text share one source, so one row that belongs to none of them ends all of them. The same happens with `WHERE list = $a AND 10 / votes > 1` and a row of another list. The spec promises the same result without this exception. Nothing used the result of `split` yet at this commit.

**Evidence.** crates/frt-app-schema/src/split.rs:113-120 filters with `condition` and `is_comparable` only. specs/frt_store.md:97 and 114 promise one source for all lists and name only form and type as limits. fdb `40fd52c`, docs/SQL.md:125, always raises an error for a division by zero, and docs/SQL.md:1247 evicts an in-memory view whose query fails for a new row. plans/store_s2_plan.md:63 says the same. The test `conditions_can_be_checked_after_the_query` (crates/frt-app-schema/src/split_tests.rs:246-286) uses only plain columns and `NOT done` as the rest, which cannot fail.

**Fix.** Take nothing out if the selected expressions or the conditions that stay can fail for a row. Say so in the spec.

**Test.** Add a row with `votes = 0` and the query `SELECT id, 100 / votes FROM tasks WHERE votes > $n` to `conditions_can_be_checked_after_the_query`. The split must give the same rows as the whole query.

**At HEAD.** Fixed in `661c07b` "store s2 phase C: lists without a view" (`followed` in crates/frt-app-schema/src/split.rs:142 takes nothing out if `Failing` finds something that can fail).

### F-002 · Low · A parameter with a sign in `ORDER BY` can become a column position

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-schema` / R-01
- **Location:** `crates/frt-app-schema/src/split.rs:311`

**Issue.** `stands_alone` refuses only a bare parameter. fdb also reads a number with a sign as a position. At this commit, the store is meant to write the values into the text. So `SELECT id, title FROM tasks ORDER BY +$n LIMIT 5` passes `split`, and with the value 1 it becomes `ORDER BY +1`, which sorts by the first column. `ORDER BY -$n LIMIT 5` also passes, and then fails for every whole number. The developer gets no message while compiling.

**Evidence.** crates/frt-app-schema/src/split.rs:315-318 matches only `Expr::Value`. fdb `40fd52c`, crates/fdb-query/src/sql/binder/query.rs:2777-2804, handles `UnaryOp` with plus and minus like a number. Both `ORDER BY` and `DISTINCT ON` use this function.

**Fix.** Look through a plus or minus in front of the parameter.

**Test.** Add `ORDER BY +$n LIMIT 5`, `ORDER BY -$a LIMIT 5` and `DISTINCT ON (+$n)` to `a_parameter_cannot_become_a_position`.

**At HEAD.** Fixed in `c703338` "FDB2 D: bind live query parameters through the app session" (values are bound and no longer written into the text, so they cannot be positions).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

Nothing to do at HEAD: F-001, F-002

## 6. High-leverage tests to add

- Extend `conditions_can_be_checked_after_the_query` to all types that `is_comparable` allows. `holds` compares only `UInt64` and `Int64`, so nothing checks `VARCHAR`, `TIMESTAMP`, `VARBYTES`, `BOOLEAN` and `INT`.
- Compare `split` with a whole query for random lists whose columns and conditions contain divisions and casts, over rows with 0, `NULL` and odd texts, errors included.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The number of planted mistakes for the new version in plans/app_a1_results.md cannot be checked from the repository.
