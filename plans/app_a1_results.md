# Results: the app library, first step

- **Plan:** [app_a1_plan.md](app_a1_plan.md)
- **Checked with:** fdb `c29dba3`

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

- **The [runtime design](../specs/frt_design_v1.md) still describes one view for all values** and views that apps share. The store specification is right.
- **The limit for indexes is not checked.** All columns of a shared table that can be in an index may take 4,064 bytes together. Only `frt-sync` knows that so far, when the store is opened.
