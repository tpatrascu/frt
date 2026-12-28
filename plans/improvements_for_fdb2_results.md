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

- 28 conditions, 23 of them forbidden, were tried with a real hidden space:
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

## F — Time for views during bulk sync

`limit_views` in `tx_fdb.rs` is the only place that calls
`set_view_step_limits`. A transaction with at least 2,000 changed rows of
others gets 100 ms for each view and 250 ms for all views of an app. Every
other commit keeps the 50 ms of S2 D7.

- `Records` carries the origin, so all implementations of `Tx` pass it on. It
  is `Own` unless `ordered.rs` or a join says otherwise. The difference that
  the whole transaction writes counts, not its entries or portions.
- Each attempt of `insert_shared_portion` sets the limits for its own
  transaction. So does `delete_shared_portion`, which removes the rows of a
  space in portions of 5,000. The plan did not name it, but views would be
  given up there for the same reason.

### Budgets (F)

The smallest of 10, 25, 50, 100 and 250 ms with which no view was given up in
six commits, with 100,000 other rows in the table (`times_of_views` in
`fdb_facts`, release):

| Views of one app | 2,000 new rows | 5,000 new rows |
| --- | --- | --- |
| 1, 5 and 20 lists | 10, 10 and 25 ms | 10, 25 and 100 ms |
| 1, 5 and 20 sums with 1,000 groups | 10, 25 and 100 ms | 10, 50 and 100 ms |
| 1 and 5 joins of the table with itself | 25 and 250 ms | 50 and 250 ms |

An earlier run needed 50 ms for 20 lists with 2,000 rows. The threshold is
2,000 and not 5,000 because of that. fdb begins the time of an app again on
its exact path, so an app can delay such a commit by up to 0.5 s once.
Afterwards the views that did not fit are gone.

### Verification (F)

- An own change of 4,000 rows gives up a view that 2,000 rows of others keep,
  also on the home. 1,999 rows, or 2,500 of which 1,000 are deleted again in
  the same transaction, do not count as bulk. The commit after a bulk one has
  the usual limit again.
- In one bulk commit, a slow view exceeded the limit for a view, 60 cheap ones
  that of their app, and the list and the join of a third app stayed. Each had
  the right reason. A list beside the slow view stayed too. The next change
  arrived exactly.
- With the policy planted wrong, for own changes too, two of the three tests
  failed. The first version of the tests failed 2 of 8 runs, because it
  mistook the cost of a first commit for that of a view. With that fixed, 30 of
  30 optimized runs passed, six at a time. Unoptimized, the calibration then
  had to begin with less work. Since that, 3 of 3 unoptimized runs and 4 of 4
  optimized ones passed.
- Library tests of sync and store, `failed_sync`, `fdb_facts`, `hostile`,
  `memory`, `same_as_store`, both idle checks and the short simulations
  passed.

## H — The last batch without extra credit

**Decision: the reader keeps computing one batch ahead (`Begun::second`).**
`next_batch_with_eof` does not announce the end of every query. The plan asks
to report such queries to fdb before removing the lookahead.

