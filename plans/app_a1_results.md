# Results: the app library, first step

- **Plan:** [app_a1_plan.md](app_a1_plan.md)
- **Checked with:** fdb `c29dba3`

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
