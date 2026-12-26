# FRT: what changes in the store with fdb part 5

**Status.** Partly implemented. See the [implementation plan](../plans/improvements_for_fdb1_plan.md) for the remaining work and checks.
**Scope.** The [store](frt_store.md) and [part 5 of the fdb improvements](../../fdb/specs/frt_improvements_5.md#6-for-frt). Reviewed against FRT `47fd902` with both fdb crates updated to `312142a`. Checked again at FRT `41d12c0` with fdb `66196af`, which adds FI-26: [results](#checked-with-fdb-66196af).

**Upgrade warning.** The new fdb rejected a [test database checkpointed by the old version](../plans/improvements_for_fdb1_plan.md) with `CorruptWal`. Preserve existing files and use a fresh database for testing. `66196af` does not change the files again.

## Summary

| # | Change | Status |
| --- | --- | --- |
| [1](#1-build-with-the-current-fdb) | Build with fdb main at `312142a` | Done. `66196af` needs no change in the code |
| [2](#2-open-the-database-again-after-a-failed-write) | Stop writes when recovery is required or the outcome is unknown | [Phases B and C done](../plans/improvements_for_fdb1_results.md). Automatic restart belongs to [broker B3](frt_broker.md) |
| [3](#3-ask-the-session-for-its-version) | Read the snapshot version from the session | [Phase E done](../plans/improvements_for_fdb1_results.md#e--read-the-transaction-version-directly) |
| [4](#4-queries-no-longer-one-batch-ahead) | Remove the extra batch | [Phase F done](../plans/improvements_for_fdb1_results.md#f--remove-lookahead-only-if-the-reader-still-works): second batch stays for end detection without extra credit |
| [5](#5-a-failed-sync-can-lose-later-commits) | A failed sync of the disk must stop the store | **New. Waits for a fix in fdb** |
| [6](#6-live-queries-that-fdb-can-skip) | Measure that fdb skips live queries that a commit does not concern | New, for store S2. FI-26 is available |

FI-21 now contains panics while computing views. [Store S2](../plans/store_s2_plan.md) can use this and FI-19. Its eviction handling needs to recognize `EvictionReason::Panicked` and keep the text private.

## 1. Build with the current fdb

The exhaustive matches in [frt-sync](../crates/frt-sync/src/errors.rs) and [frt-store](../crates/frt-store/src/answer.rs) already covered `ViewWithoutContents` in `5f7bdd7`. The update adds `Panicked`. Sync treats it like other view calculation failures, and the app gets `Internal`.

### Checked with fdb `66196af`

In a copy of `41d12c0`, only `Cargo.lock` was changed with `cargo update fdb fdb-query`. Do not add `--offline` to that command: it took an older fdb from the cache, which has no `Panicked`.

| Check | Result |
| --- | --- |
| `cargo check --locked --workspace --all-targets` | Passed |
| Unit tests of `frt-store` and `frt-sync` | 141 and 116 passed, 4 of the store are ignored by default and were not run |
| `hostile`, `memory` and `idle`, one after another, with the idle test of one minute | 6 passed, one ignored in `hostile` was not run |
| `in_process` of `frt-app` | 16 passed |

## 2. Open the database again after a failed write

**Problem.** [FI-20 fixed the lost commits after a failed log write](../../fdb/plans/frt_improvements_results.md#21-fi-20--what-could-not-be-logged-is-not-in-the-log). An ordinary `Io` can stay a device error. A table can still return `RecoveryRequired` for every subsequent change until the database is opened again.

**After phase C**

| Case | Today |
| --- | --- |
| Ordinary `Io` while saving a batch | `Error::Device`. The app gets `Internal` and can try again. **Not safe if a sync has failed,** see [5](#5-a-failed-sync-can-lose-later-commits) |
| `RecoveryRequired`, an unknown outcome or a panic during the save | The writer stops. The failed batch and waiting batches get `Closed`. The host can inspect `Store::reopen_reason()` |
| Temporary writes while trying a statement or preview | The checker inspects the original of a `Withheld` error immediately. A fatal apply or rollback returns `Closed` to the app and keeps the reason private |
| Recovery or unknown outcome during housekeeping | The executing thread stops writes. Housekeeping keeps `last_error` and suspends retries |
| Recovery or unknown outcome during a host statement through `Own::written` or space creation | The caller gets the error and the store requests reopening |
| Failure while completing a pending grant on startup | Opening fails. A later open resumes the pending grant |
| `run_unlimited` | Dispatch stops with the writer. Jobs already admitted must propagate their own errors |
| Degraded CDC at a batch or host commit | The commit counts as saved. The store requests reopening |
| Reopen requested | The writer calls `Settings::on_reopen` once if set. [The broker host](../crates/frt-broker/src/store_host.rs) still needs to connect it in phase D |

**Target behavior across phases B to D**

1. **Keep recovery distinct.** Preserve `RecoveryRequired` through sync error conversion. Keep `Io` and `WriteConflict` as `Device`, and `DatabaseFull` as `Full`.
2. **A mark that stays.** `Own` gets a second flag, `must_reopen`, which nothing clears. `doubtful` cannot be used for it: `save` overwrites it after every batch and would erase what another thread has noted.
3. **Everything that writes sets it** after `RecoveryRequired` or `Unknown`. This covers saving, trying, previews, grants, roles, index requests, creating a space, and all housekeeping. One function in `Own` decides this, so that no place has its own rule. `Io` from a query that only reads does not count.
4. **Afterwards, nothing is written.** The writer, housekeeping and the statements of the host check the flag before each write. The failed batch and all that wait get `Closed`, as after an unknown commit today. An app may send its batch again under the same number: `frt_answers` tells whether it was saved.
5. **`needs_reopening()`** returns `true` for all of these cases.
6. **The host learns of it without asking,** through a callback in `Settings`, so that an idle store still does not wake up. `run_serve` then closes the store and ends its process with an exit code of its own, and the broker starts it again. That is simpler than replacing the database below all open apps and channels.
7. **If it happens again at once,** the broker waits 1 s, then twice as long each time, up to 1 minute. Otherwise a full disk would restart the store without end. Restarting is part of [step B3](frt_broker.md) and not built yet.

**Concurrency.** Work already inside fdb may finish. Cleanup and rollback must remain possible.

**Degraded CDC.** A known commit remains successful. Signal the need to reopen and stop further writes without losing the successful answer.

**Done when**

- a test for each kind of write in number 3 covers `RecoveryRequired` and unknown outcomes where applicable. Afterwards `needs_reopening()` is `true`, no new write starts, and queries still work;
- after opening again, a repeated batch is saved exactly once;
- `WriteConflict`, `DatabaseFull`, a timeout and ordinary `Io` on reads or writes do not close the store;
- a store process that signals recovery is replaced by a new one, and the app can write again without being restarted itself;
- the test for the idle store still passes.

The existing test for a simulated `Device` error in [write_tests.rs](../crates/frt-store/src/write_tests.rs) expects that the store goes on. That stays right for `Device`, once fdb reports a failed sync differently ([5](#5-a-failed-sync-can-lose-later-commits)).

## 3. Ask the session for its version

**Done** in [phase E](../plans/improvements_for_fdb1_results.md#e--read-the-transaction-version-directly) with fdb `66196af`.

`start_reading` in [own.rs](../crates/frt-store/src/own.rs) runs `BEGIN` and reads `session.read_ts()` directly without a loop, returning an internal error and cleaning up the session if `None`.

**Keep `latest_commit_ts()` for following changes** in [store S2](../plans/store_s2_plan.md). It waits until the readers of views have all changes up to the commit that it returns. `read_ts()` does not wait, so it does not tell that a reader is complete up to that version.

**Done when** the loop is gone, and a test with several writers finds that the rows of a query are those of the version that it reports.

## 4. Queries no longer one batch ahead

**Evaluated** in [phase F](../plans/improvements_for_fdb1_results.md#f--remove-lookahead-only-if-the-reader-still-works) with fdb `66196af`: **the second batch stays.**

FI-24 removes unrelated grant interruptions and index creation/removal does not interrupt running queries, as verified without lookahead. However, `SqlBatchStream` only reports exhaustion on the next `next_batch()` call, so removing lookahead causes queries whose final batch exhausts or exceeds byte credit (`allowed <= 0`) to pause until `query_open_time` timeout instead of ending cleanly, and keeps `MAX_OPEN` slots occupied.

**Today,** `read` and `begin` in [reader.rs](../crates/frt-store/src/reader.rs) stay one batch ahead so final batches still complete without extra credit, release their transactions immediately, and re-check rights before delivering buffered batches on multi-batch streams.

**What stays:**

- **`Busy` or `Revoked` after an interruption,** because the rights of the app itself can still change during its query.
- **Preparing again,** because fdb also refuses prepared statements for other reasons, such as an index that is gone.
- **`keep_rights` for the last attempt,** until it is shown that nothing else needs it.

**One thing gets worse:** if the own rights of an app change between the only batch of a small query and its end, the app has to ask again. This is rare and correct.

**Done when** the test for that mistake passes without the second batch, also while grants of other apps change all the time and indexes are created and dropped. The end of the stream must still reach a receiver that used its last byte of credit on the final batch. If indexes interrupt queries or completion needs extra credit, the second batch stays.

## 5. A failed sync can lose later commits

**Problem.** If `fdatasync` fails, fdb calls it again for the next commit. Linux can report such a failure only once: it then treats the data as written, although it never reached the disk. The second call succeeds, and fdb takes everything before it as saved.

**What tests showed,** with fdb `66196af` and simulated failures ([bug report](../../fdb/review/66196af/BUG_REPORT.md)). After one failed sync and a later power failure:

| The sync that failed | Lost |
| --- | --- |
| Of the log, during a commit | Up to all later commits, without any error on opening. A very small failed commit did no harm |
| Of the data file, during a checkpoint that was then repeated | All changes since the checkpoint before, without any error, or the table could no longer be read |

Without the power failure, nothing was lost.

| Question | Answer |
| --- | --- |
| Does the store notice? | No. It gets an ordinary `Io` and goes on, as decided in [2](#2-open-the-database-again-after-a-failed-write). Housekeeping also repeats a failed checkpoint |
| Does opening again help? | No. The files keep the damaged part |

**Change in fdb,** proposed in the bug report: after a failed sync of the log or the data file, fdb accepts no more writes. The commit returns `CommitOutcomeUnknown`, and later writes ask for opening again. Opening writes a new log and all pages that the log changes.

**Change in the store: none expected,** because it already stops after `CommitOutcomeUnknown` and `RecoveryRequired`. If fdb adds a new error for this, the matches in [frt-sync](../crates/frt-sync/src/errors.rs) and [frt-store](../crates/frt-store/src/answer.rs) need it too. Stopping after every `Io` instead is not advised: a full disk would then also close the store, and opening again would not repair the files.

**Done when** fdb has a test for this, and a store test lets a sync fail: the store stops, and after opening again and a simulated power failure every batch that was reported as saved is there exactly once.

## 6. Live queries that fdb can skip

**New with [FI-26](../../fdb/specs/frt_improvements_5.md#fi-26-skip-views-that-a-change-does-not-concern).** A commit no longer computes views that its rows cannot concern. With 100 such views, a commit of one row took 0.017 ms instead of 0.37 ms. The view needs a condition [`column = constant`](../../fdb/docs/SQL.md#many-views-on-one-table).

For [store S2](../plans/store_s2_plan.md):

- **Lists stay as planned.** All open lists of an app [share one source](frt_store.md#42-one-view-for-many-parameters), and that is still better than one view for each.
- **Totals, joins and the other queries with a view of their own benefit,** because all their values are written into the text. No extra work is needed for `WHERE space = 7 AND list = 3`.
- **`space = 7` alone helps little** if most views read the same space. fdb uses the condition that the fewest views share, here `list = 3`.
- **These do not count:** `>`, `IN`, `OR`, floating-point values, arrays, and a condition behind another one that can fail. In a join, each table needs a condition of its own, or its changes reach the view every time.

**Done when** the measurements of S2 include 100 open totals over different lists of one space, and a commit that concerns one of them does not get slower with the number of the others.