**Since fdb `ceda72d`,** `look_ahead` of fdb does this instead of `Begun::second`,
see [K](#k--update-to-fdb-ceda72d). The rest of this section is from before.

The version without lookahead was built and tested. All five decision tests of
[part 5](improvements_for_fdb1_results.md#f--remove-lookahead-only-if-the-reader-still-works)
passed with it, three of which failed before FI-39. A new one failed:
`SELECT id FROM tasks WHERE id + 0 <= 5` over 20,000 rows returned its five
rows, then waited for credit, kept its place and its version of the database,
and ended with `Timeout`.

### For fdb

31 kinds of queries were tried over a table with 20,000 rows. No batch ever
followed an announced end. These did not announce theirs:

| Query | Batches | Rows |
| --- | --- | --- |
| `WHERE id <= 4096`, also `8192`, with the key as an index | 11, 21 | 4,096, 8,192 |
| `WHERE id + 0 <= 5`, also `4096`, `5000` and `8192` | 1, 11, 13, 21 | As many as asked for |
| `SELECT id FROM tasks UNION ALL SELECT id FROM tasks WHERE id + 0 < 0` | 50 | 20,000 |

A scan still has ranges to read after its last match, so it cannot know. It
could read on until it has the next match or the end. That is what the store
does now, one call later. Lists of an app are often such scans. Scans that end
with a match, point lookups, `LIMIT`, sorts, groups and joins announced it.

`scans_do_not_announce_their_last_batch` in `fdb_facts` was meant to fail once
fdb announces these too. fdb has added `look_ahead` instead, so the test now
checks that this is right after every batch.

### Verification (H)

- `a_filtered_scan_with_nothing_at_its_end_completes_without_allow` covers
  three such queries with exactly enough credit and with too little for the
  last batch. Each ends and gives its place free before the receiver asks for
  more. It and the five decision tests passed with the lookahead.
- Only tests and a comment changed.

## I — The write path

### Profile before the change

`store_times rights 10000000`, without a disk sync. It now also shows the CPU
time of all threads per call, and the parts of a change in fdb alone. Medians
in µs, as an app with a condition and a hidden column:

| Part | Before | With FI-38 |
| --- | --- | --- |
| Find the row: prepared query, `get_by_key` | 43 | 30 |
| Convert to a batch and check it, check the rows | 60 | 53 |
| Resolve the target of an app. Kept until rights or indexes change | 10 | Unchanged |
| The same for the host, and list its indexes, for each write | 1.3 and 0.2 | 0.6 to see that a kept one is valid |

### What changed

- The store finds rows with `get_by_key`. The comparison of the exact key
  stays, because `-0.0` and `0.0` are the same key for fdb.
- Checking, trying a statement and writing pass rows with weights instead of
  Arrow batches, also for the portions of a join. All rows that pass on a
  unique value are still in one call.
- **Not done: keeping targets in `frt-sync`,** and skipping `list_indexes`. It
  would save about 1 µs of 270. `IngestTarget::is_valid` compares all index
  IDs, so it would be safe.

### Result

Three runs each, alternating, 5,000 changes per line. Medians, and CPU per
change:

| One change | Before | After |
| --- | --- | --- |
| By key, app that sees everything | 636 to 668 µs, CPU 695 to 706 | 584 to 589 µs, CPU 625 to 638 |
| By key, app with a condition | 669 to 689 µs, CPU 707 to 733 | 611 to 632 µs, CPU 644 to 679 |
| By SQL, app with a condition | 731 to 749 µs, CPU 790 to 797 | 677 to 698 µs, CPU 739 to 755 |
| `frt-sync` alone | 276 to 289 µs, CPU 303 to 320 | 254 to 262 µs, CPU 278 to 291 |

So a change by key takes about 9 % less time and 7 to 11 % less CPU.

**The target of 0.42 ms from S1 is not met, and these numbers cannot decide
it.** `frt-sync` alone took 0.18 ms in S1 and 0.28 ms here before the change,
so the computer or fdb is slower now. See J.
**Accepted on 2026-12-28.**

One of the three runs after the change ended early, because a batch by SQL got
`Timeout`. So the lines after it have two runs. Each run, before and
after, has one pause of 250 to 350 ms during the changes by SQL, so it was
probably that pause on a busy disk. [J](#j--verification-and-measurements)
repeated this.

### Verification (I)

- `rows_and_batches_have_the_same_effect` checks and writes 22 changes in both
  forms, as the host and as an app with a condition and a hidden column.
  Results, error texts and rows were equal. Among them are swapped unique
  values, rows that cancel each other, and refused changes.
- `a_row_is_looked_up_with_the_rights_of_the_app` compares lookups with SQL for
  three grants, with a checker that was kept while the rights changed and with
  a new one. Without rights to the table, it fails as before.
- Library tests of sync (121) and store (181), `failed_sync` (4), `fdb_facts`
  (14), `hostile` (5), `memory`, `same_as_store` (4) and both idle checks
  passed. So did 200 runs of apps, 60 of statements, 150 of twins, 20 of
  crashes and 600 of live queries, without a race. Clippy had no warnings.

## J — Verification and measurements

FRT `8098b67` with fdb `77c7afb`, on 2026-12-27. 16 threads, 10 million tasks
in two spaces, 50,000 lists in each. The disk sync was on, and takes 3.2 ms
alone (median). `store_times live` and `bulk` are new, `index` shows more.

| Question | Target | Result |
| --- | --- | --- |
| Opening with an index (FI-36) | p99 below 20 ms | **Missed narrowly:** 21 to 24 ms, of which about 16 ms are disk syncs that a view in memory does not need. **A usual join: 215 ms** |
| Writes during an index build (FI-37) | p99 well below 1 s | **Met:** 45 and 126 ms. **But the longest waited 0.67 s and was refused** |
| Writes during the checkpoint after it | p99 well below 1 s | **Not measured apart:** the longest wait above belongs to this checkpoint |
| One change by key (FI-38) | Below 0.42 ms, less CPU | **CPU is lower,** see [I](#i--the-write-path). **The time is not met:** 0.58 to 0.63 ms, accepted on 2026-12-28 |
| Limits | They hold, and usual queries stay | **Met.** No setting changes |

### Opening live queries

An app with a condition, a hidden column and an index over space and list.
Each list has 100 tasks. 500 samples per line and run, two runs. "Create" is
fdb alone, the rest goes through the store, until the app has the snapshot:

| Query | Create: median, p99 | Through the store: median, p99, longest |
| --- | --- | --- |
| Total | 16.2 to 16.4, 20.4 to 22.5 ms | 16.8 to 17.0, 22.4 to 23.1, 57 ms |
| `DISTINCT` | 16.2 to 16.4, 21.6 to 22.4 ms | 16.9 to 17.0, 21.1 to 22.9, 58 ms |
| `LIMIT` | 16.3 to 16.5, 20.7 to 22.2 ms | 17.2 to 17.3, 22.2 to 24.3, 58 ms |
| Join, one run with the list named for both tables | 17.1, 23.4 ms | 17.2, 22.5, 27 ms |
| Join, with the list named only for the tasks | 170, 198 ms | 188 to 191, 207 to 215, 230 ms |
| Plain list | Not measured | 17.1 to 17.5, 21.9 to 22.3, 57 ms |

- Reading the first snapshot takes 0.03 to 0.04 ms, p99 below 0.08 ms.
- With 100,000 rows, the medians were the same. So the number of rows no longer
  matters, except for the last join.
- Without a disk sync for commits, opening took just as long. A trace shows
  why: two times for each view, fdb writes `cdc/manifest.current` and syncs the
  file and its directory. That took 8.6 ms each time, so nearly all of it.
- For 20 lists of each kind, the first snapshot and the view after three
  changes had the same rows as SQL. For two of them, that SQL could not use the
  index.

### Writes during an index build

One change every 20 ms, two runs:

| Part | Median | p99 | Longest | Samples |
| --- | --- | --- | --- | --- |
| 20 s before | 4.9 ms | 8.3 and 8.4 ms | 12 ms | 995 each |
| Building, 57 and 61 s | 7.0 and 6.8 ms | 45 and 126 ms | 0.66 and 0.67 s | 2,621 and 2,754 |
| The rest of the checkpoint, 0.12 s | 5.0 and 4.6 ms | 5 and 8 ms | 8 ms | 6 each |
| 20 s after it | 5.0 ms | 9.2 and 9.3 ms | 45 ms | 994 each |

**After each build, one change is refused with `Timeout`,** although its app did
nothing wrong. *Corrected on 2026-12-28:* this is not the end of the build, but
the checkpoint right after it. It syncs the data file while no commit is
possible. The program saw the index only after this wait, so the wait counts as
"building" above. In a third run, slowed down by `strace`, this one call took
4.3 s. [FI-41](../../fdb/specs/frt_improvements_7.md#fi-41-start-writeback-for-evicted-pages)
has the cause, and a change that brought the longest wait down to 0.05 s. Such a batch has written nothing and can
be sent again. The log grew to 2.5 GB.

### Memory of live queries

20 queries per app, four of each kind, during 500 changes. The join names the
list for both tables:

| Apps | Bundles are taken | All views | The largest app |
| --- | --- | --- | --- |
| 1 | Yes and no | 3.1 MB | 3.1 MB |
| 16 | Yes and no | 48.9 MB | 3.1 MB |
| 32 | No | 97.8 MB | 3.1 MB |

Nothing was given up. **A join that names the list only once keeps all
lists of both spaces, about 10 MB per query.** An app reached its 64 MiB with these and got
`TooLarge`, so the limit holds. With four of them per app, 40 MB, 16 apps did
not fit into the 256 MiB, and a query got `Busy`.

### Commits next to a hostile app

One change of an app every 20 ms, and commits of others with 0.1 s between
them, 10 s each. The hostile app had 20 queries, each as expensive as could
still be opened. Median and p99:

| Live queries | Others, 1 row | Others, 5,000 rows | Changes of the app next to 5,000 rows |
| --- | --- | --- | --- |
| None | 4.2 and 14 ms | 141 and 181 ms | 5.3 and 173 ms |
| 20 usual ones | 4.9 and 17 ms | 182 and 221 ms | 5.5 and 202 ms |
| And 20 hostile ones | 6.4 and 21 ms | 417 and 632 ms | 5.0 and 459 ms |

Only the 5,000 rows made fdb give up views: 8 of the 20 hostile ones. The other
12 stay below the 250 ms of [F](#f--time-for-views-during-bulk-sync) and use
most of it in each such commit. No usual query ended, and no change was
refused. This is what F allows, so **the settings of C and F stay.** There were
only 19 commits in the last case, so its p99 is the longest one.

### The refused batch of phase I

The measurement was repeated five times each, before and after the change of I.
None of these ten runs had a refused batch. Both versions had a pause of 250 to
340 ms in each measurement by SQL. So it was one in 17 runs. Its cause was not found.

### Verification (J)

- Formatting, `cargo check` and Clippy for all targets passed without warnings,
  with the locked files.
- Library tests of sync (121) and store (181), `failed_sync` (4) and
  `fdb_facts` (14, and 4 measurements ignored). The first three ran with
  optimization and debug assertions. In a release build: `hostile` (5),
  `memory`, `same_as_store` (4), `idle` and the idle check of a minute.
- Simulations of apps (500), statements (100), twins (300) and crashes with
  fdb (20).
- 10,000 live runs, seeds 10001 to 20000 in ten ranges at the same time as the
  others. That includes 10129 under contention. **0 writer races and 0 retries**
  in total, no hidden row or column, and the same answers everywhere.
- Not done: live bundles in the twin simulation. That belongs to
  [S2 E](store_s2_plan.md).

## K — Update to fdb `ceda72d`

On 2026-12-28, 21 commits after `77c7afb`. They contain the four proposals
below and native functions, which are off unless `Settings::udfs_enabled` is set.

- **The reader uses `look_ahead`.** fdb computes the next batch, keeps it, and
  checks the rights again when it hands it out. `Begun` only remembers whether
  another batch follows. As before, the first look ahead can be repeated.
- **Native functions:** `LocalQuery::new` gets `None` for them everywhere. In
  the store, `UdfFailed` and `InvalidFunction` are `Invalid`, `UdfUnavailable`
  and `ViewBlocked` are `Internal`. In sync, the first three count as a failing
  view, and `ViewBlocked` as a mistake in our code.
- **The sandbox of the store has to allow `sync_file_range`.** fdb calls it if a
  checkpoint finds more than 64 changed pages (2 MiB), and now also after evicting
  1 MiB of them. Refused with `EPERM`, it accepts no more writes, and the store
  closes. The checkpoint did that in `77c7afb` too, so this is not new, but the
  self-test of the store was too small to notice. It now also writes and deletes
  30,000 rows, failed without the call, and passes with it and without any refused
  call. `strace` shows that all its 80 calls come from checkpoints, none from evictions.
- **A join in `fdb_facts` was no longer too slow,** most likely because fdb leaves
  out columns of `b` that nobody needs and then combines equal rows. With `b.id`
  in the result it is given up after 50 ms, as before.
- **`an_app_survives_twenty_dead_stores_and_saves_every_row_once` in `b3`** also
  failed before the update: the app had saved its 300 rows after about 11 of the
  20 kills. With 1,000 rows it passed 8 times in a row.

### Verification (K)

- Formatting and Clippy for all targets passed without warnings.
- In a release build: library tests of sync (121), store (181), app (33), schema
  (33), sandbox (19) and broker (10), the other tests of the app (41), `fdb_facts`
  (14, and 4 measurements ignored), `failed_sync` (4), `same_as_store` (4),
  `memory`, `hostile` (5) and `idle`.
- With the real sandbox: `store_sandbox` (2), `store_host` (2), `layers` (6), `b1`
  (6), `b2` (15), `b3` (40) and `state_and_grants` (16) of the broker, `escape` (7)
  and `layers` (6) of `frt-escape`, and the tests of `frt-launch`.
- `cargo test -p frt-broker` does not build `frt-launch`, which installs the filter.
  After a change of the system calls, run `cargo build --release --workspace --bins`
  first.
- Not done: the simulations, `life` and `b2_crash` of the broker, the idle check of
  a minute, and the measurements of J with this fdb.

## What remains

For fdb: nothing. The four proposals in [part 7](../../fdb/specs/frt_improvements_7.md)
of its improvements are answered. The numbers are from
[its results](../../fdb/plans/frt_improvements_7_results.md):

1. **Done: opening a view in memory syncs nothing.** With 10 million rows, the
   median through the store went from about 20 to 3.5 ms.
2. **Done: `l.id = t.list AND t.list = $2` limits `lists`.** Opening such a join in
   fdb went from 212 to 2.6 ms. An app need not write `l.id = $2` any more.
3. **Done, except for the disk: the checkpoint after an index build.** Its longest
   commit went from about 600 to at most 18 ms. The build itself still had commits
   of up to 0.5 s in two of three runs, when the disk was slow.
4. **Done differently: `look_ahead`** instead of announcing the last batch of
   filtered scans, see [K](#k--update-to-fdb-ceda72d).

For FRT:

1. A batch that only waited for fdb gets `Timeout`. The time could begin once
   it holds what it needs, or the answer could be `Busy`.
2. Closed: missing S1's 0.42 ms was accepted on 2026-12-28. `frt-sync` alone has
   become slower since then, from 0.18 to 0.26 ms, and it is not known whether
   that is the computer, fdb or FRT.
3. The rest of [S2 F](store_s2_plan.md#10-f--measure-and-decide) and the twins
   of S2 E.
