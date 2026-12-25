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
- **Open: memory with long rows** waits for [FI-14](../../fdb/specs/frt_improvements.md#fi-14-long-values-count-toward-the-memory-limit), **and time with large sorts** for a sort in fdb that can be cancelled. Both have a test that is ignored until then. The second one was found late, because on a busy computer the sort got less far in its 300 ms.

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
