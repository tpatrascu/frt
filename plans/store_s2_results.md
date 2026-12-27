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
- **B:** A live query on a view that fdb has given up ends at once with its reason. The second attempt of D6 is missing. So are the limits for waiting changes and for snapshots.
- **B:** After a change of rights that touches a live query, it ends with `Revoked`, also if it would still be allowed. Changes that already wait are still delivered.
- **B (resolved in FDB2 C):** The old fdb reservation held space for four apps. A fifth app received the wrong error.
- **C:** Each list has a view of its own.
- **E:** The random runs have one app. Three apps, twins and a hostile app follow there.
