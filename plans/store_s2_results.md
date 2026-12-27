# Results: the store, live queries

Belongs to the [plan](store_s2_plan.md). Each phase adds a section.

## A — Groups and bundles

**Built** on 2026-12-27 with fdb `2c54a2b`, **with one open problem: [a run that hung](#open-a-run-that-hung).** An app can open a group, add, change and remove live queries, and take bundles. Everything runs inside the process. Rights that change, limits, and views that fdb gives up follow in phase B, and regions in phase D.

| Exit check | Result |
| --- | --- |
| After each bundle, the rows equal a new query as the app, in 10,000 random runs | **Not fully.** One of 10,000 runs [hung](#open-a-run-that-hung), and the cause is unknown. No run found wrong rows: about 19,600 finished, in three rounds with different seeds |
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

### Open: a run that hung

**One random run never ended.** The cause is not known, and neither is whether it is in the store, in fdb or in the test. Nothing was changed because of it.

**What happened:** twelve processes with 834 runs each ran side by side, next to one more busy process. Eleven ended without a failure after less than three minutes. The first one (`--seed 10001`) stood still until it was stopped after 580 s.

| Known | From |
| --- | --- |
| It was probably the run with seed 10129 | Its directory was left behind and has the number 128, counted from 0 |
| Its database was opened at 14:16:38.26. The log, the data file and the directory of the change log were all written last at 14:16:38.52 | The times of the files |
| So it stood still after about 0.26 s. A whole run takes about 0.2 s, so this was late in the run or at its end | Calculated |
| It is not one of the waits for rows, views or `on_changed` | They all end after 10 s with a message |

**What can wait for ever in the test:** `Group::take`, `run_unlimited`, `next_batch` of a new query, and closing the store, which waits for the writer, the thread for changes and the threads for queries. I do not know which one it was. That the log and the data file were written at the same moment would fit a checkpoint, so either housekeeping or closing the database. That is a guess.

**Attempts to see it again, all without success:**

- 250 repetitions of seed 10129, ten at a time. So the seed alone does not decide it, but the order of the threads
- 9,800 runs with other seeds under `gdb`, which would have shown the stacks of all threads
- A longer search of the same kind was stopped after about seven minutes. It says nothing, because it would have shown a hang only at its end

Reading the code of the store and the locks of fdb around `latest_commit_ts` and dropping views showed no mistake, but I did not read all of it.

**Next step:** repeat the runs under `gdb` until one hangs, and look at the stacks of all threads:

```sh
timeout -s INT -k 60 400 gdb -q -batch -ex "handle SIGINT stop print" -ex run \
    -ex "thread apply all bt" --args target/release/frt-sim --test live --runs 700 --seed 50001
```

Twelve or more of them side by side with different seeds, because it was only seen on a busy computer. **Until this is solved, a store could stop answering all apps.**

### Checks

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

- **First: [the run that hung](#open-a-run-that-hung),** and the checks above that are missing.
- **B:** A live query on a view that fdb has given up ends at once with its reason. The second attempt of D6 is missing. So are the limits for waiting changes and for snapshots.
- **B:** After a change of rights that touches a live query, it ends with `Revoked`, also if it would still be allowed. Changes that already wait are still delivered.
- **B:** The memory of fdb is enough for the views of four apps. The next app gets an error that does not say `Busy` yet.
- **C:** Each list has a view of its own.
- **E:** The random runs have one app. Three apps, twins and a hostile app follow there.
