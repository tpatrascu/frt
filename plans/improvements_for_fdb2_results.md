# Store and sync with fdb, part 6

## A — Dependency pair

Starting at FRT `64a2ab9`, `cargo update fdb` confirmed both `fdb` and
`fdb-query` at `aaaf375e8eb9a5eb0e42fac2c8459550326202f5` (through P5).
The two recovery fixtures use `RecoveryCause::PriorSyncFailure`. The sync
test covers both direct conversion and commit conversion. The production
matches remain exhaustive. WAL and index tests still assume pre-P6 behavior.

Checked the upstream definitions of `needs_recovery() -> bool`,
`DatabaseSize::writable_bytes: Option<u64>`, `checkpoint_with_outcome()`
and its `wal_truncated` flag, per-call `last_original_error()`, stream
cancellation, `always_buffer_logical_deltas`, lazy view budgets and all five
`MemoryLimitScope` variants. No local fdb changes are needed for A–C.

Formatting, the locked workspace check for all targets and locked Clippy
for all targets passed. The verification below uses this same lockfile.

## B — Recovery and pooled calls

Maintenance records the immediate error and checks `needs_recovery` on
I/O. The injected I/O test checks that no checkpoint record was written.
Space admission and checkpoint scheduling use the reported writable ceiling
and truncation outcome. SQL stream cancellation is checked by fdb. The
second batch remains until H. The host captures private causes before
rollback and session replacement.

- The focused reopen, housekeeping, statement, cancellation and pooled error
  tests passed (58 passed, one slow housekeeping test ignored). The same
  session reported a withheld division error, succeeded, then reported only
  the new cast failure.
- `failed_sync` passed all 18 log, five data and four directory failures.
  Each required one signal before any further submission. Both failures
  syncing a replacement log allowed continued writing without a signal.
  Process and power-loss copies passed replay in every case.
- Five further rounds of the three query cancellation and session reuse
  tests passed, including large sorts.

## C — First views and memory

The first-view interleaving starts with an uncommitted write, then opens
the view and its reader. The snapshot is empty. With buffering off the
commit returns `CdcConsumerRaced`. With it on the reader gets one row at
the commit timestamp and nothing more. A new store has no views. A real
host view remains inaccessible to app SQL.

Each app keeps its 64 MiB pool. Views share a 256 MiB ceiling by default,
independent of query execution memory. With the shared ceiling set to
64 MiB, 32 users each kept a view of one visible title open at the same
time. After the snapshots, fdb reported 4,243,712 bytes in use, 132,616
bytes in the fullest user pool and zero evictions. All 32 received the
subsequent insert as a delta. This small workload checks accounting.
Tuning for 1 and 16 apps with 20 queries each remains for S2 F.

All five allocation scopes were exercised. Global pressure returns
`Busy`. An individual statement, view or user pool exceeding its own limit
returns `TooLarge`. The two memory twins use the same visible rows and
different hidden users, allocations and global limits (64 and 80 MiB).
Both got only `Busy` for the query and `Ended(Busy)` for the live query.
After releasing pressure the same calls returned the expected aggregate
and snapshot.

The writer still allows three retries. Injecting three races then four
gave seven races and six retries, including a final refused commit.
The live simulator checks counters even on failure. It submits actual
app inserts during view opening alongside direct host SQL. The separate
600-write host SQL test passed.

### Verification on the locked pair

- Formatting, workspace check and Clippy passed for all targets.
- Store library tests passed (173 passed, one slow housekeeping test
  ignored), as did all 29 sync injections, both idle checks including the
  minute-long check, and the release memory and store equivalence tests.
- The fdb facts passed (11 passed, timing benchmark ignored). All 117 sync
  library tests passed in both debug and release builds.
- Release simulations starting at seed 1 passed 500 app runs,
  100 statement runs, 300 twin runs and 20 FDB crash runs. The debug twin
  test also passed.
