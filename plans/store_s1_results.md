# Results: the store, first step

Belongs to the [plan](store_s1_plan.md). Each phase adds a section.

## A — Opening, apps and rights

**Done** on 2026-12-25 with fdb `8366dba`. The new crate is `frt-store`.

| Exit check | Result |
| --- | --- |
| The grant "Reports" gives exactly its rows and columns | Yes. A query on a hidden column gets the same text as one on a column that does not exist. The same holds for tables of the store and of fdb |
| Each of the four actions with and without its right | Works only with it. Checking a change writes nothing |
| A crash at every point of installing, changing and removing | The files are copied before the first step, after saving the intention, after changing the rights, and at the end. The rights of every copy equal those of a store without a crash, and opening it a second time changes nothing |
| 1,000 changes for one app during queries of another | No error in three threads that query and check changes all the time |

**Planted mistakes.** I tried 14, each in a copy of the code. The first tests missed two, so I sharpened two tests, and now all are found:

- **Opening the store did not finish an interrupted change.** The test asked for the grant first, which finishes it too.
- **The log contained the answer of fdb to the app instead of the original.** Both were the same in the only test for it.

An unaltered copy served as a control, and nothing was found in it.

**A mistake that the tests found:** after three attempts, the store kept the rights as they were and tried a last time. That attempt could still find a query that another thread had prepared before, and the app was told `Revoked`. Now there are two attempts at the end, and only the first one can find something old.

`frt-sync` now passes defaults to fdb, so I repeated its random runs: 100,000 in memory, 500 with fdb and 40 with a crash at every point, without a failure.

### Decided while building

| Decision | Reason |
| --- | --- |
| **fdb knows the defaults of the shared tables,** and refuses to open a database that has others | It fills them in when it checks an insertion by an app that does not see all columns |
| **The row of an app contains the old and the new grant** while its rights change | fdb can refuse a condition only when the rights change. After a crash in between, the store must be able to go back |
| `frt_apps` has no column for the name of the user | It follows from the number of the app |
| **An app can only insert or update columns that it reads** | The store asks fdb with the columns that the app reads. A right to change something hidden could not be checked |
| A right to update the key is refused, and one to insert without a column that needs a value | Neither could ever be used |
| A condition has at most 4,096 bytes, and a grant at most 1,000 spaces | The grant can come from outside |
| Only queries are prepared so far | SQL statements become queries first, in phase D |
| Apps do not get the right `CREATE VIEW` yet | Only live queries need it, in S2 |

### Open for the next phases

- **B: Changing rights can wait for a query.** *Since phase B, at most for the time limit of a query.* If the rights have changed three times during a call, the next change waits until this call has succeeded. There is no time limit for queries yet, so the wait has none either. With B, it is at most the 2 s of a query.
- **B:** `AppSession::query` collects all rows. The stream replaces it.
- **B and E:** The limits for time and indexes are saved, but nothing uses them yet. The one for memory is set in every session.
- **C:** `AppSession::check` says only `Conflict`. Which rows and which reason follow there.

## B — Queries and their limits

**Done** on 2026-12-25 with fdb `39a6bf6`, **except for two limits that only fdb can keep.** `App::query` returns a stream of batches and the version that they show.

| Limit | Test that exceeds it | Result |
| --- | --- | --- |
| Time | A join and an endless series without rows, with a limit of 300 ms | `Timeout` less than 10 ms after the limit. The plan allows 50 ms |
| | An endless series that returns rows | 9 to 103 ms after the limit. That includes the time in which the test took the rows |
| | **A large sort** | **Not kept.** Up to 329 ms late in an optimized build with 64 MiB, at most 40 ms with 8 MiB |
| Memory | A sort of 2 MB with 1 MiB, and one text of 2 MB | The sort uses the disk and stays below 1 MiB. The text gets `TooLarge` |
| | **Rows of 1 MB** | **Not kept.** `SELECT id` on 400 of them used 802 MB with a limit of 16 MiB |
| Number | 33 queries of one app | 4 are open, 28 wait, and the next one gets `Busy`, also through a second handle |
| Threads | 32 queries that compute for ever, with 3 threads | The app gets 2 of them, and the third one serves another app |
| A receiver that never reads | Four queries that may send everything | Each stops at 1 MiB plus one batch and ends after the time that it may be open. Then an index can be dropped again |

