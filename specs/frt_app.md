# FRT: app library, V1

**Status:** draft for discussion, 2026-12-23. Of the [order of work](#10-order-of-work), steps A1 ([results](../plans/app_a1_results.md)) and A2 ([results](../plans/app_a2_results.md)) are implemented. The rest is not.
**Belongs to:** the [runtime design](frt_design_v1.md), sections 7 and 8. Everything visible is in the [UI document](frt_ui.md).
**Based on:** measurements of the implemented parts ([appendix A](#appendix-a-measurements)).
**Waiting on you:** nothing. Your decisions are in [section 11](#11-decided).

## 1. Summary

This is what the author of an app works with: a Rust library and a command line tool, both called `frt`.

- An app consists of **queries, commands and elements**. It contains no code for storage, networks, permissions or synchronization ([section 2](#2-an-app)).
- **Queries are checked when the app is compiled**, against the schema. Rows look like structs, but their values lie in shared memory ([section 3](#3-queries)).
- **`LiveTable`** holds the result of a live query and finds rows by key and by position. A thousand changed rows in a list of 100,000 take about 1.5 ms ([section 4](#4-livetable)).
- **Commands** change data. They collect changes in a staging area, by key or with SQL, and commit them as one transaction. What a command reads is remembered as its precondition ([section 5](#5-commands)).
- **Everything can be tested without a window**, including a second device and lost connections ([section 9](#9-testing-and-tools)).

The library is a convenience, not a protection. A hostile app can leave it out and speak to the channels directly.

## 2. An app

```text
tasks/
  frt.toml             name, version, reasons, and rights beyond the queries
  schema.sql           tables, with the algorithm for each (sync ordered, merge, ...)
  migrations/          one file per schema version, moves the rows of a space
  src/
    main.rs            starts the app, opens panes
    queries.rs         live_query! and query!
    commands.rs        #[command]
    screens/*.rs       elements
  tests/
```

```rust
#[frt::app]
fn tasks(app: &mut App) {
    app.pane("tasks", |cx| task_list(cx, cx.arg::<ListId>()));
    app.provide::<share::Receive>(|text| CreateTask { title: text });
}
```

An app depends on one crate, `frt`. It passes on the library, its macros, and the elements as `frt::ui`. The app can give it another name in its `Cargo.toml`.

`frt build` compiles the program, finds in it [what the app needs](#23-what-the-app-needs), and [signs a package](#24-frt-build).

### 2.1 `frt.toml`

```toml
[app]
name    = "Tasks"
version = 14                          # whole numbers, only upward

[database.tasks]
defines = "schema.sql"                # or `uses = "ed25519:9f3c.../Tasks/tasks"` and `schema = "..."`

[database.tasks.only]                 # narrower than the queries: a condition for reading
tasks = "not archived"

[rights]
optional = ["notifications"]

[reasons]                             # shown as a quotation in the prompt
"delete tasks" = "Removes finished tasks when you press Clean up"
```

- **It never says what the app needs.** `frt build` finds that in the program. `frt.toml` can only narrow it, or give a reason.
- The publisher is not in it either, because it follows from the key.
- For the database of another app, `schema` is the path of a copy of its schema.
- It has the same small part of TOML as the [manifest](frt_broker.md#31-content). Each error names the line and what would be right.

### 2.2 The key of the publisher

One key signs all apps of a publisher. It is in `~/.config/frt/publisher.key`, or in the folder of `XDG_CONFIG_HOME`. The first `frt build` creates it.

| Command | Does |
| --- | --- |
| `frt key show` | Shows the public key, and whether there is a backup |
| `frt key new --password` | Creates one that needs a password for each use |
| `frt key backup` | Writes 24 words for paper |
| `frt key restore` | Creates the key from the words |

- **Without the key there are no more updates.** So no command ever replaces it, and `frt build` says once per week that there is no backup, until there is one.
- A file that others can read, that belongs to somebody else, or that is a link is refused.
- The key is in no output except that of `frt key backup`, in no error, and in no file of a project.

### 2.3 What the app needs

`frt build` reads it from the finished program. Nobody writes it down.

- **Whatever code uses, leaves a mark.** The macros put it next to the generated function: `task.title()` marks reading `title`, `t.title(…)` in `update` marks changing it. The linker removes code that nobody can reach, and its marks with it. So a query or a command that is not used, in the app or in a library, needs nothing.

  | In the program | Need |
  | --- | --- |
  | `task.title()` on a row from `get` | Read `title` |
  | `t.title(…)` in `update`, `t.votes()` in `add` | Update and read it |
  | `NewTask::new(…)` and its setters | Insert and read these columns |
  | `delete(id)` | Delete |
  | `expect_unchanged(&id)` | Read the key. Some command must also update the table, or the build stops, because the store would refuse the check |
  | A query or SQL statement | Its columns, also those in conditions, joins and `ORDER BY` |

- **The key of a table** is part of reading it.
- **`get` reads only the key and the columns that some command asks for.** The others cannot be asked for, because no code does.
- **Queries have numbers.** Live queries, other queries and SQL statements are sorted by their text and then by the types of their parameters, separately for each database. The program finds the same numbers at its start, so nothing has to be written back into it. The same text with the same types is one entry.
- **`frt build` decides about the linker, not the app:** it sets `lto = "fat"`, one unit and `strip` for the profile `frt-package`, whatever `Cargo.toml` says. The library contains a mark that nobody can reach. If it is still in the program, the linker has kept too much, and the build stops.
- **Tests run without this profile.** Their program also has queries that nobody uses, and gets numbers for them too.

### 2.4 `frt build`

```text
$ frt build
  needs    read tasks(space, id, title, done, owner)
         + update tasks(owner)                         new: claim_task, src/commands.rs:21
  queries  3 live, 1 other, 1 statement
  signed   ed25519:9f3c… (Tasks 14)
  target/frt/tasks-14.frt   6.1 MB
```

1. Whatever needs no program is checked first, so that a mistake is found at once: `frt.toml` with its conditions, the schemas, the files, and the version.
2. It compiles the app, and reads its needs and queries from the program.
3. **It checks the package with the function that the installer uses,** with exactly these needs as the rights. So a package that `frt build` has written is not refused later because of its queries.
4. It signs the package. If anything was wrong before, there is none.

| Option | Does |
| --- | --- |
| `--locked` | Fails if `frt.lock` or `Cargo.lock` is not up to date. For a build after a review |
| `--again` | Allows a version that is not higher than that of the last package in `target/frt` |
| `--verify other.frt` | Builds the app and compares every file with this package. It needs no key and writes nothing |

- **`frt.lock` contains the needs and the `queries.sql`.** It belongs into version control. A review shows when an app asks for more, also if the reason is a new version of a library. The report marks what is new since then, with the first command or query that needs it.
- **The same source gives the same package,** in any folder and on any computer with the same versions of Rust and its linker. The program contains no paths of the computer, and the package no times. For that, `frt build` sets the options of the compiler, so `RUSTFLAGS` does not count.
- **The package contains** the program, `schema.sql`, the queries, and everything in `assets/`, `interfaces/` and `migrations/`, except files whose name begins with a dot. Links are refused.
- **Hints are not errors:** an app without a test, `delete` without a reason in `frt.toml`, a program above 30 MB, and an [expensive live query](frt_store.md#41-at-installation).

### 2.5 Threads and the connection to the store

**Threads.** The library has three: for the UI, for the channels, and for commands. Long calculations belong on another one (`cx.background`). They write their result to a table or return it to the UI thread.

- **The UI thread never waits for the store.** It asks for changes as soon as it hears of them (`LiveQueries::ask`), and takes what has arrived when a frame begins. If there is nothing yet after 2 ms, it draws without it and shows it in the next frame. Connecting happens on a thread that exists only as long as there is no connection.
- **Work at the start** has a thread of its own: `app.on_start(|running| …)`. `running.database(&SCHEMA)` is the database with these tables. It runs commands, reads a `query!` once, and gives out the live queries. If this work panics, the app ends.
- **`read` copies the rows** of a `query!`. Only live queries use the shared memory in place.
- When the runtime stops the app, commands that were already started are still saved, within the time that the runtime gives.

**The app asks the broker for a database** by its name in `frt.toml`, when it first uses it. `#[frt::app]` reads the names when the app is compiled.

**If the store ends:**

1. The library asks the broker for new channels, at once and then with pauses of 1 to 60 seconds.
2. A command that had no answer is sent again with the same number, so it is saved once. After three stores have ended during the same command, it fails with `Closed`. A store that ends while it is starting counts as well.
3. Each `LiveTable` keeps its rows until the first bundle of the new store, which replaces them.

If the broker answers that the right is gone, the lists are emptied and the app gets the reason. If the broker itself has ended, the app ends.

**If the store is busy,** a command waits 20, 50 and 100 ms, and then fails with `Busy`. A form that is open in the user interface does not wait: it gets the answer at once.

## 3. Queries

```rust
live_query! {
    OpenTasks(list: ListId) -> TaskRow { key: (space, id), order: pos }
    = "SELECT space, id, title, done, due, pos FROM tasks
       WHERE space = $list.space AND list = $list.id AND NOT done"
}
```

The macro asks fdb's parser at compile time, using `schema.sql`. Wrong names and types are errors of the compiler. It creates:

- the type `TaskRow<'a>` with a function for each column. `title()` returns a `&str` into shared memory. A column that can be `NULL` returns an `Option`,
- the type `OpenTasks` with the parameters, and `OpenTasksKey` with the columns of the key. `LiveTable<OpenTasks>` has the rows,
- the entry in the [list of the program](#23-what-the-app-needs), with the conditions the store may [take out](frt_store.md#42-one-view-for-many-parameters).

`query!` is the same without following changes, for a search or an export. Its result arrives as a stream.

**Rules that the macro enforces:** a live query needs a key that is unique, as far as `schema.sql` shows it, and `ORDER BY` without `LIMIT` is refused, with a hint to use `order:` instead. The reason is in the [runtime design](frt_design_v1.md#93-drawing-and-widgets). A total has only one row, so its key can be empty: `key: ()`.

**Comments in SQL** are only in the source. The program and `queries.sql` do not have them.

**All columns have names.** `SELECT *`, `t.*` and `NATURAL JOIN` are refused, also in statements. Otherwise a column that is added later would become a need by itself. `count(*)` is possible.

**Tables.** `schema!("schema.sql")` creates the types for keys, such as `ListId` for the table `lists`, and the functions of [commands](#5-commands). The macros for queries know these names too, because they read the same file. A macro cannot see what another one has created, so all queries that a [view in the app](#45-views-in-the-app) reads belong into one `queries! { ... }`, or the view lists their columns:

```rust
local_view! {
    Found(text: String) from OpenTasks(space: u64, id: u64, title: String, pos: f64) -> FoundRow { ... }
    = "..."
}
```

If the list does not fit `OpenTasks` anymore, the view does not compile.

## 4. `LiveTable`

### 4.1 Structure

```rust
struct LiveTable<R: Row> {
    chunks:  Vec<Chunk>,          // large ones in shared memory, small ones copied
    by_key:  HashMap<R::Key, RowRef>,
    order:   CountedBTree<SortKey, R::Key>,
    version: Version,
}
```

| Question | Answered by | Time at 100,000 rows |
| --- | --- | --- |
| Which row has this key? | `by_key` | Below 0.1 µs, not measured alone |
| Which row is at position 4,711? | `order` | 0.16 µs |
| At which position is this row? | `order` | About the same |
| What has changed? | List from the last bundle | |

### 4.2 Applying a bundle

1. Batches below 64 KiB are copied into the app's memory. Larger ones become a chunk in shared memory.
2. For each changed row, set the new place in `by_key`. If the sort value changed, move it in `order`.
3. Note key and changed columns for the [bindings](frt_ui.md#31-retained-tree-with-bindings).
4. If less than a quarter of a chunk is still in use, copy the rest out and release the batch with the next `Take`.

| Rows changed and moved at once | 10,000 rows in the list | 100,000 rows | 1,000,000 rows |
| --- | --- | --- | --- |
| 100 | 0.09 ms | 0.2 ms | 0.3 ms |
| 1,000 | 0.8 ms | 1.5 ms | 3.2 ms |
| 10,000 | 9 ms | 14 ms | 29 ms |
| Take over a snapshot | 0.9 ms | 12 ms | 170 ms |

This answers the open question in the [UI document](frt_ui.md#45-large-changes): **up to about 1,000 changed rows, the UI thread does the work itself.** Above that, and for snapshots of more than about 10,000 rows, a second thread prepares the new version.

### 4.3 Lifetime of rows

A `TaskRow<'a>` borrows from the `LiveTable`. The compiler prevents keeping it beyond the next bundle, so no code can read memory that has been released. Whoever needs a value longer copies it, usually the key.

### 4.4 Long lists

Up to some 10,000 rows, the app takes everything. Above that, `window:` in the query names a column for a range:

```rust
AllEvents() -> EventRow { key: (space, id), order: at, window: at }
```

The library then asks only for the range around the visible part, and moves it while scrolling. The macro adds the condition for the range to the SQL. `order:` must begin with the same column, which cannot be `NULL`. A total and a query with `LIMIT` need no `window:`, also over a `large` table. The scroll bar needs the total number, which comes from a second query with `COUNT(*)`.

### 4.5 Views in the app

The library contains fdb's SQL and DBSP parts without storage. They are the crate `fdb-query` ([specification](../../fdb/specs/crates.md), [how to use it](../../fdb/docs/RUST_API.md#views-without-a-database-localrs)). A view in the app reads live queries and staged changes instead of tables:

```rust
local_view! {
    Found(text: String) -> FoundRow { key: (space, id), order: pos }
    = "SELECT space, id, title, pos FROM OpenTasks WHERE title ILIKE '%' || $text || '%'"
}
```

- **Input** is the bundle from the store. It contains rows added and removed, which is what DBSP expects. Staged changes by key enter the same way, so a total can include a form that is not committed yet. A view cannot read a table directly, because the app does not have its rows.
- **Staged changes show in lists:** queries over one table whose rows contain its key, as far as the parameters do not say it already. A changed row stays in its list until the commit, even if `WHERE` no longer applies, as [on the screen](frt_ui.md#46-edits-by-the-user). A new row is in the list only if `WHERE` applies. Totals, joins and queries with `LIMIT` from the store show only what is saved. A view over a list can compute the same with the staged changes.
- **Result** is a `LiveTable` like any other. All views of a frame are computed from the same version. A `LocalViewSet` has the live queries and the views over them, and moves them to the next version together.
- **A new parameter,** such as the next letter in a search field, computes that view again from the rows in memory. Only changes of the data are incremental. A slow view can be computed on a second thread (`prepare_params`). Until it is ready, the one with the old parameter follows all changes. **Search fields should do that:** over 10,000 rows, a search that finds 1,000 needs 2 ms, but one that finds 8,000 needs 5 to 8 ms, and the first letters of a search find the most.
- **Joins and sums keep state** in the app's memory and count toward its limit. Large ones belong in the store. Creating a view needs up to three times as much memory as keeping it, or more for sums.
- **If a change fails,** for example because the memory is used up, the view stays as it was but now misses this change. It must be created again before it shows new data (`rebuild`). Views that read it wait until then and keep their rows too. If two rows have the same key, the view ends, because its `key:` is wrong.
- **Rights do not change.** The app computes only with rows that it was given.

With 10,000 rows, a search is created in 2 to 6 ms and a join in 20 to 24 ms. A change of one row takes less than 0.1 ms, together with the live query ([appendix A](#appendix-a-measurements)). So a new parameter for a join does not fit into a frame. Live tables and commands add about 5 MB to a program, and the first view in the app another 16 MB.

## 5. Commands

A command is one user action. It collects changes in a **staging area**, and they are committed together as a single transaction.

```rust
#[command(done_when = Confirmed)]
fn claim_task(tx: &mut Stage, id: TaskId, me: UserId) -> Result<()> {
    let task = tx.tasks().get(id)?;
    ensure!(task.owner().is_none(), "already taken");
    tx.tasks().update(id, |t| t.owner(Some(me.id)))?;                        // by key
    tx.sql("INSERT INTO history (task, who) VALUES (?, ?)", (id.id, me.id))  // or SQL
}
```

`#[command]` creates the type `ClaimTask { id, me }`, which contains only data. The values of a statement can also have names: `tx.sql("DELETE FROM tasks WHERE space = $id.space AND id = $id.id")`. For a `?`, the macro must see the type of the value. So it is a parameter of the command, `let value: i64 = ...` or `value as i64`. A constant can be in the SQL itself.

### 5.1 How it runs

1. The library runs the function on the thread for commands, one after the other. The UI never waits for it.
2. `get` asks the store for the saved row, about 0.03 ms per call. Each column that the function reads is noted with its value. A second `get` of the same row returns the same values, so that the conditions fit together.
3. Nothing is written yet. `update` and `sql` only add to the staging area.
4. When the function ends, the area is committed as **one** change batch. The noted values become `expect`, for the rows that the command changes. If the function returns an error, the area is dropped.

The store then checks them again within its transaction. So it does not matter if something changed in between: the answer is a conflict, never a wrong write.

**A row that is only read is not checked.** The store asks for the right to change a table before it checks a row, and most commands do not have that for everything they read. If the result depends on such a row, the command says so: `tx.expect_unchanged(&list)?`.

**`get` does not know what an SQL statement of the same area will do,** because only the store knows. Conditions for a row that a statement might change are checked before it.

**The app cannot confuse intent and effect:** adding is written as `tx.tasks().add(id, |t| t.votes(), 1)`, or in SQL as `SET votes = votes + 1`. That never conflicts, while `t.votes(6)` means exactly 6. It is a function and not a field, so that setting a column to the value that it already has also counts as a change.

**A new row** is `NewTask::new(space, id, title)`, with the columns that the table demands. The others have setters: `NewTask::new(…).votes(3)`. Columns that are not set get the default of the table, and need no right. The same area can change the new row afterwards, but only in columns that it was given. The store sees one new row at the end, so a default that `update` changes would need the right to insert it, and no mark says that. The command gets an error then, in every test and not only in an installed app.

**Staging over a longer time.** A form or an editor keeps its area open over many inputs and commits when the user confirms:

```rust
let stage = cx.stage::<TaskForm>(key);     // survives until commit or drop, also as a draft
stage.tasks().update(id, |t| t.title(text))?;
stage.commit()?;                           // everything, as one transaction
```

After a conflict, the area keeps its changes, so that the user can still see them. Many changes of the same row become one step, so an area does not grow with every input. SQL works only in a `#[command]`, because only that can check it.

Each area is separate, so two forms can be committed independently. Changes by key are shown on top of the saved data at once ([UI](frt_ui.md#46-edits-by-the-user)). The effect of an SQL statement is known only to the store: it shows after the commit, or before it with `stage.preview()`.

**SQL is checked when the app is compiled** and is part of the package, like the queries. Statements that an app puts together at run time need the extra right for own SQL.

### 5.2 What can come back

| Result | What the library does | What the app can do |
| --- | --- | --- |
| Saved | Nothing more | |
| Conflict | Shows it to the user: what they wanted, and what is there now | Allow repeating with `#[command(retry)]`. The library then runs the function again with the new values, at most three times, before it asks the user |
| `ensure!` failed | Shows the text at the element that started the command | Handle it |
| Rejected | Shows the reason | Handle it |
| Waiting for `done_when` | Shows "Waiting for Bob and Eva" after two seconds | Draw it differently |

**`Confirmed` can be taken back in one case:** if the home of a space is lost and an owner [names another one](frt_sync.md#65-changing-the-home) without it. The app is told which changes are open again.

**Repeating is off by default.** Whoever switches it on states that the checks in the command are complete. Such a command must have no effects outside of `tx`, because it can run several times. `frt check` lists commands that could be repeated but never check anything.

### 5.3 Undo

The answer to a change batch contains the reversed batch. The library keeps the last hundred per pane. **Undo is a new change**, with the values that the first one wrote as precondition. If Bob has changed the same field since, undo reports a conflict instead of removing his work.

## 6. State that is not shared data

| Kind | In code | Where it is |
| --- | --- | --- |
| Draft | `cx.draft::<TaskForm>(key)` | Table in the private space, saved after 0.5 s without input, and once per second during continuous typing |
| Session | `cx.session(Scroll)` | The same |
| Frame | `cx.state(Hover)` | Memory only |

When the app is hidden, it gets [100 ms](frt_broker.md#62-hiding-and-freezing) to save. The library does that alone. An app that is ended and started again shows the same screen with the same drafts.

**Apps with a model of their own,** such as editors and games, keep it in memory and save steps or snapshots. The library offers a table of steps with automatic snapshots. For text that several people edit at once, see [merging](frt_sync.md#73-text).

## 7. Other apps and files

```rust
cx.request::<select::Object>().send(ObjectRef { model, part });   // to the connected pane
let file = cx.pick_file(&["csv"]).await?;                          // the user chooses
let model = row.model().open()?;                                   // large object, read in place
```

- What arrives from another app is checked for form by the generated code. **The meaning is up to the app.** A received key can point to anything.
- `open()` returns a `&[u8]` over the file. Nothing is loaded before it is read.

## 8. What can go wrong

The library handles most of it. These cases reach the app, and the compiler demands an answer to those marked with `Result`:

| Case | Library | App |
| --- | --- | --- |
| Too many changes waited | Loads a snapshot, keeps scroll position and focus | Notices nothing |
| Store ended | [Connects again](#25-threads-and-the-connection-to-the-store), repeats changes that had no answer | Notices nothing |
| Store busy | A command tries again for 170 ms | Gets `Busy` afterwards |
| Right revoked | Empties the affected lists and explains why | Can offer something else |
| Row deleted while it is displayed | Shows it in grey ([4.4](frt_ui.md#44-when-rows-move-under-the-pointer)) | |
| Reference leads nowhere | `Option` in the row type | Must decide what to show |
| [Server](frt_server.md) cannot be reached | Marks the pane as offline, keeps drafts | |
| GPU process ended | Reports "device lost" | Creates its 3D resources again |

## 9. Testing and tools

**Tests** start a real store in a temporary folder, without a window and without the broker:

```rust
#[frt::test]
fn two_people_claim_the_same_task(t: &mut Test) -> frt::Result<()> {
    let (ana, bob) = t.two_devices("Project X");  // Ana's device is the home
    let id = TaskId { space: ana.space, id: 1 };
    ana.run(CreateTask { id, title: "Paint".into() })?;
    t.settle();                                   // everything has arrived

    t.disconnect(&bob);
    ana.run(ClaimTask { id, me: ana.id })?;
    bob.run(ClaimTask { id, me: bob.id })?;
    t.connect(&bob);
    assert_eq!(t.conflicts(&bob).len(), 1);       // Ana was first
    Ok(())
}
```

**Each device has a real store with real keys,** and the devices exchange the real messages. Only the network and the clock are simulated. Time passes only when the test says so, so without `settle` the other device still shows the older rows.

| Call | Does |
| --- | --- |
| `device(person)`, `two_devices(space)`, `invite(space, person, role)` | A person has one device. `invite` is a real join with a copy of all rows |
| `run`, `table`, `read` of a device | The same as in the app |
| `disconnect`, `connect`, `stop`, `start`, `wait(time)`, `settle()` | What the test wants to happen. `settle` lets time pass until nothing is on its way and nobody waits for a certain moment |
| `conflicts(device)` | The commands that finally did not count, with their values and the reason. It settles before |
| `state(device)` | The [state of the space](frt_sync.md). It settles before |
| `set_role`, `remove` | What the home decides about a member |
| `always(rule)` | A rule that is checked after every message |
| `same_everywhere()` | All devices have the same rows. This happens at the end of each test by itself, after everybody is connected, unless the test calls `may_end_different()` |
| `app::<Reports>(&ana)` | Another app at the same store, with the needs that it names. So a developer notices a missing right |

**`#[frt::test]` runs each test 20 times,** `#[frt::test(runs = 1000)]` or `FRT_RUNS=1000` more often. The first run is always the simple one. In all others, something is disturbed: time passes between two lines, messages come later or twice, connections break for a moment, stores end and start again, and clocks are wrong by up to a day. Most runs disturb only a little.

- **A disturbance never contradicts the test.** A device that the test has disconnected or stopped stays so. But between two lines, everything can happen: whoever needs that a message has not arrived yet must disconnect the device.
- **`t.shuffle()`** in a test means that everything before it stays undisturbed.
- **A run that fails is made as short as possible,** until each remaining disturbance is necessary. Its story says what happened, and how to repeat exactly this run:

```text
looks_whether_a_title_is_free failed in run 2 of 1000

  Ana          create_task(id: TaskId { space: 1, id: 1 }, title: "Paint")   saved as 1
  Ana -> Bob   log 1                                                         arrives 868 ms later
  Bob          create_task(id: TaskId { space: 1, id: 2 }, title: "Paint")   saved as 1
  assertion `left == right` failed: two tasks have the same title, left: 2, right: 1        tests/claims.rs:203

Repeat: FRT_SEED=0x293038df cargo test looks_whether_a_title_is_free
```

**`frt test`** runs `cargo test`, shares the runs of a test between several processes, and writes a summary. `--runs 1000` and `--seed 0x293038df` do the same as the variables. The result does not depend on the number of processes.

Clicks and texts will be simulated through the element tree.

| Command | Does |
| --- | --- |
| `frt new`, `frt build`, `frt test` | Create, build and sign, test |
| `frt key` | Shows, backs up and restores the [key of the publisher](#22-the-key-of-the-publisher) |
| `frt run` | Starts the app in the real sandbox and restarts it when a file changes. State survives, because it is in tables |
| `frt inspect` | Shows for a running app: live queries, waiting changes, cost of each commit, redrawn areas, refused system calls |
| `frt check` | Compares the schema with the last published version, tests the migration on random data, and lists expensive queries |

**`frt run` uses the same sandbox as real use.** Otherwise developers would notice missing rights only at their users.

### 9.1 Developers outside the team

Apps are written in Rust, also by people outside the team, from the first release on. Until then, everything may change. With it, these promises begin:

| Promise | How it is kept |
| --- | --- |
| **An installed app keeps running** after an update of the runtime | Channels have versions, and only the interfaces count, not the library. The runtime answers all versions since the first release ([IPC](frt_ipc.md#33-versions)) |
| **The library follows semantic versioning** | A tool compares the public functions with the last release and stops the build if one is missing |
| **SQL keeps its meaning** | The queries of all known packages are a test for every new version of fdb |
| **Errors explain themselves** | Each error of `live_query!`, the manifest and the sandbox names the cause and a way to fix it. A refused system call is reported as such, not as a crash |
| **Everything needed is documented** | A guide from an empty folder to a shared app, a reference, and three example apps that are tested with every build |

The library must therefore contain no secrets and no checks that protect anything: whoever writes an app can replace it.

## 10. Order of work

| Step | Content | Done when |
| --- | --- | --- |
| **A1** | `live_query!`, `LiveTable`, `local_view!`, commands, without UI. Needs the [split of fdb](../../fdb/specs/crates.md) | For random bundles, a `LiveTable` always equals the query, and a view in the app equals the same query in fdb. A wrong column name does not compile |
| **A2** | `frt test` with two devices, `frt build` | The example above passes in 1,000 shuffled runs |
| **A3** | Drafts, session, undo, repeating | Ending the app at any moment loses at most the last second of input |
| **A4** | `frt run`, `frt inspect`, `frt check` | A new developer builds the task list from this document within a day |
| **A5** | Guide, reference, examples, stable versions | Somebody outside the team builds and installs an app without asking a question. An app from the first release runs on the newest runtime |

A1 belongs to step 1 of the [runtime design](frt_design_v1.md#13-order-of-work), A2 to step 2, A3 and A4 to step 3. A5 comes before the first release, after step 4.

## 11. Decided

- Apps are written in Rust, also by outside developers.
- Changes are staged and committed as one transaction, by key or with SQL.
- DBSP runs in the app from the first version on.
- After a conflict, a command is repeated only if the app allows it.

## Appendix A: measurements

Made on 2026-12-26 on an i7-1165G7 with `cargo run --locked --release -p frt-sim --example app_times`. The computer was 92 to 96 % idle. Each number is the median of 20 to 500 rounds, and the highest of three such runs. The slowest of 20 rounds was mostly 1.1 to 2.4 times as slow, and up to 7 times for a single row.

**A `LiveTable`** with a key of two numbers, a text of 28 to 37 bytes, a `bool` and two numbers. All rows are in Arrow columns.

| Rows | Snapshot | 1 row | 100 rows | 1,000 rows | 10,000 rows | Row at a position | Position of a key |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 2,000 | 0.25 ms | 12 µs | 0.14 ms | 0.7 ms | | 0.07 µs | 0.09 µs |
| 10,000 | 0.9 ms | 7 µs | 0.09 ms | 0.8 ms | 8.6 ms | 0.09 µs | 0.14 µs |
| 100,000 | 12 ms | 8 µs | 0.20 ms | 1.5 ms | 14 ms | 0.13 µs | 0.25 µs |
| 1,000,000 | 172 ms | 15 µs | 0.33 ms | 3.2 ms | 29 ms | 0.38 µs | 0.87 µs |

All rows move here. If they keep their place in the list, it takes about half as long. When a batch is mostly unused, copying its last 2,047 rows takes 0.3 ms.

**Views over 10,000 rows.** The times for changes include the live query, which alone needs 9 µs for one row and 0.1 ms for 100.

| View | Create | 1 row | 100 rows | 1 staged row | Memory |
| --- | --- | --- | --- | --- | --- |
| `ILIKE`, finds 1,000 rows | 1.9 ms | 0.02 ms | 0.2 ms | 0.05 ms | 0.2 MiB |
| `ILIKE`, finds 8,000 rows | 5.5 ms | 0.05 ms | 0.3 ms | 0.02 ms | 1.6 MiB |
| Filter, 7,500 rows | 6.9 ms | 0.07 ms | 0.4 ms | 0.08 ms | 1.5 MiB |
| Sums of 50 groups | 6.1 ms | 0.09 ms | 0.35 ms | 0.03 ms | Below 0.1 MiB |
| `LIMIT 50` | 8.1 ms | 0.04 ms | 0.5 ms | 0.06 ms | 2.3 MiB |
| Join with 50 lists | 24 ms | 0.08 ms | 0.6 ms | 0.09 ms | 4.7 MiB |
| Total of the first search | 0.5 ms | 0.02 ms | 0.3 ms | 0.06 ms | Below 0.1 MiB |

**Commands** with 10,000 rows in a store in the same process, which does not wait for the disk:

| Command | Time |
| --- | --- |
| Read a row | 0.09 ms |
| Read, check and update by key | 0.53 ms |
| Add to a column by key | 0.41 ms |
| The same in SQL | 0.43 ms |
| Read, check and update without a store, so only the library | 1 µs |

**Size of a program,** release build without symbols: 0.35 MB if it does nothing, 5.3 MB with a live table and a command, and 21.2 MB with a live table and a view.

**Compile time** of a small app after a change in `schema.sql`, or in its code: `cargo check` 0.2 s, a debug build 5.6 s. Nearly all of the latter is linking the 276 MB with debug information, on a network drive.

**Not included:** bindings, layout, and the way between processes.

**Through the channels,** with a store in its sandbox and 10,000 rows, measured on 2026-12-30 in a virtual machine on an i5-1240P ([results](../plans/app_a2_results.md#phase-h--measure-and-decide)):

| | Median | p99 |
| --- | --- | --- |
| Read a row | 0.13 ms | 0.37 ms |
| A command, until its row is in the `LiveTable` | 4 ms | 12 ms, of which the disk alone needs 6 to 9 ms |
| The same without a disk | 1.6 ms | 6.7 ms |
| `take` in the UI thread, waiting included | 0.16 ms | 0.3 to 2 ms |
