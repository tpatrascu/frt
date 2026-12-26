# Results: the app library, first step

- **Plan:** [app_a1_plan.md](app_a1_plan.md)
- **Checked with:** fdb `c29dba3` (A and B), `40fd52c` (C), `9f8750c` (D to G)

## A — `CountedBTree` and `LiveTable`

Done. `frt-app` applies the bundles of a live query, and finds rows by key and by position. It depends on `fdb-query`, `arrow-array` and `arrow-schema`, not on `fdb`.

| Point of the exit check | Shown by |
| --- | --- |
| `CountedBTree` equals a sorted list, with a valid structure after every step | 100,000 random steps with blocks of 4, 6 and 64, and 60,000 more in a tree with three levels |
| `LiveTable` equals a simple map | 10,000 random runs with 118,313 changes and 34,153 snapshots, with every column type, `NULL`, `-0.0` and `NaN`. They compare rows, order, positions, reported columns, released batches and memory in use |
| Small batches are released at once, and mostly unused ones after a copy | The same runs, and tests at exactly a quarter |
| The second thread gives the same as the first | 47,548 bundles in these runs, 3,566 of them overtaken by a newer one |
| A key that occurs twice in a snapshot is reported, and the rows stay | A test |
| A row cannot be kept beyond the next bundle | A `compile_fail` test for exactly this error of the borrow checker |

**Planted mistakes.** I tried 21, each in a copy of the code. All were found, and nothing was found in an unaltered copy.

### Decided while building

| Question | Decision |
| --- | --- |
| When is a batch released? | When nothing reads it anymore, also not the second thread. Otherwise the store could write over rows that are being prepared |
| What if a bundle is wrong? | The table shows the same rows as before, but asks for a snapshot, because it has missed a change now |
| What if a change comes while another one is being prepared? | It is refused. A snapshot or a reset is accepted, and the prepared update is then outdated |
| Many small changes give many small chunks | With more than 32, they become one |
| Where do `NULL` and `NaN` go in the order? | `NULL` last, as in SQL. Numbers have the total order of IEEE 754, so `-0.0` comes before `0.0` |
| How does a range of a long list find rows behind a gap? | It grows twice as far each time it brings too few rows. It stops at the ends, or if the number of all rows says that nothing is missing |

### Open

- **Ending a query with a wrong key** is up to the code that feeds the table. That comes with the `Backend` in a later phase.

## B — `schema.sql` and the checks of SQL

Done. `frt-app-schema` reads `schema.sql`, translates parameters, finds the conditions of a live query, and checks the statements of `tx.sql(...)`. It depends on `fdb-query` and `sqlparser`, not on `fdb`.

**The same statements are refused as by the store.** A test gives 64 statements and three long ones to the compiler checks and to a real `frt-store`, and runs those that the store accepts. The only differences are three type errors, such as `WHERE title = 5`. The store accepts them at installation, and they fail whenever they run. The compiler refuses them.

**Planted mistakes.** I tried 23, each in a copy of the code. All were found, and nothing was found in an unaltered copy. Two of them only the comparison with the store finds: refusing what a view cannot contain, and overlooking a part of a statement. After `split.rs` was changed for D2 of the plan for live queries, I tried 18 in the new version. One was only found after a test was corrected: `NOT BETWEEN` read as `BETWEEN`.

### Decided while building

