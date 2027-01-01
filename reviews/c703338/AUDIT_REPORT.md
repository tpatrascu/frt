# Audit of `c703338` · FDB2 D: bind live query parameters through the app session

Commit of 2026-12-27, range `c703338^..c703338`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

Values are bound as parameters now instead of being written into the SQL text, and live queries and ordinary queries bind them in the same way.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-app-schema+frt-sim` | `crates/frt-store/src/app.rs` (20)<br>`crates/frt-store/src/follow.rs` (34)<br>`crates/frt-store/src/inbox.rs` (17)<br>`crates/frt-store/src/live.rs` (12)<br>`crates/frt-store/src/live_tests.rs` (176)<br>`crates/frt-store/src/own.rs` (22)<br>`crates/frt-store/src/shape.rs` (174)<br>`crates/frt-store/src/shape_tests.rs` (228)<br>`crates/frt-store/src/source.rs` (15)<br>`crates/frt-app-schema/src/params.rs` (24)<br>`crates/frt-app-schema/src/params_tests.rs` (12)<br>`crates/frt-app-schema/src/split.rs` (7)<br>`crates/frt-sim/tests/fdb_facts.rs` (38) | R-01, R-02, R-03, R-04, R-05, R-06, R-07 |
| `sub:docs` (low risk) | `plans/improvements_for_fdb2_results.md` (54)<br>`plans/store_s2_plan.md` (16)<br>`specs/frt_store.md` (14) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb2_plan.md, section "5. D — Bind live queries as the app (FI-34)", as of HEAD.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | In [shape.rs] retain the size bound, `Query::check`, translation and split, typed `LocalQuery::new`, readable columns and array rejection at installation. Remove the example-value passes, `Shape::text`, the substitution visitor, literal and cast helpers, and reparse comparison. Keep deep-stack protection for installation walks t | `sub:frt-store+frt-app-schema+frt-sim` | Met | — | crates/frt-store/src/shape.rs:33-66 (substitution code gone, deep stack kept) |
| R-02 | Replace `Inner::live_text` with a checked `LiveKey { number, params: Vec<Value> }`. Check the registration and `Query::accepts` before copying. Reuse [Value's bit-exact equality and ordering]. Pass an `Arc<LiveKey>` through [Group], [Inbox], [Following] and the open job. Compare by value within a group. Preserve job IDs, cancell | `sub:frt-store+frt-app-schema+frt-sim` | Met | — | live.rs:17, app.rs:401 (registration and `accepts` checked before copying), follow.rs, inbox.rs |
| R-03 | Resolve the registered SQL from the same app. In `Own::create_view` convert parameters with `to_fdb` and call `session.create_in_memory_view_params` with the generated name and synchronous in-memory options. Allow schema operations only for this call and restore query-only access even on error. Keep `follow_view`, retry and part | `sub:frt-store+frt-app-schema+frt-sim` | Met | — | own.rs:423. `InMemoryViewOptions::default()` is `Sync` in fdb `aaaf375`. Query-only access is restored on both paths |
| R-04 | Keep the SQL DDL rejection fact and add a user-session fact comparing a parameterized view with `execute_params`. Adapt [shape_tests.rs] to compare 100,000 values. Use the same parameterized query on both sides, compare typed rows with multiplicities independent of order, and drop each view. Avoid the old unbounded `ORDER BY` in | `sub:frt-store+frt-app-schema+frt-sim` | Met | — | fdb_facts.rs `a_user_view_binds_the_same_values_as_a_query`, shape_tests.rs:264 |
| R-05 | The [fdb binder] leaves `Value::Null` untyped. Test inferred and projected nulls against the declared output schema, including an all-null call. If a valid registered query loses its type, capture a minimal upstream case and resolve binding before retiring the old path. Never interpolate a value. Exercise SQL containing `''` and | `sub:frt-store+frt-app-schema+frt-sim` | Met | — | frt-app-schema/src/params.rs:186 `typed_sql`, shape_tests.rs:196, live_tests.rs:194 |
| R-06 | Exit check: Equal keys share a source. Distinct query numbers or bit patterns never alias. Rapid replacements and closing leave no late bundles or leaked views. Repeat the live simulations. Revise S2 D2 and C step 3 so list sources can still extract filters and share by remaining typed parameters. | `sub:frt-store+frt-app-schema+frt-sim` | Met | — | live_tests.rs:256, 283. S2 D2 and C step 3 are revised. The 10,000 live runs are not confirmed |
| R-07 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show c703338^:plans/improvements_for_fdb2_plan.md`) | `sub:frt-store+frt-app-schema+frt-sim` | Met | — | the text matches the code |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. Install a live query that uses parameters in `LIKE … ESCAPE`, window frames and table function arguments. It must be refused at installation or work when opened.
2. Property test: `typed_sql` never changes text inside strings, quoted names or comments.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** result column names can change through `CAST`. Only types are compared (shape.rs). The app checks columns by position and type (frt-app/src/chunk.rs, `check`), so I found no failure.
