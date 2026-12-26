# Implementation plan: the app library, first step

- **Specification:** [app library](../specs/frt_app.md), sections 2 to 5 and step A1 of its [order of work](../specs/frt_app.md#10-order-of-work); [runtime design](../specs/frt_design_v1.md), sections 7, 8, 9.4 and 10. Part of step 1 of the [runtime design](../specs/frt_design_v1.md#13-order-of-work)
- **Query engine:** `fdb-query` from the latest `main` of `fdb` (checked at `e2eed3d` in `Cargo.lock`). `frt-app` never depends on `fdb`'s storage crate
- **Results:** record them in `app_a1_results.md` in this directory
- **Decided:** D1 to D6 ([section 4](#4-decisions)), accepted on 2026-12-25
- **Waiting on you:** nothing
- **Changed on 2026-12-26:** parameters of a `live_query!` are allowed everywhere, also inside a `JOIN`, after D2 of the [plan for live queries](store_s2_plan.md#4-decisions-and-one-change-in-fdb). After D4 there, the store no longer checks keys, so `live_query!` does it ([phase C](#7-c--proc-macros-schema-queries-live_query-query-local_view)), and two rows with the same key in a snapshot end the query ([phase A](#5-a--countedbtree-and-livetable)). A `local_view!` can no longer name a table of `schema.sql`, because the app does not have its rows ([phase C](#7-c--proc-macros-schema-queries-live_query-query-local_view))

## 1. Goal

Three crates — `frt-app-schema`, `frt-app-macros` and `frt-app` — that give an app compile-time checked queries and local views, Arrow-backed `LiveTable`s with key and position indexes, incremental DBSP views inside the app (`fdb-query`), and staged commands with automatic precondition tracking, all without UI or IPC.

**Done when**

- for random snapshots, deltas, resets and compactions, a `LiveTable` always equals the query's rows, order, positions and changed-column masks,
- for random queries, parameters, deltas and staged edits, a `local_view!` in the app always equals the same SQL query run on real `fdb`,
- wrong table names, wrong column names, mismatched types, `ORDER BY` without `LIMIT` in a live query, missing `key:` or one that is not unique, missing `window:` on a `large` table, and refused SQL statements in `#[command]` all fail to compile with clear errors,
- every planted mistake of [phase F](#10-f--prove-that-it-holds) is found, and performance on real Arrow columns is measured against the targets of [section 4 of the spec](../specs/frt_app.md#42-applying-a-bundle).

| Part of this step | Not part of it | Comes in |
| --- | --- | --- |
| `schema.sql` parsing, `schema!`, `queries!`, `live_query!`, `query!`, `local_view!` | `frt build` package signing and writing `queries.sql` files | A2 |
| `LiveTable`, `CountedBTree`, chunk compaction, background rebuild, `window:` | UI elements, bindings, held rows, scrolling | UI U1, U3 |
| In-app DBSP (`LocalViewTable`) over live queries and staged key edits | Shared-memory IPC transport and live groups from store | Store S2, IPC |
| `Stage`, `#[command]`, `ensure!`, read-set -> `expect`, `tx.sql`, `preview`, opt-in retry | Drafts, session state, undo history | A3 |
| In-process `Backend` adapter to `frt-store` S1 for end-to-end tests | `frt test` two-device shuffler, `frt run`, `frt inspect`, `frt check` | A2, A4 |

| Phase | Content | Depends on |
| --- | --- | --- |
| **A** | `CountedBTree` and `LiveTable` (Arrow chunks, compaction, background update, `window:`) | |
| **B** | `schema.sql` parser, named parameter translation, split-predicate and DML checks (`frt-app-schema`) | |
| **C** | Proc-macros (`schema!`, `queries!`, `live_query!`, `query!`, `local_view!`) | A, B |
| **D** | Runtime `LocalViewTable` (`fdb-query` DBSP, staged overlays, error rebuild, views over views) | A, C |
| **E** | `Stage`, `#[command]`, read-set `expect` tracking, sequential command thread, opt-in retry | B, C |
| **F** | Random bundles, random local views vs `fdb`, compile-fail tests, planted mistakes | A to E |
| **G** | Measurements (real Arrow `LiveTable`, `LocalView`, binary size) and decision | F |

A and B are independent. D and E can proceed in parallel once C is done.

## 2. What was checked beforehand

I inspected `fdb-query` (`e2eed3d` in `Cargo.lock`), `frt-store`'s `batch.rs` and `statement.rs`, and `frt-sync`'s `apply.rs`.

| Fact | Consequence |
| --- | --- |
| **`fdb-query`'s documented public API is only `local`, `types`, `error` and `exec::batch::ExecBatch`** (everything else is `#[doc(hidden)]` for `fdb`) | `frt-app` and `frt-app-macros` depend only on those four modules plus `sqlparser` 0.64 and `arrow-*` `60.2.0` ([D2](#4-decisions)) |
| **`LocalQuery::new(tables, param_types, sql)` validates SQL with no rows in ~0.05–0.1 ms,** returns exact `columns()` (`name`, `DataType`, `nullable`) and `inputs()`, enforces parameter types strictly, and rejects `ORDER BY` without `LIMIT` | Covers compile-time validation for `live_query!` and `local_view!` directly; for one-off `query!` with bare `ORDER BY`, appending a synthetic `LIMIT 1` during validation lets `LocalQuery::new` type-check every expression too |
| **`LocalTable` names are matched in lower case** for unquoted SQL identifiers, and `fdb-query` uses positional `$1`, `$2` parameters rather than `$list.space` | Macros translate named parameters (`$text`, `$list.space`) to positional `$1`, `$2` (via `sqlparser::tokenizer`, skipping strings/comments) and register input `LocalTable` names in lower case |
| **`LocalView` does not verify that a `-1` row existed in its input** (an unmatched `-1` leaves a negative weight that fails `rows()`), **keeps `LocalChanges` memory charged to `LocalLimits` until dropped,** requires `memory_bytes` in `1 MiB..=4 GiB` (~3× input size during `create`), and **stays at its old state after an `apply` error** | `LocalViewTable` tracks the exact effective row per key across base `LiveTable` + `Stage` overlays so deltas are always exact Z-sets, drains and drops `LocalChanges` immediately, and marks a view stale for rebuild after any `apply` error ([D6](#4-decisions)) |
| **Separate Rust proc-macro invocations cannot inspect types produced by another macro call** | Provide a module-level `queries! { ... }` block (matching `src/queries.rs` in the spec) so `local_view` can reference `FROM OpenTasks` at compile time without repetition, plus standalone macros with `const` schema checks ([D3](#4-decisions)) |
| **`frt-store` S1 requires `UPDATE` rights on every `Op::Update` step even when `set` and `add` are empty** ([store S1 results](store_s1_results.md#decided-while-building-2)) | `Stage` attaches read columns as `expect` on modified (`update`/`delete`) rows and does **not** emit no-op `Op::Update` steps on read-only rows ([D4](#4-decisions)) |
| **`fdb-query`, `sqlparser` 0.64, `arrow-*` 60.2.0, `syn`, `quote` and `proc-macro2` are all already in `Cargo.lock`** | Zero new external crates are needed; compile-fail checks run via `compile_fail` doctests and a small `cargo check` test harness |

**Not checked:** `LiveTable` timings when reading real Arrow columns (`StringViewArray`, `Int64Array`, null bitmaps) instead of bare keys — the benchmark in [appendix A of the spec](../specs/frt_app.md#appendix-a-measurements) measured only `HashMap` + `CountedBTree` (measured in phase G).

## 3. Structure

```text
frt/crates/
  frt-app-schema/              schema.sql parser & SQL analyzer (used by macros and runtime)
    src/lib.rs                 AppSchema, TableDef, ColumnDef, SyncMode, LargeFlag
    src/parse.rs               schema.sql -> AppSchema + Vec<fdb_query::local::LocalTable>
    src/params.rs              $name / $a.b -> $1, $2 translation and parameter type checks
    src/split.rs               detect extractable WHERE predicates (col = $i, IN, BETWEEN)
    src/dml.rs                 compile-time DML checks for tx.sql(...) (matching frt-store)
  frt-app-macros/              proc-macro crate (frt-app-schema + fdb-query + syn/quote)
    src/lib.rs                 schema!, queries!, live_query!, query!, local_view!, #[command]
    src/schema.rs              typed table accessors for Stage + include_bytes! rebuild tracking
    src/query.rs               live_query!, query!, local_view!, queries! codegen & errors
    src/command.rs             #[command] struct/trait codegen, done_when, retry, tx.sql checks
  frt-app/                     app runtime library (fdb-query + arrow-* + frt-app-macros; NO fdb)
    src/lib.rs                 Row, Bundle, Version, ChangedRow, Backend trait, ensure!
    src/btree.rs               CountedBTree<K, V> (node capacity 64, O(log n) index <-> key)
    src/table.rs               LiveTable<R>: Arrow chunks, <64 KiB copy, <25% compaction
    src/window.rs              WindowedLiveTable<R> for `window:` queries on large tables
    src/background.rs          PreparedUpdate worker for >1,000 changed rows / >10,000 snapshots
    src/local.rs               LocalViewTable<R>: LocalView, staged overlay tracker, error rebuild
    src/stage.rs               Stage, read-set -> expect, RowStep/SqlStep -> ChangeBatch, preview
    src/command.rs             Command trait, DoneWhen, sequential command runner, opt-in retry
    src/store_backend.rs       in-process Backend adapter for frt-store (feature = "in-process-store")
    tests/compile_fail.rs      wrong table/column/type, bare ORDER BY, missing key/window, bad DML
    tests/in_process.rs        commands + live tables + local views on a real frt-store
  frt-sim/
    src/app.rs                 random bundles for LiveTable & random local views vs fdb
    examples/app_times.rs      LiveTable, LocalView and command benchmarks
```

**Data flow in A1 (one version per frame):**

```text
Backend (in-process frt-store now, IPC LiveGroup later)
   │  Bundle { version, Snapshot | Delta(ExecBatch) | Reset }
   ▼
LiveTable<R>  ──(exact Z-set delta + Stage overlay)──▶  LocalViewTable<R>  ──▶  LiveTable<R2>
   │  by_key + CountedBTree order + changed_columns
   ▼
Row<'a> borrows Arrow buffers directly (compiler prevents holding across next bundle)
```

## 4. Decisions

D1 to D6 were accepted on 2026-12-25.

| # | Decision | Why | Otherwise |
| --- | --- | --- | --- |
| **D1** | **Annotate `schema.sql` tables with PostgreSQL `WITH (...)` options** (e.g. `WITH (sync = 'ordered', large = true)`) | Valid SQL parsed natively by `sqlparser` 0.64 (`PostgreSqlDialect`) with no custom SQL grammar fork | Custom non-SQL syntax requiring a hand-rolled lexer/preprocessor |
| **D2** | **Depend only on `fdb-query`'s documented public API** (`local`, `types`, `error`, `ExecBatch`), never `fdb` storage or `#[doc(hidden)]` internals | Matches `fdb-query`'s contract; keeps apps small and shields `frt-app` from internal `fdb` refactors | Break on every internal `fdb` refactor |
| **D3** | **Support a module-level `queries! { ... }` block so `local_view` reads `live_query` / other `local_view` outputs at compile time**, plus standalone macros with `const` schema assertions | Separate Rust proc-macro calls cannot read each other's generated types; `src/queries.rs` already groups queries in one file | Fragile `build.rs` scanning of `.rs` source files |
| **D4** | **`Stage` puts read columns into `expect` on modified (`update`/`delete`) rows only; never synthesizes no-op `Op::Update` on read-only rows** | `frt-store` S1 requires `UPDATE` rights for every `Op::Update` step, even with empty `set`/`add`; read-only tables (e.g. `lists`) would otherwise fail permission checks. Explicit `expect_unchanged(id)` handles cross-row checks on writable tables | Reading a read-only table inside a command would fail with `Denied` |
| **D5** | **Use a `Backend` trait in A1 with an in-process `frt-store` adapter** (`feature = "in-process-store"`) | Lets A1 test real queries, views and commands end-to-end without waiting for Store S2 or IPC, and swaps cleanly to an IPC backend later | Block A1 until Store S2 and IPC are both finished |
| **D6** | **`LiveTable` stores `Arc<RecordBatch>` chunks; `LocalViewTable` drains and drops `LocalChanges` immediately** | `Arc<RecordBatch>` works with heap batches today and zero-copy `frt-ipc` shared-memory Arrow buffers tomorrow; dropping `LocalChanges` promptly keeps the `LocalView` memory pool from filling up | Retained `LocalChanges` would exhaust `LocalLimits::memory_bytes` |

## 5. A — `CountedBTree` and `LiveTable`

1. Create `crates/frt-app` (depending on `fdb-query`, `arrow-array`, `arrow-buffer`, `arrow-data`, `arrow-schema`; no `fdb` dependency).
2. Write `btree.rs`: `CountedBTree<K, V>` with leaf/internal block size up to 64 entries (matching [appendix A of the spec](../specs/frt_app.md#appendix-a-measurements)):
   - `insert(key, val)`, `remove(&key)`, `get_at(pos: usize) -> Option<(&K, &V)>`, `position_of(&key) -> Option<usize>`, `range(...)`, `len()`.
   - Keys are ordered by `(OrderKey, RowKey)` using a total order (`OrdValue` wrapper: `NULL` sorts consistently, floats use `f32::total_cmp` / `f64::total_cmp` so `-0.0` and `NaN` never panic).
   - Debug/test invariant checker verifying every node's subtree count, sorted order and fill factor.
3. Write `table.rs`: `LiveTable<R: Row>`:
   - `Row` trait: `Key`, `OrderKey`, `Borrowed<'a>`, column count, `borrow(batch: &'a RecordBatch, row: usize) -> Self::Borrowed<'a>`, `key_at`, `order_key_at`, `changed_columns(old_batch, old_row, new_batch, new_row) -> ColumnMask`.
   - **Chunks and memory management:**
     - `SMALL_BATCH_BYTES = 64 * 1024`: incoming batches smaller than 64 KiB are copied into an owned app-memory chunk at once and their `BatchId` is placed straight into `released_batches` for the next `Take`. Larger batches stay as `Arc<RecordBatch>` zero-copy chunks.
     - Tracks `live_rows` and `total_rows` per chunk. When `live_rows * 4 < total_rows` (`< 25%` live), compacts surviving rows into a fresh owned chunk and releases the old chunk's `BatchId`.
   - **Bundle application (`apply_bundle(&mut self, bundle) -> ChangeSummary`):**
     - `Snapshot` / `Reset`: replaces all chunks, rebuilds `by_key` and `order`, marks all prior chunk `BatchId`s released.
     - `Delta(ExecBatch)`: groups `-1` and `+1` rows by `R::Key` regardless of row order within the batch so `-1 old, +1 new` always produces a single `ChangedRow::Updated { key, columns: ColumnMask }` (or no event if identical), `+1` alone produces `Inserted`, and `-1` alone produces `Removed`.
     - Borrowing `get(&self, &key) -> Option<R::Borrowed<'_>>` and `at(&self, pos) -> Option<R::Borrowed<'_>>` binds the row lifetime to `&self`, so Rust statically forbids keeping a row across `apply_bundle(&mut self, ...)`.
     - **Two rows with the same key (`DuplicateKey`):** in a `Delta`, the table needs a snapshot, as after every error. In a `Snapshot`, the declared key is wrong, so whoever feeds the table ends the query and reports the query, its key and the value that occurs twice. It never asks for another snapshot, because that would fail again and again. The rows on the screen stay.
4. Write `background.rs`: for bundles with `> 1,000` changed rows or snapshots with `> 10,000` rows, `prepare_update` builds the next `by_key` / `order` on a worker thread while the old `LiveTable` remains readable, returning a `PreparedUpdate` swapped in O(1) via `commit_prepared`.
5. Write `window.rs`: `WindowedLiveTable<R>` for `window:` queries on `large` tables — tracks the active range `[low, high]` around the requested visible viewport + prefetch margin, emits range changes on scroll, and pairs with the companion total-count value.

**Exit check.** `CountedBTree` matches a sorted `Vec` across 100,000 random insert/remove/position operations and passes its structural invariant check at every step. `LiveTable` matches a reference `BTreeMap` across random `Snapshot`, `Delta` (including unordered `-1`/`+1`, cancelling edits, `NULL`s, `-0.0`, `NaN`) and `Reset` sequences; batches `< 64 KiB` release their `BatchId` immediately; chunks below 25% live compact and release; background swap produces identical state to synchronous apply; a snapshot with a key that occurs twice is reported as such and leaves the rows as they were; a `compile_fail` doctest confirms a `Row<'a>` cannot outlive `apply_bundle`.

## 6. B — `schema.sql` parser and query analyzer

1. Create `crates/frt-app-schema` (depends on `fdb-query` and `sqlparser` 0.64).
2. Write `parse.rs`:
   - Parses `schema.sql` with `sqlparser` (`PostgreSqlDialect`).
   - Extracts each table's columns, `fdb_query::types::DataType`, `nullable`, `PRIMARY KEY`, `UNIQUE`, `DEFAULT`, max text length (`VARCHAR(N)`), and `WITH (sync = 'ordered' | 'merge:counter' | 'merge:set' | 'merge:field' | 'merge:text' | 'app' | 'none', large = true | false)`.
   - Refuses unsupported table constructs (missing primary key, shared table whose primary key does not start with `space`, unknown sync mode, duplicate table/column names) with errors pointing at the table/column name.
   - Converts `AppSchema` into `Vec<fdb_query::local::LocalTable>` for `LocalQuery::new`.
3. Write `params.rs`:
   - Uses `sqlparser::tokenizer::Tokenizer` to find named parameters (`$name`, `$struct.field`) outside string literals and comments, replacing them deterministically with positional `$1`, `$2`, ... and verifying every declared parameter is valid and mapped to a `DataType`.
4. Write `split.rs`:
   - Decides how the store follows a `live_query!`, as in [store section 4.2](../specs/frt_store.md#42-one-view-for-many-parameters). For a list (one table, only columns, expressions and `WHERE`), it records the conditions that the store takes out: `=`, `IN`, `BETWEEN`, `<`, `<=`, `>` and `>=` between a column and parameters of the same type, except floating-point numbers. All other queries get a view for each set of values.
   - Parameters are allowed everywhere, also inside a `JOIN`. Only a parameter alone in `ORDER BY` or `DISTINCT ON` is refused, because its value would mean the position of a column.
   - The store uses the same function in [phase C of S2](store_s2_plan.md#7-c--lists-without-a-view).
5. Write `dml.rs`:
   - Parses `INSERT`, `UPDATE` and `DELETE` strings from `tx.sql(...)` against `AppSchema` using the exact refusal rules of `frt-store/src/statement.rs` (`MERGE`, `TRUNCATE`, `ON CONFLICT`, `UPDATE ... FROM`, `DELETE ... USING`, `WITH`, `RETURNING`, changing a key column, multiple statements), and validates all referenced tables, columns and parameter types through `LocalQuery::new` via the same `SELECT` rewrite.

**Exit check.** Valid `schema.sql` files parse into `LocalTable`s that bind in `LocalQuery::new`. Named parameters inside string literals (`'cost is $10'`) are untouched, while `$list.space` translates cleanly. A live-query parameter alone in `ORDER BY` or `DISTINCT ON`, missing `space` in shared primary keys, unknown columns in `tx.sql(...)` and every refused DML kind produce clear, specific errors.

## 7. C — Proc-macros (`schema!`, `queries!`, `live_query!`, `query!`, `local_view!`)

1. Create `crates/frt-app-macros` (proc-macro crate depending on `frt-app-schema`, `fdb-query`, `syn`, `quote`, `proc-macro2`).
2. `schema!("schema.sql")`:
   - Reads `schema.sql` relative to `CARGO_MANIFEST_DIR` and emits `const _: &[u8] = include_bytes!(...);` so Cargo recompiles whenever `schema.sql` changes.
   - Emits typed key structs, table descriptors, and typed `Stage` accessors (`tx.tasks().get(id)`, `.insert(...)`, `.update(id, |t| ...)`, `.add(id, |t| t.votes, 1)`, `.delete(id)`).
3. `live_query!`, `query!`, `local_view!` and module-level `queries! { ... }`:
   - **`live_query!`:**
     - Translates named parameters, runs `LocalQuery::new` against `schema.sql` tables.
     - If SQL contains top-level `ORDER BY` without `LIMIT`, emits a tailored compile error: `"ORDER BY without LIMIT is not allowed in live_query!; use `order: <column>` instead"`.
     - Requires `key: (...)`; verifies every `key:`, `order:` and `window:` column exists in `LocalQuery::columns()`.
     - Refuses a `key:` that `schema.sql` does not prove to be unique, and names the columns that are missing. **Fixed** columns are those that `WHERE` compares with one parameter or constant by `=`, in parts connected by `AND`:

       | Query | The key is unique if |
       | --- | --- |
       | One table, without `GROUP BY` | together with the fixed columns, it contains the primary key, or a `UNIQUE` whose columns cannot be `NULL`. So `key: (id)` is right with `WHERE space = $list.space` |
       | With `GROUP BY` | it contains all grouping columns that are not fixed |
       | A total without `GROUP BY` | always, because there is only one row |
       | Joins, `UNION` and everything else | often not provable, so it is accepted. If it is wrong, the query ends as described in [phase A](#5-a--countedbtree-and-livetable) |

       A column counts only if the result contains it unchanged, also under another name. In a `local_view!`, the `key:` of a query that it reads counts as the primary key.
     - If any input table (`LocalQuery::inputs()`) is marked `large` in `schema.sql`, requires `window: <col>` (compile error otherwise).
     - Runs `split.rs` to verify parameter positions and emit static query registration metadata (`SQL`, parameter types, split predicates, key/order columns, `LocalTable` output schema).
     - Generates the params struct, zero-copy `Row<'a>` accessor (returning `&'a str` / `&'a [u8]` / primitives, wrapped in `Option<T>` iff `ColumnMeta::nullable`), `Key` and `OrderKey` types, and `Row` trait impl.
   - **`query!`:** validates one-off `SELECT`s (allowing `ORDER BY` without `LIMIT` by appending a synthetic `LIMIT 1` during `LocalQuery::new` type-checking) and generates params + `Row<'a>`.
   - **`local_view!`:**
     - Inside `queries! { ... }`, automatically receives the output `LocalTable`s of all preceding `live_query` and `local_view` declarations, checking `FROM OpenTasks` and views-over-views at compile time via `LocalQuery::new`.
     - Refuses a table of `schema.sql`, because the app does not have its rows. The error suggests a `live_query!`.
     - Standalone `local_view!` needs an explicit `from OpenTasks(col: Type, ...)` clause and emits a `const` assertion comparing that signature against `OpenTasks::OUTPUT_SCHEMA` so any drift fails to compile.
4. Error quality ([spec section 9.1](../specs/frt_app.md#91-developers-outside-the-team)): point every compile error directly at the offending SQL literal or identifier span, naming both the cause and how to fix it.

**Exit check.** Example queries from [frt_app.md](../specs/frt_app.md) (`OpenTasks`, `AllEvents` with `window:`, `Found` local view over `OpenTasks`) compile cleanly and generate working `Row<'a>` types. `tests/compile_fail.rs` verifies compile errors (with helpful messages) for: wrong table name, wrong column name, wrong parameter type, `ORDER BY` without `LIMIT`, missing `key:`, a `key:` that is not unique (one table without `space`, and a total without one of its grouping columns), missing `window:` on a `large` table, parameter alone in `ORDER BY` in `live_query!`, and schema drift in standalone `local_view!`. A key with a fixed column, one from a `UNIQUE`, and one of a join compile.

## 8. D — Runtime `LocalViewTable` (DBSP in the app)

1. Write `local.rs` in `frt-app`:
   - `LocalViewTable<R>` wraps `fdb_query::local::LocalQuery`, `fdb_query::local::LocalView`, `LiveTable<R>` (its output), `LocalLimits` (default 32 MiB, >= 1 MiB), and a per-input **effective-row map** for staged overlays.
   - **Bootstrap (`create`):** loads initial rows from each source `LiveTable` (applying any currently staged edits on top!) into `LocalView::create`, drains `LocalView::rows()` into the output `LiveTable<R>`, and drops `LocalChanges` immediately.
   - **Incremental update (`apply`):**
     - Accepts base deltas from source `LiveTable`s and/or staged key-edit changes from open `Stage`s.
     - Computes exact net Z-set deltas (`-1` only for rows currently present in the effective input, `+1` for new/updated rows; cancelling base-commit + stage-drop emits nothing!).
     - Calls `LocalView::apply`, drains `LocalChanges` immediately into the output `LiveTable<R>`, drops `LocalChanges`, and returns the output `ExecBatch` delta so downstream `LocalViewTable`s (views over views) can consume it at the same `Version`!
   - **Error handling and rebuild:** if `LocalView::apply` fails (e.g. `MemoryLimitExceeded`, division by zero), leaves the output `LiveTable<R>` at its previous version, marks `stale = true`, reports the error, and refuses to apply further deltas until `rebuild()` creates a fresh `LocalView` from the current source snapshots. If `create` or `rebuild()` fails with `DuplicateKey`, the view ends and is not built again.
   - **Parameter updates (`set_params`):** builds a new `LocalView` with the new parameter values (supporting an `Arc<AtomicBool>` cancel token so typing a new search letter cancels an in-flight background rebuild for a slow join).
   - **Multiple views in one frame:** `LocalViewSet` updates all views in topological order for one `Version` so a list and its local sum/filter always show the same version.

**Exit check.** Filter, `ILIKE` search, `GROUP BY` sum, `LIMIT`, join, and view-over-view `LocalViewTable`s match real `fdb` SQL results across random inserts, updates, deletes, staged edits, staged commits, staged cancels and parameter changes. Exceeding `LocalLimits` or triggering division by zero returns an error without corrupting the displayed rows, and `rebuild()` restores agreement with `fdb`. Cancelling a background rebuild stops cleanly with `Error::Cancelled`.

## 9. E — `Stage`, `#[command]` and the command runner

1. Write `stage.rs` in `frt-app`:
   - `Stage` collects key steps (`Insert`, `Update`, `Delete`, `Add`) and registered SQL steps (`sql(statement_id, params)`) for one space.
   - **Automatic read-set -> `expect`:** `tx.tasks().get(id)` reads through `Backend::get` (or earlier staged changes to that key in the same `Stage`) and returns a `TrackedRow` whose column accessors record `(table, key, column, observed_value)` whenever called.
   - When `commit()` (or `preview()`) builds a `ChangeBatch`:
     - For every modified (`Update` / `Delete`) row, only the columns that the command actually read become `expect` entries (never unread columns, and `add` columns are not put into `expect` unless explicitly read!).
     - Rows that were only read (never modified) do not emit `Op::Update` steps unless the command explicitly calls `expect_unchanged(id)` ([D4](#4-decisions)).
     - Key edits inside a long-lived `Stage` expose a live overlay (`StageOverlay`) consumable by `LocalViewTable` before commit.
   - `ensure!(cond, msg)` macro returns `Err(CommandError::Ensure(msg))` and drops the `Stage` without submitting anything.
2. Add `#[command]` to `frt-app-macros`:
   - A `?` needs a value whose type the macro can see. Values with names (`$id.space`) refer to the parameters of the command.
   - Parses `#[command]`, `#[command(done_when = Saved | Confirmed | Received | Agreed)]`, and `#[command(retry)]`.
   - Generates the plain-data command struct from the function's arguments after `tx: &mut Stage`, implements `Command`, and compile-time checks every `tx.sql("...", params)` literal inside the function body using `frt-app-schema/dml.rs`!
3. Write `command.rs` in `frt-app`:
   - `CommandRunner` executes commands sequentially on one background worker thread (sleeping on a condvar with 0 wakeups when idle).
   - On `Submitted::Conflict`: if `allow_retry()` is true (`#[command(retry)]`), re-runs the command with fresh reads up to **3 times** before returning `Conflict`; if false (the default), returns `Conflict` immediately.
4. Write `store_backend.rs` behind `feature = "in-process-store"`: implements `Backend` on top of `frt_store::app::App` (`get`, `submit`, `preview`, one-off `query`).

**Exit check.** `CompleteTask` and `ClaimTask` from [section 8 of the runtime design](../specs/frt_design_v1.md#8-how-application-code-is-organized) and [section 5 of the app spec](../specs/frt_app.md#5-commands) run end-to-end against a real `frt-store`: concurrent edits to unrelated columns succeed without conflict, concurrent claims on the same task conflict (`owner` was read), `add` increments never conflict, `ensure!` drops the stage without touching the store, `preview()` leaves the database byte-identical, `#[command(retry)]` retries at most 3 times while non-retry commands never retry, and `tx.sql` with a bad column or refused SQL fails to compile.

## 10. F — Prove that it holds

1. **Random `LiveTable` runs (`frt-sim --test app-table`).** 10,000 seeded runs of random `Snapshot`, `Delta` (unordered `-1`/`+1`, cancelling rows, duplicate sort keys, `NULL`s, `-0.0`, `NaN`, mixed small `<64 KiB` and large `>=64 KiB` batches) and `Reset` sequences, including background updates and `WindowedLiveTable` scrolling. After every bundle, assert rows, order, `at(pos)`, `position_of(key)`, `changed_columns`, released `BatchId`s, and chunk compaction match a simple `BTreeMap` reference.
2. **Random `LocalViewTable` vs real `fdb` (`frt-sim --test app-views`).** 2,000 seeded runs of random queries (filters, `ILIKE`, `GROUP BY` aggregates, `LIMIT`, 2-table joins, views over views) with random parameter changes, random base deltas, and interleaved staged edits (edit, edit again, commit, cancel, concurrent base change). After every step, run the exact same SQL on an in-memory/temp `fdb` database holding the effective rows and assert identical rows and weights.
3. **Compile-fail suite (`tests/compile_fail.rs`).** Runs automatically in `cargo test` covering all macro failure cases and verifying diagnostic clarity.
4. **Planted mistakes.** Build each into an isolated copy with its own `CARGO_TARGET_DIR` (plus an unaltered control copy). Every one must fail the tests or random runs:

   | # | Mistake |
   | --- | --- |
   | 1 | `CountedBTree` fails to update subtree count on split or merge |
   | 2 | `LiveTable` processes `+1` and `-1` in batch order without pairing updates by key |
   | 3 | `LiveTable` marks an unchanged column in `changed_columns` |
   | 4 | `LiveTable` skips copying batches `< 64 KiB` (fails to release their `BatchId`) |
   | 5 | `LiveTable` never compacts chunks below 25% live rows |
   | 6 | `CountedBTree` drops distinct keys that share an equal sort value |
   | 7 | `live_query!` accepts `ORDER BY` without `LIMIT` |
   | 8 | `live_query!` accepts a query on a `large` table without `window:` |
   | 9 | `live_query!` accepts a wrong column name or mismatched parameter type |
   | 10 | `LocalViewTable` sends `-1` for a row not present in the effective input |
   | 11 | `LocalViewTable` fails to cancel base commit + stage drop (double-applies a row) |
   | 12 | `LocalViewTable` continues applying deltas after an `apply` error without rebuilding |
   | 13 | `LocalViewTable` retains `LocalChanges` instead of draining and dropping it |
   | 14 | `Stage` puts unread columns of a `get()` row into `expect` |
   | 15 | `Stage` turns `add` into `set` |
   | 16 | `CommandRunner` retries a command without `#[command(retry)]`, or retries more than 3 times |

**Exit check.** 10,000 `app-table` runs, 2,000 `app-views` runs against real `fdb`, all `compile_fail` tests, and all `in_process` store tests pass. All 16 planted mistakes are found, and the unaltered control copy has zero findings.

## 11. G — Measure and decide

On an idle computer (`cargo run --release -p frt-sim --example app_times`):

1. **`LiveTable` on real Arrow columns** (key `(u64, u64)`, `Utf8View` title, `bool`, `i64` sort key):
   - Build from snapshot and apply 1, 100, 1,000 and 10,000 changed/moved rows in tables of 2,000, 10,000, 100,000 and 1,000,000 rows, plus `at(pos)` and `position_of(key)` lookup times and chunk compaction cost.
   - Compare with the index-only numbers in [appendix A of the spec](../specs/frt_app.md#appendix-a-measurements) and verify the 1,000-row / 10,000-row background-thread thresholds.
2. **`LocalViewTable` over 10,000 rows:** create and single-row apply (including draining into `LiveTable`) for `ILIKE` search, filter, `GROUP BY` sum, `LIMIT 50`, join with 50 lists, view-over-view, and staged edit overlay.
3. **Command path:** `Stage` read + update/add/SQL + submit against in-process `frt-store` (without disk sync, isolating app-library overhead).
4. **Binary size and compile time:** release binary size of a small example app linking `frt-app` (spec estimates ~15 MB added by `fdb-query`), and incremental compile time of `frt-app-macros` when `schema.sql` changes.
5. Write `app_a1_results.md`, and update [frt_app.md](../specs/frt_app.md) wherever anything differed.
6. **The design has to change before A2 or UI U1** if:
   - updating 1,000 changed rows in a 100,000-row `LiveTable` with real Arrow columns takes more than **4 ms** (or 100 rows more than **0.5 ms**),
   - creating an `ILIKE` search `LocalViewTable` over 10,000 rows takes more than **5 ms** or applying one changed row takes more than **0.2 ms**,
   - any random `LocalViewTable` diverges from real `fdb`, or
   - a compile-fail check compiles.

## 12. Checks for every phase

```sh
cargo update fdb
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features
cargo test --locked --all-targets --all-features
cargo test --locked --doc -p frt-app
cargo run --locked --release -p frt-sim -- --test app-table --runs 500   # from A
cargo run --locked --release -p frt-sim -- --test app-views --runs 200   # from D
```

- Check `cargo tree -p frt-app --no-default-features` contains `fdb-query` and **never** `fdb` (the storage crate).
- Copies with planted mistakes get their own `CARGO_TARGET_DIR`.
- Each phase leaves everything passing and is one commit.

## 13. Main risks

| Risk | Where it shows | Response |
| --- | --- | --- |
| Extracting keys and sort values from Arrow columns makes `LiveTable` much slower than the index-only benchmark | G, `app_times` | Downcast column arrays once per batch before the row loop; adjust the background-thread threshold if needed |
| Mismatched Z-set delta (`-1` for a missing row) when combining base bundles and `Stage` overlays | D and F, `app-views` | Track exact effective rows per key in `LocalViewTable` and assert zero negative weights in `rows()` |
| `frt-app-macros` linking `fdb-query` slows down incremental app builds | G, compile-time check | `fdb-query` builds once for the host target; keep `frt-app-macros` thin so app edits recompile only the app crate |
| Proc-macro error spans point to the whole macro instead of the bad SQL or identifier | C and F, `compile_fail.rs` | Preserve token spans on SQL literals, parameter names and clause identifiers |
| `LocalView` fails mid-session on OOM or division by zero and silently drifts behind `LiveTable` | D and F, error recovery tests | Force `stale = true` on any `apply` error and require `rebuild()` from current snapshots before applying newer deltas |
