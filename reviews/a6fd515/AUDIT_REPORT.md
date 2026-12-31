# Audit of `a6fd515` · app allow parameters everywhere in live queries, as decided for store step S2

Commit of 2026-12-26, range `a6fd515^..a6fd515`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 1 Low

Parameters now work in all places of a live query, and lists share one source for all their values. The specification and the plan say the same as the code.

A list whose condition protects a calculation, such as `votes > $min` before a division by `votes`, can fail because of rows that the app has excluded (F-001). This is still so at HEAD.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Taking out a condition lets calculations fail on excluded rows | `crates/frt-app-schema/src/split.rs:113` |
| F-002 | Low | A signed parameter in `ORDER BY` is read as a column position | `crates/frt-app-schema/src/split.rs:311` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app-schema` | `crates/frt-app-schema/src/lib.rs` (4)<br>`crates/frt-app-schema/src/params.rs` (9)<br>`crates/frt-app-schema/src/params_tests.rs` (3)<br>`crates/frt-app-schema/src/split.rs` (347)<br>`crates/frt-app-schema/src/split_tests.rs` (397) | R-01, R-02, R-03, R-04, R-05 |
| `sub:docs` (low risk) | `plans/app_a1_plan.md` (9)<br>`plans/app_a1_results.md` (7)<br>`specs/frt_store.md` (44) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Parameters allowed everywhere in live queries, refused only alone in `ORDER BY` / `DISTINCT ON` | `sub:frt-app-schema` | Partial | F-002 | src/split.rs:93-102, 293-320 |
| R-02 | Lists: `=`, `IN`, `BETWEEN`, `<`, `<=`, `>`, `>=` with equal, non-float types are taken out without changing the result | `sub:frt-app-schema` | Partial | F-001 | src/split.rs:113-120, 180-242 |
| R-03 | All other queries get `Values` and no conditions | `sub:frt-app-schema` | Partial | — | src/split.rs:103-108, 126-160, 332-339 |
| R-04 | Store spec 4.2, the plan and the code say the same | `sub:frt-app-schema` | Met | F-001 | specs/frt_store.md:114, plans/app_a1_plan.md:146-147 |
| R-05 | Results describe the change and what is open. Relaxing the exit check follows decision D2 of store_s2_plan.md, so it hides nothing | `sub:frt-app-schema` | Met | — | plans/app_a1_results.md |

## 4. Canonical findings

### F-001 · Medium · Taking out a condition lets calculations fail on excluded rows

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `architecture` / `sub:frt-app-schema` / R-02
- **Location:** `crates/frt-app-schema/src/split.rs:113`

**Issue.** Conditions are taken out even if the rest of the query can fail for a row. The source then computes the rest for rows the app excluded.
Scenario 1: `SELECT id, 100 / votes FROM tasks WHERE votes > $min` with `$min = 0`. The source `SELECT votes, id, 100 / votes FROM tasks` divides by zero on any row with `votes = 0`.
Scenario 2: `WHERE list = $a AND 10 / votes > 1`. One row of another list ends the source that all open lists of this query share.

**Evidence.** split.rs:113-119 filters only by form and type → `Filter` with conditions → specs/frt_store.md section 4.2: the source runs without them "once for all open lists". store_s2_plan.md:65: a view that divides by zero is given up and its readers get `ViewEvicted`. Nothing used `split` yet at this commit.
The test `conditions_can_be_checked_after_the_query` only has `NOT done` and plain columns as the rest, which cannot fail.

All places: crates/frt-app-schema/src/split.rs:113-120 (`Filter` in 904f422 split.rs:280 has the same flaw for `=`, `IN` and `BETWEEN`; this commit adds the range conditions, which are typical guards)

**Fix.** Take nothing out if the projection or the remaining conditions can fail.

**Test.** Both queries above with a row that has `votes = 0`; the split must give the same rows as the whole query.

**At HEAD.** Fixed (split.rs:138-187 `followed` / `Failing`, commit 661c07b).

### F-002 · Low · A signed parameter in `ORDER BY` is read as a column position

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-schema` / R-01
- **Location:** `crates/frt-app-schema/src/split.rs:311`

**Issue.** `stands_alone` only looks at a bare value. fdb also reads a signed number as a position. With values written into the text, as the spec of this commit says, `SELECT id FROM tasks ORDER BY +$n LIMIT 5` with 1 becomes `ORDER BY +1`, which sorts by the first column. `ORDER BY -$n` passes `bind` and `split`, then fails for every whole-number value ("ORDER BY position -3 is not in select list").

**Evidence.** split.rs:316 `Expr::Value` only → fdb binder/query.rs:2777-2804 handles `UnaryOp` Plus/Minus.

All places: crates/frt-app-schema/src/split.rs:311-320

**Fix.** Also look through unary plus and minus.

**Test.** Add `+$n` and `-$a` to `a_parameter_cannot_become_a_position`.

**At HEAD.** The check is unchanged (split.rs:406-415). The plan now says values are bound with their types, which would make it harmless; I did not trace that.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:architecture`: F-001 (Taking out a condition lets calculations fail on excluded rows)
- `sub:frt-app-schema`: F-002 (A signed parameter in `ORDER BY` is read as a column position)

## 6. High-leverage tests to add

1. Property: random lists whose projection and `WHERE` include division, `CAST` and `LIKE`, over rows with 0, `NULL` and odd texts. Source plus conditions must equal the query with its values, errors included.
2. Property: for every place where a parameter can stand, the query with the value as text must equal the query with a typed value.
3. Every aggregate name with a prefix, in quotes and in mixed case: `split` must agree with `expr_contains_aggregate` of fdb.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - "18 planted mistakes in the new version" cannot be checked from the repository.
- Whether the store wrote negative numbers and texts safely into the text: that code did not exist at this commit.
