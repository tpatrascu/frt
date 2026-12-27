# Implementation plan for the store with fdb part 5

**Scope.** [The four proposals](../specs/improvements_for_fdb1.md), checked against FRT `47fd902` and the update of both fdb crates from `9f8750c` to `312142a`. The [fdb results](../../fdb/plans/frt_improvements_results.md#21-fi-20--what-could-not-be-logged-is-not-in-the-log) cover FI-20 through FI-25.

**Existing databases need separate handling.** FI-23 added `settled_before` to the [checkpoint record](../../fdb/src/wal/record.rs). A disposable database with one committed row and an explicit checkpoint reopened successfully with `9f8750c`. Opening a copy with `312142a` returned `CorruptWal` at offset 0. Creating, checkpointing and reopening the same example entirely on `312142a` passed. Keep the original files intact. Use fresh databases for these checks. If existing data must carry over, export with the old revision and verify a separate import before switching. This dependency update includes no data migration.

## 1. What still applies

| Proposal | Finding | Work |
| --- | --- | --- |
| 1. Build | `ViewWithoutContents` was handled in `5f7bdd7`. FI-21 added `Panicked` | A is included with this plan |
| 2. Reopen | FI-20 fixed the failed log append. The store now stops writes, retains the first reason and signals once | [B and C done](improvements_for_fdb1_results.md). [D done with phase C of broker B3](broker_b3_results.md#c--stores-on-demand-idle-stop-and-restart) |
| 3. Snapshot version | FI-25 is available. `start_reading` now reads `session.read_ts()` directly | [E done](improvements_for_fdb1_results.md#e--read-the-transaction-version-directly) |
| 4. One batch ahead | FI-24 and index changes no longer interrupt running queries, but end-of-stream detection without extra byte credit still needs lookahead | [F done](improvements_for_fdb1_results.md#f--remove-lookahead-only-if-the-reader-still-works): current reader retained with reproducer tests |

The embedded store now signals when its owner must reopen it. The host exit and the broker restart came together in D, [with broker B3](broker_b3_results.md#c--stores-on-demand-idle-stop-and-restart). E and F need no broker work.

## 2. A — Upgrade and keep the existing contracts

- Update `fdb` and `fdb-query` together in [Cargo.lock](../Cargo.lock). Keep both error matches exhaustive. A panic computing a view is a [view error in sync](../crates/frt-sync/src/errors.rs), so a failed commit is a device failure and never a replicated rejection. The [app answer](../crates/frt-store/src/answer.rs) is `Internal`. Keep panic text in host diagnostics.
- Change the [paused query test](../crates/frt-store/src/query_tests.rs) to require all rows after another app's grant changes. Exercise `Busy` with a change to the querying app that still allows the query, and `Revoked` with lost access or removal. In [the stale statement test](../crates/frt-store/src/rights_tests.rs), change the same user's visible rows so an old statement really is stale.
- In the [index retry test](../crates/frt-store/src/housekeeping_tests.rs), checkpoint after the bulk delete. Otherwise the log can consume the space needed by the write that should trigger a retry. Keep the checks for an initial failure, no idle retry and eventual index creation.
- FI-19 and FI-21 are available for [store S2](store_s2_plan.md). When wiring its view readers, handle `EvictionReason::Panicked` separately from an ordinary query failure. Verify a failed in-memory view leaves other views and commits usable. FI-22 and FI-23 require no new FRT feature here. FI-26 is independent.

## 3. B — Decide once when to reopen

**Done** with fdb `312142a`. See [results](improvements_for_fdb1_results.md).

In [sync errors](../crates/frt-sync/src/errors.rs), preserve `RecoveryRequired` as a distinct error through both `From<fdb::Error>` and `committed`. Use a name such as `RecoveryRequired` instead of grouping ordinary I/O with it. Cover both conversion paths with unit tests.

| Result at a write boundary | Current operation | Further writes |
| --- | --- | --- |
| `RecoveryRequired`, `CommitOutcomeUnknown` or panic during the actual save | Batch gets `Closed`. Preserve the cause for the host | Stop until reopen |
| `CommittedWithDegradedCdc` or newly reported `cdc_degradation()` | Preserve a successful commit and its version | Request reopen and stop new writes |
| Ordinary `Io`, `WriteConflict`, `DatabaseFull`, cancellation or timeout | Keep existing error, retry and space handling | Continue |
| Read-only query error | Keep existing query answer | Continue |

1. Give [Own](../crates/frt-store/src/own.rs) a permanent flag for this open database. A single helper records the transition and signals it once. Separate this from the transient `doubtful` guard around `write_with`. A successful save must never clear another thread's request. A normal save in progress must never trigger a restart.
2. Expose that decision via `Store::needs_reopening()` and an optional callback in [Settings](../crates/frt-store/src/store.rs). The callback only signals. Never join threads, drop the store or call back into store methods under a lock. Observe CDC degradation even where `written` or `committed` converts the result to success.
3. Test two simultaneous causes, a normal save in progress, panic before and during saving, and a successful save racing another failure. Assert one notification and a flag that stays set until a fresh open. A degraded commit must remain visible after reopen.

## 4. C — Cover every write path

**Done** with fdb `312142a`. See [fault injection, replay and checks](improvements_for_fdb1_results.md#c--cover-every-write-path).

Check before admitting each mutation and record the result before converting it to text, retrying or returning. A call already inside fdb may finish. Allow required rollback and cleanup. No later mutation may start after the stop is observed.

| Path | Where to change and test |
| --- | --- |
| Save, submit and preview | [writer.rs](../crates/frt-store/src/writer.rs) and `OwnTx::save`. Check enqueue, dequeue and the final save. Wake a sleeping writer on a failure from another thread. Resolve queued callers with `Closed` and keep reads available until shutdown |
| Trying SQL inside a batch or preview | [Checker::compute_once](../crates/frt-store/src/app.rs). Cover temporary `apply_zset` and rollback separately. fdb can return [`Withheld`](../../fdb/src/rights/errors.rs) for `RecoveryRequired`. Inspect the matching `last_original_error()` immediately, before cleanup or session replacement. Keep details private. A read-only `check_zset` does not apply the delta |
| Host mutations | In `own.rs` cover install, grant change and removal, pending grant completion, roles, index requests and removal, and space creation. Check each step of multi-statement operations. A failure during startup must fail the open. On the next open, finish pending grants as in [crash_tests.rs](../crates/frt-store/src/crash_tests.rs) |
| Maintenance | In [housekeeping.rs](../crates/frt-store/src/housekeeping.rs) cover index creation and drop, both checkpoint paths and each vacuum step. Check on the executing thread before the writer can take another job. Preserve `last_error` and stop retries |
| Unrestricted jobs | Gate `run_unlimited` at dispatch. Its arbitrary return type can hide errors. Keep it confined to measurements and demo setup, and propagate demo seeding failures. Do not rely on it for normal writes |

Extend the [write hooks](../crates/frt-store/src/write_tests.rs) with test-only injection at the other boundaries. Inject recovery and unknown outcomes where possible, including a failure outside the writer while jobs are queued. Count subsequent write attempts. Verify no new writes, a usable read, and one notification. Repeat with ordinary I/O and the other nonfatal cases and verify a later write succeeds. Reopen on the same files and replay identical app, session, number and contents for both possible unknown outcomes. Check rows, outbox and `frt_answers` for exactly one change.

## 5. D — Replace the store process with B3

**Done** in [phase C of broker B3](broker_b3_results.md#c--stores-on-demand-idle-stop-and-restart). The steps below describe the code before it.

1. Create the shutdown signal before `Store::open` in [run_serve](../crates/frt-broker/src/store_host.rs). Let the existing condition variable distinguish control-channel closure from a reopen request, including an early notification. Stop IPC, release handles and return a distinct status through [frt-store-host](../crates/frt-broker/src/bin/frt-store-host.rs). Avoid turning `Closed` into a definitive batch rejection.
2. [The broker loop](../crates/frt-broker/src/serve.rs) currently removes a lost store and denies pending requests. Reap the old child, remove its scope, listener and control channel, and [spawn a replacement](../crates/frt-broker/src/process.rs) for the same directory without reseeding. Register fresh handles and complete the handshake before routing new requests. Suppress restarts during intentional shutdown. Report incompatible or corrupt files to the host without attempting to recreate them.
3. Restart once immediately. For repeated failures, including failed opens, wait 1, 2, 4, 8, 16, 32, then 60 seconds between attempts. Use a timer only while waiting. Proposed reset after one minute of healthy service. Test the sequence with a controlled clock.
4. Extend [B1 tests](../crates/frt-broker/tests/b1.rs) with a long-lived app. On channel loss it requests a new database channel and resubmits the same numbered batch. Verify a new store PID, unchanged app PID, exactly one effect, a successful subsequent write and no leaked scopes. Check idle wakeups and ordinary shutdown separately.

## 6. E — Read the transaction version directly

**Done** with fdb `66196af`. See [results](improvements_for_fdb1_results.md#e--read-the-transaction-version-directly).

In `Own::start_reading`, use the existing transaction helper for one successful `BEGIN`, then `session.read_ts()`. Treat `None` as an internal error and clean up the session. Keep `end_reading` on retries and completion. Retain `latest_commit_ts()` in `Own::version` where a database-wide commit position is needed.

Extend `a_query_knows_its_version` with independent concurrent writers. Record each insert's **returned commit timestamp** with its key. Compare each snapshot to the keys committed through its reported version after joining the writers. Sampling the global version after an insert can pick up another writer's commit. Include empty, single-batch and paused multi-batch results.

## 7. F — Remove lookahead only if the reader still works

**Done** with fdb `66196af`: one-batch lookahead retained. See [results and reproducer](improvements_for_fdb1_results.md#f--remove-lookahead-only-if-the-reader-still-works).

First reproduce the [S1 race](store_s1_results.md#mistakes-that-the-tests-found) with one small result, repeated unrelated grant changes and index creation and removal. Verify actual index activity between queries. An open transaction can postpone a drop. Include a prepared statement using a dropped index.

In [reader.rs](../crates/frt-store/src/reader.rs), try removing `Begun::second` and fetching the next batch only after resumption. Keep the first fetch in the retryable part, the last-attempt `keep_rights`, re-preparation, cancellation checks and `Busy` or `Revoked` after delivery. Never replay a delivered prefix.

**Decision test.** Exercise zero rows, one batch with exactly exhausted byte credit or an oversized final batch, and paused large queries. Today `can_go_on` requires positive credit. Blindly pausing after the last batch can hide the end until timeout. Require completion without extra credit wherever the current reader completes, no extra rows after revocation, and no unrelated interruptions. If index changes interrupt a running query or end detection needs lookahead, retain it and record the reproducer. Otherwise compare time to first batch and peak memory on long queries before merging.

## 8. Verification

**Phase A at `312142a`.** The workspace check for all targets and formatting passed. The sync library passed 115 tests. After the rights and checkpoint test changes, the store library passed 129 tests with four ignored. Both idle tests passed, including the separate one-minute run. All 16 in-process app tests passed. The cross-version database check failed as described above.

Run the focused tests for each phase, then the relevant checks below. Run the idle test alone. The B3 checks need the [B1 sandbox environment](sandbox_broker_b1_results.md). Record the pinned fdb revision, failures and the decision for F with the results.

```sh
cargo check --locked --workspace --all-targets
cargo test --locked -p frt-sync -p frt-store
cargo test --locked -p frt-store --test idle -- --ignored --test-threads=1
cargo test --locked -p frt-app --features in-process-store --test in_process
cargo build --locked -p frt-launch -p frt-escape
cargo test --locked -p frt-broker --test b1
```