- The release live simulation passed 10,000 runs in 12 concurrent processes.
  The seed ranges cover 10001 through 20000 exactly once, including close
  regression seed 10129. Across 400,000 steps there were 473,229 commits,
  including 76,011 app submissions, with **zero writer races and zero
  retries**. The simulator compared 190,134 bundles against fresh queries.
- Three release hostile tests passed on the first run. In two runs under
  load, `no_limit_can_be_exceeded_alone` missed the expected successful
  large sort. The unchanged test passed in isolation after the other
  workloads finished. Its one-second observation window can end before
  the two-second query deadline.
- One overlapping simulator build lost its store library during linking.
  The succeeding locked build supplied the release binary for the runs above.

## D — Live parameters

`Shape::new` keeps the size bound, `Query::check`, translation and split,
typed `LocalQuery::new`, readable-column lookup, array-column rejection and
deep-stack protection at installation. The example-value passes,
`Shape::text`, AST literal substitution, literal/cast helpers and reparse
comparison are removed. Because the upstream fdb binder leaves `Value::Null`
untyped, `frt_app_schema::params::typed_sql` wraps positional placeholders
once at installation with `CAST($n AS <type>)` without interpolating values,
and `Shape::new` re-binds the annotated SQL to verify budget, syntax and
declared column types.

`Inner::live_key` validates the registration number and `Query::accepts`
before copying parameters into a bit-exact `LiveKey { number, params }`.
`Group::add` and `Group::change` pass `Arc<LiveKey>` through `Inbox`,
`Following` and `open_view` with no SQL parsing or deep-stack thread.
`Own::create_view` converts values with `to_fdb`, calls
`session.create_in_memory_view_params` with `InMemoryViewOptions::default()`
under temporary `StatementKind::Schema` access, and restores query-only
access on both success and error. S2 D2, Phase C step 3 and
`specs/frt_store.md` §4.2 are updated so list sources extract filters before
binding the remaining typed parameters.

### Verification on the locked pair (D)

- Formatting, workspace check and Clippy passed for all targets.
- `frt-app-schema` (33 passed), `frt-app` (33 passed), `frt-sync` (117
  passed) and `frt-store` library tests (177 passed, one slow housekeeping
  test ignored) passed, including the 100,000-value differential comparison
  between `create_in_memory_view_params` and `execute_params` (signed zero,
  signed NaNs with distinct payloads, infinities, timestamps, quotes,
  comments, semicolons, NUL and non-UTF-8 byte values), all-null declared
  schema checks across all nine scalar types plus inferred and widened
  columns and parameterized `LIMIT`, SQL containing `''` and `\'` across
  install/add/change/snapshot/delta, bit-exact source sharing, in-flight
  replacement deltas, rapid superseded opens and query-only restoration.
- `fdb_facts` passed (12 passed, timing benchmark ignored), keeping SQL DDL
  parameter rejection and adding the user-session `create_in_memory_view_params`
  equivalence fact.
- `failed_sync` (4 passed), `idle` (1 passed, minute-long check ignored),
  and release `hostile` (4 passed), `memory` (1 passed) and `same_as_store`
  (4 passed) passed.
- Release simulations passed 500 `apps` runs, 100 `statements` runs, 300
  `twins` runs, 20 FDB `crashes` runs and close regression seed 10129.
- Release `live` passed 10,000 runs across 10 concurrent workers covering
  seeds 10001 through 20000 exactly once (400,000 steps, 473,229 commits,
  76,011 app submissions, 190,050 bundles, 88,923 snapshots, 130,493 deltas,
  37,638 NaN rows, 23,377 `-0.0` rows, 342,851 `NULL` rows, 10,019 `LIMIT`
  queries, **zero writer races and zero retries**).

## G — Housekeeping and joins during reads

