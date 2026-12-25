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

- **B: Changing rights can wait for a query.** If the rights have changed three times during a call, the next change waits until this call has succeeded. There is no time limit for queries yet, so the wait has none either. With B, it is at most the 2 s of a query.
- **B:** `AppSession::query` collects all rows. The stream replaces it.
- **B and E:** The limits for time and indexes are saved, but nothing uses them yet. The one for memory is set in every session.
- **C:** `AppSession::check` says only `Conflict`. Which rows and which reason follow there.
