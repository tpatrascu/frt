# FRT: store, V1

**Status:** draft for discussion, 2026-12-23. Step [S1](#12-order-of-work) is built, tested and measured. Missing the 8 ms target on the VM's disk is [accepted](../plans/store_s1_results.md#accepted-after-verification). With S1, sections 3, 4.3, 6 and 8 were corrected. The rest is not implemented.
**Belongs to:** the [runtime design](frt_design_v1.md), sections 4, 7 and 10.
**Based on:** fdb at commit `7017bb2`, where Z-set ingestion and [users and permissions](../../fdb/specs/users_permissions.md) are implemented. The times were measured at `0f5f564` ([appendix A](#appendix-a-measurements-and-tests)).
**Changed on 2026-12-24:** fdb has the [improvements for FRT](../../fdb/specs/frt_improvements.md) FI-1 to FI-12 now, at commit `867cf71`. Sections 2, 3, 4.2, 4.3, 6.1, 8 and 11 say what the store no longer does itself. Nothing was measured again here.
**Changed on 2026-12-26:** [4.1](#41-at-installation), [4.2](#42-one-view-for-many-parameters) and [5.1](#51-what-waits) follow the decisions D1 to D4 of the [plan for live queries](../plans/store_s2_plan.md#4-decisions-and-one-change-in-fdb). The rest of that plan is not in here yet.
**Changed on 2026-12-27:** phase A of [S2](../plans/store_s2_results.md) is built. Sections 2, 3, 4.1, 4.2 and 5 say how live queries work now. Lists still get a view each, and rows do not travel through regions yet.
**Changed on 2026-12-28:** phase B of [S2](../plans/store_s2_results.md#b--rights-limits-and-views-that-are-given-up) is built. Sections 3, 5 and 8 say what happens to live queries when rights change, limits are reached and fdb gives up a view.
**The same day,** phase C of [S2](../plans/store_s2_results.md#c--lists-without-a-view) is built. Section 4.2 says what lists share, and when they cannot.
**The same day,** phase D of [S2](../plans/store_s2_results.md#d--regions-and-channels) is built. Section 5 says how rows reach another process, and section 8 what an app may hold.
**Also on 2026-12-28,** S2 was [tested](../plans/store_s2_results.md#e--prove-that-it-holds) and [measured](../plans/store_s2_results.md#f--measure-and-decide). Sections 2, 4.2 and 8 have the results.
**Waiting on you:** nothing. Your decisions are in [section 13](#13-decided).

## 1. Summary

The store is the only process that opens a database. It turns fdb, which is a library, into a small local server for apps.

- **fdb decides what an app may read and change.** The store says which app is asking, and never decides that itself ([section 3](#3-sessions-and-rights)).
- **Live queries** are followed step by step. All open lists of an app that differ only in their parameters share one source, which keeps no rows. Totals and joins get a view for each set of values ([section 4](#4-registered-queries)).
- **Changes wait in the store,** merged, until the app takes them ([section 5](#5-live-groups)).
- **All writes go through one thread,** in one transaction each, together with the record for other devices ([section 6](#6-writing)). With a disk sync, this takes 2.5 ms until the app sees the change.
- **Large content** such as 3D models of many GB lies next to the database, cut into parts that are read without a copy ([section 9](#9-large-objects)).

## 2. Structure

```mermaid
flowchart TB
    C["Channel thread<br/>checks messages"]
    W["Writer<br/>one transaction at a time"]
    R["Readers<br/>one-off queries, snapshots"]
    L["Live queries<br/>filter, merge, deliver"]
    F["fdb<br/>tables, views, rights"]
    H["Housekeeping"]
    C -- "Submit" --> W
    C -- "Query" --> R
    C -- "Take" --> L
    W --> F
    R --> F
    F -- "changes of the views" --> L
    H --> F
    N["Sync service"] <--> W
```

| Setting of fdb | Value | Why |
| --- | --- | --- |
| `hint_sweeper` | Default | It no longer wakes up while the database is idle, so there is no reason to turn it off |
| `sync_on_commit` | On, except for derived databases | "Saved" must mean saved |
| `worker_threads` | 1 for apps, more for the store itself | One app must not occupy all cores |
| `memory_limit_bytes` | 256 MiB | Below the limit of the process |
| `in_memory_view_budget_bytes` | 256 MiB, shared by all apps, and at most 64 MiB for each | Live views have their own memory, on top of the line above. 20 usual queries of an app [need 3 MB](../plans/improvements_for_fdb2_results.md#memory-of-live-queries) ([4.2](#42-one-view-for-many-parameters)) |
| `in_memory_view_user_budget_bytes` | 64 MiB, [measured](../plans/store_s2_results.md#memory) | All live views of an app share this pool. 20 usual live queries need 2.5 MB, and 100 views with 200 rows and a reader each used 15 MiB. An app that fills it loses only views of its own |
| `in_memory_view_default_limit_step_ms` | 50, [measured](../plans/store_s2_results.md#f--measure-and-decide) | The longest that one view may hold up a commit. No view reached it in the measurements. An app cannot exceed it |
| `in_memory_view_user_limit_step_ms` | 50, as above | The same for all views of an app together |
| `user_views_in_memory_only` | On | A durable view of an app could make the commits of everybody fail |
| `max_database_bytes` | From the space that the user allows | Limit for all files of the database together |
| `udf.enabled` | Off, unless the host sets `udfs_enabled` in `Settings` | Each database has its own setting. What decides it is still open, for example the manifest of the app that defines the database. fdb runs native functions in processes of its own, and the [sandbox](frt_sandbox.md) of the store allows it to start none. Apps cannot use them yet, because their queries are checked without them |

Tables whose names begin with `frt_` belong to the store. Apps have no rights to them, so to an app they do not exist. They are created together with the database, before any app gets rights, because all tables and views share one namespace.

## 3. Sessions and rights

An app gets one session per database. The store sets the app as its user, and the app cannot change that. In fact there are several: one for each query that runs, and one for the thread that writes.

**From grant to rights.** The broker sends the approved grant. The store replaces all rights of the app in one step (`set_user_grants`), so there is never a moment with half of them, and rights that stay the same invalidate nothing. It passes tables, columns and conditions as data and not as SQL. fdb gets the condition of the app together with the spaces as one expression, so the store first checks that the text of the app is one expression on its own. It then creates missing indexes. Every app also gets the right `CREATE VIEW` ([4.2](#42-one-view-for-many-parameters)). It cannot use it itself, because the store allows this kind of statement only while it creates a view for a live query.

**A change of rights affects only calls that depend on them.** fdb checks the user and the creators of any views the call uses, including nested views. If a statement or Z-set target becomes invalid, the store prepares it again where it can retry safely. Once a query has delivered rows, an interruption ends it with `Busy` if the app can ask again or `Revoked` if it lost access.

**fdb accepts more than an app may send.** Within its rights, an app could also run `COMMIT`, `SHOW TABLES`, `CREATE VIEW` or a write that nobody records. The store therefore tells fdb which kinds it allows, with [`set_allowed`](../../fdb/docs/RUST_API.md#allow-only-some-statements). **For SQL of an app this is only `Query`,** because the store never runs a statement that writes, but turns it into a query ([6.2](#62-sql-statements)). It allows `Schema` only while it creates a view for a live query itself.

**Errors.** What fdb returns to a session with an app names nothing hidden, and is sometimes only `Withheld`. The original (`last_original_error`) goes to the log of the store and never to the app.

**Two checks for each change**

| Question | Checked by | Against |
| --- | --- | --- |
| May this **app** do that? | fdb | Rights from the grant on this device |
| May this **person** do that? | Store | Role in `frt_members`, for the space of the batch |

**When the right to read a table changes,** also to a larger one, fdb drops the materialized views that the app has created on it. Their readers fail with `RightsChanged`, and nothing more is delivered once the change has returned. The store drops what already waits for these live queries. With the next bundle, each of them gets a new snapshot with the new rights, or `Ended(Revoked)`. While the store makes a bundle, the rights cannot change. All other live queries of the app go on.

**Other apps are not affected,** because apps do not share views ([4.2](#42-one-view-for-many-parameters)). The store does not have to end live queries before it changes rights.

The store itself works without a user, so it may do everything. Such code exists in only four places: the role check, the outbox, applying changes from other devices, and housekeeping. Live queries are no longer among them, because their changes come from readers with the rights of the app. They are in one file, `own.rs`, so that they can be reviewed together. A test searches the other files for such code.

## 4. Registered queries

### 4.1 At installation

Live queries are a list of their own in the package. The store prepares each query of a package once, in a session of that app:

1. **fdb checks the rights.** A forbidden table or column looks as if it did not exist, and ends the installation.
2. **Split it** into what fdb follows and what the store checks itself ([4.2](#42-one-view-for-many-parameters)).
3. **Estimate the cost** per commit from the shape: filter, join, group, `LIMIT`. An expensive shape gives a warning to the developer. `frt build` knows two so far: `OVER (...)`, such as `ROW_NUMBER()` over a whole table, and tables that no `=` connects.

**fdb must be able to keep a live query up to date.** Time, random values and `ORDER BY` without `LIMIT` are refused. The installer finds that out too, without a database.

**Plans follow the size of the tables.** At the installation, the tables are mostly empty, and the best index for an empty table can be a bad one later. fdb notices when a table has become much larger or has another index, and [plans a prepared query again](../../fdb/docs/SQL.md#prepared-statements-sqlsessionprepare) before its next execution. The store relies on that, see `prepared_queries_follow_tables_that_grow` in [fdb_facts.rs](../crates/frt-sim/tests/fdb_facts.rs). It only prepares queries again itself after a new index, after cleaning, and after joining a space, which also covers recursive queries: those are the only ones that fdb does not plan again when a table grows.

**The store does not ask for a key.** Only the app needs one, to see that an old and a new row belong together, so [`live_query!`](frt_app.md#3-queries) demands it. A wrong key harms only the app that declares it.

### 4.2 One view for many parameters

The store binds parameters through the app session when it opens an in-memory view. The sharing rules depend on the query ([measurements](../plans/store_s2_plan.md), decisions D1 to D3 there):

| Live query | What the store follows | Parameters |
| --- | --- | --- |
| **List:** columns, expressions and `WHERE` over one table | One source for all open lists of the app that differ only in the conditions taken out. It keeps no rows: snapshots come from the table, and fdb computes the changes from the changed rows | Conditions are taken out where possible. Bind all remaining values to the source |
| **Anything else:** totals, joins, subqueries, `DISTINCT`, `LIMIT`, `OVER` | A view for each set of values, in memory | Bind all values to the view |

**A list** is split like this:

```sql
-- the app registers
SELECT id, title FROM tasks WHERE space = $1 AND list = $2 AND NOT done

-- the store follows, once for all open lists of this app
SELECT space, list, id, title FROM tasks WHERE NOT done
-- and compares each changed row with (space, list) of each open list

-- the store reads each snapshot
SELECT id, title FROM tasks WHERE space = 7 AND list = 3 AND NOT done
```

**What is taken out:** parts of `WHERE` that are connected by `AND` and compare a column with parameters: `=`, `IN`, `BETWEEN`, `<`, `<=`, `>` and `>=`. Column and parameter must have the same type, and not a floating-point one, because the store compares the values itself. `NULL` never matches. Anything else, such as `title ILIKE $3`, stays in the SQL as a parameter. Within one group, lists share a source only when their registration number and all remaining parameter bits match.

**Nothing is taken out if the rest of the query can fail for a row,** such as a calculation, a cast, a function, `LIKE`, or a text that is compared with a time. The source would compute it for the rows of all lists, and a row of one list could then end the others. Such a list gets a source of its own, also without contents. Safe are columns, parameters, comparisons of equal types, `AND`, `OR`, `NOT`, `IN`, `BETWEEN` and `IS`.

**An index makes lists fast.** It should begin with all columns that the list compares with `=` or `IN`, in any order, or with a column of a range if there are none. The key of the table counts too. At installation the store names the lists for which there is no such index. They work, but read more rows than they show.

**Where parameters are allowed:** everywhere, also within a join. The only exception is a parameter that stands alone in `ORDER BY` or `DISTINCT ON`. Use a column or an expression there.

**Values stay separate from SQL.** At installation the store annotates the placeholders with their declared types so even a projected `NULL` keeps its type. At open it passes the values to `create_in_memory_view_params`. The app's quotes and comments stay as written.

**A transaction that has written before the first view on its table exists** can still commit. For this, the store sets `always_buffer_logical_deltas` when it opens the database. If fdb reports `CdcConsumerRaced` anyway, the writer repeats the batch, at most three times.

**What a view costs,** for everything that is not a list. Creating one read the whole table in the measurements: 18 ms with 100,000 rows, and 0.5 to 0.6 s with a million. One that takes more than 2 s ends with `Timeout`. Each view also makes commits a little slower. So values that change often, such as the text of a search, belong in a [view in the app](frt_app.md#45-views-in-the-app).

**One implementation.** The compiler of the app and the store split queries with the same function, `split` in `frt-app-schema`. The store calls it itself, because it cannot trust what an app says about its queries.

**Whose view is it?** The store creates sources and views in a session of the app. fdb then builds the rights of this app into them, so they cannot contain more than the app may read. They live in memory (`IN MEMORY REFRESH SYNC`).

**Sharing.** Only live queries of the same app share a view, if they use the same registered query and bit-equal parameter values. Apps never share one. Memory and time are thus counted for whoever causes them, and no app can end the live queries of another or notice that it exists.

**What a list costs** ([measured](../plans/store_s2_results.md#opening-and-scrolling)): opening one with 200 rows takes 2.5 to 2.8 ms until the app has them, p99 below 9 ms, with 100,000 rows in the table and with ten million. Scrolling by a page takes about 2.2 ms. Its source needs 128 KiB for its queue and nothing for rows. 100 open lists of one query slow down a commit as much as one.

**What a view costs** ([measured](../plans/store_s2_results.md#what-live-queries-cost-the-writer)): a total or a join opens in 2 to 3 ms. In a commit of one row, a view takes about 0.09 ms if the row concerns it. If not, fdb skips it, but only if the query has a condition like `list = $1`. With a range such as `id BETWEEN $1 AND $2`, it takes 0.01 to 0.02 ms each time. With 16 apps that all show the same data with 20 live queries each, a commit takes 7 to 9 ms longer. Hidden ones [cost nothing](#55-apps-that-take-nothing) after 30 s.

### 4.3 Tables with ten million rows

The largest tables can have ten million rows or more, for example long series of measurements. Measured in step S1 ([results](../plans/store_s1_results.md#a-table-with-ten-million-rows)), except for the lines marked as expected:

| Operation | With 10 million rows | Consequence |
| --- | --- | --- |
| Changing a row, reading by key | As fast as with 100,000 rows: 2.6 ms, p99 3.8 ms | None |
| A list in an app | Only the range around the visible part is loaded ([4.4](frt_app.md#44-long-lists)) | `live_query!` demands `window:` for tables marked `large` in the schema |
| Creating an index | About a minute. Others can write meanwhile, but single writes waited for up to 5.7 s, and some got `Timeout`. fdb writes 42 GB for it, and [sorting the entries first](../plans/store_s1_results.md#7--creating-a-large-index) would avoid most of that. The log grows by 250 bytes per row until the index is complete, here to 2.5 GB | Large tables get their indexes at the start. Later ones only after asking the user, and not on the writer thread |
| First copy on a new device | Expected: about three minutes, plus the transfer | In portions, readable before it is complete ([joining](frt_sync.md#9-joining-leaving-long-absence)) |
| A new schema version of this table | Four minutes, and twice the disk space | In portions of 5,000 rows. With 50,000, others wait for up to 1.9 s, and it takes just as long. Tables that do not change are not copied ([7.2](#72-two-versions-on-one-device)) |
| A view over the whole table | Expected: kept up to date step by step, but slow to create | Created during the installation, with progress |

**Measurements that are never changed** can also be stored as parts of a [large object](#9-large-objects), in columns. The table then contains one row per block with time range, smallest and largest value. That suits data that is only read and drawn. Rows are right for values that are searched, linked or changed one by one.

## 5. Live groups

All live queries of an app on one database form a group and always show the same version ([4.3](frt_ui.md#43-rules)).

### 5.1 What waits

For each live query, the store keeps what has changed since the last `Take`:

```text
row  ->  how often it was added, minus how often it was removed
```

A changed row is two entries: the old one with `-1` and the new one with `+1`. An entry that reaches zero disappears. Ticking a box and unticking it again therefore leaves nothing to deliver.

**Changes are merged by the whole row, not by a key.** That is also correct for rows that occur twice, for example in a join. Values are compared bit by bit, so that `-0.0` and `NaN` neither get lost nor stay for ever.

If more than 4 MiB wait, or more bytes than the last snapshot had, but at least 64 KiB, they are dropped. The same happens to the largest query if more than 16 MiB wait for all of them. The query then gets a new snapshot with the next bundle, and collects nothing until the app asks for it. **A hidden app therefore costs a fixed amount of memory,** however long it is hidden.

### 5.2 `Take`

1. Determine the version: the last commit. fdb guarantees that all readers have its changes by then.
2. Read every reader up to this version.
3. Write the waiting changes into a [region](frt_ipc.md#6-regions-from-the-store-to-the-app). Snapshots are already in one, because they are written there while they are read.
4. Send the `Bundle`. `Changed` is allowed again.

**All of it happens while the rights cannot change.** An app sees everything in its regions at once, also before a message tells it where. So rows are only written with the rights they were read with, and after a change of rights into new regions.

A message has at most 64 KiB, and the description of 100 changed queries can need more. Then `more` is set, the app calls `Take` again, and applies all parts together after the last one. An app has one open `Take`. A second one gets `Busy`, and releases nothing. **Whoever gives up a `Take` loses the group,** because the bundle in it would be missing for ever.

| Part of a bundle | Meaning |
| --- | --- |
| `Snapshot(rows)` | Replaces everything that the app has of this query |
| `Delta(rows)` | Rows with `-1` or `+1`, or more for equal rows. Can follow a snapshot |
| `Ended(answer)` | The query is over. Its last rows stay valid for the version of the last bundle |

A new live query starts with a snapshot and its changes from exactly the same commit (`open_view_cdc_reader_with_snapshot`). It joins the group with the first `Take` after that, and nobody waits for it.

**`Take` waits only for queries that have lost their rows,** because of their rights, a limit, a view that was given up or a [rest](#55-apps-that-take-nothing). That takes at most the time of a query for every four of them, because only four run at once. Whoever is not ready then ends with `Timeout`, and the others go on.

**If an app asks for other values,** its old rows count until the bundle with the new snapshot, and stay up to date until then. That snapshot always has the values that the app has asked for last.

`Changed` is sent only if something is really waiting. A commit that does not concern an app does not wake it.

### 5.3 Channels and one-off queries

An app has two channels for each database, `Database` and `LiveGroup` ([interface](../crates/frt-store/interfaces/store.frt)). The broker makes both, because the sandbox does not let the store do it. If the first one closes, the second one does too, with all live queries. If only the second one closes, just these end.

The thread for the channels never waits. Whoever has an answer sends it itself: the writer, the thread that follows changes, or one for queries.

**Rows of one-off queries also come in regions,** in parts of at most 1 MiB. The app allows a number of bytes for their descriptions. If the regions of the channel are full, the query waits until the app releases something, and ends with `Timeout` after the time that a query may be open. If the rights change while it is running, it ends with `Busy`. The app asks again, and learns with `Revoked` if it has lost something.

If the store cannot say whether a batch was saved, it closes the channel. The app then asks the broker for a new one and sends the batch again with the same number.

### 5.4 The thread that follows changes

One thread serves the groups of all apps. After each commit, the writer wakes it without waiting for it. It owns everything about live queries, and others only leave it messages. So it needs no lock that the writer could wait for. It reads the apps in turns: after 4,096 changed rows of one, it is the turn of the next.

It never reads tables or changes views itself. That is done by the threads for one-off queries, as one of the four queries that an app can have open, and with their time limit.

### 5.5 Apps that take nothing

**An app that leaves changes unread for 30 s loses its views.** Mostly it is hidden, and therefore [frozen](frt_broker.md#6-life-of-a-process). Without views, commits have no work with it, and it holds no memory for them. The user can choose another time for each app.

1. The time begins with the `Changed` that the app does not answer. An app that was told of nothing keeps its views.
2. Afterwards, the store only keeps the queries with their values. Nothing more is read for the app, not even for a query that it adds.
3. When the app takes its next bundle, the store creates the views again. The bundle waits for them and has a snapshot for each query.

If the rights have changed meanwhile, the new ones count. A rest is no failure of a view, so a query can rest as often as it likes. [Measured](../plans/store_s2_results.md#decided-apps-that-take-nothing-lose-their-views): 20 queries come back in 10 to 23 ms.

## 6. Writing

### 6.1 One batch

A batch changes **one space**, because a change has its place in the log of one space. All of this happens on the writer thread:

```text
1  the same number as before? return the first answer             store
2  read the rows by key, as far as the app may see them           as the app
3  SQL steps: compute the new rows with SELECT                    as the app
4  role of the person in the space                                store
5  apply the change to the rows in memory                         rules of the sync
6  check_zset_rows with the difference, in the columns the app reads   as the app
7  write difference, outbox, answer and used bytes, commit        store, one disk sync
```

fdb checks the rights in steps 2, 3 and 6, in the session of the app, and writes nothing there. Step 7 is a transaction of the store, because it needs the complete rows, and the app may not see all columns. Both see the same rows, **since no other thread writes any.** Whatever breaks this rule breaks the rights.

What the app cannot see does not exist for it, also in the reasons for refusing a batch. Only a key or unique value that is taken by a hidden row is reported, and only if the app could make the change otherwise.

Until the app has the change in its live view, with a disk sync ([results](../plans/store_s1_results.md#g--measure-and-decide)):

| Rows in the table | Queries of another app | Median | p99 |
| --- | --- | --- | --- |
| 100,000 | None | 2.5 ms | 3.8 ms |
| 10,000,000 | None | 2.6 ms | 3.8 ms |
| 100,000 | Four expensive ones | 2.4 to 2.8 ms | 15 to 43 ms |
| 10,000,000 | Four expensive ones | 2.4 to 2.9 ms | 8 to 19 ms |

**The target is 8 ms p99, and on this computer it is missed during expensive queries,** because its disk gets slower while the processors are busy. With a disk that always takes 1.5 ms, and no other busy programs, p99 is below 8 ms ([results](../plans/store_s1_results.md#6--changes-during-expensive-queries)). This was accepted on 2026-12-26. Later runs also missed it without expensive queries, with 10.6 to 11.0 ms, which was [accepted](../plans/store_s1_results.md#accepted-after-verification) on 2026-12-28. Without the disk, a change takes about 0.4 ms. About half of it is for the app, such as its rights and answers, and the other half for the rules and the outbox.

**One writer thread** handles changes of apps, changes from other devices and the writes of housekeeping, one after the other. `VACUUM`, checkpoints and creating indexes run on another thread, because fdb lets others write meanwhile ([section 11](#11-lifetime)). This avoids conflicts between them and makes the order clear. About 600 changes per second are possible with one disk sync each, far more than people cause. Programs that import data put up to 2,000 rows into one batch.

**Turns go by used time,** not by batches. Next is whoever would have used the least after their turn, judging by their long ones lately. So an app with short batches waits for at most the one that is running, also if several apps send batches of 0.5 s all the time. Only their first ones can add up.

**While somebody is let in or removed, apps wait for the signature.** The broker signs such a decision with the next number of this device, and each own change of an app would take that number. So the store holds back batches until the decision arrives, at most 100 ms. The broker usually needs about one. Otherwise nobody could join while an app writes all the time.

### 6.2 SQL statements

A step can also be an `INSERT`, `UPDATE` or `DELETE`. Apps register these like queries, and a batch contains only the number and the parameters. **The store never runs them.** At installation, it turns each into a query that returns the key, the old values and the new values:

```sql
-- the app registers
UPDATE tasks SET votes = votes + 1, title = $2 WHERE space = $1 AND owner IS NULL
-- the store prepares
SELECT space, id,  owner, votes, title,  CAST(votes + 1 AS BIGINT), CAST($2 AS VARCHAR)
FROM tasks WHERE space = $1 AND owner IS NULL LIMIT 2001
```

1. Run the query as the app. If earlier steps of the batch have changed something, apply them first in a transaction that is always rolled back.
2. Turn each row into a change by key: `set` for changed columns, `add` for `SET votes = votes + 1`.
3. Columns of the row that `WHERE` or `SET` read become `expect`, with their old values. A column that only an `add` uses does not, because additions of two people never conflict. So `WHERE owner IS NULL` must still hold when the home puts the change in order.

A query can be cancelled at once. A cancelled `UPDATE` would first have to undo its rows, and hold up everybody meanwhile.

**Refused at installation:** `MERGE`, `TRUNCATE`, `ON CONFLICT`, `UPDATE ... FROM`, `DELETE ... USING`, `WITH`, `RETURNING`, changing a key, and views as targets.

**What cannot be carried over:** conditions on other rows, such as a `count(*)` or a subquery. They are true on this device at the time of the commit, but no other device checks them. Rules of that kind need a unique index or a [server with the whole database](frt_server.md).

`Preview` does the same without writing, and returns the changed rows. It has its turn after all waiting batches.

The limits for time, memory and rows apply to the whole batch.

### 6.3 Answers

| Answer | When | The app should |
| --- | --- | --- |
| `Committed(version, change)` | Saved on this device. `change` is the number of the own change in its space, and is missing if nothing was changed | Do nothing. The change arrives with the next bundle |
| `Conflict(rows)` | A row is not as `expect` says, or a unique value is taken | Show both values, or run the command again |
| `Rejected(reason)` | Missing right or role, wrong type, limit reached | Tell the user. Repeating does not help. A batch that is too large can be divided |
| `Busy` | Too many changes per second, or 32 batches waiting | Send it again later |
| `Offline` | The space is on a [server](frt_server.md#6-writing) that cannot be reached | Keep the draft |

**Repeating is safe.** The app numbers its batches. If it sends one again because the answer got lost, the store does not save it twice, and returns `Committed` with the current version and the same number of the change. It remembers the last 64 numbers of a session.

**Waiting for more than "Saved".** With `done_when = Confirmed` or higher, the store sends a second message when that level is reached. If the app has been closed by then, the state is in the outbox and can be queried.

## 7. Schemas and indexes

### 7.1 One schema version per space

All members of a space use the same version of its tables. The **schema version** counts, not the version of the app: an update that leaves the tables as they are needs no switch, and nobody has to wait for anybody. A new schema version may add, rename, split and remove tables and columns.

**How a space switches**

1. **The first member who uses the new version switches the space,** if their role allows changes. The [installation page](frt_broker.md#32-installing-and-updating) says so beforehand: "This version changes the tables of 4 projects. 312 people can only read there until they update."
2. The switch is an entry in the log of the space. It contains the number and hash of the new schema and its migration, both signed by the publisher of the app.
3. Every device with the new version applies the migration when it reaches this entry. All do it at the same place in the order, so all get the same rows.
4. **Whoever has the old version can only read,** and sees the state just before the switch, marked with "Project X now needs Tasks 14". The store keeps the later entries and applies them after the update.
5. The new package is attached to the switch as a [large object](#9-large-objects). So nobody has to look for the file. Installing it stays the decision of each member, on the [usual page](frt_broker.md#32-installing-and-updating).

**Switching offline.** The switch counts once the home has given it its place in the order. Until then, the store keeps the rows in the old tables too, so it can be undone and repeated like any other change. If two people switch at the same time, the second entry has no effect.

**A member who may only read** cannot switch. In spaces that have not switched, they continue with the old version.

**What this rule costs:** one person can stop the work of everybody else until they have updated. An app's publisher also gains influence, because a new version with more permissions becomes hard to refuse. The members keep the choice not to install it, but can then only read.

**Changes on the way.** Someone may have made changes offline before learning about the switch. After their update, the store carries over those whose columns still exist unchanged. The others are shown to their author as conflicts. Nothing is dropped silently.

### 7.2 Two versions on one device

One database holds many spaces, and they do not switch at the same time. So the tables of each schema version stand side by side, for example `tasks_v13` and `tasks_v14`, and a space is in exactly one of them. The build tool puts the version into the names, so the app's code just says `tasks`. **A table that a new version does not change keeps its name,** for example `measurements_v9`, and both versions use it. So a switch copies only the tables that really change.

```sql
-- migrations/14.sql, run once per space
INSERT INTO tasks_v14 (space, id, title, priority)
SELECT space, id, title, CASE WHEN urgent THEN 1 ELSE 3 END FROM tasks_v13 WHERE space = $space;
```

- **A migration must give the same result everywhere.** Only rows of this space may be read, and time, random values and the row number are not allowed. The build tool checks this, but that only helps honest developers.
- **The store checks each migration itself,** before the page for installing and again before it runs, and refuses anything else: one `INSERT INTO ... SELECT` per table, into a table of the new version and only from tables of the old version **of the same app**, each with the condition `space = $space`. Only functions from a list whose result depends on nothing but their input are allowed. It runs the `SELECT` in the session of the app, so a table of another app cannot be read even if the check has a mistake.
- **Two versions of an app can be installed at the same time** until the last space has switched. The newer one lists the projects that are still on the old version. Queries across projects contain only those on the same version.
- **Large tables are moved in portions.** Until the last one, the space can only be read.
- **When no space uses the old tables any more,** they are deleted, and with them everything the new version left out, such as personal data. Backups and devices that have not updated still have it.

### 7.3 Other apps on the same tables

An app that uses the tables of another app names the schema version in its manifest. Before a switch, the runtime checks the queries of all installed apps against the new version and shows which ones will stop working for this space until they are updated.

**Published views** avoid that. Other apps use the view, and its creator writes a new version of it on top of the new tables.

### 7.4 Indexes

Indexes follow the rules of the [runtime design](frt_design_v1.md#42-apps-people-and-their-rights). The store keeps a list of which app needs which ordinary index, and removes an index with the last one. An app names its indexes when it is opened, and the last list counts. Open queries do not delay this: they go on with the old index, and fdb frees its pages at the first checkpoint after them.

**Text columns in shared tables have a maximum length.** fdb limits the length of an index key, depending on the page size of the database. Since devices have different additional indexes, a long text could otherwise be accepted on one device and refused on another. Columns without such a length cannot be in an index.

Of section 7, only the indexes of apps are tested ([results](../plans/store_s1_results.md#e--indexes-and-housekeeping)).

## 8. Limits per app

| Resource | Starting value | How |
| --- | --- | --- |
| Time per query | 2 s | The store cancels it with [`set_cancel_token`](../../fdb/docs/RUST_API.md#cancel-a-statement), which works for every kind of statement, also for creating a view |
| Time of a batch on the writer thread | 0.5 s | Store. It looks at the time until the commit, also while it writes the rows. Undoing them comes on top, about 0.1 s for 15 MB |
| Memory per query | 64 MiB, for a statement in a batch 8 MiB | `statement_memory_limit_bytes`. Large sorts then use the disk |
| Threads per query | 1 | `worker_threads` |
| Queries at the same time | 4 | 28 further ones wait, and the next one gets `Busy` |
| Live queries | 100 | Store |
| Rows of one live query | 16 MiB in a snapshot | Store. A query with more ends with `TooLarge` |
| Regions that an app holds | 64 MiB for its live queries, of which changes can use 48, and 16 MiB for the one-off queries of each of its at most 4 channels. What it has released counts [up to 128 MiB](frt_ipc.md#64-limits) until the app ends | Store, see [regions](frt_ipc.md#64-limits) |
| Changes that wait for the app | 4 MiB for each live query, 16 MiB together | Store, see [5.1](#51-what-waits) |
| Unread changes | 30 s. The user can choose between 1 s and a day for each app | Store. Then the app [loses its views](#55-apps-that-take-nothing) until it takes a bundle |
| Memory of live views | 64 MiB, 25 times what [20 usual live queries](../plans/store_s2_results.md#memory) need | fdb, one pool for each app (`in_memory_view_user_budget_bytes`) |
| Time of live views in a commit | 50 ms, [checked](../plans/improvements_for_fdb2_results.md#commits-next-to-a-hostile-app) | fdb, for each view and for all views of an app. A view that needs more is given up, and the commit goes on |
| The same in a commit with at least 2,000 changed rows of others | 100 ms for each view, 250 ms for all views of an app | [Sync](frt_sync.md). Never for a change of an app on this device, however large it is |
| Rows per change batch | 2,000 | Store. With 10,000, others waited for up to 1.1 s. Changes from other devices can have 10,000 |
| Bytes per change batch | 4 MB for the change, 8 MB for its rows before and after | Store. Only columns that the app sees count for the rows, and one row is always allowed. For all columns together, the 32 MB of the [sync](frt_sync.md) also hold |
| Changes per second | 50 on average, short bursts allowed | Store |
| Indexes | 3 | Grant |
| Disk space for rows | 1 GiB | Store counts the bytes that an app adds, without columns that are hidden from it. fdb only limits the [whole database](../../fdb/docs/OPERATIONS.md#a-full-database), so one app could use up the room of the others |
| Disk space for large objects | 10 GiB, more after asking the user | Store. It always leaves 10% of the disk free |

**Three problems with these limits are solved** since fdb `a65094a` ([results](../plans/store_s1_results.md#after-fdb-has-changed)):

- A large sort ended up to 0.44 s after its time was over. Now it is about 6 ms.
- A query that was open for long stopped all writing after about 190 batches.
- With a calculation that failed, an app could find out hidden values.

**One is left:** queries that overlap all the time make the log grow without end.

**When fdb gives up a view,** because it failed, took too long or the pool was full, the commit goes on. The store writes the reason to its log and creates the view again once by itself, when the app takes the next bundle. If the same registered query loses its view again within a minute, it ends:

| The view | Answer |
| --- | --- |
| needs too much memory | `TooLarge` |
| is too slow in a commit, or takes longer than a query to create | `Timeout` |
| fails, for example with a division by zero | `Invalid` |
| makes fdb panic | `Internal` |

For 10 s after that, the app gets `Busy` for every live query that needs a new view. Removing the query or opening another group does not change that.

**Large imports** need more time in a view than an ordinary change. For them, the store can raise the time limit for one transaction (`set_view_step_limit`).

The limit for writing also protects teammates, because every change to a shared space reaches all of their devices.

## 9. Large objects

Models can have many GB and be of any kind: CAD, scans, game worlds, simulations or raw data. Such content does not belong in a table, because every change would copy it into the log and every view would carry it along. It also cannot be loaded as a whole.

**The runtime knows only bytes.** An object is a list of **parts**. What a part means is decided by the app.

```text
row in a table  ->  hash of the part list  ->  hashes of the parts  ->  files in objects/
                    (order and sizes)          (up to 16 MiB each)
```

Content never changes. A new version is a new list, and the parts that stayed the same are not stored again. The list for 100 GB in parts of 8 MiB takes about 0.5 MB.

### 9.1 Two ways to use parts

| | Raw | Divided by the app |
| --- | --- | --- |
| Who cuts | The store, every 8 MiB | The app, or its import tool |
| Access | Any range of bytes | By what a part contains |
| For | Files the runtime knows nothing about | Everything of which only a part is visible |

For the second way, the app keeps an ordinary table with **one row per part**. Its columns depend on the kind of data:

| Data | One part is | Useful columns |
| --- | --- | --- |
| CAD, buildings | The shape of an object. Repeated objects refer to the same part | Object, box around it, detail level |
| Scans, point clouds | A cube of space | Box, detail level, number of points |
| Game worlds | A mesh, a texture level, an animation | Kind, detail level, area of the world |
| Simulations, volumes | A block of the grid | Time step, box, smallest and largest value |

These rows are normal data. Queries find the parts to load, rights apply, and an element of the model can be joined with other tables. A changed object replaces only its own parts.

### 9.2 Operations

| Step | How |
| --- | --- |
| **Add** | The app fills a [buffer](frt_ipc.md#7-buffers-from-the-app-to-a-service-or-another-app) for each part. The store seals it, computes the hash and writes the file. Rows that refer to the parts are committed at the end, all at once |
| **Import raw** | The app passes on the handle of a file that the user picked. The store cuts it without loading it completely |
| **Read** | `GetPart(table, key, column, number)` returns a read-only file handle, which the app maps without a copy. `GetRange` does the same for bytes of a raw object |
| **Rights** | The app names a row, not a hash. fdb checks whether it may read that row. An app also cannot make up a reference: a batch can only contain an object that the app has just added, or one that it can read in some row. And **an object belongs to a space:** a row only finds objects that came in through its own space. The files are shared, but the answer for a hash from elsewhere is the same as for an unknown one. So nobody can test whether a certain content exists |
| **Share** | Other devices get the rows at once, and the parts [when they need them](frt_sync.md#10-large-objects) |
| **Delete** | The store counts the references: from rows to lists, and **from lists to their parts**, since no row names a part. A list without any, and then each part that no list needs, is deleted after a waiting time of one day. For an import, this day begins when it ends or is interrupted, so that a long one does not lose its first parts |

Values below 256 KiB can stay in the table as `VARBYTES`.

None of this is tested yet, in particular the speed of importing and reading.

## 10. Derived databases

They follow the [runtime design](frt_design_v1.md#44-derived-databases). The store of the copy uses fdb's `Subscription`. The store of the original provides the other end:

- A `ReplicationSource` turns fdb's calls into messages on a channel and carries the frames in shared memory.
- `restrict_scope` adds the rights of the app to the subscription. After the slot is created, and again after each restart, `slot_rights` compares it with the rights of that moment.
- `SlotRights::check` is called **for every event, after reading it and before sending it.** It fails with `RightsChanged` once the rights have changed, also to larger ones. The store then removes the copy and creates it again if that is still allowed.
- **The check also happens without an event:** after each wait, at least once a second, as in the source of fdb itself. And when the store takes a right from an app, it ends all subscriptions of this app. Otherwise an app could read the copy for as long as nobody changes the original.
- Every batch is copied with `ExecBatch::detached` before it is written to shared memory ([why](frt_ipc.md#61-layout)). `DatabaseSource::with_user` does all of this already, but only within one process. It is the model for our own source.
- When a derived database is deleted, **its slot in the original must be removed too**. My test showed that `drop_subscription` leaves it behind if the source is no longer attached, and reports that. A forgotten slot keeps old changes on the disk.

## 11. Lifetime

**Start.** Open fdb, recover if needed, create views when apps ask for them. About 27 ms for a small database.

**End.** After 2 minutes without an app or messages. Before that, the store gives the sync service its last `Have` of each space, so that the service knows whether a message is worth a start. If the service has only just been connected, the store first waits up to a second until it has said which spaces there are. A last checkpoint makes the next start faster.

**Crash.** Everything committed is there again. Live queries start with a snapshot. The app keeps running and shows the last picture meanwhile. Waiting calls end with `Closed`, and changes can be repeated safely.

**Housekeeping** runs when the user is idle, in short steps between writes: `VACUUM`, checkpoints, deleting old log entries and objects, creating indexes that can wait. fdb does the first, the second and the creation of indexes in short steps ([FI-11](../../fdb/specs/frt_improvements.md#fi-11-maintenance-in-short-steps)), and [`vacuum_step`](../../fdb/docs/OPERATIONS.md#run-maintenance-checkpoint-vacuum-and-hint-sweeps) ends after a few pages, so the store need not split this work itself. Writes can still wait when the disk is slow: at 1,000,000 rows, the longest wait was below 10 ms in only some of the runs ([results](../../fdb/plans/frt_improvements_results.md)). A unique index also waits for open transactions, so it must not be created on the writer thread. At the checkpoint after building an index on ten million rows, commits [wait for up to 0.8 s](../plans/improvements_for_fdb2_results.md#writes-during-an-index-build), and longer on a slow disk. A batch that waits then can get `Timeout`. fdb can avoid this ([FI-41](../../fdb/specs/frt_improvements_7.md#fi-41-start-writeback-for-evicted-pages)).

The pause before housekeeping is 10 s. Only removing an index and beginning a new log need a turn on the writer thread, because an open transaction that has written something would prevent both. Open queries do not. `VACUUM` still waits for the queries from before the last write, which can need the old rows. A table is cleaned once as many rows can be removed as it has pages, and every table once after opening. A full database is cleaned at once.

**Backup.** fdb has no backup while a database is in use. For private data on one device, the store can keep a copy on another disk as a subscription. Shared spaces already have a copy on each member's device.

## 12. Order of work

| Step | Content | Done when |
| --- | --- | --- |
| **S1** ([plan](../plans/store_s1_plan.md)), built and [checked](../plans/store_s1_results.md#final-checks) | Sessions, one-off queries, writing, limits | A change comes back in under 8 ms p99, also in a table with ten million rows. Copying, indexing and moving such a table are measured. An app cannot exceed a limit |
| **S2** ([plan](../plans/store_s2_plan.md)), built, [tested](../plans/store_s2_results.md#e--prove-that-it-holds) and [measured](../plans/store_s2_results.md#f--measure-and-decide) | Registered queries with parameters, live groups, regions, what an app sees when a view is given up | For random queries and changes, the applied bundles always equal a new query at the same version. An idle store does not wake up |
| **S3** | Outbox, applying foreign changes, switching schemas | Part of the [sync](frt_sync.md#13-order-of-work) steps. The first two are [built](../plans/sync_y3_results.md) |
| **S4** | Published views, own queries, derived databases | Step 4 of the [runtime design](frt_design_v1.md#13-order-of-work) |
| **S5** | Large objects | A model of 20 GB opens on a computer with 16 GB of memory, only the parts in use are read, and an app cannot read one without the right to its row |

## 13. Decided

- Models have many GB and can contain anything, including raw data.
- All members of a space use the same schema version. New versions may remove columns.
- The first member with the right to change something switches the space by using the new version.

**For step S1,** decided on 2026-12-25 ([plan](../plans/store_s1_plan.md#4-decisions-and-one-change-in-fdb)):

- The store computes SQL statements of apps with a `SELECT` and writes the result itself. It never runs them.
- One batch changes one space.
- Apps register their SQL statements in advance, like queries. A batch contains only number and parameters.
- A batch may use the writer for at most 0.5 s, and since phase G it has at most 2,000 rows. The 2 s remain for queries.

**For live queries,** decided on 2026-12-28:

- An app that leaves changes unread for 30 s loses its views, and gets new rows when it comes back. The user can change the time for each app.

## Appendix A: measurements and tests

Made on 2026-12-23 on an i7-1165G7 with a local ext4 disk, kernel 7.0. Clean copy of fdb `0f5f564`, release build with LTO off, fdb inside the test process, hint sweeper off.

**Writing.** 20,000 tasks with seven columns and a primary key of two, one filter view, 1,500 changes per case, single run. The change is `apply_zset` with the old and new row. fdb checked no rights, because they did not exist at that commit:

| Disk sync | Case | p50 | p99 | Longest |
| --- | --- | --- | --- | --- |
| Yes | Update by row number, commit, read the change | 1.14 ms | 1.97 ms | 23 ms |
| Yes | All five steps, commit, read the change | 1.26 ms | 2.52 ms | 4.3 ms |
| No | Update by row number | 0.019 ms | 0.038 ms | 0.10 ms |
| No | All five steps | 0.060 ms | 0.177 ms | 0.28 ms |

The [runtime design](frt_design_v1.md#appendix-a-measurements-and-tests) has slower values from another run, up to 5.5 ms p99. The disk varies that much.

**Cancelling.** A cross join of three tables with 20,000 rows each, cancelled after 0.3 s, eight times: ended after 0.21 ms (median) and 1.4 ms (longest). It ran in a session with default settings.

**Small memory.** Grouping and sorting 20,000 rows with a limit of 1 MiB and one thread worked.

**`UNION ALL`** of two tables can be a synchronous materialized view. The [server](frt_server.md#5-reading) with the whole database needs this.

**Rights of apps,** at `7017bb2`, debug build. I used the grant from the [runtime design](frt_design_v1.md#42-apps-people-and-their-rights):

| Tried | Result |
| --- | --- |
| Reading as the app | One of three rows. A hidden column is unknown, a hidden table is not found |
| Creating a live view as the app | Refused without the right `CREATE VIEW`. With it, the view contains only the rows of the app |
| Change of the app and outbox entry of the store in one transaction | Worked. A refused change before it did no harm, and the hidden column kept its value |
| Taking the rights from a second app that uses the same view | The view goes on delivering changes |
| The same, for the prepared statements and targets of the first app | Both became invalid |
| Giving the creator of the view one more column | The view is gone, its reader fails with `RightsChanged` |
| Statements of the app | `COMMIT` ended the transaction of the store. `SHOW TABLES` and `CREATE VIEW` worked. `EXPLAIN` and `SET` were refused |
| View of the app that divides by zero for a new row | The commit of the store failed. For a row that the app may not read, it worked |
| Removing an app while another one has a view on its view | Refused. It worked after removing that view |
| Derived database | Refused for a right to some columns. With a right to whole rows, the copy had only the permitted ones. After a change of rights, it ended with `RightsChanged` and kept its rows |

**Three of these results are out of date** since the [improvements](../../fdb/specs/frt_improvements.md). I did not repeat the tests:

- A second app that shares a view gets a reader of its own, which ends when it loses its rights (FI-4).
- `COMMIT`, `SHOW TABLES` and `CREATE VIEW` are refused if the store does not allow their kinds (FI-5).
- A view in memory that divides by zero is given up, and the commit succeeds (FI-1).

**What rights cost,** measured by [fdb](../../fdb/plans/user_permissions_results.md#24-u8--measurements), median, no disk sync:

| | Without a user | User | User with a condition |
| --- | --- | --- | --- |
| Reading by primary key, prepared | 7.1 µs | 7.2 µs | 10.4 µs |
| Z-set that updates one row | 19.1 µs | 26.2 µs | 29.6 µs |
| The same with a filter view of the user in memory | 53.3 µs | 59.3 µs | 63.9 µs |

A change of rights took about 1 to 2 ms.

**Not tested:** splitting queries, live groups, large objects and switching schemas.
