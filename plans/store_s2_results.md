# Results: the store, live queries

Belongs to the [plan](store_s2_plan.md). Each phase adds a section.

## A — Groups and bundles

**Historical results.** The empty host views and the four-app reservation limit below applied to fdb `2c54a2b`. [FDB2 C](improvements_for_fdb2_results.md#c--first-views-and-memory) replaces both and records the new measurements.

**Built** on 2026-12-27 with fdb `2c54a2b`. [One random run hung](#solved-a-run-that-hung), which is fixed. An app can open a group, add, change and remove live queries, and take bundles. Everything runs inside the process. Rights that change, limits, and views that fdb gives up follow in phase B, and regions in phase D.

| Exit check | Result |
| --- | --- |
| After each bundle, the rows equal a new query as the app, in 10,000 random runs | Yes. One earlier run [hung](#solved-a-run-that-hung). After the fix, 10,008 runs ended without a failure. No run ever found wrong rows, also not the 19,600 or so before the fix |
| 100,000 random values find the same rows in the text as in a parameter | Yes, for all nine types, also `NULL`, `NaN`, `-0.0`, infinity, and texts full of quotes and comments |
| Constant writing never fails because a live query opens | None of the commits in the random runs failed. Without the empty views of the store, commits failed in all six parts of a control run |
| A change that is undone before `take` delivers nothing | Yes |
| `on_changed` comes once until the next `take`, and not for commits that do not concern the app | Yes. The random runs compare it with new queries before and after a commit |
| The facts of [section 2](store_s2_plan.md#2-what-was-checked-beforehand) are tests | Eight tests in `frt-sim/tests/fdb_facts.rs` |

**An idle store with 100 live queries** used no processor time in 60 s and did not wake up.

### Planted mistakes

I tried eight, each in a copy of the code with a build directory of its own.

| Mistake | Found by |
| --- | --- |
| The app is told without news | Random runs |
| The store does not follow the tables from the beginning | Random runs |
| `NaN` does not equal itself while merging | Random runs |
| Equal rows count once | Random runs |
| A view stays after the app has asked for other values | Random runs, since they compare the number of views |
| Changes are lost while a second equal query opens | **Not by random runs.** A test that stops the thread at this moment |
| Changes before its snapshot count twice | One of six parts of the random runs, and always by the same test |
| `take` does not look at the last commit if its wake-up is still to come | **Not found.** The moment is too short, and I know no test that would hit it. A comment explains it |

### Decided while building

| Decision | Reason |
| --- | --- |
| **The new rows of a changed query stay with the store until the app takes them,** and the old ones are followed until then | Otherwise, an app that changes its values twice could get the rows for the first ones and take them for the second |
| **One thread owns everything about live queries.** Others only leave messages for it | No lock that the writer could wait for |
| The app's wishes are a map with one entry per query, not a list | A hostile app cannot fill it with calls |
| Creating, reading and dropping views are jobs of the threads for queries. An app has at most four at the same time, and they do not count for the 32 calls that may wait | Dropping a view can wait for others. The thread for changes must never do that |
| **Texts with a quote are written as bytes:** `CAST(X'...' AS VARCHAR)` | `sqlparser` prints `''` and `\'` as if they were escaped already. The comparison after printing noticed it. fdb turns the expression into a constant, so it can still skip the view |
| A live query whose own text has two quotes in a row, or a backslash in front of one, is refused at the installation | The same problem. It could be lifted by writing these texts as bytes too |
| **`frt-store` uses `frt-app-schema` now,** no longer the other way round. The checks of the installer moved to `frt_store::app_schema` | The store needs `split` itself |
| `frt-sync` has a new error `Raced` | The writer must tell this case from other problems of the device |
| The time limit of D7 also counts for each view | One view alone must not take longer than all together |

### Solved: a run that hung

**One random run never ended.** The most likely cause is a mistake in the store, which is [fixed](#the-fix). No stacks were recorded at that time, so it is not proven that this run hung there. But the mistake itself is proven: a test hangs without the fix.

**What happened:** twelve processes with 834 runs each ran side by side, next to one more busy process. Eleven ended without a failure after less than three minutes. The first one (`--seed 10001`) stood still until it was stopped after 580 s.

| Known | From |
| --- | --- |
| It was probably the run with seed 10129 | Its directory was left behind and has the number 128, counted from 0 |
| Its database was opened at 14:16:38.26. The log, the data file and the directory of the change log were all written last at 14:16:38.52 | The times of the files |
| So it stood still after about 0.26 s. A whole run takes about 0.2 s, so this was late in the run or at its end | Calculated |
| It is not one of the waits for rows, views or `on_changed` | They all end after 10 s with a message |

**What can wait for ever in the test:** `Group::take`, `run_unlimited`, `next_batch` of a new query, and closing the store, which waits for the writer, the thread for changes and the threads for queries. It was not known which one it was. That the log and the data file were written at the same moment would fit a checkpoint, so either housekeeping or closing the database. That is a guess.

**Attempts to see it again, all without success:**

- 250 repetitions of seed 10129, ten at a time. So the seed alone does not decide it, but the order of the threads
- 9,800 runs with other seeds under `gdb`, which would have shown the stacks of all threads
- A longer search of the same kind was stopped after about seven minutes. It says nothing, because it would have shown a hang only at its end

Reading the code of the store and the locks of fdb around `latest_commit_ts` and dropping views showed no mistake in fdb, and found the bug in `frt-store/src/follow.rs` (`Follower::work` / `Follower::close`) and `frt-store/src/inbox.rs` (`Wake`):

- **Root cause:** `Follower::work` checks `self.closing.load(Ordering::Acquire)` *before* `self.wake.take()`, while `Wake::set` is still `true` after `sleep()` returns. If `Store::drop` -> `Follower::close` runs in that window, `self.closing.store(true)` followed by `self.wake.wake()` sees `set == true` and skips `thread.unpark()`. `Follower::work` then executes `self.wake.take()`, resetting `set` to `false`, finishes `group.step` with `unfinished = false`, and parks forever in `self.wake.sleep()` while `Store::drop` waits forever in `thread.join()`.
- **Matches every observation of seed 10129:** happened at the end of the run (~0.26 s for a ~0.2 s run) inside `Store::drop` right after `housekeeping.close()` checkpointed WAL and `data.pax` (14:16:38.52), left directory `128` behind because `Store` drops before `TempDir`, tripped none of the 10 s test waits, and required heavy contention (12 processes) to preempt between `closing.load()` and `wake.take()`.
- **Secondary startup race:** `Wake::belongs_to_this_thread` initializes `OnceLock<Thread>` inside the spawned thread rather than from `JoinHandle::thread()` in `Follower::start`, so an early `wake()` can miss `unpark()`.

#### The fix

- **"Wake up" and "end" are two bits of one number** in `Wake`, and the thread only sleeps while it is zero. Nothing takes "end" back, so it cannot be missed. A commit still wakes the thread without a lock.
- **`Follower::start` names the thread to wake** before anybody else has the follower.
- **After a panic while following changes, the group of this app is over.** Before, the thread could repeat a step that always panics without end. Now whoever waits for a bundle gets `Internal`, and so does every later call. The app is told once, its views are dropped, and it can open another group.

| Check | Result |
| --- | --- |
| `follow_tests`: wake the thread and close it, 10,000 times | **Without the fix, it hung after fewer than 50 times,** in the unchanged code. With the fix, it passes in debug and release builds |
| `follow_tests`: close a thread that has just begun, 10,000 times | Passes. It also did without the fix, so it does not show the second mistake |
| `live_tests`: a panic ends only this group | Passes |
| 10,008 random runs of `--test live` in twelve processes, seeds 10001 to 20008, next to the tests of `frt-sync` | All ended without a failure after about 3 minutes. Seed 10129 is one of them |
| Tests of `frt-store` and `frt-sync`, `fdb_facts`, `hostile` in a release build | Pass |
| Idle with 100 live queries, for 3 s and for a minute | Pass, each in a process of its own. Together in one process they fail, because each counts the threads of the other |
| `--test apps --runs 500`, `--test statements --runs 100`, `--test twins --runs 300`, `--test crashes --store fdb --runs 20` | Pass |
| `cargo fmt`, `cargo clippy --workspace --all-targets` | Clean |

### Checks before the fix

| Check | Result |
| --- | --- |
| `cargo fmt`, `cargo clippy --all-targets` | Clean |
| Tests of `frt-store` and `frt-sync` | Pass. `hostile` passes in a release build on a quiet computer. In a debug build next to another build, two of its time limits were exceeded |
| Idle for a minute with 100 live queries | Passes |
| `--test live --runs 500` | Passes |
| `--test apps --runs 500`, `--test statements --runs 100`, `--test twins --runs 300` | Pass |
| `--store fdb --runs 500`, `--test crashes --store fdb --runs 20` | Pass |
| `--store memory --runs 100000` | **Not complete.** `changes` and `device` pass. `world` was stopped after about 25 minutes, and `old-copies` did not begin |
| Tests of all other crates: broker, sandbox, escape, app, UI, IPC, package | **Not run,** only compiled. The broker uses `frt_store::app_schema` now |

After the random runs, only one type in `source.rs` was put into a `Box`. The tests for live queries and 240 random runs were repeated with it.

### Open for the next phases

- **First:** the checks above that are missing.
- **B:** second attempt of D6, limits, and changes of rights. **Done,** see [B](#b--rights-limits-and-views-that-are-given-up).
- **B (resolved in FDB2 C):** The old fdb reservation held space for four apps. A fifth app received the wrong error.
- **C:** Each list has a view of its own.
- **E:** The random runs have one app. Three apps, twins and a hostile app follow there.

## B — Rights, limits and views that are given up

**Built** on 2026-12-28 with fdb `ceda72d`. A live query survives a change of rights, too many changes and one failure of its view. Each of them gives it a new `Snapshot`.

| Exit check | Result |
| --- | --- |
| Every limit has a test that reaches it | Yes: 100 live queries, changes of one query and of all, rows of one snapshot, rows that are ready, memory of views, time of a view, pause |
| Every reason of fdb has a test that reaches it | **Except `Panicked`.** I know no query that makes fdb panic. A test checks its answer only. `Failed`, `OutOfMemory` and `TooSlow` really happen in the tests |
| 1,000 changes of rights during writes and `take` never deliver a hidden row or column | Yes. The test also searches the buffers of the batches |
| Changing the rights of one app gives another one no `Snapshot` | Yes, checked in the same 1,000 changes |
| An app that takes nothing stays within its limits after 100,000 commits, and is up to date with one bundle | Yes, in a release build. Less than 1 MiB waited. A debug build does 10,000, because reading 100,000 rows takes it longer than a query may |
| A view that is always too slow comes back at most as often as D6 says | Yes, also if the app removes the query and adds it again, or opens another group |

### Decided while building

| Decision | Reason |
| --- | --- |
| **A query that has lost its rows reads new ones only when the app asks for a bundle** | A hidden app then costs nothing but its views. The next `take` waits for them, at most the time of a query. What is still missing then ends with `Timeout`, and the others go on |
| **While a bundle is made, the rights cannot change.** The thread takes the lock of the rights only if it is free, and is woken when it becomes free | Once `change_grant` has returned, no bundle can have anything from before. The thread never waits for the lock |
| If the rights have changed since the last bundle, the thread asks all readers once more | fdb says which of them have ended. The others keep their rows |
| **Rows that are ready but not taken can need 64 MiB together.** A query whose rows do not fit ends with `TooLarge` | The plan had no limit for this, and 100 queries with 16 MiB each would be 1.6 GB. It is the size of the regions in phase D |
| If more than 4 MiB of changes come three times while the rows are read, the query ends with `Busy` | Otherwise it could begin again for ever |
| D6 counts for each registered query of the app, not for each live query | A new live query would otherwise begin with a clean record. The same commit can end several, which counts once |
| During the pause of 10 s, a query that needs a new view ends with `Busy` | Waiting would hold up the bundle |

### Verification (B)

| Check | Result |
| --- | --- |
| Formatting, Clippy for the whole workspace and all targets | No warnings |
| Tests of the library in a debug build | Pass. `a_receiver_that_never_reads_is_limited` was up to 13 ms over its limit of 600 ms next to other busy tests, and passes on its own. It has nothing to do with live queries |
| `--test live`, 10,000 runs, seeds 10001 to 20000 in ten processes | No failure, no writer race, no retry |
| `--test apps --runs 500`, `statements 100`, `twins 300`, `crashes 20` with fdb | Pass |
| `failed_sync`, `same_as_store`, `memory`, `hostile`, `idle`, the idle check of a minute, all in a release build, and `fdb_facts` | Pass |

The random runs do not change rights yet. That is part of phase E.

## C — Lists without a view

**Built** on 2026-12-28 with fdb `ceda72d`. Lists of an app that differ only in what the store compares itself share one source without contents. The rows of each list come from an ordinary query.

| Exit check | Result |
| --- | --- |
| The random runs of phase A run with both kinds of sources and give the same bundles | Yes, 1,410 runs, each with both kinds. Compared are the rows whenever nothing is missing, and the bundle after each single commit that concerns the app. Bundles in between depend on the time and can differ |
| Opening a list of 200 rows and moving its range take the same time with one and ten million rows as with 100,000 | Yes, see below. The difference is less than 1 ms |
| A source needs no memory for rows | Yes, 0 bytes of rows. fdb reserves 128 KiB for the queue of each reader |
| 100 open lists of one query slow down a commit as much as one | Yes |

### Measurements (C)

`cargo run --release -p frt-store --example live_times -- ROWS`. All files in memory, no disk sync, 200 rows in each list, an index on `(space, list)`. A desktop with some other programs open. Median and p99 in ms:

| | 100,000 rows | 1 million | 10 million |
| --- | --- | --- | --- |
| Open the first list, with its source | 1.7, p99 7.9 | 2.1, p99 8.0 | 2.6, p99 6.4 |
| Open one more list | 1.3, p99 5.1 | 1.8, p99 5.5 | 1.8, p99 7.0 |
| Move a range | 1.2, p99 7.8 | 1.7, p99 6.7 | 1.6, p99 5.8 |
| Commit of one row, without a list | 0.16 | 0.25 | 0.19 |
| with 1 list | 0.26 | 0.23 | 0.20 |
| with 10 lists | 0.25 | 0.22 | 0.26 |
| with 99 lists | 0.21 | 0.21 | 0.25 |
| Commit of 2,000 rows, without a list | 43 | 88 | 29 |
| with 1 list | 46 | 101 | 43 |
| with 99 lists | 52 | 108 | 44 |

**Not explained:** 2,000 rows take longest with a million rows, also without a list. So it does not come from live queries. [Phase F](store_s2_plan.md#10-f--measure-and-decide) measures again, with disk sync and in two processes.

### Decided while building (C)

| Decision | Reason |
| --- | --- |
| **Nothing is taken out if the rest of the query can fail for a row** | The shared source computes the rest for the rows of all lists. With `1 / votes`, a row of one list would have ended all others. fdb also reads a text as a time if both are compared, which fails for most texts. A test found that |
| **The source is opened first, and each list reads its rows in a job of its own** | A list that is too large or too slow then ends alone. It also makes sure that no change is missing between the rows and the source |
| Changed rows that wait for the rows of a list are filtered at once | A list then only pays for its own changes |
| `App::lists_without_index` returns the lists without a suitable index | Like `unchecked_statements`. The installer has to show it |
| `Settings::lists_as_views` follows lists as before | Only for the comparison |

### Verification (C)

| Check | Result |
| --- | --- |
| Formatting, Clippy for the whole workspace and all targets | No warnings |
| The conditions of lists choose the same rows as fdb, for the seven types that are not floating-point numbers, with random and `NULL` values | Pass |
| Tests of the library in a debug build | Pass |
| `--test live`, seeds 1 to 150 and 5 times 150 later ones, then 3 times 170 from 20001 on | No failure, no writer race, no retry |
| `--test apps --runs 500`, `statements 100`, `crashes 20` with fdb | Pass |
| `twins 300` | **Failed, and I overlooked it.** This table first said that it passed. The test expected `Busy` from a list while the memory for views is full, but a list needs no view since this phase. The store was right. The test uses a query with a view [since phase D](#verification-d) |
| `failed_sync`, `same_as_store`, `memory`, `hostile`, `idle`, the idle check of a minute, all in a release build, and `fdb_facts` | Pass |
| Tests of `frt-broker`, `frt-app` and `frt-app-schema` | Pass, **except `an_app_survives_twenty_dead_stores_and_saves_every_row_once`.** The app does not end within 8 s after the last kill. It fails in the same way before phase B (`6154291`), so live queries are not the cause. Not solved. Perhaps the disk is too slow for the rows that are left |

The tests of the broker need current programs: `cargo build --workspace --bins` first. With an old `frt-launch`, the sandbox refused `sync_file_range`.

## D — Regions and channels

**Built** on 2026-12-28 with fdb `ceda72d`. An app reaches the store over two channels, and reads its rows in shared memory that it cannot write to. Installed apps can use it: the broker passes on both channels, and `queries.sql` can declare live queries.

| Exit check | Result |
| --- | --- |
| The random runs of phase A pass between two processes | Yes, 1,240 runs. Each happens in three forms now: with shared lists, with a view for each list, and with the store in another process. The app gets the same in all of them. It also keeps batches for a while, and checks that they do not change until it releases them |
| Another process cannot write to a region | Yes. Mapping it writable, changing the mapping later, writing, opening it again and changing its size all fail, and the seals cannot be changed. The store still writes there |
| Closing the channel at any point leaves no view, reader, region or handle behind, after 10,000 times | Yes, with eight apps at once while another thread writes. Handles, threads and mapped regions of the process are the same as before. The store could clean all old rows, so nobody still reads them |
| An app that releases nothing, too much, or the same batch twice only harms itself | Yes. Whoever releases nothing gets a new snapshot instead of changes, and then `TooLarge`. Its one-off queries wait and end with `Timeout`. Another app on the same store notices nothing |
| An idle app and store do not wake up in 60 s with 100 live queries | Yes. Both ends of the channels were in the same process here |
| `frt-escape` passes again | Yes. The rules of the sandbox did not have to change |

### Decided while building (D)

| Decision | Reason |
| --- | --- |
| **The broker makes both channels.** `RequestDatabase` returns them together, and `Database` has no method that opens a group | The sandbox of the store forbids `socketpair`, and I did not want to weaken it. The channel for live queries closes with the one of the database, so a revoked right still ends everything |
| **Changes can use 48 of the 64 MiB** | A new snapshot has at most 16 MiB. So it always fits when changes do not |
| If a change does not fit, the query of which the app holds most begins again, at most once in each bundle | So it ends. If its snapshot does not fit either, it ends with `TooLarge` |
| **Rows are written only while the rights cannot change,** and only if they were read with the same rights | The app sees everything in a region at once. Otherwise it could read hidden rows that no message ever names |
| One-off queries have 16 MiB of their own, and wait if these are full | They would otherwise take the room of the live queries. Nobody else waits for them |
| **If the rights change while a one-off query runs, it ends with `Busy`** | Its rows may not be written anymore. The app asks again |
| Whoever cancels a `Take` loses the group | The bundle in it would be missing for ever |
| The rest of a bundle in several messages stays valid if the rights change in between | The app could read the rows since the first message |
| `-- live N:` in `queries.sql` | Not in the plan. Without it, no installed app could follow anything |

### Solved: twenty dead stores

`an_app_survives_twenty_dead_stores_and_saves_every_row_once` failed since before phase B. The app is not stuck. It saves 1,000 rows one after the other, and each waits for the disk, which takes 3 to 40 ms here. The test allowed 8 s after the last kill. With more time, it ends after 14.5 s in total and has every row once. So only this test waits longer now.

### Verification (D)

| Check | Result |
| --- | --- |
| Formatting, Clippy for the whole workspace and all targets | No warnings |
| Tests of all other crates in a debug build | Pass. **Next to other busy tests, six that measure time failed**: `a_receiver_that_never_reads_is_limited`, and in the broker `a_hidden_app_is_frozen_when_it_is_ready_or_after_its_time`, `a_thousand_switches_end_as_asked_last`, `every_end_is_noticed_at_once_with_its_reason`, `a_date_ends_running_apps_and_counts_while_the_broker_is_down`, and the new `a_query_whose_rows_are_never_released_ends`, which has more time now. Each passes three times in a row alone |
| Tests of `frt-sync` in a debug build, which this phase does not change | 118 of 121 had passed at the time of the commit, and the rest was still running. `portions_of_a_new_space_give_views_more_time` failed next to other busy tests, and passes twice in a row alone |
| `--test live`, 1,240 runs in parts, seeds from 60000, 70000 and 71000 on | No failure, no writer race, no retry |
| `--test apps --runs 500`, `statements 100`, `twins 300`, `crashes 20` with fdb | Pass |
| `closing` with 10,000 times, `failed_sync`, `same_as_store`, `memory`, `hostile`, `idle`, the idle check of a minute, all in a release build, and `fdb_facts` | Pass |
