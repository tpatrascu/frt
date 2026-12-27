# Implementation plan: the store, first step

- **Specification:** [store](../specs/frt_store.md), sections 2, 3, 6, 7.4, 8 and 11. This is step S1 of its [order of work](../specs/frt_store.md#12-order-of-work)
- **Database:** always the latest `main` of fdb, as in the [sync plan](sync_two_stores_plan.md#3-structure). The checks in section 2 were made at `8366dba`
- **Results:** [store_s1_results.md](store_s1_results.md). All phases are done, and the [final checks](store_s1_results.md#final-checks) are recorded. Missing the 8 ms target on the VM's disk is [accepted](store_s1_results.md#accepted-after-verification).
- **Decided:** D1 to D4 ([section 4](#4-decisions-and-one-change-in-fdb)), accepted on 2026-12-25
- **Accepted on 2026-12-26:** more than 8 ms p99 during expensive queries, on a computer whose disk gets slower then ([why](store_s1_results.md#6--changes-during-expensive-queries))
- **Measured again on 2026-12-27:** the [Phase G repeat](store_s1_results.md#phase-g-repeat-on-fdb-2c54a2bd) measured 10.26 to 12.23 ms p99 on the VM's disk, including runs without expensive queries. The commit alone exceeded 8 ms p99 in those runs. [Accepted](store_s1_results.md#accepted-after-verification) on 2026-12-28.
- **Waiting on you:** nothing. All four changes in fdb (also section 4) are done

## 1. Goal

A library, `frt-store`, that opens one database for several apps. Each app has a session with its own rights. It can run queries and send change batches, and it cannot exceed its rights or its limits. Every change goes through the rules of `frt-sync`, so it is in the outbox at once and other devices can apply it.

**Done when**

- a change comes back in under 8 ms p99, also in a table with ten million rows,
- copying, indexing and moving such a table are measured,
- a hostile app can neither exceed a limit nor learn anything about hidden rows, except whether a key that it may insert is taken.

| Part of this step | Not part of it | Comes in |
| --- | --- | --- |
| Sessions, rights from a grant, roles of people | Prompts, packages, signatures of members | Broker, Y2 |
| One-off queries as a stream of batches | Live queries, taking parameters out, regions | S2 |
| Change batches by key and by SQL, `Preview`, safe repetition | Changes from other devices, switching schemas | S3 |
| Time, memory, rate, bytes, rows, number of queries | Disk space for large objects | S5 |
| Ordinary indexes, `VACUUM`, checkpoints | Published views, own queries, own tables | S4 |
| A Rust interface, called from threads of the same process | Processes, messages, sandbox, reading `schema.sql` | Broker, IPC and app library |

Without processes, "app" means a handle in the test program. The library must not rely on the caller being honest, since later the same calls come out of a channel.

| Phase | Content | Depends on |
| --- | --- | --- |
| **A** | Opening, apps, rights, errors | |
| **B** | Queries and their limits | A |
| **C** | Change batches by key | A |
| **D** | SQL statements and `Preview` | C |
| **E** | Indexes and housekeeping | C |
| **F** | Hostile app, random runs, planted mistakes | B to E |
| **G** | Measurements and decision | F, and the change in fdb |

B can also be done after C.

## 2. What was checked beforehand

I tested fdb with a separate program, used as the store would use it. **The disk times are not usable,** because another program was compiling. The others were taken in memory, with 100,000 rows unless noted. They are rather too high.

| Fact | Consequence |
| --- | --- |
| **The transaction inside a `SqlSession` cannot be reached from outside.** `frt-sync` needs `index_get` and `get`, which only an `OwnedTransaction` has | The spec's single transaction that switches between app and store does not work with the code of `frt-sync`. Instead: check as the app, then write as the store ([section 3](#3-structure)) |
| Reading a row as the app takes 0.03 ms, `check_zset` 0.08 ms, writing with outbox 0.19 ms | Checking first costs about 0.1 ms per change |
| **`UPDATE` and `DELETE` hold the writer after they are cancelled,** because their rows must be undone. For 2,000 rows of 100 KB, it took another 3 to 5 s, with three such programs at once | The store never runs the statement of an app. It computes the new rows with a `SELECT` (phase D) |
| Queries end less than 1 ms after they are cancelled: joins, `LIKE`, endless series. **A large `ORDER BY` can take up to 0.33 s,** measured in phase B with 64 MiB of memory. With 8 MiB it took at most 40 ms | The time limit works for everything that only reads, except for large sorts. Fixed in fdb `a65094a` ([section 4](#4-decisions-and-one-change-in-fdb)) |
| **A cancelled stream can end without an error,** as if it were complete. Found in phase B: this happened in up to 54 of 60 attempts, although fdb's documentation promises `Cancelled`. Fixed in fdb `15f00cc` | The store looks at the token after every batch, and drops whatever came after it was cancelled. It keeps doing so |
| **Planning a query does not count long values.** Reading 200 MB in 2,000 rows used 306 MB with a limit of 16 MiB. Measured again on 2026-12-25: fdb reads long values for its statistics, and an index scan reads 64 rows before it checks their size. Otherwise the limit is kept | Fixed in fdb `20d3cba` ([section 4](#4-decisions-and-one-change-in-fdb)) |
| **Preparing an `UPDATE` or `DELETE` inside an open transaction takes 5 ms,** at 10,000 rows as well as at a million. Outside it takes 0.05 ms, and running it 0.16 ms | Everything is prepared in advance |
| An open transaction that has changed a row lets every other write to this row fail | Only the writer thread ever writes, also for a `Preview` |
| `COMMIT` and `SHOW` are refused if their kind is not allowed. A hidden column or table "does not exist", also in the original error | As in the spec |
| Inserting a hidden key outside the condition of the right gives "access denied", and not "taken" | An app learns this only for keys that it may insert. The store must keep that order (phase C) |
| A change of rights works while streams and transactions are open. After it, every open stream and every prepared statement of an app fails | Prepare again and repeat (phase A) |
| **`drop_index` fails while any transaction is open,** even that of a query | Removing an index waits for a gap. A query must not stay open forever (phases B and E) |
| While a unique index was being built on a shared table, 49 writes succeeded. The first one after that was refused as a problem of this device. After dropping the index, writing worked again | This was open since [phase C](sync_two_stores_results.md#open-for-the-next-phases-2) of the sync plan. Nothing breaks, and the store offers no way to create one |
| fdb converts assigned values with the same function as `CAST` | A `SELECT` can compute exactly what an `UPDATE` would store (phase D) |

**Not checked:** everything with ten million rows. A database that is full and housekeeping during writes were checked in phase E.

## 3. Structure

```text
frt/crates/
  frt-store/
    src/store.rs           open, settings, start and end of the threads
    src/own.rs             everything that runs without a user, in one place
    src/grant.rs           grant -> users and rights in fdb
    src/app.rs             one app: sessions, prepared queries and statements
    src/reader.rs          threads for queries
    src/batch.rs           change batch -> change of frt-sync
    src/statement.rs       SQL statement -> steps by key
    src/deep.rs            room for reading deeply nested SQL
    src/seen.rs            the rows as far as an app may see them
    src/writer.rs          queue and the one thread that writes
    src/limits.rs          deadlines, from C on also rate and bytes
    src/index.rs           indexes that apps ask for, and their names
    src/housekeeping.rs    the thread for indexes, VACUUM, checkpoints
    src/answer.rs          answers and errors for apps, from those of fdb
    src/schema.rs          shared tables with their defaults
    src/errors.rs          errors for the host
  frt-sync/                small additions, see phase C
  frt-sim/
    src/apps.rs            random runs with several apps, `--test apps`
    src/statements.rs      random SQL statements, compared with fdb, `--test statements`
```

`own.rs` is the only file that may use a session without a user, or an `OwnedTransaction`. A test searches the other files for it.

**The path of a change,** all on the writer thread:

```text
1  limits: size, rate, bytes                                       no database
2  same number as before? return the first answer                  store
3  read the rows by key, as far as the app may see them            as the app
4  SQL steps: compute the new rows with SELECT                     as the app
5  role of the person in the space                                 store
6  apply the change to the complete rows in memory                 frt-sync
7  check_zset with the difference, in the columns the app reads    as the app
8  write difference, outbox, answer and used bytes, commit         store
```

Steps 3, 4 and 7 use the session of the app, and steps 6 and 8 a transaction of the store. Both see the same rows, because **no other thread writes rows.** Whatever breaks this rule breaks the rights, so housekeeping only does what leaves the contents as they are.

## 4. Decisions and one change in fdb

D1 to D4 were accepted on 2026-12-25.

| # | Decision | Why | Otherwise |
| --- | --- | --- | --- |
| **D1** | **Compute SQL statements, never run them** | No undoing, a time limit that holds, and one path for all changes | Run them in a transaction and undo it. An app can then hold up all writing for seconds |
| **D2** | **One batch changes one space** | A change has its place in the log of one space. Several spaces would be several changes, of which one can fail | The spec speaks of "each space that is touched". Moving rows between spaces comes in Y6 anyway |
| **D3** | **SQL statements are registered,** like queries. A batch contains only number and parameters | Prepared in advance, and no hostile SQL reaches fdb's parser | Sending SQL text belongs to the right "own queries" of S4 |
| **D4** | **A batch may use the writer for 0.5 s,** not for the 2 s of a query | Everybody else waits meanwhile, also changes from other devices | An app can stop the store for 2 s again and again |

**Needed in fdb: [FI-14](../../fdb/specs/frt_improvements.md#fi-14-long-values-count-toward-the-memory-limit).** Planning a query and reading through an index can use many times the allowed memory if rows are long. The store cannot prevent it, since the memory is used before it sees the first batch. **Done on 2026-12-25** in fdb `20d3cba`, and the test for it always runs.

**The three others are done since 2026-12-25** in fdb `a65094a`, as [FI-15](../../fdb/specs/frt_improvements_2.md#fi-15-the-key-of-an-index-scan-must-not-reveal-hidden-rows), [FI-16](../../fdb/specs/frt_improvements_2.md#fi-16-remove-row-versions-that-nobody-can-see) and [FI-17](../../fdb/specs/frt_improvements_2.md#fi-17-a-large-sort-ends-soon-after-it-is-cancelled). [What the tests of the store say](store_s1_results.md#after-fdb-has-changed). The following describes the state before that.

**Also needed in fdb: a large sort must notice that it is cancelled.** `ORDER BY` uses the sort of the standard library, which cannot be stopped. fdb already has one that can (`stop::sort`). Until then, a query can exceed its time by up to 0.33 s. It only holds its own thread meanwhile. In phase D this would hold up the writer, so the queries for SQL statements get less memory there.

**And, found in phase E: fdb must drop versions of a row that no transaction can see.** While a query is open, fdb keeps every version of a row since the query began, also those in between, and all of them must fit on one page. Each batch changes the row of its space. After 191 batches during one query, the next one failed as a problem of this device (`cannot split single row 1 MVCC version chain`), and with three apps after as many of all together. Writing works again once the query has ended. A query can be open for 30 s, so an app that reads slowly can stop everybody else from writing. The tests `writing_goes_on_during_a_long_query` and, from phase F, `a_hostile_app_does_not_stop_another_one_in_its_space` wait for this.

**And, found in phase F: a calculation without columns must not fail because of a hidden row.** fdb calculates something like `$1 + 3` as soon as it finds a row, before it checks whether the app may see this row. If the calculation fails, the app learns that there is a row. With an index, it can ask about any range:

```sql
SELECT id FROM tasks WHERE title >= 's' AND title < 't' AND id = $1 + 3   -- $1 = 18446744073709551615
```

This fails if any title begins with "s", even if the app may not see that row, and otherwise returns nothing. By trying other ranges, **an app can read hidden values letter by letter,** in every column that it may read in other rows. It can ask for the index itself. Calculations with columns of the row, such as `1 / (id - 50)`, do not have this problem, and [fdb promises the same for all others](../../fdb/docs/SQL_INTERNALS.md#boundaries). The test `a_failing_calculation_does_not_tell_what_hidden_rows_contain` waits for this.

## 5. A — Opening, apps and rights

1. Create the crate. `Store::open(path, schema, settings)` uses the [settings of the spec](../specs/frt_store.md#2-structure), opens `FdbStore` and creates the tables of the store before any app has rights:

   ```sql
   frt_members (space, person, role)              -- reader, writer, owner
   frt_apps    (app, state, grant_now, grant_next)
   frt_answers (session, number, answer)          -- phase C
   frt_usage   (app, bytes)                       -- phase C
   frt_indexes (name, app)                        -- phase E
   ```

   In S1 the host fills `frt_members`. Y2 replaces that with signed entries. The last three tables are created with the phases that need them.
2. Keep the default of every shared column with the schema. `frt-sync` does not know defaults, and should not: the author's store fills them in, so that a change contains the value itself.
3. Write `grant.rs`. A grant names tables, columns, actions, spaces, an optional condition and the limits. It becomes the statements for one call of `change_rights`.
   - The name of the user is a number, `app_17`, and never comes from the app.
   - The store quotes all names itself. A condition is parsed as **one** expression and printed again, so it cannot contain a second statement. fdb refuses everything in it that could fail.
   - Tables that begin with `frt_`, and rights to a table without its key, are refused.
4. Make installing safe against crashes. `change_rights` is a transaction of its own, so first save the old and the new grant as `changing`, then change the rights, then save the new one as `ready`. Opening the store repeats what is still `changing`. If fdb refuses the new grant, the old one stays. Removing an app works the same way.
5. One app gets several sessions: one per query thread and one for the writer. All have the user, one worker thread, a memory limit and only the allowed kinds.
6. Prepare queries at installation, outside of any transaction. SQL statements follow in phase D. If a call fails with `RightsChanged`, `StatementInvalidated` or `IngestTargetInvalid`, prepare again and repeat. After three attempts, no rights may change until the call has succeeded. If preparing fails now, the app has lost the right and gets `Revoked`.
7. Write `answer.rs`: one function without a wildcard, so that a new error in fdb stops the build until somebody decides. Only the [fixed list](../specs/frt_ipc.md#2-channels) of errors leaves the store. The original error goes to the log.

**Exit check.** The grant from the [runtime design](../specs/frt_design_v1.md#42-apps-people-and-their-rights) gives exactly its rows and columns. For each of the four actions, one test uses the right and one lacks it. After a crash at every point of installing, changing and removing, the rights equal the saved grant once the store is open again. Changing the rights of one app 1,000 times during queries of another never gives that one an error, unless it has already received a batch.

## 6. B — Queries

1. `query(number, parameters)` returns a stream of batches and the version that they show. Check number and types of the parameters before fdb sees them.
2. Use a fixed number of threads, not one per query. An app can run four queries at a time and have 28 more waiting, together the 32 open calls of a [channel](../specs/frt_ipc.md#5-flow-control). The next one gets `Busy`. The threads take turns between apps.
3. The receiver allows a number of bytes. Without that, the query pauses and its thread serves others. **A query is open for at most 30 s,** also while it pauses, because it holds back `VACUUM`, checkpoints and the removal of indexes.
4. One thread watches all deadlines and sleeps until the next one. With nothing to do, it does not wake up. The time limit counts computing and not pausing.
5. If the rights change before the first batch is delivered, start again without telling the app. Afterwards, end the stream: with `Revoked` if the app has lost a right that the query needs, and otherwise with `Busy`, because it can simply ask again. The query is always one batch ahead, so a result of a single batch is never interrupted.
6. A panic in fdb ends only this query. The session is thrown away.

**Exit check.** Every limit has a test that exceeds it: time with a join, a sort and an endless series, memory with a large sort, number, rows, a receiver that never reads. The time limit is kept within 50 ms. Another app gets its answers meanwhile. Batches contain nothing but their rows: search the buffers for values of hidden rows and columns. For memory with long rows and for the time of large sorts, the tests exist and are marked as open until fdb is changed.

## 7. C — Change batches by key

1. Add to `frt-sync`:
   - `Member::local` in two parts, computing and writing. The check as the app comes in between.
   - Further rows of the store that are written in the same transaction, for answers and used bytes.
   - `write` returns the version of the commit. So far it is thrown away.
2. Write `batch.rs`. It turns names into numbers and fills in defaults. A column in `set`, `add` or `expect` that the app cannot read is an error like an unknown column, so `expect` cannot test hidden values.
3. **What the app cannot see does not exist.** If a step updates or deletes a row that the app does not find in step 3 of the path, the answer is that the row is missing. If a key or a unique value to insert is taken by a hidden row, ask fdb first whether the app may insert this row at all. Only then does it get "taken".
4. Check the role in `own.rs`: a reader changes nothing, and somebody without an entry neither.
5. Give the difference to `check_zset`, limited to the columns that the app reads. A mistake in the order of these checks shows in the twin test of phase F.
6. Write the queue. Each app has at most 32 waiting batches, and apps, synchronization and housekeeping take turns. Synchronization is only a place in the queue for now, used by a test. Ten batches in a row by one app never delay another app by more than one of them.
7. Answer:

   | Result | Answer |
   | --- | --- |
   | Saved | `Committed(version)`, after the disk sync |
   | `expect`, a missing or existing row, a unique value | `Conflict` with the rows, only their visible columns |
   | `RowsTooLarge`, too many steps or bytes | `Rejected(TooLarge)`. The app can divide the batch |
   | Right, role, type, `NULL`, length | `Rejected` with the reason, naming only visible columns |
   | Rate or queue | `Busy` |
   | Bytes of the app, or database nearly full | `Rejected(Full)` |
   | Unknown whether it was written | None. Open the database again, look for the number in `frt_answers`, then answer |

8. **Repeating.** An app has a random session number and counts its batches. `frt_answers` gets a row in the same transaction as the change, and keeps the last 64 of a session, for the last 32 sessions of an app. The version of a commit is not known before it, so a repeated batch gets the current version. That is never too early for the app. Refused batches are not saved, because nothing was written.
9. **Used bytes:** the rows added, less those removed, plus the encoded change. Of the rows, only the columns that the app sees count. Otherwise it could delete a row and then find out how long a hidden value was, by trying how much still fits. Apps are refused when nine tenths of the space that fdb leaves for writing are used, so that changes from other devices still fit. A batch that only deletes is always allowed. fdb looks at the files to find the size, so the store asks only after every 16 MB written.

**Exit check.** The rows, outbox and hashes after random batches equal those of the [reference](sync_two_stores_plan.md#4-a--changes-and-the-rules-in-memory) for the same changes. A crash at every write and commit, followed by sending the batch again, applies it exactly once. Every row of the table above has a test. All tests of `frt-sync` and all runs of `frt-sim` still pass.

## 8. D — SQL statements

1. At installation, parse the statement with `sqlparser` in the version that fdb uses, and turn it into a query. Only this query is ever prepared:

   ```sql
   -- the app registers
   UPDATE tasks SET votes = votes + 1, title = $2 WHERE space = $1 AND owner IS NULL
   -- the store prepares: key, old values, new values
   SELECT space, id,  owner, votes, title,  CAST(votes + 1 AS BIGINT), CAST($2 AS VARCHAR)
   FROM tasks WHERE space = $1 AND owner IS NULL
   LIMIT 10001
   ```

2. Turn each row of the result into a step:

   | Part | From |
   | --- | --- |
   | `set` | Assigned columns whose value changes. Rows without a change give no step |
   | `add` | `c = c + x` or `c - x` for whole numbers, if `c` is used nowhere else in the statement |
   | `expect` | Old values of all columns of this table in `WHERE` and `SET`, except those that only `add` uses |

   A column inside a subquery also counts if this table has one of that name. That can only make `expect` stricter.

   A counter that was `NULL` stays `NULL`. This goes into `expect`, because the sum would do something on a device where it has a number.
3. `DELETE` works the same way without new values. `INSERT ... SELECT` runs its query, and `INSERT ... VALUES` is turned into one. The store fills in the defaults.
4. **Refuse at installation,** with a reason for the developer: `MERGE`, `TRUNCATE`, `ON CONFLICT`, `UPDATE ... FROM`, `DELETE ... USING`, `WITH`, `RETURNING`, changing a key column, views as targets, and more than one statement. Each of them can be added later. Conditions on other rows, such as a subquery, get a warning, because no other device checks them.
5. Stop after 10,000 rows (2,000 since phase G), 32 MB or 0.5 s, and answer `Rejected(TooLarge)` or `Timeout`. Nothing has been written then.
6. A later step must see the earlier ones. Only for a batch with an SQL step after another step, apply the earlier ones to a transaction in the session of the app, run the query there, and always roll back.
7. `Preview` does steps 1 to 7 of the path and returns the changed rows with their visible columns. It runs on the writer thread, but after all waiting changes. It uses up the turn of its app, so a batch right behind it comes after those of the others.

**Exit check.** For 100,000 random statements in memory-backed directories, **fdb itself is the reference:** in a copy, run the original statement as the app. The rows must be equal, or both must fail. Include `NULL`, `-0.0`, overflow, conversions, division by zero and conditions of rights. For 10,000 of them, a second device whose rows differ applies the change, and `expect` refuses it exactly if a column that the statement used has another value. `Preview` leaves the files as they are, and shows what the same batch then does.

## 9. E — Indexes and housekeeping

1. An app asks for ordinary indexes, at most as many as its grant allows, and only with columns that it reads and that the schema allows in an index. Equal requests share one index, whose name the store chooses.
2. Create them on the housekeeping thread, with `create_index`, while others write. `frt_indexes` notes the request first, so that a crash is repaired when opening.
3. Remove an index with its last app. If a query is open, `drop_index` fails, so try again when none is. Never hold up a query for it.
4. Housekeeping starts after 10 s without a write, in steps with `vacuum_step`, and stops as soon as somebody writes. If more than 64 MB have been written since the last checkpoint, it does not wait for a pause. An idle store does not wake up.

**Exit check.** With an index being created, `VACUUM` and checkpoints during random writes, no write fails and no content changes. After a crash at each point, the indexes equal the requests. In 60 s without calls, the process uses no processor time. After 100,000 changes to five rows with pauses, the files stay below a fixed size, apart from the log of the space.

## 10. F — Prove that it holds

1. **Twin test.** Two stores differ only in what an app must not see: hidden rows, hidden columns, other apps, tables of the store. The same random calls must give the same answers in both. Only the key that is taken may differ, and only if the app may insert it.
2. **Hostile app.** Try to exceed every limit of [section 8 of the spec](../specs/frt_store.md#8-limits-per-app), alone and all at once, while a second app writes ten times per second. It must not get an error, and none of its writes may wait longer than the 0.5 s of D4 plus a commit.
3. **Random runs** with three apps: queries, batches, `Preview`, changes of rights and roles, crashes, repeated batches. After each step, compare with a simple version that keeps rows, rights, roles and used bytes as maps. Print the seed, and shorten failing runs with the code of `frt-sim`.
4. **Planted mistakes.** Each must be found by the runs or, where noted in the results, by a test:

   | # | Mistake |
   | --- | --- |
   | 1 | Leave out `check_zset` |
   | 2 | Give `check_zset` only the new rows |
   | 3 | Report a hidden row as existing |
   | 4 | Say "taken" before asking whether the app may insert the row |
   | 5 | Allow `expect` on a hidden column |
   | 6 | Name a hidden column in an answer |
   | 7 | Leave out the role, or check it for the wrong space |
   | 8 | Save the answer in a transaction of its own |
   | 9 | Answer before the commit |
   | 10 | Leave a column out of `expect` |
   | 11 | Turn `c = c + c` into `add` |
   | 12 | Do not fill in the default of a hidden column |
   | 13 | Keep prepared statements after a change of rights |
   | 14 | Forget to roll back after an SQL step |
   | 15 | Leave a cancelled token in the session |
   | 16 | Count used bytes also for refused batches |

**Exit check.** 100,000 twin runs in memory-backed directories and 10,000 random runs without a failure, all mistakes found, and an unaltered copy as a control without findings.

## 11. G — Measure and decide

**Done,** see the [results](store_s1_results.md#g--measure-and-decide). The design had to change, and [has changed](store_s1_results.md#after-g--solve-the-problems-of-the-store).

On an idle computer, with the disk sync on:

1. **A change comes back:** from the call until a reader with the rights of the app has the change of a live view. The view lives in memory and holds 200 of the rows. Measure with 100,000 and ten million rows, by key and by SQL, with 0 and 100 changes in the outbox, and with four expensive queries of another app at the same time.
2. **A table with ten million rows:** load it, create an index during writes, and move it to a new schema version in portions of 50,000 rows. Note time, disk space, growth of the log and the longest wait of another write.
3. **What rights cost** compared with the same change without an app, and what a statement costs compared with fdb's own.
4. The largest allowed batch, by key and by SQL.
5. Write the results, and correct the spec, at least sections 3, 4.3, 6.1, 6.2 and 8.
6. **The design has to change before S2** if a change takes more than 8 ms p99, if one app can hold up another for more than 0.5 s, or if a limit does not hold. *The first one is missed on this computer during expensive queries. Accepted on 2026-12-26, because the disk causes it. Since 2026-12-28 this also covers [runs without them](store_s1_results.md#accepted-after-verification).*

## 12. Checks for every phase

The same as in the [sync plan](sync_two_stores_plan.md#11-checks-for-every-phase), and from C on:

```sh
cargo run --locked --release -p frt-sim -- --test apps --runs 500
cargo run --locked --release -p frt-sim -- --test statements --runs 100   # from D
cargo run --locked --release -p frt-sim -- --test twins --runs 300        # from F
```

- **Independent runs go side by side,** but at most as many as the computer has cores to spare, and never during a measurement.
- Runs and tests that do not measure the disk use a directory in memory. One test fails if the disk is busy.
- The test `hostile` measures how long an app waits. If it fails on a busy computer, repeat it on a quiet one.
- The minute-long idle test is marked slow. Run it explicitly with `cargo test --locked --release -p frt-store --test idle -- --ignored`.
- Copies with planted mistakes get their own build directory.
- `cargo run --release -p frt-sim --example store_times -- MODE [ROWS]` measures what phase G has measured. `TMPDIR` must be on a disk then.
- Each phase leaves everything passing and is one commit.

## 13. Main risks

| Risk | Where it shows | Response |
| --- | --- | --- |
| The computed rows differ from what fdb would do | D, comparison with fdb | Refuse more kinds of statements at installation. Every refused kind is one less to compare |
| Something is written between check and commit | F, random runs | One thread writes. Only `own.rs` can begin a transaction |
| An app learns something from the order of the checks | F, twin test | Rights first, reasons afterwards |
| Large batches hold up everybody. 10,000 steps took [0.33 s](sync_two_stores_results.md#times) | G | Lower the limit of rows per batch for apps, not for importers. *Since phase G: 2,000 for apps, but long rows still take too long* |
| fdb does not limit memory for long rows in time | G | Did not happen. The three other changes in fdb are done too |
| Preparing everything again after each change of rights takes long with many apps | A | Prepare only when the app calls the next time |
