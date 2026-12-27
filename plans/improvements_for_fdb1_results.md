# Results for the store with fdb part 5

The [implementation plan](improvements_for_fdb1_plan.md) records the phase A upgrade and its [verification](improvements_for_fdb1_plan.md#8-verification).

## B — Decide once when to reopen

**Implemented** on 2026-12-26 against FRT `76005f5` and fdb `312142a`. All database tests used fresh temporary directories.

The [sync error conversions](../crates/frt-sync/src/errors.rs) preserve `RecoveryRequired` for ordinary calls and commits. [Own](../crates/frt-store/src/own.rs) keeps the first reason in a `OnceLock` for the lifetime of the open store. A save in progress sets only the temporary `doubtful` guard. Finishing that save cannot clear a request from another thread.

The host can read `Store::needs_reopening()` and `Store::reopen_reason()`. The reason can contain private data. Waiting and new batches get `Closed`. The first request wakes the [writer](../crates/frt-store/src/writer.rs), which finishes its current job, releases waiting jobs and calls the optional `Settings::on_reopen` once with no store locks held by that thread. The callback should only signal the host. It can run after the caller receives the batch result. No polling or extra thread is needed.

### What the tests showed

| Case | Observed behavior |
| --- | --- |
| Ordinary I/O, write conflict, cancellation and database size limit | Both sync conversions preserve the existing device or full error. A simulated device failure leaves the writer usable |
| Recovery required during batch preparation or writing | The host retains the reason. The batch gets `Closed`, reads still work and the same number succeeds after reopen |
| Unknown outcome before or after a real commit | Waiting and new batches get `Closed`. Replaying the same numbered changes after reopening applies each once |
| Panic before saving or inside the save | The first ends one batch with `Internal`. The second closes the writer and records the panic |
| Simultaneous recovery and unknown outcome | Two threads report failures to the same store. One reason persists and the idle writer signals once |
| Normal save paused before commit | No signal. When another thread reports failure, the in-flight save still succeeds and the request survives |
| CDC append fails after publication | Both the batch and the role change succeed. The batch returns the actual commit version. A fresh open sees the row, outbox entry or role and no degradation |

The [store tests](../crates/frt-store/src/write_tests.rs) inject sync failures through the write hook and exercise concurrent decisions directly. The CDC test enables capture, temporarily moves only the test database's `cdc` directory and restores it before reopening. This causes a real append failure while the write-ahead log remains available for repair.

### Checks

Cargo used the local dependency cache with `--offline`.

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Passed |
| `cargo check --locked --workspace --all-targets` | Passed |
| `cargo clippy --locked -p frt-store -p frt-sync --all-targets` | No warnings |
| `cargo test --locked --release -p frt-sync --lib` | 116 passed |
| `cargo test --locked -p frt-store --no-fail-fast -- --test-threads=3` | 133 unit tests and 5 integration tests passed. Six ignored by default |
| `cargo test --locked -p frt-store --test idle -- --ignored --test-threads=1` | The one-minute idle test passed separately. Five other ignored tests remain unrun |
| `cargo test --locked -p frt-app --features in-process-store --test in_process` | 16 passed |

An earlier store run could not start the idle and memory binaries during a concurrent rebuild (`Permission denied`). Both ran and passed in the full rerun.

## C — Cover every write path

**Implemented** on 2026-12-26 against FRT `efd9fac` and fdb `312142a`. Tests used fresh temporary databases. Reopen tests reused the same files within each case.

The [writer](../crates/frt-store/src/writer.rs) checks the stop again at dispatch. [Own](../crates/frt-store/src/own.rs) also checks each write and commit inside a batch save or space creation. If a call is already in progress, it can finish. If more writes are needed, dropping the unfinished transaction rolls it back. A commit already admitted can succeed and return its version.

The [checker](../crates/frt-store/src/app.rs) runs temporary writes through `Own`. On `Withheld` it inspects the original of that call before rollback or session replacement. Rollback is still allowed after a stop. A fatal error takes precedence over a simultaneous batch timeout. The read-only `check_zset` path is unchanged.

[Housekeeping](../crates/frt-store/src/housekeeping.rs) keeps the diagnostic in `last_error`. Index drops and checkpoint retries run on the writer, which records a fatal error before handing the result back to housekeeping. The existing per-statement host checks and [demo setup](../crates/frt-broker/src/store_host.rs) already propagated failures. An unrestricted job can still hide errors in its return value, so only measurements and demo setup use it outside tests.

### Fault injection and replay

The [new tests](../crates/frt-store/src/reopen_tests.rs) inject `RecoveryRequired` and `CommitOutcomeUnknown` at individual calls. For restricted sessions they simulate the `Withheld` and original error pair for recovery and ordinary I/O. Tests count attempts, check that later writes cannot start, run a query and verify one notification.

| Case | Observed behavior |
| --- | --- |
| Host role change fails while the writer is occupied | Queued submit and preview return `Closed`. The unrestricted job never runs |
| Installation, rights change, removal, index request or removal, space creation | Processing stops at the failed statement, including failures partway through a sequence |
| Grant change interrupted twice | The first reopen fails during grant completion. The next open completes the requested change |
| Temporary begin, apply or rollback during submit and preview | The app gets `Closed`. Rows and bookkeeping stay unchanged. A failed apply still reaches rollback |
| Checkpoint fails during another operation | A temporary transaction rolls back. A batch or space creation interrupted between writes reaches neither a second write nor commit |
| Index creation and drop, second vacuum step, direct and writer checkpoints | The first fatal error survives in both the store and housekeeping. No further maintenance starts |
| I/O, write conflict, full database and cancellation | A subsequent preview and a real batch commit succeed without reopening |

The [unknown commit test](../crates/frt-store/src/write_tests.rs) injects a failure immediately before or after a real commit. In both cases the test reopens the database and submits the same change twice under app 17, session 99 and number 1. The price increases once from 50 to 51. There is one outbox entry and exactly one `frt_answers` row with `last = 1` and `before = 1`. Number 2 and a further replay of number 1 leave the price at 52.

### Verification

Cargo used the local dependency cache with `--offline`.

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Passed |
| `cargo check --locked --workspace --all-targets` | Passed |
| `cargo clippy --locked -p frt-store -p frt-sync --all-targets` | No warnings |
| `cargo test --locked -p frt-store --lib reopen_tests -- --test-threads=3` | 8 passed |
| `cargo test --locked --release -p frt-sync --lib` | 116 passed |
| `cargo test --locked -p frt-app --features in-process-store --test in_process` | 16 passed |
| `cargo test --locked -p frt-store --no-fail-fast -- --test-threads=2` | 141 unit tests and 4 integration tests passed. One integration timing failure, six ignored by default |
| `cargo test --locked -p frt-store --test hostile -- --test-threads=1 --nocapture` | All 3 enabled hostile-app tests passed |
| `cargo test --locked -p frt-store --test idle -- --ignored --test-threads=1` | The one-minute idle test passed. Five other ignored tests remain unrun |

The [hostile-app test](../crates/frt-store/tests/hostile.rs) `a_hostile_app_does_not_stop_another_one` exceeded its 800 ms write limit when run alongside other load tests. Its longest write took 867 ms in an earlier run with three test threads and 1,115 ms with two. With one test thread it took 510 ms and passed. The timing limit is unchanged. The concurrent runs remain a performance concern.

## E — Read the transaction version directly

**Implemented** on 2026-12-26 against FRT `d9603ef` and fdb `66196af`. All tests used fresh temporary databases.

[Own::start_reading](../crates/frt-store/src/own.rs) runs one `BEGIN` through the existing `transaction` helper and reads `session.read_ts()` directly instead of looping around `latest_commit_ts()`. If `read_ts()` returns `None`, `started_reading` rolls back any open transaction via `end_reading` and returns `fdb::Error::TxnNotActive(fdb::TxnId::NONE)`, which maps to `Answer::Internal` without triggering an outdated-statement retry. `end_reading` remains on retries and completion in [reader.rs](../crates/frt-store/src/reader.rs), and `Own::version` still uses `latest_commit_ts()` where a database-wide commit position is needed.

### What the tests showed

[a_query_knows_its_version](../crates/frt-store/src/query_tests.rs) now runs four independent concurrent writer threads using direct fdb transactions (`Own::insert_rows`), recording each insert's returned commit timestamp alongside its key rather than sampling `Own::version()`. Readers run concurrently and compare every snapshot against the exact keys committed through its reported version after joining the writers:

- empty table scans, empty counts, empty point lookups and concurrent empty-result queries report a valid snapshot version with zero matching keys;
- single-batch scans, counts and point lookups across 600 concurrent commits match the exact committed key set for each reported version;
- paused multi-batch scans (after seeding 5,000 rows in one commit, with `bytes = 1` and pauses while four concurrent writers commit 600 more rows, plus a deterministic pause across 20 concurrent inserts) keep their initial snapshot version and return the exact keys committed through it;
- [missing_read_version_is_internal_and_cleans_up_session](../crates/frt-store/src/query_tests.rs) verifies that a `None` read version maps to `Answer::Internal`, is not treated as outdated, ends the open transaction and leaves the session usable for queries.

### Verification

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Passed |
| `cargo check --locked --workspace --all-targets` | Passed |
| `cargo clippy --locked -p frt-store -p frt-sync --all-targets` | No warnings |
| `cargo test --locked -p frt-sync -p frt-store` | `frt-store`: 142 unit tests and 5 integration tests passed (6 ignored). `frt-sync`: 116 passed |
| `cargo test --locked -p frt-app --features in-process-store --test in_process` | 16 passed |
| `cargo test --locked -p frt-store --test idle -- --ignored --test-threads=1` | The one-minute idle test passed |

## F — Remove lookahead only if the reader still works

**Evaluated** on 2026-12-26 against FRT `b57e8d3` and fdb `66196af`. **Decision: retain one-batch lookahead (`Begun::second`)** in [reader.rs](../crates/frt-store/src/reader.rs).

### What the experiment showed

First, five tests were added to [query_tests.rs](../crates/frt-store/src/query_tests.rs) to reproduce the S1 race, exercise index creation and removal around queries (including a prepared statement verified with `EXPLAIN` to use a dropped index), and run the end-of-stream credit decision cases. Next, `Begun::second` was experimentally removed in [reader.rs](../crates/frt-store/src/reader.rs) so the reader fetched each subsequent batch only after `Pause(false).await`, keeping the first fetch retryable, last-attempt `keep_rights`, re-preparation, cancellation checks and `Busy`/`Revoked` handling.

| Case | Without lookahead | With lookahead retained |
| --- | --- | --- |
| `small_queries_survive_unrelated_grants_and_index_changes` (small results, continuous unrelated grant churn, verified index creation/drop between bursts, paused query across index build, cached statement using dropped index) | Passed | Passed |
| `zero_row_query_completes_without_extra_credit` (`bytes = 0` and `1`) | Passed | Passed |
| `paused_large_query_respects_revocation_and_unrelated_changes` (10,000 rows, unrelated grant + index build, then own `Revoked` and `Busy` with zero extra rows) | Passed | Passed |
| `single_batch_exact_and_oversized_credit_complete_without_allow` (`bytes = 1` and `bytes == batch_bytes`) | **Failed:** both returned `Some(Err(Timeout))` after 500 ms instead of `None` | Passed |
| `multi_batch_exact_and_oversized_final_batch_complete_without_allow` (`s1 + s2`, `s1 + 1`, and paused at `s1` then `allow(1)`) | **Failed:** all three returned `Some(Err(Timeout))` after 500 ms instead of `None` | Passed |
| Existing `the_number_of_queries_is_limited` (five `SELECT 1` queries with `bytes = 1`) | **Failed:** `small[0]` stayed `State::Paused` (`is_open() == true`) after popping its only batch, holding `MAX_OPEN` slots until the 30 s timeout and returning `Some(Err(Timeout))` | Passed |

### Decision and cause

FI-24 and fdb's index lifecycle work as expected: unrelated grant changes and index creation do not interrupt running queries, and index drops wait until no read transaction is active before invalidating cached statements cleanly on their next retryable `begin`.

End-of-stream detection without extra byte credit still requires lookahead. `fdb::SqlBatchStream` is a pull-only iterator that reports exhaustion only on the following `next_batch()` call. Because `Running::can_go_on` requires `allowed > 0`, pausing after delivering a final batch that leaves `allowed <= 0` cannot distinguish an exhausted stream from a paused multi-batch stream: the receiver waits until `query_open_time` expires (`Answer::Timeout`), the read transaction stays active, and the `MAX_OPEN` slot stays occupied even after the only batch is read.

Per the plan's decision rule, `Begun::second` is retained in [reader.rs](../crates/frt-store/src/reader.rs) with an updated comment explaining why, all five reproducer and decision tests stay in [query_tests.rs](../crates/frt-store/src/query_tests.rs), and the latency/memory comparison for a lookahead-free reader does not apply.

### Verification

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Passed |
| `cargo check --locked --workspace --all-targets` | Passed |
| `cargo clippy --locked -p frt-store -p frt-sync --all-targets -- -D warnings` | No warnings |
| `cargo test --locked --release -p frt-sync --lib` | 116 passed |
| `cargo test --locked -p frt-store` | 147 unit tests passed (4 ignored); `hostile` had one parallel timing failure (`810.6 ms` > `800 ms`) |
| `cargo test --locked -p frt-store --test hostile -- --test-threads=1 --nocapture` | All 3 enabled hostile-app tests passed (`517.4 ms` longest write) |
| `cargo test --locked -p frt-store --test memory` | 1 passed |
| `cargo test --locked -p frt-store --test idle` | 1 passed (1 ignored) |
| `cargo test --locked -p frt-app --features in-process-store --test in_process` | 16 passed |
| `cargo build --locked -p frt-launch -p frt-escape` | Passed |
| `cargo test --locked -p frt-store --test idle -- --ignored --test-threads=1` | The one-minute idle test passed |

### Remaining work

Phase D connected the reopen signal to the host and broker for automatic process replacement. It is done, with its checks in the sandbox, in [phase C of broker B3](broker_b3_results.md#c--stores-on-demand-idle-stop-and-restart). An embedded host must still close and reopen its store.

**Failed syncs** are handled with fdb `51f530f`: [change and checks](../specs/improvements_for_fdb1.md#the-change-in-the-store).

**Partly written pages** are repaired by fdb `1b7c30a`, without a change in the store: [checks and what to do before updating](../specs/improvements_for_fdb1.md#partly-written-pages).