Taken before E and F, as the plan allows, because the bump to P6–P9 changes
what the WAL and index tests expect. Both crates are now at
`77c7afb9006ef8a19e6169724cd994e72c5b3f14`. Every test starts with files of
this revision.

The new pin alone broke four store tests, not only the two WAL tests. Two
more had used a refused `DROP INDEX` or a kept log to prove that a reader was
open. `a_receiver_that_never_reads_is_limited` and the query panic test now
use the rows that `VACUUM` can remove as evidence. The maintenance error test
opens a transaction that has written something.

- `Sleep::is_over` only looks at the deadline. The second checkpoint, in the
  turn of the writer, no longer asks for open queries. These still decide
  when `VACUUM` runs. An index dropped during a query counts like a write, so
  the cleaning after that query frees its pages.
- The three housekeeping tests keep the reader paused during each assertion
  and then compare its whole snapshot, including the first batch.
- `drop_subscription_with_retry` with its text match and sleeps is gone. The
  temporary tables have no other writer. A new attempt after a crash of the
  joiner also drops the slot that is left on the donor. Before, its name was
  thrown away.

### Verification (G)

- Overlapping queries in `hostile`: 100 queries of 10,000 rows each with at
  least one always open, 102 new logs, the longest log 6.9 MB, three indexes
  dropped meanwhile, the longest write of 500 rows 111 ms. A transaction that
  had written something kept the log above 6 MiB until it ended.
- Joins: revoked, interrupted and crashed ones, with copies of the files of
  both devices during the snapshot and after the first portion. An unrelated
  reader kept its snapshot throughout, and other spaces were written. No
  slots, subscriptions or temporary tables were left, also after reopening,
  and new changes converged.
- Library tests of sync (118) and store (177), `failed_sync` (4) and
  `fdb_facts` (12, unoptimized) passed. In release, `hostile` (5), `memory`,
  `same_as_store` and both idle checks passed, as did short simulations
  (100 apps, 30 statements, 60 twins, 10 crashes, 300 live without a race).
- `no_limit_can_be_exceeded_alone` failed twice, once on its own. A large
  sort takes 1.0 to 1.2 s here, and the test watched for 1 s. It now watches
  for 2.5 s, which is longer than a query may take.
- One fact, `a_failing_view_is_given_up_and_the_commit_goes_on`, needs an
  unoptimized build. Optimized, its slow view is too fast to be evicted.

## E — Structured rights and index builds

- `Grant::specs` gives fdb tables, columns, actions and conditions as data.
  `set_user_grants` replaces all rights of an app at once and creates its user
  if needed, so the search for the user is gone. Removing uses `apply_rights`
  and accepts that a removal before a crash has already deleted the user.
- fdb checks the condition together with the spaces as one expression. There,
  `done) OR (TRUE` would be fine and open every space. So the store first
  checks that the text of the app is one expression on its own, with the code
  that already checked packages. The parentheses stand on lines of their own,
  so a comment cannot hide them. The text is no longer printed from the tree.
- `create_index_with_cancel` gets the table and column numbers. The temporary
  session is gone.
- The list of calls that only `own.rs` may use has the new ones too.

### Verification (E)

- 28 conditions, 21 of them forbidden, were tried with a real hidden space:
  as a new grant, as a changed one, and as one that is finished after a crash.
  A refused grant left no user, or the old rights. Package checks and
  installation gave the same answers. Without the new check, the test failed
  at `done) OR (TRUE`, which fdb accepted.
- The same grant again keeps prepared statements. A larger and then again
  smaller grant leaves exactly the rights of the smaller one.
- An index that nobody wants anymore is cancelled while it is built, and so
  is one when the store closes. Neither counts as created.
- Library tests of store (179) and sync (118), `failed_sync` (4),
  `fdb_facts` (12), `hostile` (5), `memory`, `same_as_store` (4), both idle
  checks and the same short simulations as for G passed. Clippy had no
  warnings.

Phases F and H–J and their performance targets remain open.
