# Implementation plan for the store and sync with fdb part 6

**Scope.** [The nine proposals](../specs/improvements_for_fdb2.md) for `frt-store`, `frt-sync` and their checks in `frt-sim`. This continues [part 5](improvements_for_fdb1_results.md) after [S2 Phase A](store_s2_results.md). The letters below are FRT work. P1–P9 refer to the [fdb plan](../../fdb/plans/frt_improvements_6_plan.md).

## 1. Starting point and order

FRT `64a2ab9` pins both fdb crates at `2c54a2b`. The working tree already moves both to `aaaf375` (through P5) and changes the two recovery fixtures. Finish A, then prioritize C for S2 B. B–F can proceed independently. Take G as soon as B and both halves of P6 land, even if the later sync work in F is still open.

**Baseline checked at `aaaf375`.** The locked workspace check for all targets passed. The locked `fdb_facts` suite passed 11 tests and ignored the timing benchmark. The remaining checks below are planned.

| Phase | Spec | Requires | Finish by |
| --- | --- | --- | --- |
| A. Check the dependency pair | §1 | P1, repeat at each bump | Before changing behavior |
| B. Recovery, space, checkpoints and pooled calls | §§6, 8 | P1 | Before G and H |
| C. First view and memory limits | §§2–3 | P2, P3 | S2 B |
| D. Bind live parameters | §4 | P4 | Before S2 C splits list predicates |
| E. Install rights and build indexes | §5 | P4 | Before measuring index builds |
| F. Limit bulk commits | §9 | P3 | Join imports now, catch-up with [Y3](sync_y3_plan.md) |
| G. Keep housekeeping and join cleanup moving | §§1, 7 | B, P6 | Before untrusted concurrent apps and Y3 |
| H. Finish streams on their last batch | §8 | B, P8 FI-39 | Before final reader measurements |
| I. Reduce write CPU if profiles warrant it | §9 | P8 FI-38, baseline from J | S2 F / Y3 |
| J. Measure and record results | §§1–9 | P5 for seeding, P7 for checkpoint pacing, P8 for final comparison | S2 F and final upstream verification (P9) |

**V1 boundary at P6.** FI-27 adds `pending_drops` to Page 1. Start every P6 test and benchmark with files created by that revision. In particular, give [store_times](../crates/frt-sim/examples/store_times.rs) a fresh disk-backed `TMPDIR` because it reuses `frt_loaded_ROWS`. Keep pre-P6 files separate. Do all crash copies and reopens within one revision. There is no migration or compatibility reader.

## 2. A — Verify each dependency update

1. At each new upstream milestone run `cargo update fdb` and inspect [Cargo.lock](../Cargo.lock). Require `fdb` and `fdb-query` at the same commit, record the SHA and check the actual signatures against the plan. Use `--locked` thereafter.
2. Keep `RecoveryRequired(RecoveryCause::PriorSyncFailure)` in [reopen_tests.rs](../crates/frt-store/src/reopen_tests.rs) and [errors.rs](../crates/frt-sync/src/errors.rs). Check both direct conversion and commit conversion. Keep production matches exhaustive.
3. Run the checks in §11. Run the two libraries explicitly because selecting `--test fdb_facts` alone skips their unit tests. Leave the pre-P6 WAL expectations in place until G. Change both WAL tests and the index test with that bump.

## 3. B — Use the database's own decisions (FI-29, FI-30, FI-32, FI-40)

- In [Own::maintain](../crates/frt-store/src/own.rs) keep observing the immediate error. On `Io`, ask `db.needs_recovery()` and request reopening if set. Remove the probe checkpoint. Preserve the first reason, one notification, the stop on further mutations and the success of commits with degraded CDC. Ordinary I/O alone must allow a later write.
- In `Own::size` keep the calculation of used bytes net of free pages. Return `size.writable_bytes` as the optional admission ceiling. Delete `FDB_RESERVE_PAGES` and the reserve formula. In `Own::checkpoint` return `checkpoint_with_outcome()?.wal_truncated` through the existing maintenance guard. Keep WAL counters needed for scheduling.
- In [reader.rs](../crates/frt-store/src/reader.rs) remove only the manual post-poll token check. Keep token installation, deadlines, cancellation on close, session cleanup and the second batch until H. In [app.rs](../crates/frt-store/src/app.rs) and `own.rs` read `last_original_error()` for the failing session call before another call or rollback clears it. Drop the stale-error caveat. Keep original errors in host diagnostics.