- **Another app gets its answers meanwhile.** During the four queries for the time limit, the longest answer took 5 to 8 ms on an idle computer, and up to 85 ms on a busy one.
- **Batches contain nothing but their rows.** The batches of seven queries were searched for values of hidden rows and columns, without a find.
- **A panic ends one query,** and its session is not used again. The tests plant the panic just before fdb is called.
- **Open: memory with long rows** waits for [FI-14](../../fdb/specs/frt_improvements.md#fi-14-long-values-count-toward-the-memory-limit), **and time with large sorts** for a sort in fdb that can be cancelled. Both have a test that is ignored until then. *Since phase G, the memory is limited, and its test always runs.* The second one was found late, because on a busy computer the sort got less far in its 300 ms. *Since fdb `a65094a`, it [holds too](#after-fdb-has-changed).*

**Planted mistakes.** I tried 25, each in a copy of the code. In the first round, the tests missed four, and two more made them hang instead of fail. Now 24 are found. An unaltered copy served as a control, and nothing was found in it. Not found is a `ROLLBACK` that is not repeated when the rights of another app change. The store then only throws away a session and makes a new one, or very rarely says `Revoked` instead of `Busy`.

### Mistakes that the tests found

- **A cancelled stream of fdb can end without an error,** as if it were complete. With fdb alone, 1 to 54 of 60 attempts ended like this, depending on the query, some with a part of the rows. The documentation promises `Cancelled`. The store looks at the token after every batch and drops what came after. **fdb should still be corrected,** since others rely on it too.
- **A small query was interrupted by a change of rights for another app,** between its only batch and its end. Now the query is always one batch ahead.
- **A query could get `TooLarge` although others had used up the memory.** The error of fdb does not say reliably which limit was reached. The store now looks at what others hold.

### Decided while building

| Decision | Reason |
| --- | --- |
| **A query that was interrupted gets `Busy`** if the app still has the rights for it, and `Revoked` only if not. The plan said always `Revoked` | The app has lost nothing and can simply ask again |
| Each registered query names the types of its parameters, and texts have a longest length | fdb does not tell the types. A wrong call never reaches it |
| A query is a suspended task that any thread can go on with | A paused query needs no thread. The session and its stream stay together without `unsafe` |
| **An app never takes the last free thread while it has another one.** There are 8 threads | One app alone can then never keep another one waiting |
| A query reads in a transaction of its own | Only then is its version known exactly |
| A batch can exceed what the receiver has allowed. The excess counts for the next one | fdb decides how large a batch is |
| A query also pauses when 1 MiB waits for the receiver, whatever it has allowed | Otherwise an app could fill the memory of the store |
| The time limit of a grant is at most 30 s | A query cannot be open for longer |

### Open for the next phases

- **C:** `Checker` has no time limit yet. The 0.5 s of D4 belong to the writer.
- **D:** Give the queries for SQL statements little memory, as long as a large sort cannot be cancelled.
- **F:** Several hostile apps together could use up the memory for queries, or all threads for up to 2 s. Tested is one.
- **G:** What a query costs compared with fdb alone.

## C — Change batches by key

**Done** on 2026-12-25 with fdb `85b432a`. `App::submit` gives a batch to the one thread that writes. The new files are `batch.rs`, `writer.rs` and `seen.rs`.

| Exit check | Result |
| --- | --- |
| Rows, outbox, log and hashes equal those of the reference after random batches | 10,000 runs with fdb, 250,000 steps, without a difference. Up to three apps with changing rights, and a person with changing roles |
| Every answer equals the one of a simple version of the rules | Yes, in the same runs. The simple version decides with loops over copies of all rows |
| A crash at every write and commit, then the same batch again | It is there exactly once. A test does this for every point of one batch, and the random runs did it 6,261 times |
| A failure of the disk at every call | Nothing is left behind, and the same number works afterwards |
| Every row of the table of answers | Has a test |
| Ten batches of one app at once | Another app waits for one of them at most |
| Everything from `frt-sync` | All tests and all random runs still pass |

**Planted mistakes.** I tried 30, each in a copy of the code, and 29 are found now. An unaltered copy served as a control.

- **Two were missed at first,** so there are two more tests: a conflict that names the key of a hidden row, and a batch that looks at the time too rarely.
- **One is not found because it changes no answer:** the rules get to see that a hidden row has a unique value. The answer leaves out hidden rows once more, so it stays the same.

### Mistakes that the tests found

- **A batch could be saved here and fail everywhere else.** It inserted a row, although a hidden one had the key, and deleted it again. For the app, nothing was different at the end, so fdb was not asked. On other devices, the insertion fails. If this device is the home, the histories contradict each other, and the space stops. Such a batch now always gets `DeletesOwnRow`. The runs needed about 4,000 attempts to find this, so I repeated 10,000 afterwards.
- **From phase B: a query could get `Revoked` because the rights of another app had changed.** A slow thread could put back a statement prepared with the old rights, just before the last attempt. Now the last attempt always prepares the statement itself. The older test found this only on a busy computer. A new one finds it always.
- **After a change of rights, the store checked with the old columns.** It had prepared the tables for the old rights, and fdb notices this only once it gets rows. The app got `Internal`, or its change was refused although it was allowed. Now everything prepared belongs to the rights it was made for. This took the random runs only seconds to find, and there is a fixed test now.
- **Two rows of one batch with the same unique value** gave `Invalid` instead of a conflict.
- **The store wanted to fill the database further than fdb allows.** fdb keeps a tenth of the space for making room, and at least 128 pages. The store now asks for the space that fdb leaves for writing.

### Decided while building

| Decision | Reason |
| --- | --- |
| **Every step needs its right, even if it changes nothing on this device** | It could change something on another device |
| **An app that does not see all columns cannot delete a row and insert it again in one batch.** It gets `HiddenColumns` and can update the row instead | The hidden columns would get their defaults, and nobody would notice |
| The rules run on the rows that the app sees, and then fdb checks the result against all rows | What the app cannot see does not exist for it, also in the reasons |
| A unique value that is taken is only reported if the app could make the change otherwise | An app could else find out hidden values by trying |
| An app that is full can still delete. The plan refused everything | It could not make room otherwise |
| `frt_answers` remembers 64 numbers instead of 32, for the last 32 sessions of an app. An older number gets `Forgotten` | 32 batches can wait while another one runs. Without a limit for sessions, an app could fill the table by starting again and again |
| Tests give a batch 60 s, except for those about time | On a busy computer, an ordinary batch took longer than the 0.5 s, and tests failed without a mistake |
| Apps can use nine tenths of the space that fdb leaves for writing | Changes from other devices need room too |
| After an unknown commit, all waiting batches end with `Closed`, and nothing more is written until the store is opened again | A repeated batch then finds its number, or not |
| Whoever opens the store says which device and person this is | The broker knows it |

### Open for the next phases

- **E:** Housekeeping needs its own place in the queue. A full database may only need a checkpoint, which is housekeeping too.
- **F:** The limit for the size of a change counts hidden columns too, because other devices apply the same limit. Near 32 MB, an app could learn something about their size.
- **F:** A change of rights can wait for a query, and then writing waits for both, at most for the 2 s of a query.
- **G:** What a batch costs, and how late one ends that takes too long. With a limit of 30 ms, 10,000 steps ended 37 to 110 ms late in an optimized build on a busy computer. That includes making the batch in the test.

## D — SQL statements

**Done** on 2026-12-25 with fdb `a8cb808`. The planted mistakes were tried with `15f00cc`, before fdb was split into crates. An app registers its statements together with its queries, in a `Package`. A batch names them by number, and `App::preview` shows what a batch would do. The new files are `statement.rs` and `deep.rs`, and `statements.rs` in `frt-sim`.

| Exit check | Result |
| --- | --- |
| Random statements do the same as in fdb, or both fail | 125,053 statements in 2,100 runs without an unexplained difference. In a copy, fdb runs the original statement as the same app |
| A second device whose rows differ refuses the change exactly if the statement used the column | 15,237 changes, each with one other value. 1,632 were refused because the column was used, and 138 because a counter was `NULL` |
| `Preview` leaves the files as they are | Compared 4,094 times, byte by byte |
| `Preview` shows what the same batch then does | Yes, for every batch of these runs, also if it is refused |
| Everything from phases A to C | All tests and all random runs still pass |

**Where the store and fdb differ.** The runs accept only these differences. For a single statement they check that the reason holds, and for several at once only partly:

| Difference | Times | Reason |
| --- | --- | --- |
| Only the store refuses: several spaces | 2,903 | D2 |
| Only the store refuses: the person has no role in the space | 513 | fdb does not know roles |
| Only the store refuses: a text is too long | 260 | fdb does not know the lengths of the schema |
| Only the store refuses: a batch deletes its own row, or inserts one again without seeing all columns | 18 | As by key, see phase C |
| Only fdb refuses: a unique value is taken for a moment | 23 | fdb looks after every row, and the store at the end |
| Only fdb refuses: computing fails for a row that another part of the condition rules out | 3 | An `UPDATE` in fdb looks at every part of the condition, and a query does not have to |
| Another `NaN` | 0, and 3 in two earlier rounds | A calculation with several of them can return any. Other devices get the value itself |

**Planted mistakes.** I tried 40, each in a copy of the code, and 37 are found now. An unaltered copy served as a control, and nothing was found in it.

- **Two were missed at first.** The columns of an added amount were not expected, and the rows of a statement were not counted. With the second one, an `UPDATE` over more than 10,000 rows leaves some out without an error if most of them stay as they are. Both have a fixed test now, and so do four limits that had none: memory, bytes, parameters, and the rate of previews.
- **Three are not found because they change no answer:** a second check catches each. They are the rollback with a cancelled token (the session is thrown away then), the look at the token after a query (fdb now reports the cancellation), and the number of steps of all statements together (the change is refused later).

### Mistake that the runs found

- **The simple version did not know that `c - $1` cannot always become a sum.** The opposite of the smallest number does not fit into 64 bits. The store was right: it sends the result, and expects the old value. This happened in 2 of about 107,000 statements of an earlier round. Now the simple version knows it, and there is a fixed test.

### Decided while building

| Decision | Reason |
| --- | --- |
| **The store puts the statement together again from the parts that it has understood,** and compares both. If they differ, it refuses the statement | A part that is overlooked, such as a `LIMIT`, would otherwise change the wrong rows |
| A statement has at most 16 KB, and is read in a thread with a large stack. The same thread reads the conditions of grants | `1+1+1...` calls the parser's functions once for each level. A long one could end the whole process |
| The query of a statement gets at most 8 MiB of memory | A large sort cannot be cancelled, and everybody who writes waits for it |
| **If the statements of a batch find nothing to change, the answer is `Committed`,** but the number is not remembered | Nothing was written. If the batch comes again, it is as if it had arrived only then |
| A `Preview` counts for the rate of the app | It uses the thread that writes |
| Conflicts and reasons name the step of the batch, also if a statement became many steps | The app knows only its own steps |
| `App::unchecked_statements` names the statements that depend on other rows | The plan wants a warning. The host can show it to the developer |

### Open for the next phases

- **F:** A batch with many statements computes everything before each of them again. The 0.5 s of D4 limit this.
- **G:** What a statement costs compared with fdb's own, and how late one ends that takes too long.

## E — Indexes and housekeeping

**Done** on 2026-12-25 with fdb `256ed6a`, **except for one limit that only fdb can remove:** a long query can stop everybody from writing ([below](#mistakes-that-the-tests-found-2)). The planted mistakes were tried with `a8cb808`. An app names its indexes in its `Package`. The new files are `index.rs` and `housekeeping.rs`.

| Exit check | Result |
| --- | --- |
| Indexes, `VACUUM` and checkpoints during random writes | No write failed and no content changed, in 2,500 random runs with up to three apps. Meanwhile, 11,952 indexes were created, 124,703 tables cleaned and 24,177 checkpoints made |
| After a crash at each point, the indexes equal the requests | Yes, after noting the requests, while an index is built, after creating one and after dropping one, and after 1,522 crashes in the random runs |
| No processor time in 60 s without calls | None in any thread, and none of them woke up |
| 100,000 changes to five rows with pauses | The data file stays between 5 and 10 MB. After 250,000 changes it still had the 9 MB that it had reached after 37,500. The log grows by 16 bytes with each transaction, see below |
| Everything from phases A to D | All tests and all random runs still pass |

**Planted mistakes.** I tried 30, each in a copy of the code, and all are found now. An unaltered copy served as a control, and nothing was found in it. In the first round, the tests missed nine:

- **Two tests could not fail.** One closed the store only after its directory was gone, so building an index ended at once anyway. The other waited longer than the pause, so a full database was cleaned in time even if nobody asked for it.
- For the other seven there was no test. Now there is one for each.

### Mistakes that the tests found

- **A batch could fail because an index was finished.** fdb then refuses rows for a table that was looked up before. `frt-sync` now looks it up again. It was clear beforehand that this had to change, and there is a test for the exact moment.
- **A full database was a problem of the device.** The app got `Internal` instead of `Full`, and nobody cleaned up. `frt-sync` now has an error of its own for it.
- **Open: a query that is open for long stops all writing.** While it is open, fdb keeps every version of a row since its beginning, and all of them must fit on one page. Each batch changes the row of its space. After 191 batches, the next one got `Internal`, with one app and with three. Once the query has ended, writing works again. The store cannot prevent this, so [fdb has to change](store_s1_plan.md#4-decisions-and-one-change-in-fdb). The test for it is ignored until then. *[Solved](#after-fdb-has-changed) since fdb `a65094a`.*

### Decided while building

| Decision | Reason |
| --- | --- |
| **An app names its indexes when it is opened, and the last list counts** | Another version of the app may need others |
| If a change of rights takes a column away, the app also loses the indexes with it | The index could no longer be asked for |
| A table is cleaned once as many rows can be removed as it has pages, and every table once after opening | `VACUUM` reads all pages. This way, it never costs more than the writing before it |
| Dropping an index and beginning a new log get a turn on the writer thread | Both fail during a transaction, and on this thread no batch can have one |
| A full database is cleaned at once, also while others write | Nobody could write otherwise |
| What has failed is tried again only after something else has changed | An idle store must not wake up for it |
| After a new index, all queries and statements are prepared again | fdb chose indexes only when it prepared. **Since then,** it plans them again itself, and [the store no longer does](../specs/improvements_for_fdb3.md) |

### Open for the next phases

- **F and G:** If queries overlap all the time, no index can be dropped and no new log begins. An app could make the log grow like this.
- **G:** How long dropping a large index and the first round after opening hold up others, with ten million rows.
- **G:** Each transaction leaves 16 bytes in the log of every checkpoint. With 1,000,000 transactions this is 16 MB. *Checked only for growth, not for its end.*

## F — Prove that it holds

**Done** on 2026-12-25 with fdb `256ed6a`, **except for two problems that only fdb can solve.** The more important one: [an app can find out hidden values](#mistakes-that-the-tests-found-3). The new files are `twins.rs` in `frt-sim`, and `tests/hostile.rs` in `frt-store`.

| Exit check | Result |
| --- | --- |
| 100,000 twin runs | No difference in 949,439 steps, except for the one that fdb causes, in 2 runs (see below). 3,431 times, something hidden was in the way, and 98,646 changes were made only to hidden rows. Before that, about 75,000 runs had found the errors of the test itself and the problem in fdb |
| 10,000 random runs with up to three apps | No difference from the simple version in 250,872 steps, with 4,798 crashes and 7,458 failures of the disk. New: 22,228 queries, and the changes that a `Preview` shows |
| A hostile app, one limit at a time | It exceeded none of them. The longest write of the other app took 501 ms, during an endless statement or `Preview`. Ten thousand changed rows took 172 ms, everything else less than 30 ms |
| A hostile app, everything at once | The other app got no error, and its longest write took 507 to 560 ms in eight runs on a quiet computer. Both had a space of their own, see below |
| Planted mistakes | All 16 are found, one of them only in a stronger form. An unaltered copy served as a control, and nothing was found in it |
| Everything from phases A to E | All tests and all random runs still pass |

**In the twin test, two stores differ in what an app may not see:** hidden rows, values in hidden columns, and what other apps do. In one of them, the hidden columns also have other names. Each call goes to both, and the answers must be equal. A key or unique value may only be taken if the app could make the change otherwise. Then the test removes the hidden row and asks again.

**Planted mistakes that need a note.** The numbers are those of the [plan](store_s1_plan.md#10-f--prove-that-it-holds).

| # | Found by |
| --- | --- |
| 6 | Random runs, but only a few in a thousand. There is also a fixed test |
| 11 | About one of 150 runs with statements, and a fixed test. At first the runs missed it, because `c = c + c` was too rare |
| 15 | Nothing, because it does no harm: every use of the session sets a new token first. If the old token stays in use, three fixed tests hang |
| All others | Random runs, within the first 50 |

I also put back both mistakes that were corrected in this phase. The runs find the first one, and a fixed test finds each of them.

### Mistakes that the tests found

- **Open: an app can find out hidden values with a calculation that fails.** fdb computes something like `$1 + 3` as soon as it finds a row, before it checks whether the app may see this row. So the statement fails if there is a hidden row in the range it asks for, and otherwise returns nothing. With an index, which the app can request itself, it could find a hidden title letter by letter. I checked this with ranges that contain the title and ranges that do not. The store cannot prevent this, so [fdb has to change](store_s1_plan.md#4-decisions-and-one-change-in-fdb). The test for it is ignored until then. The twin test accepts this difference only if the app sees no row of the table at all, and counts it. *[Solved](#after-fdb-has-changed) since fdb `a65094a`.*
- **The used bytes told how long a hidden value was.** They counted hidden columns too. An app that was nearly full could delete a row and then try how much fitted. Now only the columns that it sees count for its limit. The space of the whole database still counts everything.
- **An app could hold up the others twice in a row,** with a `Preview` and a batch right behind it, because each had its own turn. Another app waited for up to 0.7 s, and it could have been 1 s. Now a `Preview` uses up the turn of its app.

### Decided while building

| Decision | Reason |
| --- | --- |
| The hostile test allows 0.3 s on top of the 0.5 s of D4 | For the commit, a short turn of housekeeping, and waiting for a processor. On a very busy computer, it usually took up to 0.17 s, and once 0.38 s. The test then has to be repeated |
| In the hostile test, each app has its own space, and queries may be open for 5 s | Otherwise a slow query stops all writing, as found in phase E. The test with a common space is ignored until fdb has changed |
| Each step of a random run has its own random numbers | Leaving out steps does not change the others, so a failing run can be shortened |
| Twin runs end when a row with different hidden values would become visible with other rights | From then on, the app may notice that the stores differ |
| If a statement creates several rows that are in each other's way, the twin test ignores which one is reported | It depends on the order of the rows, and SQL does not define it |

### Open for the next phases

- **G:** Several hostile apps at once. Turns are fair, so each of them can take 0.5 s before it is the turn of a harmless one. Three of them would already make it wait for 1.5 s.
- **G:** Near 32 MB, the size of a change still counts hidden columns. This was already open after phase C, and nobody has tried to use it.
- **G:** Queries that overlap all the time still prevent dropping indexes and beginning a new log. This was open after phase E. The hostile test does not run long enough to show how far the log grows.
- **After fdb has changed:** run both ignored tests, and remove the exception from the twin test.

## G — Measure and decide

**Done** on 2026-12-25. Measured with fdb `20d3cba` and checked with `e2eed3d`, which came meanwhile. **S1 is not finished: three limits do not hold, and the target time is missed while another app runs expensive queries.** What has to change before S2 is [at the end](#what-has-to-change-before-s2). *Since then, the three limits [hold](#after-fdb-has-changed), and the missed time is accepted.* The program is `store_times` in the examples of `frt-sim`. Everything was measured with the disk sync on, except the table about rights.

**fdb.** FI-14 is there, and the memory limit now holds with long rows: 400 rows of 1 MB need 0.13 MB for the ids and 17 MB for the texts, with a limit of 16 MiB. The three other changes are missing. I ran their four tests again with both versions, and all of them fail. A large sort ended up to 0.44 s late this time.

### A change comes back

From the call until the app has the change in its live view, 50 changes per second, 2,400 for each line:

| Rows in the table | Queries of another app | Median | p99 | Disk alone, p99 |
| --- | --- | --- | --- | --- |
| 100,000 | None | 2.5 ms | **3.8 ms** | 2.5 ms |
| 10,000,000 | None | 2.6 ms | **3.8 ms** | 2.4 ms |
| 100,000 | Four expensive ones | 2.4 to 2.8 ms | **15 to 43 ms**, five runs | 11 to 43 ms |
| 10,000,000 | Four expensive ones | 2.4 to 2.9 ms | **8 to 19 ms**, five runs | 5 to 19 ms |

- **Without expensive queries, the target of 8 ms holds,** also with ten million rows. By key or by SQL, and with 0 or 100 changes in the outbox, p99 is between 3.6 and 4.3 ms.
- **With four expensive queries, all ten runs miss it.** The best had 8.3 ms, while the disk alone had 4.7 ms. This and one more run used the newer fdb.
- **The disk is a large part of it, but not all.** "Disk alone" is a sync of 4 KB after each change, in the same run. This disk sometimes has slow phases, also when nothing else runs. Busy processors alone, without a database, only raised its p99 from 3 to 4 ms to 4 to 7 ms. In memory, a trial with the fdb before had a p99 of 4.4 ms with the same queries.
- **A lower priority for the threads of the queries does not help:** 4.0 instead of 4.4 ms in the same trial.

### A table with ten million rows

| Operation | Time | Files | Longest wait of another write |
| --- | --- | --- | --- |
| Load it, 50,000 rows at a time, without a disk sync | 187 s | 3.0 GB | |
| Create an index | 45 to 71 s, five runs | **The log grows to 2.5 GB,** all files to 5.9 GB | **2.7 s.** In two of the runs, two writes got `Timeout` |
| Drop it | 0.6 to 4.7 s | | 1.9 s. In three of the runs, one to three writes got `Timeout` |
| Move it, 50,000 rows at a time | 215 s | 3.0 to 6.2 GB, log at most 173 MB | **1.9 s** |
| Move 1,000,000 rows, 5,000 at a time | 21 s, so just as fast | log at most 84 MB | 0.31 s |
| First round of housekeeping after opening | 22 s | | 0.36 s |

What holds up the writes around an index was [found later](#7--creating-a-large-index).

### What rights and statements cost

Median, without a disk sync, one row:

| | 100,000 rows | 10,000,000 rows |
| --- | --- | --- |
| Change by key, app that sees everything | 0.38 ms | 0.42 ms |
| Change by key, app with a condition and a hidden column | 0.42 ms | 0.43 ms |
| The same two by SQL | 0.44 and 0.46 ms | 0.47 and 0.46 ms |
| `frt-sync` alone, without an app | 0.19 ms | 0.18 ms |
| `UPDATE` in fdb alone, as the app | 0.02 ms | 0.05 ms |
| Query by key through the store | 0.06 ms | 0.08 ms |
| The same in fdb alone, as the app | 0.02 ms | 0.03 ms |

So an app costs about 0.2 ms per change: for reading and checking with its rights, its answers and used bytes, and the way to the other thread and back. I did not measure these separately. A statement costs up to 0.06 ms more than the same change by key. Next to the disk, none of this matters.

### The largest batch

With the old limit of 10,000 rows and ten million rows in the table, **one batch held up everybody for up to 1.1 s.** Statements over 10,000 rows, and 10,000 rows far apart, always got `Timeout`. The store looks at the time only until it begins to save, and saving takes as long again. **So the limit for apps is 2,000 rows now:**

| Batch | 100,000 rows | 10,000,000 rows |
| --- | --- | --- |
| 2,000 neighbours by key or SQL | 0.13 s | 0.18 s |
| 2,000 rows far apart | 0.15 s, and **0.70 s and one `Timeout` in a slow phase of the disk** | 0.40 s |
| 1,900 new texts of 2 KB | 0.22 s, and **5.0 s in a slow phase** | 0.25 s, and **5.0 s in a slow phase** |
| 500 rows of 7.5 KB, only a counter changes | 0.18 s | 0.17 s |
| **2,000 rows of 7.5 KB, only a counter changes** | **2.6 s** | **2.4 s** |
| A statement that never ends | `Timeout` after 0.50 s, at most 0.98 s | `Timeout` after 0.50 s, at most 0.58 s |

These are the longest of ten or more batches. In the slow phases, writing 4 MB without a database also took up to 1.3 s.

### Several apps

- **Hostile apps add up.** With one, two and three of them, another app waits for up to 0.53, 1.07 and 1.51 s for each write.
- **Queries that overlap all the time make the log grow without end:** 211 MB after 30 s with 10,000 rows per second, and nothing stops it. Without them it stays at 65 MB or less, as intended.

### Checks

All tests, all random runs and the slow tests pass, except the four that wait for fdb. Three older tests had failed first, two of them also with the code of phase F:

- **The test for indexes after a crash** stopped listening too early if the files were on a disk. Now it waits for the store.
- **The idle test over a minute** gave its batches 60 s, so an old deadline woke a thread within that minute. Now it gives them 2 s. With the real 0.5 s, this cannot happen.
- **A test sent 2,000 rows and a statement,** which is more than the new limit.

`a_long_log_does_not_wait_for_a_pause` fails when the disk is busy, also with the code of phase F. Like all tests that do not measure the disk, it needs a directory in memory.

### Decided while building

| Decision | Reason |
| --- | --- |
| **An app can change at most 2,000 rows in a batch, not 10,000** | See above. The [plan](store_s1_plan.md#13-main-risks) names this answer. Changes from other devices can still have 10,000 |
| **No smaller limit for bytes yet,** although long rows need one | The bytes of a change count hidden columns too. A limit that is easy to reach would tell an app how long hidden values are. Without counting them, long hidden values would escape it |
| The store has `run_unlimited`, which gives the database to the program that measures | Live views and moving tables come in S2 and S3 |
| The test for memory is a program of its own | It counts the memory of the whole process |

### What has to change before S2

| # | Problem | Who | Proposal |
| --- | --- | --- | --- |
| 1 | An app can find out hidden values with a calculation that fails | fdb | [Solved](#after-fdb-has-changed) by [FI-15](../../fdb/specs/frt_improvements_2.md#fi-15-the-key-of-an-index-scan-must-not-reveal-hidden-rows) |
| 2 | An open query stops all writing after about 190 batches | fdb | [Solved](#after-fdb-has-changed) by [FI-16](../../fdb/specs/frt_improvements_2.md#fi-16-remove-row-versions-that-nobody-can-see) |
| 3 | A large sort exceeds its time by up to 0.44 s | fdb | [Solved](#after-fdb-has-changed) by [FI-17](../../fdb/specs/frt_improvements_2.md#fi-17-a-large-sort-ends-soon-after-it-is-cancelled) |
| 4 | Long rows hold up everybody for up to 2.6 s | Store | [Solved](#4--long-rows) |
| 5 | Several hostile apps add up | Store | [Solved](#5--several-hostile-apps) |
| 6 | More than 8 ms p99 during expensive queries | Disk | [Explained](#6--changes-during-expensive-queries). It holds with a constant disk. On this computer it is still missed. **Accepted** on 2026-12-26 |
| 7 | Creating a large index holds up writes for up to 5.7 s | fdb | [FI-18](../../fdb/plans/frt_improvements_results.md#19-fi-18--create-index-adds-its-entries-in-order) sorts the entries before adding them. The checkpoint after a large build can still delay writes, so create large indexes when the user is idle. This does not hold up S2 |

**For S3:** move tables in portions of 5,000 rows, not 50,000. It takes no longer.

### Open for the next steps

- An app can make the log grow with queries that overlap. A pause without queries now and then would solve it, and would delay queries by up to 2 s.
- *Not measured:* the 16 bytes that each transaction leaves in the log of every checkpoint.
- Near 32 MB, the size of a change still counts hidden columns. All devices use this limit, so the store cannot leave them out. An app could only notice it with hidden values of more than 12 KB per row on average.
- The tests that waited for fdb and the twin test exception were addressed in the [final checks](#final-checks).

## After G — Solve the problems of the store

Numbers 4 to 7 of the [list](#what-has-to-change-before-s2). All of them were measured with fdb `e2eed3d`, while other programs also used this computer.

### 4 — Long rows

**Solved** on 2026-12-25. No batch with long rows holds up the others for more than 0.64 s now, before it was 2.9 s. Two things were necessary:

- **The rows of a batch can have 8 MB,** before and after together (`batch_row_bytes`). Above it, the app gets `TooLarge`. Only the columns that it sees count, so the limit tells nothing about the others. One row is always allowed.
- **The 0.5 s of a batch now count until its commit.** Before, they ended when the store began to write, and writing took most of the time: 2.5 of 2.9 s in the longest batch. The store writes the rows in portions of 1 MB and looks at the time in between. Without this, long hidden values would get around the first limit.

Votes for rows with a text of 7.5 KB, longest of ten batches:

| Rows | The app sees the text | It does not | It does not, and the change goes to the outbox |
| --- | --- | --- | --- |
| 250 | 0.12 s | 0.12 s | 0.12 s |
| 500 | 0.29 s | 0.24 s | 0.25 s |
| 1,000 | `TooLarge` after 0.15 s | 0.47 s | 0.55 s, two of them `Timeout` after 0.63 s |
| 2,000 | `TooLarge` after 0.30 s | `Timeout` after 0.59 s | `Timeout` after 0.60 s |

- **What comes on top of the 0.5 s** is undoing what was written, about 0.1 s here.
- **A slow disk now leads to `Timeout`** instead of making everybody wait, unless the commit itself is slow.
- **Rows that get or lose a value in a unique index stay in one portion,** because fdb only allows them to swap values within one call. Rows that are deleted come first.

**Mistakes that the runs found** while building it: the first version looked for unique values in the index of another table, and it wrote a row that sets its unique value to `NULL` after the row that takes this value. Both have a fixed test. The random runs use portions of 200 bytes and row limits of 250 and 500 bytes, so they reach all of this.

### 5 — Several hostile apps

**Solved** on 2026-12-25. Turns on the writer thread now go by used time, in the new file `turns.rs`:

- **Each app has an account of the time that it has used.** The next turn goes to whoever would have used the least after it. For that, the store expects that a turn takes as long as the long ones of this app did lately.
- **So an app with short batches only waits for the batch that is running,** however many hostile apps there are. An app with long batches still gets its share of the time.
- **Nobody can save up time.** Whoever comes back after a pause begins with as much as the one of the others who has used the least.
- **A turn counts for at most 0.5 s.** My first version had no such limit. When the disk stalled for several seconds, the harmless app had to pay for that, and then waited for up to 57 s.
- Changes from other devices and housekeeping have accounts too. A `Preview` uses the account of its app, and still comes after everybody else.

Writes of another app, ten per second, with a slow disk (a sync alone took 11 ms, 99 %: 78 ms):

| Hostile apps | Median | Longest | Longest in the first 3 s | Longest before |
| --- | --- | --- | --- | --- |
| None | 15 ms | 61 ms | 136 ms | |
| 1 | 0.52 s | 0.55 s | 0.54 s | 0.53 s |
| 2 | 0.51 s | 0.51 s | 1.01 s | 1.07 s |
| 3 | 0.51 s | 0.52 s | 1.01 s | 1.51 s |

- **At first, the store does not know that an app is hostile.** So until each of them has had one long batch, their batches can still add up once.
- **The median stays at 0.5 s,** because during an attack some batch is always running. Only a shorter `batch_time` would change that.
- **A slow batch of its own** can make an app wait once for one batch of each hostile app, 1.5 s with three of them.

The new test `several_hostile_apps_do_not_add_up` runs four hostile apps. The longest write took 0.51 s.

### 6 — Changes during expensive queries

**Explained** on 2026-12-25, **and the store stays as it is.** Accepted on 2026-12-26. With a constant disk the target of 8 ms holds. On this computer it is still missed, because its disk gets slower as soon as the processors are busy.

**How much is the disk?** This computer has only one, so I could not try another real one. Instead, a disk that always takes the same time took its place: the files are in memory, and each sync waits for 1.5 ms. Four expensive queries, p99 until the change is in the view, 400 changes for each run:

| Disk | Other programs use | p99 |
| --- | --- | --- |
| Always 1.5 ms | Less than one processor | **7.1 and 7.7 ms** |
| Always 1.5 ms | 2 to 3 of 8 processors | 16 and 16 ms |
| The one of this computer | Less than one processor | 13 ms |
| The one of this computer | 1.5 to 3 of 8 processors | 18 to 32 ms, three runs |

- **There is little room:** other programs that need processors are enough to miss the target, also with a constant disk.
- **The queries write nothing to the disk, and still slow it down.** Syncs of another program had a median of 1.4 to 1.7 ms alone, 1.8 to 7.4 ms next to four endless loops without any files, and 3.7 to 4.7 ms next to the queries. The computer is a virtual machine, so its disk probably needs processor time of the host too. I did not check that.

**Two changes were tried, and neither is worth it:**

- **A lower priority for the threads of the queries** (`nice` 10) made changes faster: 5.2 ms with the constant disk and 8.9 ms with this one, on a quiet computer. **But queries pay for it.** While other programs kept all processors busy, the test with large sorts took 22 to 29 s instead of 10 s, and one query got `Timeout`. Next to the hostile app, the longest query of the other one took 24 to 46 ms instead of 13 to 17 ms.
- **Three threads for queries instead of eight:** 6.5, 19 and 35 ms instead of 10, 24 and 34 ms. But then three expensive queries would keep all other apps from reading.

*Not measured:* a computer with a disk of its own. Run `store_times queries` there before changing anything. It now shows the parts of the time: until the commit, the commit, and from there to the view.

### 7 — Creating a large index

**Cause found** on 2026-12-25. **The solution belongs into fdb, so nothing changes in the store.**

**fdb writes 42 GB to build an index of about 0.4 GB.** It adds the entries in the order of the rows, so each one belongs to another page of the index. These pages do not all fit into the cache of fdb. So for about every seventh row, it has to write a changed page to make room for another one: 1.36 million times 32 KB for ten million rows.

**Why others wait:** Linux keeps these writes in memory at first, up to 0.8 GB of them, and begins to write them to the disk after 30 s. Meanwhile, the sync of the log that every change needs takes seconds. In five of the six runs, the longest one was above 0.3 s, and in the three where I looked at the moments, the waits began 25 to 31 s after the start. Nearly everything that the disk wrote came from the store, not from other programs.

**A trial with sorted entries,** in a copy of fdb: collect 64 MB of entries, sort them, and then add them. About ten lines in `IndexBuild::fill`. Ten million rows:

| | As now, six runs | Sorted, four runs |
| --- | --- | --- |
| Written to `data.pax` | 42 GB | **2.3 GB** |
| Time | 72 to 121 s | **26, 26, 46 and 73 s** |
| Longest wait of another write | 0.19, 0.31, 1.4, 2.0, 5.0 and 5.7 s | 0.04, 0.04, 1.0 and 2.7 s |
| Log | 2.5 GB | 2.2 GB |

The run with 73 s and 2.7 s was the first one, while other programs used all processors and the disk was slow from the start (9 ms for a sync alone). The two with 26 s ended before the 30 s after which Linux begins to write, which is a part of their advantage.

**What remains is the checkpoint after it.** It syncs `data.pax` in one go, which took 3.4 to 4.3 s. Until then a change waited for up to 4.2 s, and with sorted entries for up to 2.5 s. This is also why dropping an index right after creating it seemed slow.

- **More frequent syncs of `data.pax` do not help without sorting.** With one after every 8 MB, the disk really has to write all 42 GB: 205 s, and about 100 slow writes instead of 3 to 35.
- **Together with sorting, they may help.** In three runs, the longest wait was 0.5 to 1.1 s, and 0.3 to 0.7 s after the build. But some waits then came during the build instead. This is too little to decide.

**Proposal for fdb,** now [FI-18](../../fdb/specs/frt_improvements_3.md#fi-18-create-index-adds-its-entries-in-order): sort the entries in portions of limited size before adding them, and write `data.pax` in portions during a checkpoint. To check for the first part: `VACUUM` could remove a row after its entry was collected and before it is added. The trial has not run the tests of fdb, so it only shows the speed.

## After fdb has changed

Numbers 1 to 3 of the [list](#what-has-to-change-before-s2). fdb has [FI-15](../../fdb/specs/frt_improvements_2.md#fi-15-the-key-of-an-index-scan-must-not-reveal-hidden-rows), [FI-16](../../fdb/specs/frt_improvements_2.md#fi-16-remove-row-versions-that-nobody-can-see) and [FI-17](../../fdb/specs/frt_improvements_2.md#fi-17-a-large-sort-ends-soon-after-it-is-cancelled) since `a65094a`. On 2026-12-26, I ran the tests of the store with fdb `c29dba3` in a copy of `c3fcc81`, in an optimized build and with the files in memory. **Other programs used the computer heavily,** with a load of 15 to 57 on 16 processors.

**All three are solved:**

| # | Test | Result |
| --- | --- | --- |
| 1 | `a_failing_calculation_does_not_tell_what_hidden_rows_contain` | Passed |
| 1 | 300 twin runs without the exception for fdb | No difference in 2,831 steps |
| 2 | `writing_goes_on_during_a_long_query` | Passed |
| 2 | `a_hostile_app_does_not_stop_another_one_in_its_space` | No write failed in two runs of 40 s. The longest took 0.55 s in one, and **1.44 s in the other, which is above the 0.8 s of the test** |
| 3 | `time_is_limited_for_large_sorts` | Passed three times, at most 6.2 ms late. 50 ms are allowed |

The 1.44 s are probably from the busy computer, but that is not shown. The test has to be repeated on a quiet one.

**Also passed:** the 129 other tests inside the crate, the one for memory, the files after 100,000 changes, 500 random runs with apps and 100 with statements. In `several_hostile_apps_do_not_add_up`, the longest write took 0.51 s.

### Two tests that fail for other reasons

Both fail in the same way with fdb `e2eed3d`, so the new version is not the cause.

- **`an_idle_store_does_nothing_for_a_minute` measures the test program too.** After 60 s, Rust's test program wakes up its main thread to print that a test "has been running for over 60 seconds". The test counts this as one wakeup. The store does nothing: with `--test-threads=1`, the test runs on the main thread itself and passes. Without this option, it failed in all eight runs that had a process of their own.
- **`no_limit_can_be_exceeded_alone` stops at the large sorts,** because none of them ended within its rounds of 1 s. It failed in all five runs with the new version and in both with the old one. The likely cause is the busy computer. **The limits that it tries after the sorts were therefore not tested one by one** with the new version, only all at once.

### Final checks

The four regression tests now run by default, and twin runs fail on the difference that `is_known` used to accept. The minute-long idle test excludes the test harness's main thread from its measurements so its progress message does not count as store activity. `Cargo.lock` pins fdb `2c54a2bd` for the final checks.

The minute-long idle test passed with the progress message visible. `cargo fmt --all -- --check` and `cargo clippy --locked --all-targets` passed. All 100,000 strict twin runs passed across 950,714 steps. Each of the 23 expected cases met its coverage threshold. The 500 app runs, 100 statement runs and 20 crash runs also passed.

All 116 `frt-sync` tests passed, as did 500 fdb seeds each for changes, devices, worlds and old copies. The in-memory sweeps passed 100,000 seeds each, covering 1,349,275 change steps, 1,648,046 device steps, 3,955,518 world events and 3,947,753 old-copy events.

All four release `hostile` tests passed in isolation, including the limits previously skipped after the large sorts. The longest write took 674 ms with both apps in the same space and 500 ms with four hostile apps. A cancelled large sort finished at most 3.1 ms past its deadline. The allowed delay is 50 ms.

The optimized all-targets workspace run had two failures. The broker test that restarts the store 20 times timed out on a memory-backed filesystem and passed on disk. The deadline thread test counted wakeups while the test was still registering timers. It now takes its first count once the watcher has seen that no timers remain. After that change, all 150 store unit tests passed, with the slow housekeeping test run separately. The unoptimized workspace run was stopped while its two long world tests were still running. Both tests passed in the optimized run.

#### Phase G repeat on fdb `2c54a2bd`

On 2026-12-27, the ten-million-row table loaded in 198.4 s and occupied 3,020 MB after checkpoint. The latency runs used 2,400 changes each and included the key and SQL cases with an empty and a nonempty outbox. The benchmarks ran in isolation with files on the VM's disk.

| Rows | Expensive queries | Median until the view | p99 until the view | Commit p99 | Disk-only sync p99 |
| --- | --- | --- | --- | --- | --- |
| 100,000 | None | 5.87 ms | 10.97 ms | 9.36 ms | 7.33 ms |
| 100,000 | Four | 5.61 ms | 10.26 ms | 8.75 ms | 8.13 ms |
| 10,000,000 | None | 5.78 ms | 10.61 ms | 8.86 ms | 7.89 ms |
| 10,000,000 | Four | 6.09 ms | 12.23 ms | 10.52 ms | 8.08 ms |

The 8 ms target was missed even without expensive queries on this disk. The commit alone exceeded 8 ms p99 in all four runs. Before the commit, p99 was 2.15 to 2.50 ms. With the same ten-million-row table on a memory-backed filesystem and no expensive queries, p99 until the view was 4.58 ms and commit p99 was 1.74 ms. That control does not measure durable writes.

The ten-million-row index built in 59.2 s. The longest concurrent write took 299 ms during creation and 552 ms during the drop. The peak size was 2,480 MB in the log and 5,882 MB across all files.

| Rows moved | Rows per portion | Time | Longest concurrent write | Peak log | Peak size of all files |
| --- | --- | --- | --- | --- | --- |
| 10,000,000 | 50,000 | 308.0 s | 4.40 s | 174 MB | 6,201 MB |
| 1,000,000 | 5,000 | 21.6 s | 161 ms | 77 MB | 3,416 MB |

There were no refused writes during the index or move runs. The move results support using 5,000 rows per portion in S3.

The first housekeeping pass over ten million rows took 29.8 s. In a separate 30 s run with concurrent writes, the longest write took 31.9 ms. Without disk sync, the median one-row write took 0.55 to 0.63 ms by key through the store, 0.63 to 0.71 ms by SQL, and 0.20 to 0.25 ms through `frt-sync` alone. An `UPDATE` directly through fdb as the app took 0.05 to 0.09 ms.

At ten million rows, batches of 2,000 neighboring rows took at most 199 ms by key and 198 ms by SQL. For 2,000 scattered rows, nine writes finished within 479 ms and one returned `Timeout` after 945 ms, measured through the reply. A batch that touched 2,000 visible 7.5 KB rows was always refused as `TooLarge`. Endless statements returned `Timeout` in at most 501 ms.

### Accepted after verification

**Accepted on 2026-12-28:** on the VM's disk, a change takes 10.26 to 12.23 ms p99 until the view, also without expensive queries, instead of 8 ms. The commit alone exceeds 8 ms there. The target itself stays 8 ms.

**Also accepted on 2026-12-28:** one change by key without disk sync takes about 0.6 ms, up from [about 0.42 ms](#what-rights-and-statements-cost). [The cause is not known](improvements_for_fdb2_results.md#i--the-write-path).

**Not urgent:**

- Queries that overlap all the time still make the log grow without end.
- Hundreds of queries that began at different times can [still fill a page](../../fdb/plans/frt_improvements_results.md#18-fi-15-to-fi-17--what-the-first-step-of-the-store-found) with versions of one row. An app can run four at a time, so this would take very many apps.
- `store_times queries` on a computer with a disk of its own.
