# FRT: what changes in the store with fdb part 5

**Status:** proposed on 2026-12-26, not implemented.
**Belongs to:** the [store](frt_store.md) and [section 6 of part 5](../../fdb/specs/frt_improvements_5.md#6-for-frt) of the improvements of fdb. FI-20 to FI-26 are explained there.
**Based on:** the code of FRT at `0b60cd0` and of fdb at `9f8750c`. Only [number 1](#1-build-with-the-current-fdb) was tried. The rest comes from reading the code.

## Summary

| # | Change | Waits for | When |
| --- | --- | --- | --- |
| [1](#1-build-with-the-current-fdb) | Two new cases, so that FRT builds with the current fdb | Nothing | **Before the next `cargo update fdb`** |
| [2](#2-open-the-database-again-after-a-failed-write) | Open the database again after every failed write | Nothing | **Now.** Until FI-20 is there, saved changes can be lost |
| [3](#3-ask-the-session-for-its-version) | Ask the session for its version | FI-25 | Any time, tiny |
| [4](#4-queries-no-longer-one-batch-ahead) | Queries are no longer one batch ahead | FI-24 | After FI-24 |

**Also for the order of work:** FI-21 has to be there before the store runs views of apps ([step S2](../plans/store_s2_plan.md)). Until then, one panic in a `GROUP BY` view makes every later commit to its table panic.

## 1. Build with the current fdb

**Problem.** Since `9f8750c`, fdb has the error `ViewWithoutContents`. `class` in [frt-sync/src/errors.rs](../crates/frt-sync/src/errors.rs) and `answer` in [answer.rs](../crates/frt-store/src/answer.rs) have no wildcard on purpose, so `frt-sync` and `frt-store` do not build with it.

**Change.** The store creates these views itself and never reads them with SQL. So the error is a mistake in our code: `Class::Bug` and `Answer::Internal`.

**Tried:** with these two cases, all crates that use fdb or `fdb-query` build in a copy, with their tests, except `frt-ui`, which I did not try. No tests were run.

## 2. Open the database again after a failed write

**Problem.** If fdb cannot write its log, for example because the disk is full, it returns `Io`. But it can keep the record and write it later ([FI-20](../../fdb/specs/frt_improvements_5.md#fi-20-a-record-that-could-not-be-logged-must-not-stay-in-the-log)). If the record was the split of a leaf, **later commits are reported as saved and are gone after the database is opened again.** In a simulation, two of about 370 runs lost changes.

Independently of this, a table can return `RecoveryRequired` for every change from then on. Only opening the database again helps.

**What the store does today:**

| Case | Today |
| --- | --- |
| `Io` or `RecoveryRequired` while saving a batch | `Error::Device`, the app gets `Internal`, and **the next batch is saved as if nothing had happened** |
| The same while trying a statement or in a preview, which write rows too and undo them | The same |
| The same in housekeeping | Only a text in `last_error` |
| The same while changing grants, roles or indexes, or creating a space | Only the caller gets the error |
| `CommitOutcomeUnknown` in the row above | **`needs_reopening` stays `false`,** because only `OwnTx::save` sets `doubtful` |
| `needs_reopening()` is `true` | The store saves nothing more, but **nobody asks for it outside the tests.** `run_serve` in [store_host.rs](../crates/frt-broker/src/store_host.rs) goes on with a store that can only read |

**Change.**

1. **A new error for the disk.** `frt-sync` puts `Io` and `RecoveryRequired` into `Error::Device`, together with harmless ones such as `WriteConflict`. They get a case of their own, `Error::Disk`: nothing was written, but the database has to be opened again before the next change. `DatabaseFull` is not part of it. That is the limit of fdb itself, and it refuses the change without a failed write.
2. **A mark that stays.** `Own` gets a second flag, `must_reopen`, which nothing clears. `doubtful` cannot be used for it: `save` overwrites it after every batch and would erase what another thread has noted.
3. **Everything that writes sets it** after `Disk` and `Unknown`: saving, trying, previews, grants, roles, index requests, creating a space, and all housekeeping. One function in `Own` decides this, so that no place has its own rule. `Io` from a query that only reads does not count.
4. **Afterwards, nothing is written.** The writer, housekeeping and the statements of the host check the flag before each write. The failed batch and all that wait get `Closed`, as after an unknown commit today. An app may send its batch again under the same number: `frt_answers` tells whether it was saved.
5. **`needs_reopening()`** returns `true` for all of these cases.
6. **The host learns of it without asking,** through a callback in `Settings`, so that an idle store still does not wake up. `run_serve` then closes the store and ends its process with an exit code of its own, and the broker starts it again. That is simpler than replacing the database below all open apps and channels.
7. **If it happens again at once,** the broker waits 1 s, then twice as long each time, up to 1 minute. Otherwise a full disk would restart the store without end. Restarting is part of [step B3](frt_broker.md) and not built yet.

**What remains.** This makes the loss less likely, but does not exclude it. Other threads can commit between the failed write and the flag, for example a grant or an index while a batch is saved. **Only FI-20 removes the cause.**

**After FI-20,** an `Io` alone no longer requires opening again, so `Io` can go back to `Device`. `RecoveryRequired` and `Unknown` stay as described here, and so do numbers 2 to 7.

**Done when**

- a test for each kind of write in number 3 lets it fail with `Io`, with `RecoveryRequired` and with an unknown outcome. Afterwards `needs_reopening()` is `true`, no other write reaches fdb, and queries still work;
- after opening again, a repeated batch is saved exactly once;
- `WriteConflict`, `DatabaseFull`, a timeout and an `Io` of a query do not close the store;
- a store process whose disk fails is replaced by a new one, and the app can write again without being restarted itself;
- the test for the idle store still passes.

The existing test for a simulated `Device` error in [write_tests.rs](../crates/frt-store/src/write_tests.rs) expects that the store goes on. That stays right for `Device`.

## 3. Ask the session for its version

**Today,** `start_reading` in [own.rs](../crates/frt-store/src/own.rs) calls `latest_commit_ts()` before and after `BEGIN` and starts again if something was committed in between.

**Change.** With [FI-25](../../fdb/specs/frt_improvements_5.md#fi-25-a-session-tells-its-version), it is `BEGIN` and `session.read_ts()`, without a loop.

**Done when** the loop is gone, and a test with several writers finds that the rows of a query are those of the version that it reports.

## 4. Queries no longer one batch ahead

**Today,** `read` and `begin` in [reader.rs](../crates/frt-store/src/reader.rs) always compute one batch more than the app gets. The reason was a small query that a change of rights for *another* app had interrupted [between its only batch and its end](../plans/store_s1_results.md#mistakes-that-the-tests-found).

**Change.** With [FI-24](../../fdb/specs/frt_improvements_5.md#fi-24-a-version-of-the-rights-for-each-user), only changes that concern the app itself interrupt its queries. Then the second batch can go, together with its memory and the time until the first batch of long results.

**What stays:**

- **`Busy` or `Revoked` after an interruption,** because the rights of the app itself can still change during its query.
- **Preparing again,** because fdb also refuses prepared statements for other reasons, such as an index that is gone.
- **`keep_rights` for the last attempt,** until it is shown that nothing else needs it.

**One thing gets worse:** if the own rights of an app change between the only batch of a small query and its end, the app has to ask again. This is rare and correct.

**Done when** the test for that mistake passes without the second batch, also while grants of other apps change all the time and indexes are created and dropped. If indexes interrupt queries too, the second batch stays.