**Exit check.** Run `reopen_tests`, `housekeeping_tests`, cancellation stress and a pooled-session sequence with a withheld error followed by success and a different failure. Verify no earlier cause is reported. In [failed_sync.rs](../crates/frt-store/tests/failed_sync.rs) cover all 27 fatal injections (18 log, 5 data, 4 directory) and both recoverable `wal.checkpoint` failures. Check one signal without a subsequent write for fatal failures, no speculative checkpoint on I/O and correct replay after reopen.

## 4. C — Open the first view safely and charge actual memory (FI-28, FI-31, FI-35)

1. Extend [fdb_facts.rs](../crates/frt-sim/tests/fdb_facts.rs) with the existing first-view interleaving. Write in a transaction, attach the first reader through a new view, then commit. With `always_buffer_logical_deltas = true` and no keeper, require a successful commit and exactly one change. Retain the default-off race as a control.
2. Enable the flag in [Store::open](../crates/frt-store/src/store.rs). Delete `Own::keep_watching`, `KEEPER_BYTES`, `keeper_bytes` and the budget addition. Inspect all views on open to prove there are no `frt_watch_*` views. In [live_tests.rs](../crates/frt-store/src/live_tests.rs) create a real host view as a fixture and verify an app cannot select or drop it or create its own through SQL.
3. Keep the bounded [writer retry](../crates/frt-store/src/writer.rs) and its injected-race test initially. Count actual `Error::Raced` results before retry, including exhaustion. Expose that count to the release simulator through its test instrumentation. Exercise real submissions as well as `queries_come_and_go_while_others_write`, whose writer uses host SQL directly. Require zero races and retries across 10,000 live runs. A green run that silently retried fails this check.
4. Replace `VIEWS_APPS` with a shared 256 MiB starting ceiling, keep 64 MiB per user and allow a 64 MiB shared ceiling in tests. Keep query memory separate. Match `MemoryLimitExceeded.scope` exhaustively in [answer.rs](../crates/frt-store/src/answer.rs). Return `Busy` for `Global` and `GlobalViewPool`, `TooLarge` for `Statement`, `View` and `UserViewPool`. Keep eviction handling separate. Delete `is_shortage`, its uses in `reader.rs` and [source.rs](../crates/frt-store/src/source.rs), and unused sampling helpers. Retain grant validation and test measurements.
5. Update [S2](store_s2_plan.md) D5, the corresponding planted fault in E and B step 4. Replace the 1 GiB workaround with measured shared usage. Mark the old measurements as historical.

**Exit check.** Keep small live queries open simultaneously for 32 different app users under the 64 MiB shared cap. Read a snapshot and a subsequent change for each. Force all five scopes, release pressure and retry the global failures. Extend [twins](../crates/frt-sim/src/twins.rs) with equal visible data and different hidden usage or limits. Under the same global failure, only the fixed answer reaches the app. No sizes, other user identity or diagnostic text escape.

## 5. D — Bind live queries as the app (FI-34)

