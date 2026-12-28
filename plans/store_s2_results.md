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

## E — Prove that it holds

**Built** on 2026-12-28 with fdb `ceda72d`. The runs found two real mistakes in the store: a [database that would not reopen](#a-database-that-would-not-reopen) and a [query that ended although nothing was lost](#a-right-that-was-not-lost). Both are fixed.

| Exit check | Result |
| --- | --- |
| 10,000 random runs without a failure | Yes, seeds 1 to 10,000 after the last fix. No writer race and no retry in 1.4 million commits |
| 100,000 twin runs without a failure | Yes, seeds 1 to 100,000 after the last fix. 98,627 times, something hidden changed. In 830,176 comparisons without a visible change, both apps heard nothing |
| All mistakes found, and nothing in an unaltered copy | Yes, [all 17](#planted-mistakes-e) |

### What the runs check

- Each seed of `--test live` now starts with three apps and 40 steps of the S1 simulation. The apps can wait before taking a bundle. A separate implementation of eleven queries filters the reference rows by the app's rights and computes the answers again. The test compares row counts including duplicates, parameter changes, revocations and notifications. It then runs the same seed with shared lists, separate views and a store in another process as in D.
- In `--test twins` both apps follow the readable columns and counts by space. They open queries in the same order, one at a time. After each step the test compares the kinds of parts, query IDs and weighted rows, ignoring the version numbers. The visible rows also say whether to expect a notification. When the rows stay the same, taking a bundle checks that neither app received a notification or rows.
- The hostile app changes a large list and holds every shared batch until refused. It then makes a view fail twice. A fresh installation asks for 100 joins and takes nothing. The other app follows ten lists and edits a common row ten times a second during the joins. Each write must finish within 800 ms and give all ten lists the expected changes without a new snapshot.

### A database that would not reopen

The random runs found a real failure on close. A queued job had no reader left to collect its result. The reader kept the job, the job kept the app and the app kept the reader. This kept the database locked across a restart. Closing the reader now removes abandoned jobs and streams and ends their calls outside the lock. A regression test pauses all four workers, queues a live query and checks that the database is released and reopens.

A test helper also lost track of batches that arrived in the call releasing the previous ones. It now releases those in turn. The test for changed rights deliberately holds the old batch and verifies that the new snapshot uses another region and the old bytes stay intact.

### A right that was not lost

Seed 9699 of `--test live` ended a query with `Revoked`, although the app could still read all of its columns. It happened about once in 10,000 runs and not again with the same seed, because it depends on the order of the threads.

**What happened:** a change of rights came after fdb had created the view and before the store opened its reader. fdb drops a view that was built with other rights. The reader then found no view with this name, and the store took that for a right that is gone. While the rights are still being changed, fdb refuses the reader with `AccessDenied` instead, which the store misunderstood in the same way.

**The fix:** a view belongs to the app that reads it. So if fdb refuses it or does not find it, its rights are outdated, and this says nothing about the query.

- A view that was just created is created again, at most three times. The last time, the rights cannot change meanwhile.
- If the view was there before, the query gets another one. The other queries of that view do as well.
- If the new rights do not allow the query, creating the view fails, and it still ends with `Revoked`.

Three tests change the rights at exactly this moment: before the first reader, for a view with rows and for a list, before the next reader of a view that others already use, and with rights that no longer allow the query.

Without the fix, the first two fail with `Revoked`. For a view that others already use, that only happened if the reader had answered before the thread for changes noticed the new rights, so the test holds that thread. The third one makes sure that a right that is really lost still ends the query.

### Two tests that were wrong

Both failed only next to many other busy processes. Neither was a mistake of the store.

- `a_view_that_is_given_up_comes_back_once` measured the pause of 10 s from the moment at which the log knew of the failure. The pause begins a little later. If the thread was held up in between, the last query came too early and rightly got `Busy`, and the test waited for rows that could not come. With a delay added at this place, the old test always fails and the new one passes. The helper for loading rows now says at once if a query has ended.
- `closing_leaves_nothing_behind` counted handles, threads and regions while both ends were still closing what the preparation had used. In all 27 failures, **less** was open at the end than at the beginning. It now begins to count when nothing has changed for 250 ms, and still wants exactly the same numbers. 300 runs with ten at a time passed.

### Planted mistakes (E)

Each [number in the plan](store_s2_plan.md#9-e--prove-that-it-holds) was enabled separately in a copy with its own build directory. All 17 were detected. The 15 distinct tests, including the additional regression for closing, passed together in an unmodified release build.

| Mistake | Test that failed |
| --- | --- |
| 1, 7. A part runs ahead, or the next notification is lost | `a_commit_overtakes_take_between_two_sources` |
| 2, 3, 6. Start collecting too late, count changes twice or notify too early | `changes_while_the_rows_are_read_count_once` |
| 4. Lose a duplicate | `a_row_can_be_there_several_times` |
| 5. Merge the two signs of zero | `what_adds_up_to_nothing_is_gone` |
| 8. Keep changes across a change of rights | `a_change_of_rights_replaces_what_the_app_reads` |
| 9. Reuse an old region across a change of rights | `new_rights_mean_new_regions` |
| 10. Return an unreleased batch to the pool | `whoever_releases_nothing_loses_its_own_queries` |
| 11. Swap parameters of the same type | `a_view_keeps_the_order_of_equal_typed_parameters` |
| 12. Match two nulls | `a_null_condition_does_not_match_a_null_in_a_change` |
| 13. Drop negative weights | `lists_with_other_values_share_a_source` |
| 14. Disable logical delta buffering | `the_first_reader_does_not_make_the_writer_retry` counted one race and one retry even though the commit succeeded |
| 15. Keep the last view | `equal_queries_share_a_view_that_goes_with_the_last_one` |
| 16. Skip the pause | `a_view_that_is_given_up_comes_back_once` |
| 17. Apply the first message of a split bundle alone | `a_bundle_can_need_several_messages` |
| Leave the queued job on close | `closing_with_a_queued_live_query_releases_the_database` |

### Verification (E)

The random runs changed rights 16,072 times, opened the store again 7,971 times, and followed live queries after 5,423 crashes. The apps were told of a change 21,999 times, and 350,184 times rightly of nothing.

| Check | Result |
| --- | --- |
| Formatting, Clippy for the whole workspace and all targets | No warnings |
| Tests of the store library in a release build | 223 pass. A debug build next to the sweeps exceeded time limits in nine tests. These nine pass on their own |
| Tests of all other crates in a release build | Pass. `hostile_syscall_flooder_is_stopped_while_honest_app_stays_under_5ms` needed 6 ms next to the sweeps, and passes three times in a row alone |
| `--test apps --runs 500`, `statements 100`, `crashes 20` with fdb | Pass |
| `--store memory --runs 100000` for `changes`, `device`, `world` and `old-copies` | Pass. This was [not complete](#checks-before-the-fix) in phase A. The last two ran in parts of 1,000, before the fix of this phase. It does not change what they use |
| `--store fdb`, 500 runs of each of the four | Pass |
| `closing` with 10,000 times, `failed_sync`, `same_as_store`, `memory` in a release build, and `fdb_facts` | Pass |
| `hostile`, `idle` and the idle check of a minute in a release build, on a quiet computer | Pass. Next to an app with hostile live queries, the longest of 58 writes took 1.7 ms. The limit is 800 ms |

## F — Measure and decide

**Measured** on 2026-12-28 with fdb `ceda72d`, in two processes, with the disk sync on unless noted. `cargo run --release -p frt-sim --example live_group_times -- MODE ROWS`, with `-by-list` after the mode for queries with `list = …`. Each line has 500 samples, except for 50 commits of 2,000 rows. The tables with 100,000 rows were measured twice, and both runs are named if they differ. Only a desktop and an editor were open besides. **One sync of this disk alone** takes 3.2 ms, p99 mostly 6 to 7 ms.

### Does the design hold?

**Yes for one app and for a few. Not for 16 apps that show the same data with 20 live queries each.** Hidden ones now [lose their views](#decided-apps-that-take-nothing-lose-their-views).

| The design has to change if | Result |
| --- | --- |
| a change takes more than 8 ms p99 because of the store | **Not with up to six apps:** at most 6.4 ms are left without the disk, with the 100 live queries of five others, and 2.4 to 7.8 ms with one app. **With 16 apps, the commit alone needs 12 to 17 ms** |
| 100 open lists slow down a commit by more than 1 ms | No, by 0.2 to 0.3 ms |
| opening a list takes longer than 20 ms p99 | No, 3.0 to 8.4 ms, with any number of rows. The 22 ms of [FDB2 J](improvements_for_fdb2_results.md#opening-live-queries) are gone, because fdb no longer syncs files for a view in memory |
| a limit does not hold | No, see [E](#verification-e). fdb gave up no view during the measurements |

### A change comes back

From `Submit` until the app has the bundle, median and p99 in ms:

| Open live queries | 100,000 rows | 10 million | 100,000 without disk sync |
| --- | --- | --- | --- |
| One list | 5.0, p99 8.7 | 5.1, p99 8.3 | 0.8, p99 7.8 |
| 100 lists | 4.8 to 5.2, p99 8.2 to 8.6 | 5.1, p99 8.7 | 0.9, p99 3.6 |
| 20 totals | 5.6 to 6.1, p99 9.3 | 6.0, p99 9.6 | 1.3, p99 2.4 |
| One list, and five other apps with 20 each | 9.9 to 10.0, p99 **13.8** | 9.4, p99 **13.5** | 3.6, p99 6.4 |

- The queries choose their rows with a range of IDs here. With `list = …` instead, the last line is 8.5, p99 12.2 with the disk and 3.0, p99 5.5 without it.
- The first three are better than the 10.26 to 12.23 ms that were [accepted in S1](store_s1_results.md#accepted-after-verification). **The last one is worse,** by about 1.5 ms, or as good with `list = …`.
- Nearly all of it is the commit. The bundle comes 0.2 to 0.4 ms after it.
- The p99 of 7.8 ms with one list and without disk sync comes from the first measurement after loading. With 100 lists right after it, it is 3.6 ms.

### Opening and scrolling

Until the app has the rows, median and p99 in ms. A list and a join have 200 rows:

| | 100,000 rows | 1 million | 10 million |
| --- | --- | --- | --- |
| Open a list | 2.5 to 2.7, p99 3.0 to 8.4 | 2.5, p99 3.1 | 2.8, p99 4.9 |
| Scroll it by a page | 2.0 to 2.2, p99 2.6 to 7.2 | 2.2, p99 2.6 | 2.3, p99 3.3 |
| Open a total | 2.0, p99 2.5 to 3.8 | 2.0, p99 2.4 | 2.1, p99 2.6 |
| Other values for a total | 2.0, p99 2.2 to 2.5 | 2.0, p99 2.4 | 2.1, p99 2.5 |
| Open a join | 2.8, p99 3.5 to 3.8 | 3.0, p99 3.4 | 2.8, p99 3.2 |
| Other values for a join | 2.7, p99 3.2 | 2.9, p99 3.2 | 2.8, p99 3.4 |

### What live queries cost the writer

Median and p99 of `Submit` in ms, with 100,000 rows:

| Open lists | One row | Without disk sync | 2,000 rows | Without disk sync |
| --- | --- | --- | --- | --- |
| None | 4.5 to 4.6, p99 7.9 to 8.8 | 0.60, p99 0.9 | 117, p99 148 to 155 | 111, p99 128 |
| 10 | 4.9, p99 8.4 | 0.68, p99 1.1 | 120 to 122, p99 142 to 152 | 115, p99 124 |
| 100 | 4.7 to 4.9, p99 7.9 to 8.3 | 0.75, p99 1.2 | 121 to 124, p99 142 to 143 | 117, p99 124 |
| 300 of three apps | 4.8 to 5.2, p99 7.9 to 8.6 | 0.65, p99 1.0 | 129 to 145, p99 141 to 178 | 119, p99 133 |

A commit of 2,000 rows replaces the rows of all ten lists that it touches, because their changes are larger than they are themselves. That is [intended](../specs/frt_store.md#51-what-waits).

**Views cost more than lists.** An app with 20 usual live queries needs 17 views: one for its lists, and one for each total, join, `DISTINCT` and `LIMIT`. What they cost depends on whether a commit concerns them.

**If it does not, fdb can skip them** ([FI-26](../specs/improvements_for_fdb1.md#6-live-queries-that-fdb-can-skip)), but only with a condition like `list = 3`. `Submit` for one row, with open totals over different lists of one space, of which it concerns one. Median and p99 in ms, without disk sync:

| Open totals | `list = $2` | `id BETWEEN $2 AND $3` |
| --- | --- | --- |
| 1 | 0.82, p99 1.2 | 0.78, p99 1.2 |
| 10 | 0.78, p99 1.2 | 0.91, p99 1.3 |
| 100 | 0.85, p99 1.3 | **2.24, p99 3.6** |

With the disk, the medians for 100 totals are 5.2 to 5.4 ms with the list and 7.6 to 7.7 ms with the range. The disk was too slow at that time to say anything about p99: one sync alone took 15 to 17 ms. So a commit does not get slower with the number of the other totals, which was [still to be shown](../specs/improvements_for_fdb1.md#6-live-queries-that-fdb-can-skip).

**If it does, each view adds about 0.09 ms.** Here, all apps show the same four lists, and each commit changes a row in one of them. With 16 apps, that concerns about 80 views. `Submit` for one row, median and p99 in ms:

| Apps, their views | Range, with disk | Without | List, with disk | Without |
| --- | --- | --- | --- | --- |
| 1, 17 | 5.9 to 6.0, p99 9.5 to 9.6 | 1.3, p99 1.9 | 5.9, p99 9.4 | 1.1, p99 1.7 |
| 16, 272 | 14.1 to 14.3, p99 21 to 22 | 9.6, p99 12.0 | 13.3, p99 19.0 | 7.9, p99 16.6 |
| 16 that take nothing, 272 | 14.3 to 14.8, p99 19 to 21 | 10.0, p99 12.1 | 12.5, p99 17.8 | 8.4, p99 13.9 |

- It makes no difference whether the apps take their bundles. The time goes into the commit.
- A profile shows the writer thread at work for three quarters of the time. fdb computes one view after the other in it. The time is spread over many small steps, mostly memory for small batches, so there is no single thing to fix.

### Memory

| Apps with 20 live queries | Reserved for views | Process, after opening them | After 500 commits |
| --- | --- | --- | --- |
| 1 | 2.5 MB | +5 MB | +8 MB more |
| 16 | 40 MB, the largest app 2.5 MB | +23 MB | +6 MB more |
| 16 that take nothing | the same | +4 MB | +5 MB more, and +1 MB when they come back |

- The process has 380 to 400 MB with nothing open, mostly the cache for pages of fdb.
- The numbers for the process are too low for the later lines, because it uses again what the earlier ones have freed. The reserved bytes do not have this problem.
- After 500 missed commits, an app got new rows for two of its 20 live queries and only the changes for the others.

**The settings stay:** 64 MiB for an app are 25 times what 20 usual live queries need, and 256 MiB for all are six times what 16 such apps need. The time limit of 50 ms stays as well.

### A burst

500 commits, one after the other, took 2.5 s. The app was told 127 times and took 127 bundles, at most one for each frame of 1/60 s. It had everything less than 0.2 ms after the last commit.

### Decided: apps that take nothing lose their views

With 16 apps that all show the same data, each commit took 7 to 9 ms longer. [Section 12 of the plan](store_s2_plan.md#12-main-risks) expected this. Decided on 2026-12-28, and built: **an app that leaves changes unread for 30 seconds loses its views. The user can set another time for each app,** from a second to a day.

- **Hidden apps are frozen, so they take nothing.** The store does not need to know who is hidden. An app that may run in the background and takes its changes keeps its views.
- **The store builds the views again** when the app takes its next bundle, and sends all rows instead of changes. Until then, the app shows its last picture.
- **It does not count as a view that fdb gave up,** so a query does not end because of it.
- **The bundle can wait longer now:** the time of a query for every four queries that are missing, because only four run at once. Before, it was the time of one query for all, and many slower queries would have ended with `Timeout` after each rest.
- The time is in the grant of the store (`unread_ms`) and in the limits of an app in the broker. A new value counts at once.

`Submit` for one row with 16 apps that take nothing, median and p99 in ms, measured with `rest` as the mode and half a second instead of 30:

| Queries | With their views, without disk sync | Without views | With disk, with views | Without views |
| --- | --- | --- | --- | --- |
| Range | 10.0, p99 12.1 | **0.65, p99 6.8** | 14.3 to 14.8, p99 19 to 21 | **4.9, p99 17.6** |
| List | 8.4, p99 13.9 | **0.65, p99 4.1** | 12.5, p99 17.8 | **5.0, p99 16.0** |

- **That is as fast as with nothing open** (0.60 and 4.5 to 4.6 ms).
- p99 with the disk says little here: it was as high with one app, while the disk was slow.
- **An app has the rows of its 20 queries back after 10 to 23 ms.** The 40 MB of all views are free meanwhile.

**Tested:** eight tests in `live_limit_tests.rs`, one in the broker, and three planted mistakes. One of them, a view that is opened again and again for an app that rests, was found only after I had added the last test. In 40 % of the random runs of `apps`, apps rest after 1 ms. 2,000 of these runs passed, with 990 results that came back after a rest. So did 1,000 runs of `live`, 2,000 of `twins`, 100 of `statements` and 20 of `crashes`, and all tests of the store, the broker and the app library.

**What stays:**

- 16 *visible* apps that show the same data still make a commit 7 to 9 ms longer. If that turns out to be common, fdb could compute the views of a commit on several threads.
- A hidden app that no commit concerns is told nothing, so it keeps its views. They cost nothing if fdb can skip them, and 0.01 to 0.02 ms each if their queries have a range.
- A query over a whole large table takes as long after a rest as when it was opened first.

For developers, the measurement says something as well: **a query with `list = $1` is cheaper for others than one with a range,** if it needs a view of its own.

### Not measured

- 2,000 rows in one commit next to totals and joins of the same app. Here, only lists were open.
- Many apps that show different data. From the totals above, they should cost little if their queries have a condition with `=`.
- p99 of the totals with a disk as fast as for the other lines.
- An idle computer without a desktop.
