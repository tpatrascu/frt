# FRT: store, V1

**Status:** draft for discussion, 2026-12-23. Nothing is implemented.
**Belongs to:** the [runtime design](frt_design_v1.md), sections 4, 7 and 10.
**Based on:** fdb at commit `0f5f564`, where Z-set ingestion is implemented, and tests against it ([appendix A](#appendix-a-measurements-and-tests)).
**Assumes:** fdb's [users and permissions](../../fdb/specs/users_permissions.md) as specified. Their implementation has begun.
**Waiting on you:** nothing. Your decisions are in [section 13](#13-decided).

## 1. Summary

The store is the only process that opens a database. It turns fdb, which is a library, into a small local server for apps.

- **fdb decides what an app may read and change.** The store says which app is asking, and never decides that itself ([section 3](#3-sessions-and-rights)).
- **Live queries** share views. Parameters are taken out of a query, so that a thousand lists need one view and not a thousand ([section 4](#4-registered-queries)).
- **Changes wait in the store,** merged by key, until the app takes them ([section 5](#5-live-groups)).
- **All writes go through one thread,** in one transaction each, together with the record for other devices ([section 6](#6-writing)). In my test this took 1.3 ms with a disk sync.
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
| `hint_sweeper` | Off | It wakes up ten times per second ([9.2](frt_design_v1.md#92-what-saves-energy)) |
| `sync_on_commit` | On, except for derived databases | "Saved" must mean saved |
| `worker_threads` | 1 for apps, more for the store itself | One app must not occupy all cores |
| `memory_limit_bytes` | 256 MiB | Below the limit of the process |

Tables whose names begin with `frt_` belong to the store. Apps have no rights to them, so to an app they do not exist.

## 3. Sessions and rights

An app gets one session per database. The store sets the app as its user, and the app cannot change that.

**From grant to rights.** The broker sends the approved grant. The store changes all rights of the app in one step (`change_rights`), so there is never a moment with half of them. It then creates missing indexes.

**Two checks for each change**

| Question | Checked by | Against |
| --- | --- | --- |
| May this **app** do that? | fdb | Rights from the grant on this device |
| May this **person** do that? | Store | Role in `members`, for each space that is touched |

**When rights shrink,** fdb ends the live queries that depended on them with `RightsChanged`. The store tells the app `Revoked`, starts new regions, and offers what is still allowed.

The store itself works without a user, so it may do everything. Such code exists in only four places: the role check, the outbox, applying changes from other devices, and housekeeping. They belong in one module, so that they can be reviewed together.

## 4. Registered queries

### 4.1 At installation

The store prepares each query of a package once, in a session of that app:

1. **fdb checks the rights.** A forbidden column ends the installation.
2. **Take out the parameters** ([4.2](#42-one-view-for-many-parameters)).
3. **Find the key.** Each live query needs columns that identify a row: the primary key of its table, or the grouping columns. Without them it is refused.
4. **Estimate the cost** per commit from the shape: filter, join, group, `LIMIT`. An expensive shape, such as `ROW_NUMBER()` over a whole table, gives a warning to the developer.

### 4.2 One view for many parameters

A materialized view cannot have parameters, and one view for each list would make every commit slower. So the store splits the query:

```sql
-- the app registers
SELECT id, title FROM tasks WHERE space = $1 AND list = $2 AND NOT done

-- the store creates one view
SELECT space, list, id, title FROM tasks WHERE NOT done
-- and filters its changes for each subscriber by (space, list)
```

| Condition with a parameter | What the store does |
| --- | --- |
| `column = $1`, `column IN ($1, $2)` | Adds the column to the view. Finds subscribers through a hash table, so a changed row costs one lookup, however many lists are open |
| `column BETWEEN $1 AND $2` | The same with a sorted list of ranges. Used for [long lists](frt_design_v1.md#93-drawing-and-widgets), where scrolling changes only the range |
| In a total: `SELECT COUNT(*) ... WHERE list = $1` | Groups the view by that column. The subscriber gets its group |
| Anywhere else, for example within a join condition | Refused for live queries. Allowed as a one-off query |

**Sharing.** Two live queries use the same view if the rest of their text and the rights of their apps are equal. Views live in memory (`IN MEMORY REFRESH SYNC`), are created at first use and removed some minutes after the last.

**A possible later saving:** a view that only filters one table keeps a second copy of these rows in memory. Such queries could read the change log of the table instead. The store would then have to apply the rights itself, so I would do it only if memory becomes a problem.

### 4.3 Tables with ten million rows

The largest tables can have ten million rows or more, for example long series of measurements. The following is estimated from tests with up to a million rows, and must be measured early ([S1](#12-order-of-work)):

| Operation | Expected at 10 million rows | Consequence |
| --- | --- | --- |
| Changing a row, reading by key | Hardly slower | None |
| A list in an app | Only the range around the visible part is loaded ([4.4](frt_app.md#44-long-lists)) | `live_query!` demands `window:` for tables marked `large` in the schema |
| Creating an index | Minutes, during which nobody can write | Large tables get their indexes at the start. Later ones only after asking the user |
| First copy on a new device | About three minutes, plus the transfer | In portions, readable before it is complete ([joining](frt_sync.md#9-joining-leaving-long-absence)) |
| A new schema version of this table | Minutes, and twice the disk space | Tables that do not change are not copied ([7.2](#72-two-versions-on-one-device)) |
| A view over the whole table | Kept up to date step by step, but slow to create | Created during the installation, with progress |

**Measurements that are never changed** can also be stored as parts of a [large object](#9-large-objects), in columns. The table then contains one row per block with time range, smallest and largest value. That suits data that is only read and drawn. Rows are right for values that are searched, linked or changed one by one.

## 5. Live groups

All live queries of an app on one database form a group and always show the same version ([4.3](frt_ui.md#43-rules)).

### 5.1 What waits

For each live query, the store keeps a table of what has changed since the last `Take`:

```text
key  ->  (row at the last Take, or nothing;  row now, or nothing)
```

A new change replaces only the second part. If both parts are equal, the entry disappears. Ticking a box and unticking it again therefore leaves nothing to deliver.

If more than 4 MiB wait, or more rows than a new snapshot would have, the table is dropped and the query is marked for `Reset`. **A hidden app therefore costs a fixed amount of memory,** however long it is hidden.

### 5.2 `Take`

1. Determine the version: the lowest `view_applied_commit_ts` of all views in the group.
2. Write the waiting changes up to this version into a [region](frt_ipc.md#6-regions-from-the-store-to-the-app), or a snapshot where one is due.
3. Send the `Bundle`. `Changed` is allowed again.

A new live query starts with a snapshot and its changes from exactly the same commit (`open_view_cdc_reader_with_snapshot`). It joins the group with the next `Take`.

`Changed` is sent only if something is really waiting. A commit that does not concern an app does not wake it.

## 6. Writing

### 6.1 One transaction

```text
begin
  1  role of the person in each space                      store
  2  read the current rows by key, compare with `expect`   as the app
  3  compute the new rows from `set` and `add`
  4  apply_zset(-current, +new)                            as the app
  5  add to the outbox: change, old rows, new rows         store
commit                                                     one disk sync
```

| Measured, 20,000 tasks, one view | Median | p99 |
| --- | --- | --- |
| All five steps, with disk sync, until the view change is read | 1.3 ms | 2.5 ms |
| Only an update, the same way | 1.1 ms | 2.0 ms |
| All five steps, without disk sync | 0.06 ms | 0.18 ms |

The safety steps cost about 0.04 ms. The rest is the disk.

**One writer thread** handles changes of apps, changes from other devices and housekeeping, one after the other. This avoids conflicts between them and makes the order clear. About 750 changes per second are possible with one disk sync each, far more than people cause. Programs that import data put many rows into one batch.

### 6.2 SQL statements

A step can also be an `INSERT`, `UPDATE` or `DELETE`. The store runs it as the app, in the same transaction, so later steps see the result of earlier ones:

1. Read the rows that the statement will change, with its own `WHERE`.
2. Run it with `RETURNING`, which gives the new rows.
3. Note the difference as changes by key: `set` for changed columns, `add` for `SET votes = votes + 1`.
4. Columns of the row that `WHERE` or `SET` used become `expect`, with their old values. So `WHERE owner IS NULL` must still hold when the home puts the change in order.

**What cannot be carried over:** conditions on other rows, such as a `count(*)` or a subquery. They are true on this device at the time of the commit, but no other device checks them. Rules of that kind need a unique index or a [server with the whole database](frt_server.md).

`Preview` runs the staged steps in the same way, returns the changed rows and rolls back.

The limits for time, memory and rows apply to the whole batch. This part is not tested yet.

### 6.3 Answers

| Answer | When | The app should |
| --- | --- | --- |
| `Committed(version)` | Saved on this device | Do nothing. The change arrives with the next bundle |
| `Conflict(rows)` | A row is not as `expect` says, or a unique value is taken | Show both values, or run the command again |
| `Rejected(reason)` | Missing right or role, wrong type, limit reached | Tell the user. Repeating does not help |
| `Offline` | The space is on a [server](frt_server.md#6-writing) that cannot be reached | Keep the draft |

**Repeating is safe.** The app numbers its batches. If it sends one again because the answer got lost, the store returns the first answer.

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

- **A migration must give the same result everywhere.** Only rows of this space may be read, and time, random values and the row number are not allowed. The build tool checks this.
- **Two versions of an app can be installed at the same time** until the last space has switched. The newer one lists the projects that are still on the old version. Queries across projects contain only those on the same version.
- **Large tables are moved in portions.** Until the last one, the space can only be read.
- **When no space uses the old tables any more,** they are deleted, and with them everything the new version left out, such as personal data. Backups and devices that have not updated still have it.

### 7.3 Other apps on the same tables

An app that uses the tables of another app names the schema version in its manifest. Before a switch, the runtime checks the queries of all installed apps against the new version and shows which ones will stop working for this space until they are updated.

**Published views** avoid that. Other apps use the view, and its creator writes a new version of it on top of the new tables.

### 7.4 Indexes

Indexes follow the rules of the [runtime design](frt_design_v1.md#42-apps-people-and-their-rights). The store keeps a list of which app needs which ordinary index, and removes an index with the last one.

**Text columns in shared tables have a maximum length.** fdb limits the length of an index key, depending on the page size of the database. Since devices have different additional indexes, a long text could otherwise be accepted on one device and refused on another. Columns without such a length cannot be in an index.

None of section 7 is tested yet.

## 8. Limits per app

| Resource | Starting value | How |
| --- | --- | --- |
| Time per query | 2 s | The store cancels it. In my test, a heavy query ended 0.2 ms (at most 1.4 ms) after the request |
| Memory per query | 64 MiB | `statement_memory_limit_bytes`. Large sorts then use the disk |
| Threads per query | 1 | `worker_threads` |
| Queries at the same time | 4 | Further ones wait |
| Live queries | 100 | Store |
| Rows per change batch | 10,000, more for importers | Store |
| Changes per second | 50 on average, short bursts allowed | Store |
| Indexes | 3 | Grant |
| Disk space for rows | 1 GiB | Store counts the bytes that an app adds. fdb has no limit of its own |
| Disk space for large objects | 10 GiB, more after asking the user | Store. It always leaves 10% of the disk free |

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
| **Rights** | The app names a row, not a hash. fdb checks whether it may read that row. So nobody can test whether a certain content exists |
| **Share** | Other devices get the rows at once, and the parts [when they need them](frt_sync.md#10-large-objects) |
| **Delete** | A view counts the references. Without any, a part is deleted after a waiting time of one day. This also cleans up after an interrupted import |

Values below 256 KiB can stay in the table as `VARBYTES`.

None of this is tested yet, in particular the speed of importing and reading.

## 10. Derived databases

They follow the [runtime design](frt_design_v1.md#44-derived-databases). The store of the copy uses fdb's `Subscription`. The store of the original provides the other end:

- A `ReplicationSource` turns fdb's calls into messages on a channel and carries the frames in shared memory.
- `restrict_scope` adds the rights of the app to the subscription, and `check` ends it when they change.
- When a derived database is deleted, **its slot in the original must be removed too**. My test showed that `drop_subscription` leaves it behind if the source is no longer attached, and reports that. A forgotten slot keeps old changes on the disk.

## 11. Lifetime

**Start.** Open fdb, recover if needed, create views when apps ask for them. About 27 ms for a small database.

**End.** After some minutes without an app or messages. A last checkpoint makes the next start faster.

**Crash.** Everything committed is there again. Live queries start with `Reset` and a snapshot. The app keeps running and shows the last picture meanwhile. Waiting calls end with `Closed`, and changes can be repeated safely.

**Housekeeping** runs when the user is idle, in short steps between writes: `VACUUM`, checkpoints, deleting old log entries and objects, creating indexes that can wait.

**Backup.** fdb has no backup while a database is in use. For private data on one device, the store can keep a copy on another disk as a subscription. Shared spaces already have a copy on each member's device.

## 12. Order of work

| Step | Content | Done when |
| --- | --- | --- |
| **S1** | Sessions, one-off queries, writing, limits | A change comes back in under 8 ms p99, also in a table with ten million rows. Copying, indexing and moving such a table are measured. An app cannot exceed a limit |
| **S2** | Registered queries with parameters, live groups, regions | For random queries and changes, the applied bundles always equal a new query at the same version. An idle store does not wake up |
| **S3** | Outbox, applying foreign changes, switching schemas | Part of the [sync](frt_sync.md#13-order-of-work) steps |
| **S4** | Published views, own queries, derived databases | Step 4 of the [runtime design](frt_design_v1.md#13-order-of-work) |
| **S5** | Large objects | A model of 20 GB opens on a computer with 16 GB of memory, only the parts in use are read, and an app cannot read one without the right to its row |

## 13. Decided

- Models have many GB and can contain anything, including raw data.
- All members of a space use the same schema version. New versions may remove columns.
- The first member with the right to change something switches the space by using the new version.

## Appendix A: measurements and tests

Made on 2026-12-23 on an i7-1165G7 with a local ext4 disk, kernel 7.0. Clean copy of fdb `0f5f564`, release build with LTO off, fdb inside the test process, hint sweeper off.

**Writing.** 20,000 tasks with seven columns and a primary key of two, one filter view, 1,500 changes per case, single run. The change is `apply_zset` with the old and new row. fdb checked no rights, because these do not exist yet:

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

**Not tested:** splitting queries, live groups, large objects, switching schemas, and what checking rights costs.