1. In [shape.rs](../crates/frt-store/src/shape.rs) retain the size bound, `Query::check`, translation and split, typed `LocalQuery::new`, readable columns and array rejection at installation. Remove the example-value passes, `Shape::text`, the substitution visitor, literal and cast helpers, and reparse comparison. Keep deep-stack protection for installation walks that still need it.
2. Replace `Inner::live_text` with a checked `LiveKey { number, params: Vec<Value> }`. Check the registration and `Query::accepts` before copying. Reuse [Value's bit-exact equality and ordering](../crates/frt-sync/src/value.rs). Pass an `Arc<LiveKey>` through [Group](../crates/frt-store/src/live.rs), [Inbox](../crates/frt-store/src/inbox.rs), [Following](../crates/frt-store/src/follow.rs) and the open job. Compare by value within a group. Preserve job IDs, cancellation of superseded opens, the old source until the replacement snapshot and cleanup on close.
3. Resolve the registered SQL from the same app. In `Own::create_view` convert parameters with `to_fdb` and call `session.create_in_memory_view_params` with the generated name and synchronous in-memory options. Allow schema operations only for this call and restore query-only access even on error. Keep `follow_view`, retry and partial-view cleanup. Neither `Group::add` nor `change` parses SQL or starts a deep-stack thread.
4. Keep the SQL DDL rejection fact and add a user-session fact comparing a parameterized view with `execute_params`. Adapt [shape_tests.rs](../crates/frt-store/src/shape_tests.rs) to compare 100,000 values. Use the same parameterized query on both sides, compare typed rows with multiplicities independent of order, and drop each view. Avoid the old unbounded `ORDER BY` in the view. Cover signed zero, signed NaNs and distinct payloads, infinities, timestamps, quotes, comments, semicolons, NUL and non-UTF-8 byte values.
5. The [fdb binder](../../fdb/crates/fdb-query/src/sql/binder/catalog.rs) leaves `Value::Null` untyped. Test inferred and projected nulls against the declared output schema, including an all-null call. If a valid registered query loses its type, capture a minimal upstream case and resolve binding before retiring the old path. Never interpolate a value. Exercise SQL containing `''` and `\'` through install, add, change, snapshot and delta.

**Exit check.** Equal keys share a source. Distinct query numbers or bit patterns never alias. Rapid replacements and closing leave no late bundles or leaked views. Repeat the live simulations. Revise S2 D2 and C step 3 so list sources can still extract filters and share by remaining typed parameters.

## 6. E — Replace host SQL for rights and indexes (FI-34)

1. In [grant.rs](../crates/frt-store/src/grant.rs) replace the SQL list with `Vec<TableGrantSpec>`. Keep space and condition bounds, duplicate checks, key and column validation, defaults and write restrictions. Supply original relation and column names, masks for select/insert/update and unmasked delete only when allowed. Remove revoke-all SQL, `parse_and_print` and the deep-stack call from this module.
2. **Protect the space restriction.** fdb checks the complete predicate as one expression. Concatenating unchecked text such as `done) OR (TRUE` inside `space IN (…) AND (…)` would still produce one valid expression. Reuse the single-expression and end-of-input check in [package validation](../crates/frt-store/src/app_schema.rs) for the raw fragment before composition, including direct install and replay. Keep stack protection in that validator and avoid printing the AST. Close the parenthesized condition on a fresh line so a trailing comment cannot hide the delimiter. Have fdb bind the complete predicate. Exercise attacks through both paths with a real hidden space.
3. In `own.rs` update `validate_grant`, `finish` and `change_rights`. Inside the rights write lock and `Mutation::Rights` call `db.set_user_grants(&app.user(), &[Action::CreateView], &grants)`. Update the in-memory map only after success. Remove the create-user probe on replacement. On removal use `apply_rights` with `RightsStatement::DropUser`, tolerating a user already removed during crash replay. Preserve pending-state recovery, restoration after refusal and index cleanup.
4. In `Own::create_index` decode [Parts](../crates/frt-store/src/index.rs), resolve `db.table_id` and convert column numbers to ordered zero-based positions. Call `create_index_with_cancel(name, table_id, positions, false, token)` inside `maintain`. Remove the temporary SQL session. Renew plans and report creation only on success.

**Exit check.** Replace SQL-string assertions with structured grants and effective access checks. Run adversarial conditions, unusual identifiers, unchanged and replaced rights, pending changes across crashes, and cancellation during index build. Run `rights_tests`, `crash_tests` and `housekeeping_tests`. Extend the host-access check in `rights_tests` to cover the new privileged calls.

## 7. F — Bound the work of bulk sync (FI-33)

- In [tx_fdb.rs](../crates/frt-sync/src/tx_fdb.rs) centralize the decision to call `txn.set_view_step_limits(Some(bulk_per_view), Some(bulk_per_user))`. Use finite, nonzero durations. Start with the existing 5,000-row join portion as the bulk test case. Measure healthy workloads to choose the threshold and both durations. Keep ordinary app commits at S2 D7's 50 ms aggregate limit.
- Apply the policy to each qualifying `insert_shared_portion` transaction, including replacement transactions on retry. For catch-up, carry the origin from [ordered.rs](../crates/frt-sync/src/ordered.rs) through [Tx](../crates/frt-sync/src/tx.rs) to `FdbTx::write_with`. Decide once for the whole transaction from the actual row difference. A single commit may contain several `write_portion` calls. Keep the memory implementation's results identical. An app cannot opt into a larger allowance through its batch size.
- Test ordinary, below-threshold and bulk commits with healthy views in one app and several individually cheap views exceeding the aggregate limit in another. Also run a single slow view. Assert the right eviction reason and owner, a successful commit, exact healthy deltas and normal limits again on the next transaction. Record the chosen budgets with D7.

## 8. G — Reclaim the WAL and drop objects during reads (FI-27)

**Start with fresh P6 databases.** Verify truncation under a read snapshot and logical drop during a scan independently. Keep the protection against active writers and deferred physical reclamation in fdb.

1. In [housekeeping.rs](../crates/frt-store/src/housekeeping.rs) make `Sleep::is_over` a deadline check for `notes.log_at` and `notes.drop_at`. Remove the query check from the writer-serialized second checkpoint too. Keep `state.queries` and `state.gap` for vacuum, wakeups on writes, retry delays, idle sleep and the reopen guard. If `wal_truncated` is false, allow a later retry. Retain `Own::drop_index`'s short rights guard and typed contention handling. Verify neither waits for the lifetime of a paused query.
2. Update three [housekeeping tests](../crates/frt-store/src/housekeeping_tests.rs). Park the reader after its first batch, wait with a deadline for the actual outcome, then resume and compare the complete original snapshot including the first batch. Keep the reader open through each assertion. Avoid fixed sleeps and helpers that wait for vacuum.

   | Existing test | Evidence while paused |
   | --- | --- |
   | `an_index_is_dropped_once_no_query_is_open` | Confirm the index exists, withdraw the request and observe its disappearance. A concurrent update succeeds and the snapshot retains the old values |
   | `a_new_log_begins_after_the_last_query` | Write past the 1 MiB threshold, observe a checkpoint and `wal.log` below 1 MiB. New rows stay outside the snapshot |
   | `a_new_log_begins_although_nobody_writes` | Release held housekeeping with an already large WAL. It shrinks below 1 MiB without a new write or closing the reader |

3. In [hostile.rs](../crates/frt-store/tests/hostile.rs) overlap readers so at least one is always open. Drive several WAL thresholds, observe repeated truncations and an unused index disappearing, and check writer progress. After readers drain verify cleanup, idle sleep and reopen. Include an active writer that legitimately delays truncation and verify progress after it ends.
4. In [join.rs](../crates/frt-sync/src/join.rs) call `drop_subscription(&sub_name, OnDrop::Drop)` in both `cleanup_partial_join` and the successful import path. Preserve the returned slot name and generation for donor cleanup and the guard for an already installed space. Delete `drop_subscription_with_retry`, its text match and sleeps. If a writer on that temporary table is possible, coordinate its completion at the owner and handle only typed `TransactionsActive`.

**Exit check.** Repeat successful, interrupted and revoked joins with an unrelated reader and concurrent writes in another space. Check donor slots, subscriptions and temporary tables after cleanup and restart. Preserve installed data and catch-up convergence. Run the idle and fault-injection tests again.

## 9. H — Deliver the last batch without extra credit (FI-39)

In [reader.rs](../crates/frt-store/src/reader.rs) replace the two polls in `begin` with one `next_batch_with_eof` poll. Keep the first fetch inside the retry boundary with the last-attempt rights guard and snapshot version. Remove `Begun::second`. For an empty result finish immediately. Publish a final batch even if it exceeds credit, then complete without awaiting `Pause`. End the explicit read transaction, preserve the batch for the receiver and free the open slot when consumed. For a nonfinal batch pause until allowed, then poll again with current rights. Never replay a delivered prefix.

**Exit check.** Repeat the [part 5 decision tests](improvements_for_fdb1_results.md#f--remove-lookahead-only-if-the-reader-still-works) in [query_tests.rs](../crates/frt-store/src/query_tests.rs) and `rights_tests`. Cover zero rows, exact and oversized final credit for one and many batches, a filtered scan with a trailing empty range, cancellation, revocation while paused and unrelated grant/index changes. Assert completion without another `allow`, no extra rows after revocation, and no held snapshot until timeout. If a final batch lacks a reliable EOF indication, report the failing query to fdb before removing lookahead.

## 10. I — Change the write path where profiling justifies it (FI-38)

Measure J's rights workload before changing either path. Separate lookup, conversion and index validation costs. Land each optimization with its own equivalence tests and repeat the same workload.

1. Replace `KnownTable::by_key` and `Checker::read`'s prepared lookup in [app.rs](../crates/frt-store/src/app.rs) with the app session's `get_by_key`. Use `get_many_by_key` only for independent keys sharing a snapshot. Preserve readable-column order, hidden-row absence, the bit-exact key check, rights invalidation and bounded retries. Compare results with parameterized SQL under row filters and changed grants.
2. Feed weighted row slices to `check_zset_rows` for checking and `apply_zset_rows` for provisional writes through `Own::apply` and durable writes in `FdbTx::write_portion`. The app sees only its visible columns. Sync writes complete rows. Preserve old/new weights, unique-value swaps within one portion, rollback, cancellation, fault hooks and commit error classification.
3. Reuse the checker's existing target cache with session validity checks. Cache sync targets separately by table and database. On a miss or invalidation resolve the target and run `check_unique` before caching. Skip repeated `list_indexes` only if validity covers all relevant index changes. Still handle `IngestTargetInvalid` between validation and apply. Never reuse a host target for an app.
4. Compare old and new results for preview, submit, conflicts, duplicates that cancel, additional unique indexes, index churn, hidden columns and revoked rights. Run write, statement, crash and twin tests. Record any deferred change with its profile and remaining cost.

## 11. J — Verification and measurements

Run focused tests with each phase, then the following checks on the final lockfile. Use release builds for timing-sensitive workloads. Run the minute-long idle check separately.

```sh
cargo fmt --all -- --check
cargo check --locked --workspace --all-targets
cargo clippy --locked --all-targets
cargo test --locked -p frt-sync -p frt-store --lib
cargo test --locked -p frt-sim --test fdb_facts
cargo test --locked -p frt-store --test failed_sync
cargo test --locked --release -p frt-store --test hostile --test memory --test same_as_store
cargo test --locked -p frt-store --test idle -- --test-threads=1
cargo test --locked -p frt-store --test idle -- --ignored --test-threads=1
cargo run --locked --release -p frt-sim -- --test apps --runs 500
cargo run --locked --release -p frt-sim -- --test statements --runs 100
cargo run --locked --release -p frt-sim -- --test twins --runs 300
cargo run --locked --release -p frt-sim -- --test crashes --store fdb --runs 20
cargo run --locked --release -p frt-sim -- --test live --seed 10001 --runs 10000
```

Include the [S2 close regression](store_s2_results.md) seed 10129 under contention. For parallel runs divide the seed range into disjoint intervals and total the race counters. Extend twin coverage to live bundles as part of S2 E. Require zero hidden rows or columns and identical app-visible answers.

On a quiet machine extend `store_times` and the [S2 F measurements](store_s2_plan.md#10-f--measure-and-decide). Use the same hardware, data distribution and settings for comparisons. Record sample counts, median, p99 and maxima. Keep disk sync on except for the write CPU comparison.

| Question | Workload and decision |
| --- | --- |
| Does indexed seeding help (P5, FI-36)? | On 10 million rows open selective totals, joins, `DISTINCT` and `LIMIT` as a restricted app. Time creation and first snapshot separately. Require opening p99 below 20 ms per shape. Compare snapshots and later deltas against a scan |
| Does paced writeback help (P7, FI-37)? | Measure single-row commits before, during and after a 10-million-row index build. Isolate the following checkpoint in its own sample window. Require commit p99 well below 1 s in both busy windows and report the worst stall |
| Is the write change worthwhile (P8, FI-38)? | Repeat `store_times rights 10000000` without disk sync. Compare full access and a filtered grant with hidden columns. Measure CPU separately from elapsed time. Beat the [S1 median of about 0.42 ms](store_s1_results.md#what-rights-and-statements-cost) for one change by key and confirm lower CPU |
| Are the limits right? | Measure actual view memory for 1 and 16 apps with 20 queries each, visible and hidden, plus the 32-app cap test. Repeat normal and 5,000-row commits with a hostile app. Tune C and F only from these results |

Record revisions, seeds, failures, measured limits and remaining work in `plans/improvements_for_fdb2_results.md` as the phases land. Update S2 and Y3 decisions alongside their changes. Keep unrun measurements and unmet targets explicit.