| Question | Decision |
| --- | --- |
| How are SQL types and defaults read without the hidden functions of `fdb-query` (D2)? | `SELECT CAST(NULL AS type)` gives the type, and a `LocalView` over `SELECT CAST(default AS type)` the value. So both are always what fdb makes of them |
| What if `WITH (sync = ...)` is missing? | `ordered`, the [default of the runtime design](../specs/frt_design_v1.md#115-ordered-changes) |
| What else does `schema.sql` refuse? | What the store cannot keep or would ignore: arrays, `CHECK`, `REFERENCES`, names with `frt_` or `fdb_`. In shared tables also a `UNIQUE` that does not begin with `space`, and text without a maximum length in a key or `UNIQUE` |
| What does the `N` of `VARCHAR(N)` count? | Bytes, as in `frt-sync` |
| `tx.sql` in the [spec](../specs/frt_app.md#5-commands) uses `?`, the plan only names | Both work, but not in the same statement |
| May a statement contain what a view cannot, such as `random()`? | Yes, the store runs it only once. fdb checks names and types before it looks at that |
| Where can a live query have parameters? | Everywhere, also within a `JOIN`, after D2 of the [plan for live queries](store_s2_plan.md#4-decisions-and-one-change-in-fdb). This plan first refused that. Only a parameter alone in `ORDER BY` or `DISTINCT ON` is refused, because fdb takes a number there for the position of a column. In `GROUP BY` it does not |
| When does the store take a condition out? | Only for lists over one table, and only if column and parameter have the same type, which is not a floating-point one. The plan for live queries does not mention the same type. Without it, the store would have to convert values like fdb. Such a condition stays in the text and is just as correct |

### Open

- **The limit for indexes is not checked.** All columns of a shared table that can be in an index may take 4,064 bytes together. Only `frt-sync` knows that so far, when the store is opened.

## C — The macros

Done. `schema!`, `live_query!`, `query!`, `local_view!` and `queries!` check an app against its `schema.sql` while it is compiled, and write its types. `frt-app-macros` depends on `frt-app-schema` and `fdb-query`, not on `fdb`, and no new crate from outside was needed.

| Point of the exit check | Shown by |
| --- | --- |
| The example queries of the spec compile, and their rows work | Tests that fill a `LiveTable` with the result of a `LocalView`, for each kind of query, all column types and `NULL` |
| Mistakes do not compile, with a helpful message | 33 programs, each with one mistake, and one without. `cargo check` must report exactly one error for each mistake, at the right place and with the expected text. More cases are tested without the compiler |
| Keys with a fixed column, from a `UNIQUE` and of a join compile | The correct program |
| A key is accepted exactly if it is unique | 35 queries with a proven key never have two rows with the same key in 100 random databases each. Of 24 queries with a refused key, each has such rows in at least one |

**Planted mistakes.** I tried 38, each in a copy of the code. All are found, and nothing was found in an unaltered copy. Four of them only after tests were added: a condition in `ON` of an outer join taken for all rows, `JOIN ... USING` read as two columns, another type in `from OpenTasks(...)`, and adding to a column of the key.

### Decided while building

| Question | Decision |
| --- | --- |
| `tx.tasks().update(id, \|t\| t.done = true)` in the specs | Now `t.done(true)`. With a field, nobody could see that a column was set to the value that it already has, and `t.votes = t.votes + 1` would read a value without noting it. The specs are changed |
| How do the macros for queries know `ListId`, which `schema!` creates? | By its name: they read the same `schema.sql` and use the same rule. `lists` gives `ListId`, `categories` gives `CategoryId`. If something else has this name in the app, the compiler reports other types |
| Where is `schema.sql`? | Next to `Cargo.toml`. For another place, a macro for queries begins with `#![schema = "path"]` |
| `Stage` only comes in phase E, but its functions for tables belong to C | They need only the trait `Staging`, which `Stage` will implement. Until then, a test does |
| What if a query has the name of its table, such as `Tasks`? | A view then reads the query |
| Which columns are fixed? | More than the plan says, but only what is certain: also columns that `WHERE` or an inner join sets equal to a fixed one, and all columns of a table whose primary key is fixed or in the key. Otherwise `GROUP BY l.space, l.id, l.name` would need the name in its key, and renaming a list would replace its row. |
| Must a total over a `large` table have a `window:`? | No, also not a query with `LIMIT`. The plan demands it for every query, but then the total number for the scroll bar would not compile |
| How does the range of a `window:` get into the query? | The macro adds `column BETWEEN` two more parameters. In a list it becomes a part of `WHERE`, so the store can take it out. `order:` must begin with this column |
| What is the key of a total? | It can be empty: `key: ()` |
| A view outside of `queries!` does not know the keys of what it reads | The compiler compares them, like the columns. This works for a view over one query, without `GROUP BY` |

### Open

- **Not all wrong keys are found:** those of a query with a join, `UNION`, `WITH`, a subquery in `FROM` or `JOIN ... USING`, as planned. With `GROUP BY`, a join is checked too.
- **Arrays cannot be in a result yet**, for example from `array_agg`. The macro refuses them.
- **`query!` refuses what a view cannot contain**, such as `random()`, although the store could run it. Without a view, `fdb-query` does not tell the types of the columns.
- **The compiler can only point to a whole SQL text**, not to a word in it. The message shows the line and marks the place.
- **A view that names a table of `schema.sql`** was still accepted, although the app has no rows for it. Since phase D, it does not compile.

## D — Views in the app

Done. A `LocalViewSet` has the live queries of an app and the views over them, and moves all of them to the next version together. Staged changes lie on top of the saved rows, so a view shows a form before it is saved.

| Point of the exit check | Shown by |
| --- | --- |
| Views equal the same SQL in fdb | 2,000 random runs with 34,615 steps and 398,233 comparisons, in `frt-sim --test app-views`. 14 views with a filter, `ILIKE`, `GROUP BY`, `LIMIT`, `DISTINCT`, `UNION ALL`, `NOT EXISTS`, inner and outer joins, and views over views. fdb runs their SQL over tables with the rows that the app should have |
| Also with staged changes, commits, cancelling and new parameters | The same runs, with two areas on top of each other. They also compare the reported rows and columns with what is really different |
| Too much memory or a division by zero keeps the rows, and `rebuild` helps | Tests, and the same runs for the division |
| Cancelling a computation on the second thread | A test with a join of 36 million rows. It must end within a second |

**Planted mistakes.** I tried 27, each in a copy of the code. 26 are found, and nothing was found in an unaltered copy. The other one changes nothing that anybody could see: rows of a refused bundle may go on to the views, but those wait for a snapshot by then and do not read them. Four were only found after tests were added or corrected: two where the second thread keeps memory that the store has taken back, one where results count for the memory of a view, and the version of a query for which nothing has arrived.

**Checks.** The tests of `frt-sim`, `frt-store` and `frt-sync` ran in a release build, with checks for overflow. Without optimization, three simulations of `frt-sync` were not finished after 25 minutes, because they check many signatures.

### Decided while building

| Question | Decision |
| --- | --- |
| What about a view that names a table of `schema.sql`? | It does not compile. The error suggests a `live_query!`. The plan allowed it for views outside of `queries!`, but nobody could ever give it rows |
| Which live queries show staged changes? | Lists over one table, if the key of the table is in `key:` or in the parameters. For a total or a join, the app does not know enough. A view over a list can compute the same |
| What if a staged change means that `WHERE` no longer applies? | The row stays in its list until the commit, as the [UI document](../specs/frt_ui.md#46-edits-by-the-user) says. A new row is only in the list if `WHERE` applies to it |
| What about computed columns of a staged row, such as `upper(title)`? | They stay as saved. In a new row, they are right, because the app runs the query over it |
| What do views show whose live query waits for a snapshot? | Their last rows. They are computed again without being asked when the rows are there |
| What about views that read a failed view? | They wait and keep their rows. Building the failed one again helps all of them |
| When does a view end for good? | When two of its rows have the same key. The plan says so for building it, but it is the same mistake after a change |
| What if rows change while the second thread computes new parameters? | The view follows them with its old parameters. The changes are kept and applied to the new one before it is shown. If all rows were replaced, it has to be computed again |

### Open

- **The visible part of a long list** (`WindowedLiveTable`) cannot be read by a view yet.
- **A live query applies its bundle on the thread of the set.** The second thread from phase A is not connected to a `LocalViewSet`. Phase G shows from which size on that matters.
- **Lists whose `key:` comes from a `UNIQUE`** do not show staged changes, because the app cannot find the row by its primary key.
- **The queries in the random runs are fixed,** because the macros need them when the simulation is compiled. Their parameters, rows and changes are random.

## E — Commands

Done. `#[command]` makes a type with plain data from a function, and checks its SQL. A `Stage` collects changes by key and with SQL, and notes what the command has read. The `CommandRunner` runs commands one after the other on a thread that sleeps in between. With the feature `in-process-store`, all of it runs with a real `frt-store`. Without it, `frt-app` still depends only on `fdb-query`.

| Point of the exit check | Shown by |
| --- | --- |
| `CompleteTask` and `ClaimTask` run from end to end | 16 tests with a real store |
| Other columns do not conflict, the same task does | Another commit happens exactly between the command and its own commit |
| `add` never conflicts | The same, by key and in SQL. If the command has read the value, it does conflict |
| `ensure!` never reaches the store | A connection that counts all batches |
| `preview()` changes nothing | All rows and the version are the same afterwards. I did not compare the files of the database byte by byte, because the store also writes on its own |
| Three repetitions with `retry`, otherwise none | Somebody else is always faster: four tries in all, or one |
| Wrong SQL does not compile | 15 more programs with one mistake each, and more cases without the compiler |

**Planted mistakes.** All 28 were found, each in its own copy of the repository. Among them are numbers 14, 15 and 16 of the plan. In one of them, the macro no longer compares the type of a value with what it saw. My test case for this was too weak at first: it used a `&str`, which cannot be a value anyway. With a `String`, it finds the mistake. A copy without a mistake passed.

### Decided while building

| Question | Decision |
| --- | --- |
| The store has no call that reads one row | The package gets one query by key for each table. This is only in the adapter for tests. For real apps, `frt-store` should have such a call |
| How does a statement get the number that the store wants? | The command lists its statements, and the adapter finds the number by the text. `frt build` can do that in A2 |
| How does the macro know the types of the values for `?` | It sees parameters, their fields, `let value: i64 = ...` and `value as i64`. The compiler then checks that this was right. The example in the specification used whole keys as values, which cannot work with two columns. It is corrected |
| Where are the conditions checked if a statement comes first? | In a step before the statement. Otherwise a command that reads votes, adds one with SQL and then changes the title would always conflict with itself |
| What does a second `get` of the same row return? | The same values as the first one. A form that stays open for long therefore conflicts if somebody has changed what the user saw, which is right |
| What if an area inserts a row and deletes it again? | Nothing is sent, because the store refuses that |
| What if a command changes nothing? | It is done, without a version |
| What happens when the `CommandRunner` is dropped? | It finishes the commands that it was given |
| What if a command panics? | Its result says so, and the next one runs |

**Failed once:** `queries_and_statements_use_a_new_index` in `frt-store` ran into a time limit while other tests and random runs used all processors. Phase E changes nothing there. Alone, it passed six times out of six, and so did the whole suite.

### Open

- **`done_when` is only passed on.** The store can report only *Saved* so far, so the app must not show a command with a higher level as done. The next levels come with synchronization.
- **After a conflict in a form,** there is no function yet that accepts the new values and keeps the changes. That belongs to drafts in A3.
- **If the store answers `Busy`,** for example because of too many changes per second, the command fails. The library does not wait and try again.
- **`get` reads all columns.** An app that may not read some of them cannot be installed with the adapter.

## F — Prove that it holds

Done. The random runs are longer than before and use new seeds. They found one mistake, which is corrected.

| Point of the exit check | Shown by |
| --- | --- |
| 10,000 `app-table` runs | Seeds 100,000 to 109,999 with 209,195 steps, no difference |
| 2,000 `app-views` runs against fdb | 4,000 runs, seeds 200,000 to 203,999, with 67,656 steps and 772,465 comparisons, no difference |
| Programs that must not compile | All are refused, with one error each at the right place |
| Tests with a real store | All 16 pass |
| The 16 planted mistakes of the plan | All are found, in 22 variants, each in its own copy of the present code. An unaltered copy passes everything. Number 8, a large table without `window:`, is found only by the programs that must not compile |

**What the runs found.** Seed 107,342 released a batch one change earlier than the reference. A row with weight 0 is no row. But if a bundle contained the same row several times, `LiveTable` could take the one with weight 0 as its place. The values on the screen were still right, because both rows are equal. Only the wrong batch counted as used, so the store could get it back too late, and the right one too early. Early only means that the rest was copied first, so nothing could read memory that the store writes over. `net` in `table.rs` now ignores such rows. A test shows it, and it fails without the correction.

**One rule to know:** from 1,000 runs on, `frt-sim` also fails if something happens fewer than 50 times. For `app-views`, 1,000 runs are too few for this: an outdated update from the second thread happens about 40 times. With 2,000 it is 73 to 79 times.

## G — Measure and decide

Done. All numbers are in [appendix A of the specification](../specs/frt_app.md#appendix-a-measurements). They come from `crates/frt-sim/examples/app_times.rs`, which takes about 10 seconds.

| Limit of the plan | Measured | |
| --- | --- | --- |
| 1,000 changed rows of 100,000: 4 ms | 1.5 ms, at most 1.9 ms in all seven runs | Kept |
| 100 changed rows of 100,000: 0.5 ms | 0.2 ms, at most 0.3 ms in all seven runs | Kept |
| Create a search over 10,000 rows: 5 ms | 1.9 ms if it finds 1,000 rows, **5.5 ms if it finds 8,000** | **Exceeded for searches that find most rows** |
| One changed row in that search: 0.2 ms | 0.05 ms | Kept |
| A view differs from fdb | Never in 4,000 random runs | Kept |
| A program with a mistake compiles | None | Kept |

**The exceeded limit.** The plan says that the design has to change in this case. In single measurements it was 6 to 8 ms, and 11 ms once. About 85 % of it is `LocalView::create` in `fdb-query`, which grows with the number of rows found. What `frt-app` adds is about 1 ms. There are two ways out:

1. **Search fields use `prepare_params`,** which computes the view on the second thread. That exists and is tested. The list with the old text stays on the screen a few milliseconds longer, and no frame is late. The specification now says so.
2. **Make `LocalView::create` faster** in `fdb`, for simple filters whose rows need no sorting.

I recommend the first one, and no other change of the design. The decision is open.

**The limits for the second thread stay as they are.** 1,000 changed rows take 0.7 to 3.2 ms, which fits into a frame, and 10,000 take 9 to 29 ms, which does not. A snapshot of 10,000 rows takes 0.9 ms, so this limit could be higher.

### Compared with the first benchmark

The first one had only the two indexes. With real rows, 1,000 changes take 2.6 times as long in a table of 2,000 rows, twice as long with 10,000, and about the same from 100,000 on. In small tables, reading and comparing the columns costs more than the indexes. The estimate of 15 MB for `fdb-query` was right (16 MB). Arrow and the rest of the library add another 5 MB.

### Open

- **The decision about searches that find most rows,** see above.
- **Views with a join** take more than 20 ms to create. They belong on the second thread too, but only new parameters can be computed there. `add_view` has no such version yet.
- **One time stands out:** in the first of seven runs, one search took 46 ms to create instead of 2 ms. It did not happen again, and I do not know the reason.
- **Nothing here goes through another process.** Those times come with A2.
