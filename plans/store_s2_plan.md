# Implementation plan: the store, live queries

- **Specification:** [store](../specs/frt_store.md), sections 4, 5, 8 and 11, [IPC](../specs/frt_ipc.md), sections 5 and 6, and [UI](../specs/frt_ui.md#43-rules), section 4.3. This is step S2 of the [order of work](../specs/frt_store.md#12-order-of-work)
- **Database:** always the latest `main` of fdb. The checks in section 2 were made at `c29dba3`
- **Results:** are in [store_s2_results.md](store_s2_results.md). Phases A to E are built, and F has measured them. Many apps that show the same data made each commit slower, so hidden ones now [lose their views](store_s2_results.md#decided-apps-that-take-nothing-lose-their-views) after a while. [One random run hung](store_s2_results.md#solved-a-run-that-hung), because closing the store could miss to wake a thread. This is [fixed](#51-fix-before-b--the-hang-on-close)
- **Decided:** D1 to D7 as proposed, on 2026-12-26 ([section 4](#4-decisions-and-one-change-in-fdb))
- **Database prerequisites available.** The [fdb update](improvements_for_fdb1_plan.md) includes [FI-19](../../fdb/specs/frt_improvements_4.md#fi-19-a-view-without-contents) for phase C and FI-21 for running app views

## 1. Goal

An app opens a **group** of live queries. It gets their rows once, and afterwards only what has changed. All queries of a group always show the same version. The rows arrive in shared memory, over a channel of `frt-ipc`.

**Done when**

- for random queries and changes, the rows that an app has after each bundle equal a new query at the version of this bundle,
- a list of 200 rows opens as fast in a table with ten million rows as in one with 100,000,
- a hidden app costs a fixed amount of memory, and an idle store does not wake up,
- a hostile app can neither exceed a limit, nor learn anything about hidden rows, nor stop the live queries of others.

| Part of this step | Not part of it | Comes in |
| --- | --- | --- |
| Live queries, groups, `Take`, snapshots, `Reset` | `LiveTable`, `live_query!`, views inside the app | [App library A1](app_a1_plan.md) |
| Lists out of large tables, by value or by range | Published views, own queries, derived databases | S4 |
| What an app sees when a view is given up | Changes from other devices, switching schemas | S3 |
| Regions and the real `Database` and `LiveGroup` interfaces | Starting processes, sandbox, handing over channels | [Broker B1](sandbox_broker_b1_plan.md) |
| One-off queries of S1 through regions | Large objects, staging areas | S5, A3 |

| Phase | Content | Depends on |
| --- | --- | --- |
| **A** | Groups, snapshots, bundles, `Take`, with a view for each live query | [S1 regression tests and twin runs](store_s1_results.md#final-checks), done |
| **B** | Changes of rights, limits, views that are given up | A |
| **C** | Lists without a view | A, and the change in fdb |
| **D** | Regions and channels | A. For the last point, B1 |
| **E** | Random runs, twins, hostile app, planted mistakes | B to D |
| **F** | Measurements and decision | E |

B, C and D do not depend on each other. **Until C is done, everything works,** but opening a list takes longer the larger its table is.

## 2. What was checked beforehand

**Historical measurements.** These predate fdb's logical delta buffering and lazy view budgets. See [FDB2 C](improvements_for_fdb2_results.md#c--first-views-and-memory) for the current checks.

I tested fdb with a separate program that used it like the store would: views in memory, created as a user, with a pool of 64 MiB. The table had 100,000 rows unless noted. **Other programs used the computer heavily** (load of 15 to 32 on 16 processors), so the times are too high rather than too low. The files were in memory, without a disk sync.

**One view for many parameters does not work for large tables.** This is the design in [section 4.2](../specs/frt_store.md#42-one-view-for-many-parameters) of the spec:

| Fact | Consequence |
| --- | --- |
| **A view over all open tasks takes 18 MiB for 100,000 rows, and 38 MiB while it is created.** With a million rows, it fails: `ViewMemoryExceeded` after 7 s | The pool of 64 MiB is full below 200,000 rows. The spec wants ten million |
| Reading one list of 200 rows out of this view takes 33 to 38 ms, because all of its rows are read. Out of the table, with an index, it takes 1 ms | Snapshots should come from the table |
| **A view for one list, with its values in the text, takes 0.16 MiB.** Opening its reader with the snapshot takes 0.04 ms | Such views fit, however large the table is |
| **But creating it takes 18 ms with 100,000 rows and 0.5 to 0.6 s with a million,** although an index leads to its 200 rows. So fdb seems to read the whole table | Fine for small tables, far too slow for scrolling in large ones. [Phase C](#7-c--lists-without-a-view) solves this |
| A commit of one row takes 0.06 ms without a view, 0.14 ms with one, 0.27 ms with ten and 1.7 ms with 100. With 300 views it took 26 ms, on a very busy computer | Up to about 100 views in the whole store are fine. More need phase C |
| Totals with fixed values cost more: 1 ms for a commit with 20 of them, 3 ms with 100 | The same limit |
| **Running a filter only over the changed rows needs no view.** With `fdb-query`: 0.08 ms for one changed row, 0.4 ms for 100, 7 ms for 2,000 | The size of the table does not matter. This is the idea of phase C |

**Other facts**

| Fact | Consequence |
| --- | --- |
| **Creating the first view on a table lets a commit fail** with `CdcConsumerRaced`, if its transaction has already written. In 100 attempts during constant writing, 61 commits failed. With another view on the table, none of 42,504 did. fdb's code says the same: only a table without any view or reader is affected | With buffering off this remains the control for [D5](#4-decisions-and-one-change-in-fdb) |
| **The time limit of a view does not count while it is created.** One join took 71 s. Cancelling works: it ended 3 to 8 ms later, also for a view over the whole table | Creating a view counts as a query, with the 2 s of S1 |
| A view that exceeds a limit of 10 ms in a commit is given up, and the commit succeeds. Together with writing 2,000 rows, this commit took 44 ms, and 83 ms with a limit of 50 ms | As documented |
| `set_view_step_limit` replaces the limit for one transaction, but **then the limit for all views of a user together does not count** | The store never uses it. 100 views with 50 ms each could take 5 s. Its successor `set_view_step_limits` sets both, so FDB2 F uses it |
| A view that divides by zero for a new row is given up. Its readers get `ViewEvicted` with the reason, other views go on. It can only be created again once the row is gone | The reason decides what the app gets ([D6](#4-decisions-and-one-change-in-fdb)) |
| **A reader that is not read fails with `CdcSlotExpired`,** here after less than 5,000 commits. Its view stays | The store reads all readers after every commit, and collects the changes itself |
| Asking 100 readers without news takes 0.01 ms, and 0.07 ms if one has some | One thread is enough for all of them. No thread for each reader |
| A commit that does not concern a view gives its reader nothing. `position` stays at the last change | The version of a bundle comes from the store, not from the readers |
| **A change of rights only ends the readers of an app if it then reads something else.** Giving it the same right again, or taking `UPDATE` away, ends nothing. The same goes for prepared statements of others when a view is created | Less to repeat than the spec says |
| Removing a user removes its views. An index can be dropped while views and readers are open | Housekeeping of S1 stays as it is |
| SQL view DDL refuses a parameter (`$1`) | The store now uses the parameterized session API from [FDB2 D](improvements_for_fdb2_results.md#d--live-parameters) |
| With 100 views and readers, fdb used no processor time in 40 s and did not wake up | As required |

**Not checked:** ten million rows, joins of large tables, how much `Take` costs, and everything with regions beyond the [results of the IPC](ipc_results.md). There is also no trial of the [change in fdb](../../fdb/specs/frt_improvements_4.md#fi-19-a-view-without-contents). But its code already calculates the changes of such queries without the contents of the view.

## 3. Structure

```text
frt/crates/
  frt-store/
    interfaces/store.frt   Database, LiveGroup and Viewer, the real ones (phase D)
    src/live.rs            groups: Add, Change, Remove, Take
    src/follow.rs          the thread that reads changes after each commit
    src/source.rs          where changes come from: a view, or a table (phase C)
    src/shape.rs           Check live queries at installation, extract list conditions in C
    src/waiting.rs         changes of one live query since the last bundle
    src/bundle.rs          bundles, snapshots, and from phase D regions
    src/serve.rs           channels of frt-ipc (phase D)
  frt-sim/
    src/live.rs            random runs, `--test live`
    examples/live_times.rs measurements of phase F
```

Everything that runs without a user stays in `own.rs`. Live queries run with the user of the app.

**The path of a change:**

```text
writer      commit at version V, then wake the thread below. It does not wait for it
follow      read every reader up to V                                 as the app
            for each live query: keep its rows, add them to what waits
            something waits, and the app does not know yet: Changed()
app         Take(released)
follow      all snapshots there? then one bundle with everything up to V
```

- **Only the writer thread of S1 commits rows.** So the store itself knows when to look, and needs nothing from fdb to wake up. A change of rights and a new view also wake the thread.
- **The version of a bundle** is the last commit up to which all readers have been read. If one has already delivered more, this part waits for the next bundle.
- **A new query needs no pause.** The store begins to collect its changes, then reads its snapshot at version S on a thread for queries, and drops all collected changes up to S. The query joins the group with the first bundle at S or later.
- **A bundle is never mixed.** If queries need a new snapshot (`Reset`), the answer to `Take` waits for all of them, at most the time limit of a query. Meanwhile, the app shows the last version. Only queries that are new do not hold up the others.

## 4. Decisions and one change in fdb

**All accepted on 2026-12-26.**

| # | Decision | Why | Otherwise |
| --- | --- | --- | --- |
| **D1** | **Lists do not use a view.** The store reads the snapshot from the table, and fdb computes the changes from the changed rows alone. Views are for totals, joins, `DISTINCT` and `LIMIT` | Works with ten million rows, needs no memory in the store, and opens in about 1 ms | One view for all lists: fails below 200,000 rows. One view for each list: 0.5 s to open with a million rows |
| **D2** | **Bind typed values in the app session.** A group shares one source per registered query number and bit-exact parameter vector. For lists, first extract the conditions the store checks itself | Parameters work everywhere, also in a join. The code that splits a query only handles one table | Split queries with joins and groups too, as in the spec. Then they have the memory problem of one large view |
| **D3** | **Apps do not share views.** Only equal queries of the same app do | Memory and time are counted for whoever causes them. No app can end the live queries of another, or notice that it exists. Much simpler | As in the spec: saves memory if two apps have the same query, the same values and the same rights, which will be rare |
| **D4** | **Changes are merged by the whole row,** not by the key. The store does not check whether a live query has a key | Always correct, also for rows that occur twice. A wrong key only harms the app that declares it | Find a key for every query, and refuse some joins that would work |
| **D5** | **Enable `always_buffer_logical_deltas` when opening the store.** Keep the bounded writer retry and count races before retrying | The first reader gets changes even from a transaction that wrote before it opened | The former empty host views kept every table watched and added about 0.02 ms per commit in the historical measurements |
| **D6** | **If a view is given up, the store creates it again once by itself.** If that happens again within a minute, the query ends and the app is told why. For 10 s after that, the app cannot create views | One large change should not empty the screen. A query that is always too slow must not come back all the time | Tell the app each time, as in the spec |
| **D7** | **The views of an app get 50 ms per commit,** together | Commits of 2,000 rows need some time: a single filter needs 7 ms for them. An app can thus slow each commit by 50 ms, but not stop it. **Since FDB2 F,** a commit with at least 2,000 changed rows of other devices allows 100 ms per view and 250 ms per app ([measured](improvements_for_fdb2_results.md#f--time-for-views-during-bulk-sync)) | 10 ms protects better, but ordinary lists would be given up at every import |

**Needed in fdb: follow a query without storing its result ([FI-19](../../fdb/specs/frt_improvements_4.md#fi-19-a-view-without-contents)).** The specification there counts, this is a summary. Only for queries over one table with columns, expressions and `WHERE`. Such a query can compute its changes from the changed rows alone.

- **What it does:** `CREATE MATERIALIZED VIEW ... IN MEMORY (contents = none)`. It is created at once, without reading the table, and takes no memory for rows. Only its reader can be opened. Reading it with SQL is an error.
- **What stays the same:** the rights of the user, `RightsChanged`, `ViewEvicted`, the time limit and the limit for waiting changes.
- **Done when** creating it takes less than 1 ms with ten million rows if no commit is running, its memory does not depend on the table, a commit is not slower than with a filter view of today, and its changes equal those of an ordinary view in random runs with rights.

**Without this change, the store could do it itself** with `fdb-query`, which I measured above. But then the store would have to apply the rights to each row. So far, [only fdb decides](../specs/frt_store.md#1-summary) what an app may read, and I would keep it that way.

**Useful, but not needed:** creating a view through an index. Totals and joins of one list would then also open quickly in large tables. Until then, one that takes more than 2 s ends with `Timeout`.

**What changes in the spec:** [4.1](../specs/frt_store.md#41-at-installation) (no key), [4.2](../specs/frt_store.md#42-one-view-for-many-parameters) (D1 to D3), [5.1](../specs/frt_store.md#51-what-waits) (D4), [8](../specs/frt_store.md#8-limits-per-app) (limits and D6), and the interface in the [runtime design](../specs/frt_design_v1.md#53-the-transport) and the [UI document](../specs/frt_ui.md#4-how-changes-are-staged). Each phase corrects its part.

## 5. A — Groups and bundles

1. Give each app the right `CREATE VIEW` with its grant, and keep the kind `Schema` forbidden for all of its own SQL. Only the session that creates a view allows it. The store chooses the names, `frt_live_1`, and never uses one twice.
2. Enable buffering as in D5. Opening a store creates no views. The writer still retries `CdcConsumerRaced` at most three times. Any race, even one resolved by retrying, fails the live simulation.
3. Register live queries with the package, as a list of their own. Checked at installation: rights, types of parameters, and whether fdb can keep the query up to date. `ORDER BY` without `LIMIT`, time and random values are refused.
4. Check the SQL in `shape.rs` at installation. Annotate placeholders with the declared types so even a projected `NULL` keeps its type. At open, pass the values separately to `create_in_memory_view_params` in the app session.
5. Write `live.rs`:

   ```rust
   let group = app.open_group(on_changed)?;            // one per app, `Busy` for a second one
   let id = group.add(number, &params)?;               // returns at once
   group.change(id, &params)?;                         // other values, for example while scrolling
   group.remove(id);
   let bundle = group.take()?;                         // waits only for snapshots of a `Reset`
   ```

   After `change`, the old rows count until the bundle with the new snapshot. `Pause` from the spec is left out: it would be the same as `remove` and `add`.
6. A bundle has a version and parts in a fixed order:

   | Part | Meaning |
   | --- | --- |
   | `Snapshot(rows)` | Replaces everything that the app has of this query |
   | `Delta(rows)` | Rows with `-1` or `+1`, or more for equal rows. A large snapshot continues like this |
   | `Ended(answer)` | The query is over. Its last rows stay valid for the version of the last bundle |

   An app without a `Snapshot` for a new query has nothing to show yet. A `Reset` is simply another `Snapshot`, so the app needs no case for it.
7. Write `waiting.rs`: a map from row to weight. What adds up to zero disappears. Compare values bit by bit, so that `-0.0` and `NaN` neither get lost nor stay for ever.
8. Write `follow.rs`: one thread for all groups. It reads the apps in turns, one with much to read after the others. It never holds a lock that the writer needs.
9. A view goes with its last live query. Creating one runs on the threads for queries, with their time limit and as one of the four queries of the app.

**Exit check.** For 10,000 random runs with lists, totals, joins, `DISTINCT` and `LIMIT`: after each bundle, the rows of the app equal a new query as the app at this version. This includes queries that come, change and go during writes, rows that occur twice, and values such as `NULL`, `-0.0` and `NaN`. For 100,000 random values, a parameterized view and `execute_params` return the same typed rows with the same multiplicities. Constant writing never fails because a live query opens. A change that is undone before `take` delivers nothing. `on_changed` comes once until the next `take`, and not for commits that do not concern the app.

### 5.1 Fix before B — the hang on close

**Done** on 2026-12-27, see the [results](store_s2_results.md#solved-a-run-that-hung). The text below describes the code before the fix.

**Cause.** In `frt-store/src/follow.rs`, `Follower::work` checks `self.closing.load(Ordering::Acquire)` **before** `self.wake.take()`, while `Wake::set` is still `true` after `Wake::sleep` returns:

1. `Follower::work` exits `self.wake.sleep()` (`wake.set == true`), checks `self.closing` (`false`), and is preempted before `self.wake.take()`.
2. `Store::drop` calls `Follower::close()`, which sets `self.closing = true`, calls `self.wake.wake()`, and blocks in `thread.join()`. Because `wake.set` is already `true`, `Wake::wake`'s `swap(true)` returns `true` and does **not** call `unpark()`.
3. `Follower::work` resumes, calls `self.wake.take()` — clearing `wake.set` to `false` — finishes `group.step` with `unfinished = false`, loops back to `self.wake.sleep()`, sees `wake.set == false`, and parks for ever.

There is also a weaker startup race in `frt-store/src/inbox.rs`: `Wake::belongs_to_this_thread` sets `OnceLock<Thread>` inside the spawned thread, with no fence against the first `sleep()` load, so an early `wake()` can observe `self.thread.get() == None` and skip `unpark()` while the follower enters `park()`.

**Fix** (keeps `Follower::committed` lock-free):

1. Replace the separate `Wake::set` (`AtomicBool`) and `Follower::closing` (`AtomicBool`) with one 2-bit `AtomicU8` in `Wake` (`const WOKEN: u8 = 1; const CLOSED: u8 = 2;`):
   - `wake()`: `if self.state.fetch_or(WOKEN, Ordering::AcqRel) == 0 { thread.unpark(); }`
   - `close()`: `if self.state.fetch_or(CLOSED, Ordering::AcqRel) == 0 { thread.unpark(); }`
   - `sleep()`: `while self.state.load(Ordering::Acquire) == 0 { std::thread::park(); }`
   - `take() -> (bool, bool)`: `let prev = self.state.fetch_and(!WOKEN, Ordering::AcqRel); (prev & WOKEN != 0, prev & CLOSED != 0)`. Because `take()` never clears `CLOSED`, `sleep()` can never park once `close()` has been called.
2. Set `Wake`'s `Thread` handle in `Follower::start` from `JoinHandle::thread().clone()` **before** `Follower::start` returns `Ok(follower)` (removing `belongs_to_this_thread`), so `thread` is always initialized before any caller can call `wake()` or `close()`.
3. In `Follower::work`, break immediately when `take()` reports `closed == true` (both after `sleep()` and before running `group.step`). Also avoid spinning forever if `group.step` panics repeatedly (answer any pending `group.take` with `Err(Answer::Internal)` and mark `group.closed = true` on panic). **As built,** the inbox is closed instead, so that the next step still drops the views of the group. A second panic gives the group up.

**Verification.**

- Add a unit test in `frt-store` that opens a `Follower` and races repeated `wake()` calls against `Follower::close()` across 10,000 iterations (and a second test that spawns and immediately closes it) with a short timeout; confirm it fails quickly on the unfixed code and passes with the fix. A yield between `closing.load()` and `wake.take()` turned out not to be needed.
- Re-run the 10,000 random `--test live` runs across 12 concurrent processes (including seed 10129) to finish the Phase A exit check.

## 6. B — Rights, limits and views that are given up

1. **Rights.** After a change of the grant, end what fdb has ended and create it again with the new rights. A query that is still allowed gets a new `Snapshot`, otherwise `Ended(Revoked)`. **Once `change_grant` or `remove` has returned, no bundle contains anything that the app may not read anymore,** also not from changes that were already waiting.
2. **Limits** for each app:

   | Resource | Starting value | Above it |
   | --- | --- | --- |
   | Live queries | 100 | `Busy` |
   | Waiting changes of one query | 4 MiB, or the size of its last snapshot if that is smaller, but at least 64 KiB | Drop them. The next `take` gets a new `Snapshot` |
   | Waiting changes of all queries | 16 MiB | The same for the largest query |
   | Rows of one snapshot | 16 MiB | `Ended(TooLarge)` |
   | Views | 64 MiB together | `Ended(TooLarge)` |
   | Time of all views in a commit | 50 ms (D7) | See the next point |

   While a query needs a new snapshot, the store does not collect its changes. **So a hidden app costs nothing but its views.**
3. **If a view is given up,** follow D6. The answer comes from the reason, and the original goes to the log:

   | Reason in fdb | Answer |
   | --- | --- |
   | `OutOfMemory` | `TooLarge` |
   | `TooSlow`, `UserTooSlow`, or creating takes more than 2 s | `Timeout` |
   | `Failed`, for example a division by zero | `Invalid` |
   | `Panicked` | `Internal`. Keep the panic text in the host log |

   `UserTooSlow` can also end views of the same app that were not slow. They are created again in the same way.
4. **Memory of fdb.** Start with 256 MiB shared across all views and 64 MiB per user. Query memory is separate. fdb charges actual allocations. The [32-user check](improvements_for_fdb2_results.md#c--first-views-and-memory) used 4,243,712 bytes under a 64 MiB shared ceiling. **[Measured in FDB2 J](improvements_for_fdb2_results.md#memory-of-live-queries):** 20 usual queries need 3.1 MB per app, and 32 such apps 98 MB, so both limits stay. A join that reads a whole table keeps it, and then the limit per user stops the app. Global query or view pressure gives `Busy`. An individual statement, view or user's pool exceeding its own limit gives `TooLarge`.
5. If a reader fails with `CdcSlotExpired`, the thread was too slow. The query gets a new snapshot, and the log a line.

**Exit check.** Every limit and every reason has a test that reaches it. Changing the rights 1,000 times during writes and `take` never delivers a hidden row or column, also not in the buffers. Changing the rights of one app never gives another one a `Snapshot`. An app that never calls `take` uses less than its limits after 100,000 commits, and is up to date again with one bundle. A view that is always too slow comes back at most as often as D6 says.

## 7. C — Lists without a view

Needs [FI-19](../../fdb/specs/frt_improvements_4.md#fi-19-a-view-without-contents).

1. **When:** the query reads one table and has only columns, expressions and `WHERE`. The app notices no difference.
2. **Take out conditions.** These are parts of `WHERE` that are connected by `AND` and have the form `column = $1`, `column IN ($1, $2)`, `BETWEEN`, `<`, `<=`, `>` or `>=`. The column must be readable and not a floating-point number. Its values are then compared in the store, with a comparison that is tested against the one of fdb. `NULL` never matches.

   ```sql
   -- the app registers
   SELECT id, title FROM tasks WHERE space = $1 AND list = $2 AND NOT done
   -- the store follows, once for all open lists of this app
   SELECT space, list, id, title FROM tasks WHERE NOT done
   -- the store reads each snapshot
   SELECT id, title FROM tasks WHERE space = 7 AND list = 3 AND NOT done
   ```

3. Extract list filters before annotating placeholders. Keep their values on each list. Bind the remaining parameters to the `contents = none` source in positional order. Within a group, lists with the same registered query number and bit-exact remaining values share that source. Bind all parameters for each snapshot.
4. If a changed row moves from one list to another, it becomes `-1` in one and `+1` in the other.
5. **Compare each changed row with each open list of this source.** At most 100 are possible, so an index over them would not be worth it.
6. A snapshot is an ordinary query of S1, so it uses the indexes that the app asked for. The developer gets a warning at installation if a list has none for its conditions.

**Exit check.** The random runs of phase A run with both kinds of sources and give the same bundles. With one and ten million rows, opening a list of 200 rows and moving its range take the same time as with 100,000, within the noise. A source needs no memory for rows. 100 open lists of one query slow down a commit as much as one.

## 8. D — Regions and channels

1. Write `interfaces/store.frt` with `Database` and `LiveGroup`, from the [test interfaces](../crates/frt-ipc-gen/fixtures/live_group.frt) and phase A. Values have all types of `frt-sync`.

   ```text
   interface LiveGroup @1 {
       Add(query: u32, params: [Value]) -> Added(LiveId) | Refused(Answer)
       Change(live: LiveId, params: [Value]) -> Ok | Refused(Answer)
       Remove(live: LiveId)
       Take(released: [BatchId]) -> Bundle
       event Region(id: u32, handle: handle<region>, size: u64)
       event RegionGone(id: u32)
       event Changed() @coalesce
   }
   record Bundle { version: u64, parts: [Part], more: bool }
   ```

2. **`more`:** a message has at most 64 KiB, and the description of 100 changed queries with ten columns needs about as much. If it does not fit, the app calls `Take` again and applies all parts together after the last one.
3. Each group has a `RegionPool`. Snapshots go straight into a region while they are computed, and changes when a bundle is made. fdb has already [copied the rows](../specs/frt_ipc.md#61-layout) without hidden values.
4. **If the 64 MiB are full,** the largest query gets a new snapshot, and the regions of its old one count as free only once the app has released them. If there is still no room, it ends with `TooLarge`. The store never waits for the app.
5. After a change of rights that affects reading, call `retire_generation`. The new rows go to new regions.
6. **The channel thread never waits.** `Take` is answered by the thread that has the last missing snapshot, or at once. An app can have one open `Take`. A second one gets `Busy`.
7. Send the results of one-off queries through regions too, as a stream with credit.
8. **Together with B1:** [its small `Database` interface](sandbox_broker_b1_plan.md#10-f--broker-b1-and-planted-mistakes) is replaced by this one, once that branch is merged. The sandbox of the store must then allow `memfd_create` and `F_ADD_SEALS`, and `frt-escape` must pass again.

**Exit check.** The random runs of phase A pass between two processes. Another process cannot write to a region. Closing the channel at any point leaves no view, reader, region or handle behind, after 10,000 times. An app that releases nothing, too much, or the same batch twice only harms itself. An idle app and store do not wake up in 60 s with 100 live queries.

## 9. E — Prove that it holds

1. **Random runs** (`--test live`) with three apps in the simulation of S1: live queries, batches, changes of rights and roles, housekeeping, indexes, crashes. A simple version computes each query anew after each step.
2. **Twin test.** Extend the one from S1: two stores that differ only in hidden rows, hidden columns and other apps must send the same bundles. The number of a version may differ, as in S1. **New:** whether `Changed` comes must not depend on a change that the app cannot see.
3. **Hostile app.** Add to the test of S1: 100 expensive joins, views that are given up again and again, lists that change constantly, never calling `take`, never releasing a region. Another app has ten live queries and writes ten times per second. It must not get an error or an unwanted `Snapshot`, and no write may take longer than the 0.8 s of the test in S1.
4. **Planted mistakes.** Each must be found by the runs or a test:

   | # | Mistake |
   | --- | --- |
   | 1 | Deliver one query up to a later version than the others |
   | 2 | Begin to collect changes only after the snapshot |
   | 3 | Do not drop the changes that the snapshot already contains |
   | 4 | Merge by key and lose a row that occurs twice |
   | 5 | Treat `-0.0` and `0.0` as equal in one place only |
   | 6 | Send `Changed` before the changes can be taken |
   | 7 | Do not send `Changed` again after a `take` that was overtaken by a commit |
   | 8 | Keep waiting changes after a change of rights |
   | 9 | Use a region again that belongs to old rights |
   | 10 | Use a region again that the app has not released |
   | 11 | Swap two parameter positions when opening a view |
   | 12 | Let `NULL = NULL` match when comparing taken-out conditions |
   | 13 | Forget the `-1` when a row leaves a list |
   | 14 | Disable logical delta buffering in D5 and leave the retry enabled. The race counter must detect a retried commit |
   | 15 | Leave a view behind after the last live query |
   | 16 | Create a view again without the pause of D6 |
   | 17 | Apply parts of a bundle with `more` one by one |

**Exit check.** 10,000 random runs and 100,000 twin runs without a failure, all mistakes found, and nothing in an unaltered copy.

## 10. F — Measure and decide

On an idle computer with the disk sync on, in two processes:

1. **A change comes back:** from `Submit` until the app has the bundle. With 100,000 and ten million rows, one and 100 open lists, 20 totals, and with other apps that have 100 live queries together.
2. **Opening and scrolling:** a list of 200 rows, a total and a join, with 100,000, one and ten million rows.
3. **What live queries cost the writer:** a commit with 0, 10, 100 and 300 of them, for one row and for 2,000.
4. **Memory** of the store with 1 and 16 apps with 20 live queries each, visible and hidden. Choose the memory for views from this.
5. **A burst** of 500 commits: how many `Changed` and bundles, and how long until the app is up to date.
6. **The design has to change before S3** if
   - a change takes more than 8 ms p99 because of the store. On this VM's disk S1 already misses 8 ms, with and without expensive queries, which is [accepted](store_s1_results.md#accepted-after-verification). So compare with its 10.26 to 12.23 ms there,
   - 100 open lists slow down a commit by more than 1 ms,
   - opening a list takes longer than 20 ms p99, with any number of rows. **[FDB2 J](improvements_for_fdb2_results.md#opening-live-queries) measured 22 ms** with ten million rows, nearly all of it for disk syncs in fdb that a view in memory does not need. So fdb has to change, not this design,
   - or a limit does not hold.
7. Write the results, and correct the spec and the settings marked "measured in S2".

## 11. Checks for every phase

The same as in the [plan of S1](store_s1_plan.md#12-checks-for-every-phase), and also:

```sh
cargo run --locked --release -p frt-sim -- --test live --runs 500      # from A
```

- **The facts of section 2 become tests** in `frt-sim/tests/fdb_facts.rs`, in phase A. So a later version of fdb that changes them is noticed: the race, readers after a change of rights, and what happens when a view is given up.
- Measure only on a quiet computer. The numbers in section 2 have to be repeated there.

## 12. Main risks

| Risk | Where it shows | Response |
| --- | --- | --- |
| The change in fdb is harder than it looks | C | A and B work without it, for tables up to some 100,000 rows. Then decide again about doing it in the store |
| Many apps with many views make every commit slow, even if each keeps its limit | F, 16 apps | Lists cost little after C. Otherwise a limit for all views of the store together |
| The comparison in the store differs from the one in fdb | C, both kinds of sources | Take out fewer types. fdb compares the remaining bound parameters |
| One thread for all groups is too slow with large changes | E, hostile app | Take turns between apps. A slow app gets a snapshot instead of all changes |
| The answer to `Take` waits long after a `Reset`, because a query is slow | F | It ends after 2 s with `Timeout`, and the others go on |
| S2 and B1 change the same interface at the same time | D | B1 first. Until then, phase D tests with a small program of its own |
| A1 expects `Reset` and a key | A1, phase A | `Reset` is a `Snapshot` here, which A1 already treats alike. The key stays in `live_query!` |
