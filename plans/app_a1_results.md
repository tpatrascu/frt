# Results: the app library, first step

- **Plan:** [app_a1_plan.md](app_a1_plan.md)
- **Checked with:** fdb `c29dba3` (A and B), `40fd52c` (C), `9f8750c` (D)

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

- **Times are not measured yet.** That is phase G, also for the limits of 1,000 changed rows and 10,000 rows of a snapshot, above which the second thread should do the work.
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
