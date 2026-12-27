# FRT: what changes in the store with fdb part 6

**Status.** Proposed on 2026-12-27, waiting on [part 6 in fdb](../../fdb/specs/frt_improvements_6.md) ([implementation plan](../../fdb/plans/frt_improvements_6_plan.md), phases P1–P9).
**Scope.** [Store](frt_store.md) (S1 and [S2](../plans/store_s2_plan.md)) and [sync](frt_sync.md) (`frt-sync`). Reviewed against FRT `8733b8d` (S2 Phase A + the `Follower::close` hang fix). Continues [improvements_for_fdb1.md](improvements_for_fdb1.md).

**Upgrade warning.** FI-27 (P6) adds deferred-drop metadata (`pending_drops`) to V1 `CatalogData` on Page 1. Existing test databases from before P6 must not be mixed with P6 binaries; use fresh databases for tests (no in-place migration under the V1 policy). P1–P5, P7, and P8 do not change on-disk formats.

## Summary

| # | Change in FRT | Enabled by (fdb) | Needed when |
| --- | --- | --- | --- |
| [1](#1-build-and-update-the-affected-tests) | Update `Cargo.lock` and the 3 affected tests | P1 (FI-29), P6 (FI-27) | When bumping `fdb` |
| [2](#2-lazy-view-memory-and-exact-busy-vs-toolarge-mapping) | Drop the 4-app view cap and `is_shortage` heuristic; map `Global` / `GlobalViewPool` to `Busy` | P2 (FI-31, FI-35) | **S2 Phase B** |
| [3](#3-remove-d5-dummy-empty-views-frt_watch_) | Enable `always_buffer_logical_deltas` and delete `frt_watch_*` keeper views | P3 (FI-28) | S2 Phase A/B cleanup |
| [4](#4-parameterized-in-memory-views-without-sql-literal-escaping) | Pass typed parameters directly to `create_in_memory_view_params`; delete `shape.rs` literal rewriting | P4 (FI-34) | S2 Phase A/B cleanup |
| [5](#5-structured-rights-and-cancellable-index-builds) | Replace `GRANT ... WHERE ...` splicing in `grant.rs` and SQL `CREATE INDEX` in `own.rs` | P4 (FI-34) | Any time after P4 |
| [6](#6-direct-reopen-writable-space-and-checkpoint-truncation-apis) | Delete `Error::Io` checkpoint probe, `FDB_RESERVE_PAGES`, and WAL-reset guessing in `own.rs` | P1 (FI-29, FI-40) | Any time after P1 |
| [7](#7-remove-query-gating-for-wal-truncation-and-drops) | Stop waiting for zero open queries on drops/checkpoints; delete `join.rs` retry loop | P6 (FI-27) | Before untrusted concurrent apps / Y3 |
| [8](#8-remove-stream-cancel-workaround-stale-error-caveat-and-lookahead) | Delete post-poll cancel check and `Begun::second` lookahead in `reader.rs`; drop stale-error caveats | P1 (FI-30, FI-32), P8 (FI-39) | Any time after P1 / P8 |
| [9](#9-bulk-sync-step-limits-and-hot-path-write-apis) | Use `set_view_step_limits` on bulk sync commits; adopt `get_by_key` and `apply_zset_rows`; verify seeding and checkpoints | P3 (FI-33), P5 (FI-36), P7 (FI-37), P8 (FI-38) | S2 Phase F / Y3 |

Three improvements take effect **automatically** on dependency bump without FRT code changes (and are verified in S2 Phase F): **FI-30** (post-batch cancel check), **FI-32** (`last_original_error` cleared per call on pooled sessions), **FI-36** (index-backed seeding for filtered views, totals, joins, `DISTINCT`, and `LIMIT`), and **FI-37** (paced dirty-page writeback before `checkpoint_gate.write()`).

---

## 1. Build and update the affected tests

Updating `fdb` and `fdb-query` together in [Cargo.lock](../Cargo.lock) leaves all S2 Phase A runtime modules (`live.rs`, `follow.rs`, `inbox.rs`, `source.rs`, `shape.rs`, `waiting.rs`, `bundle.rs`) and all 8 tests in [fdb_facts.rs](../crates/frt-sim/tests/fdb_facts.rs) compiling and passing.

Only three test sites need updates when their corresponding `fdb` phase lands:

1. **FI-29 (`RecoveryRequired` payload):** update the two unit tests that construct `fdb::Error::RecoveryRequired(None)` directly in [reopen_tests.rs](../crates/frt-store/src/reopen_tests.rs) and [errors.rs](../crates/frt-sync/src/errors.rs). All production `match` arms already match `RecoveryRequired(_)` and compile unchanged.
2. **FI-27 (WAL truncation past active read snapshots):** flip the assertion in `a_new_log_begins_after_the_last_query` ([housekeeping_tests.rs](../crates/frt-store/src/housekeeping_tests.rs)), which previously asserted `assert!(log_bytes(&path) > 1 << 20)` while a paused read query `found` was open. With FI-27, assert that `wal.log` truncates below `1 << 20` *while* `found` stays open, and that `found` still finishes with all expected rows.

**Done when**

- `cargo check --locked --workspace --all-targets`, `cargo clippy --locked --all-targets`, and `cargo test --locked -p frt-sync -p frt-store -p frt-sim --test fdb_facts` pass after the dependency update.

---

## 2. Lazy view memory and exact `Busy` vs. `TooLarge` mapping

**Depends on:** fdb P2 (FI-31, FI-35).

**Today (S2 Phase A).**
- [store.rs](../crates/frt-store/src/store.rs) sets `VIEWS_APPS = 4` and `in_memory_view_budget_bytes = VIEWS_APPS * VIEWS_BYTES + keeper_bytes(&schema)` because `fdb` eagerly reserves the full 64 MiB `user_pool_bytes` on an app's first view. A 5th app fails with `InvalidConfig` (mapped to `Answer::Internal`, not `Busy`), and [S2 Phase B](../plans/store_s2_plan.md#6-b--rights-limits-and-views-that-are-given-up) plans to over-provision 1 GiB for 16 apps.
- [answer.rs](../crates/frt-store/src/answer.rs) maps every `Error::MemoryLimitExceeded { .. }` to `Answer::TooLarge`.
- [reader.rs](../crates/frt-store/src/reader.rs) and [source.rs](../crates/frt-store/src/source.rs) call `is_shortage(app, &err)` — a racy heuristic checking `own.query_memory() + limit > own.max_query_memory()` that does not cover view memory at all.

**Change in FRT.**
1. In [answer.rs](../crates/frt-store/src/answer.rs): match `Error::MemoryLimitExceeded { scope, .. }` directly:
   - `MemoryLimitScope::Global | MemoryLimitScope::GlobalViewPool => Answer::Busy`
   - `MemoryLimitScope::Statement | MemoryLimitScope::View | MemoryLimitScope::UserViewPool => Answer::TooLarge`
2. Delete `is_shortage` in [reader.rs](../crates/frt-store/src/reader.rs) and its call sites in `reader.rs` and [source.rs](../crates/frt-store/src/source.rs).
3. In [store.rs](../crates/frt-store/src/store.rs): remove `const VIEWS_APPS: usize = 4;` and configure `in_memory_view_budget_bytes` directly as a shared ceiling (e.g., 256 MiB, tuned in S2 Phase F) while keeping `in_memory_view_user_budget_bytes = 64 MiB`.
4. Update [store_s2_plan.md](../plans/store_s2_plan.md#6-b--rights-limits-and-views-that-are-given-up) step 4 to drop the 1 GiB over-provisioning workaround.

**Done when**

- 32 apps can each open small or `contents = none` live queries inside a 64 MiB `in_memory_view_budget_bytes`;
- a query or view hitting `Global` or `GlobalViewPool` returns `Answer::Busy`, while one hitting `Statement`, `View`, or `UserViewPool` returns `Answer::TooLarge`;
- twin tests confirm no app observes another app's memory limit or usage when `Global` / `GlobalViewPool` fires;
- `is_shortage` is deleted.

---

## 3. Remove D5 dummy empty views (`frt_watch_*`)

**Depends on:** fdb P3 (FI-28).

**Today (S2 Phase A).**
- [own.rs](../crates/frt-store/src/own.rs) runs `Own::keep_watching()` on every `Store::open`, creating one permanent empty host view `frt_watch_<table_no>` (`contents = none`, `limit_bytes = 1 MiB`) per shared table to keep delta recording armed and avoid `CdcConsumerRaced`.
- [store.rs](../crates/frt-store/src/store.rs) adds `keeper_bytes(&schema)` to `in_memory_view_budget_bytes`.
- [writer.rs](../crates/frt-store/src/writer.rs) retries commits up to `MAX_RACES = 3` times on `Error::Raced`.

**Change in FRT.**
1. In [store.rs](../crates/frt-store/src/store.rs): set `config.always_buffer_logical_deltas = true` in `DbConfig`, and remove `+ keeper_bytes(&schema)`.
2. In [own.rs](../crates/frt-store/src/own.rs): delete `keep_watching()`, `keeper_bytes()`, and `KEEPER_BYTES`.
3. In [live_tests.rs](../crates/frt-store/src/live_tests.rs): update `sql_of_an_app_creates_no_view` (which currently names `frt_watch_0`) to create a host view inside the test itself and assert the app cannot `SELECT` or `DROP` it.
4. Keep or simplify `MAX_RACES` in [writer.rs](../crates/frt-store/src/writer.rs) (no commit on a shared table should race once `always_buffer_logical_deltas = true`; verify zero retries occur).
5. Add a test in [fdb_facts.rs](../crates/frt-sim/tests/fdb_facts.rs) verifying `always_buffer_logical_deltas: true` produces zero `CdcConsumerRaced` commits without any keeper view, and update D5 in [store_s2_plan.md](../plans/store_s2_plan.md#4-decisions-and-one-change-in-fdb).

**Done when**

- `Store::open` creates zero `frt_watch_*` views;
- `queries_come_and_go_while_others_write` and 10,000 `--test live` runs complete with zero `CdcConsumerRaced` failures and zero writer retries.

---

## 4. Parameterized in-memory views without SQL literal escaping

**Depends on:** fdb P4 (FI-34).

**Today (S2 Phase A).**
- Because `CREATE MATERIALIZED VIEW` refuses `$1` parameters, [shape.rs](../crates/frt-store/src/shape.rs) runs `with_deep_stack` (spawning a 256 MiB stack thread on every `Group::add` and `Group::change`), parses the query with `sqlparser`, substitutes typed `CAST(...)` literal AST nodes (encoding any string containing `'` as `CAST(X'...' AS VARCHAR)` due to a `sqlparser` printing quirk), reprints the SQL, and re-parses it to verify AST equality.
- Live queries whose own SQL text contains `''` or `\'` are rejected at installation because of that round-trip check.
- `inbox.rs`, `follow.rs`, and `source.rs` pass rewritten SQL strings (`Arc<str>`) as the source key and view definition.

**Change in FRT.**
1. Introduce a canonical query-instance key (e.g., `LiveKey { number: usize, params: Vec<Value> }` using bit-exact value ordering as in [waiting.rs](../crates/frt-store/src/waiting.rs) so `-0.0`, `0.0`, and `NaN` never collide when sharing sources) passed through `live.rs`, `inbox.rs`, `follow.rs`, and `source.rs` instead of rewritten SQL `Arc<str>`.
2. In [own.rs](../crates/frt-store/src/own.rs): replace `Own::create_view` SQL formatting with `session.create_in_memory_view_params(&name, &query.sql, &fdb_params, options)` (converting `frt_sync::Value` to `fdb::Value` via `to_fdb`).
3. In [shape.rs](../crates/frt-store/src/shape.rs):
   - Delete `with_values`, `Places`, `literal`, `nan`, `cast`, `sql_type`, and the `with_deep_stack` call in `Shape::text()`.
   - Keep install-time validation (`MAX_BYTES`, `query.check()`, `split`, `LocalQuery::new` with parameter types, array-column rejection), and lift the artificial `''` / `\'` rejection in live query text.
4. Keep `frt-sim/tests/fdb_facts.rs::live::a_view_has_no_parameters` for SQL DDL and add a fact test verifying `create_in_memory_view_params` matches parameterized `SELECT`.
5. Update D2 in [store_s2_plan.md](../plans/store_s2_plan.md#4-decisions-and-one-change-in-fdb) (`shape.rs` no longer rewrites values into SQL text; Phase C still extracts list filter conditions for `contents = none` sources).

**Done when**

- `Group::add` and `Group::change` neither invoke `sqlparser` nor spawn a 256 MiB stack thread;
- the 100,000-random-value equivalence test in [shape_tests.rs](../crates/frt-store/src/shape_tests.rs) passes via `create_in_memory_view_params` (including `NULL`, `-0.0`, `NaN`, `-NaN`, `+/-Infinity`, quotes, `''`, `\'`, `--` comments, `; DROP TABLE`, NUL bytes, and invalid UTF-8 bytes);
- a live query whose own SQL text contains `''` or `\'` is accepted at installation and works end-to-end.

---

## 5. Structured rights and cancellable index builds

**Depends on:** fdb P4 (FI-34).

**Today (S1).**
- [grant.rs](../crates/frt-store/src/grant.rs) builds `GRANT SELECT (...) ON "..." TO app_1 WHERE ...` strings and calls `with_deep_stack` ([deep.rs](../crates/frt-store/src/deep.rs)) to parse-and-reprint app-supplied row conditions to guard against SQL injection into `Database::change_rights(&[&str])`.
- [own.rs](../crates/frt-store/src/own.rs) (`Own::create_index`) formats `"CREATE INDEX ... ON ... (...)"` into a temporary `SqlSession` only because `Database::create_index` cannot take a `CancelToken`.

**Change in FRT.**
1. In [grant.rs](../crates/frt-store/src/grant.rs) and [own.rs](../crates/frt-store/src/own.rs): build `Vec<fdb::TableGrantSpec>` (and `[Action::CreateView]`) directly from `Grant` and call `db.set_user_grants(&app.user(), &db_actions, &table_grants)` (and `db.apply_rights(&[RightsStatement::DropUser(...)])` on removal).
2. Remove `parse_and_print`, `with_deep_stack`, and `GRANT ... WHERE ...` string splicing from [grant.rs](../crates/frt-store/src/grant.rs) (`deep.rs` remains used by `statement.rs` and `app_schema.rs` for `sqlparser` AST walks).
3. In [own.rs](../crates/frt-store/src/own.rs): replace `Own::create_index`'s SQL string and temporary `SqlSession` with `self.store.db().create_index_with_cancel(name, table_id, column_indices, false, token)`.

**Done when**

- `grant.rs` constructs zero `GRANT`/`REVOKE`/`CREATE USER` SQL strings and does not call `with_deep_stack`;
- `own.rs::create_index` builds indexes directly via `create_index_with_cancel` without constructing SQL or opening a `SqlSession`;
- all existing `rights_tests`, `crash_tests`, `housekeeping_tests`, and adversarial condition injection tests pass.

---

## 6. Direct reopen, writable-space, and checkpoint-truncation APIs

**Depends on:** fdb P1 (FI-29, FI-40).

**Today (S1).**
- [own.rs](../crates/frt-store/src/own.rs):
  - `Own::maintain` runs a speculative `self.store.db().checkpoint()` after *every* `Error::Io` solely to probe whether `Syncs::failed` was tripped.
  - `Own::size()` hardcodes `const FDB_RESERVE_PAGES: u64 = 128;` and `limit / 10` to guess fdb's admission ceiling.
  - `Own::checkpoint()` guesses whether WAL was truncated via `log_bytes() <= log_written() - before`.

**Change in FRT.**
1. In [own.rs](../crates/frt-store/src/own.rs):
   - Delete the speculative `checkpoint()` probe on `Error::Io` in `Own::maintain`; check `self.store.db().needs_recovery()` (alongside `observe_fdb_error` on immediate `Error::RecoveryRequired`).
   - Delete `FDB_RESERVE_PAGES` and read `size.writable_bytes` directly from `db.stats().size` in `Own::size()`.
   - Replace `Own::checkpoint()`'s byte-difference heuristic with `self.store.db().checkpoint_with_outcome()?.wal_truncated`.

**Done when**

- [failed_sync.rs](../crates/frt-store/tests/failed_sync.rs) passes at all 27 fault-injection points with zero speculative `checkpoint()` calls on `Error::Io`;
- `FDB_RESERVE_PAGES` and the `log_bytes <= log_written - before` formula are deleted;
- all `housekeeping_tests` and `reopen_tests` pass.

---

## 7. Remove query-gating for WAL truncation and drops

**Depends on:** fdb P6 (FI-27).

**Today (S1 / Y2).**
- [housekeeping.rs](../crates/frt-store/src/housekeeping.rs) gates `Task::Drop` and `Task::Checkpoint` retry on `!state.queries` (`sleep.is_over(..., state.queries)`), so an app keeping overlapping queries open stalls index drops and WAL truncation indefinitely (211 MB / 30 s in S1).
- [join.rs](../crates/frt-sync/src/join.rs) wraps `drop_subscription(..., OnDrop::Drop)` in `drop_subscription_with_retry`, a `500 × 2 ms` sleep loop matching `err.to_string().contains("while transactions are active")`.

**Change in FRT.**
1. In [housekeeping.rs](../crates/frt-store/src/housekeeping.rs):
   - Stop waiting for `!state.queries` before `Task::Checkpoint` and `Task::Drop` (keep `state.gap` only for `VACUUM`, which still depends on MVCC read timestamps).
   - Update `an_index_is_dropped_once_no_query_is_open` and `a_new_log_begins_after_the_last_query` in [housekeeping_tests.rs](../crates/frt-store/src/housekeeping_tests.rs) to assert that both index drops and WAL truncation succeed *while* a read query stays open, and that the open query still returns its complete snapshot without errors.
2. In [join.rs](../crates/frt-sync/src/join.rs): delete `drop_subscription_with_retry` (and any string matching on `"while transactions are active"`); call `db.drop_subscription(&sub_name, OnDrop::Drop)` directly (or handle typed `fdb::Error::TransactionsActive` only if a concurrent writer on that same table can occur).

**Done when**

- continuous overlapping read queries by a hostile app do not grow `wal.log` unboundedly or delay dropping unused indexes in [hostile.rs](../crates/frt-store/tests/hostile.rs) and `housekeeping_tests`;
- space joins drop their temporary subscription tables without sleep-retry loops while unrelated spaces and read queries are active.

---

## 8. Remove stream cancel workaround, stale-error caveat, and lookahead

**Depends on:** fdb P1 (FI-30, FI-32) and P8 (FI-39).

**Today (S1 / S2 Phase A).**
- [reader.rs](../crates/frt-store/src/reader.rs):
  - `next_batch()` carries a manual post-poll check (`if call.token.is_cancelled() { return Err(fdb::Error::Cancelled); }`).
  - `Begun::second` keeps one-batch lookahead so queries whose final batch exhausts byte credit (`allowed <= 0`) do not stay `Paused` until `query_open_time` timeout (documented in [improvements_for_fdb1_results.md](../plans/improvements_for_fdb1_results.md#f--remove-lookahead-only-if-the-reader-still-works)).
- [app.rs](../crates/frt-store/src/app.rs) logs `"Last error of the session"` with a caveat that `last_original_error()` may be stale from an earlier call on the pooled session.

**Change in FRT.**
1. After P1 (FI-30, FI-32):
   - Remove the redundant `if call.token.is_cancelled()` post-check in `reader.rs::next_batch` (keep the existing cancellation stress tests to confirm `SqlBatchStream` always returns `Error::Cancelled`).
   - Update the stale-error comments in `app.rs` and `own.rs` (`last_original_error()` now strictly reflects the immediately preceding call).
2. After P8 (FI-39):
   - Switch `reader.rs` from `stream.next_batch()` + `Begun::second` lookahead to `stream.next_batch_with_eof()`: when `eof == true`, mark the query `Over` immediately (releasing the MVCC snapshot and open slot without extra byte credit).
   - Re-run all Phase F decision tests from [improvements_for_fdb1_results.md](../plans/improvements_for_fdb1_results.md#f--remove-lookahead-only-if-the-reader-still-works) (zero rows, single batch exhausting credit, oversized final batch, paused multi-batch, revocation mid-stream).

**Done when**

- `Begun::second` lookahead and the manual post-poll `is_cancelled()` check are deleted from `reader.rs`;
- all exact-credit, oversized-final-batch, revocation, and cancellation tests in `query_tests` and `rights_tests` pass.

---

## 9. Bulk sync step limits and hot-path write APIs

**Depends on:** fdb P3 (FI-33), P5 (FI-36), P7 (FI-37), P8 (FI-38).

**Today (S1 / S2 / Y3).**
- S2 cannot raise view step limits on bulk sync or join commits because `OwnedTransaction::set_view_step_limit` disabled `in_memory_view_user_limit_step_ms`.
- [app.rs](../crates/frt-store/src/app.rs) (`Checker::read`) runs a prepared SQL `SELECT` per key lookup; `Checker::delta` and [tx_fdb.rs](../crates/frt-sync/src/tx_fdb.rs) (`write_portion`) allocate Arrow `RecordBatch`es via `rows_to_record_batch` and re-resolve `ingest_target` / `list_indexes` on every portion.

**Change in FRT.**
1. **Bulk sync step limits (FI-33, for S2 + Y3):** on large sync catch-up or join commits (e.g., 5,000-row imports), call `txn.set_view_step_limits(Some(bulk_per_view), Some(bulk_per_user))` so legitimate bulk commits do not evict healthy views while still capping each hostile app's aggregate view time.
2. **User-scoped point gets and direct row-slice Z-sets (FI-38, when write CPU profiles warrant it):**
   - Replace `Checker::read`'s per-key prepared SQL in [app.rs](../crates/frt-store/src/app.rs) with `session.get_by_key` / `get_many_by_key`.
   - Replace `rows_to_record_batch` + `apply_zset` / `check_zset` in `Checker::delta` ([app.rs](../crates/frt-store/src/app.rs)) and `write_portion` ([tx_fdb.rs](../crates/frt-sync/src/tx_fdb.rs)) with `check_zset_rows` / `apply_zset_rows`, caching `IngestTarget` while `is_valid()` holds.
3. **Measure in S2 Phase F (FI-36, FI-37, FI-38):**
   - Verify filtered totals/joins/`DISTINCT`/`LIMIT` views open in `< 20 ms` p99 on 10M-row tables (FI-36).
   - Verify concurrent single-row commit p99 stays well below `1 s` during a 10M-row index build and the following checkpoint (FI-37).
   - Verify single-row write CPU (without `fsync`) drops below the S1 ~0.42 ms baseline and all S1/S2 twin tests (`--test twins`) pass with zero hidden-row/column leakage (FI-38).

**Done when**

- bulk sync commits with `set_view_step_limits` evict only an offending app's views while keeping other apps' views live;
- S1/S2 twin tests, `--test apps`, `--test live`, and S2 Phase F measurements pass against the updated APIs.
