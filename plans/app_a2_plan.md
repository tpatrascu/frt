# Implementation plan: `frt build` and tests with two devices

- **Specification:** [library for apps](../specs/frt_app.md), sections [2](../specs/frt_app.md#2-an-app) and [9](../specs/frt_app.md#9-testing-and-tools), and step A2 of its [order of work](../specs/frt_app.md#10-order-of-work). Packages: [broker](../specs/frt_broker.md#31-content)
- **Depends on:** phases A to C: A1 and B2, which are built, so they **can begin now**. Phases D and E: [phase C of Y3](sync_y3_plan.md#7-c--the-store-signs-sends-and-receives). Phase F: [phase D of S2](store_s2_plan.md#8-d--regions-and-channels)
- **Overlaps:** `frt-app` with A3. Phase A of Y3 renames `Person`, which a test of `frt-app` uses
- **Results:** are in [app_a2_results.md](app_a2_results.md). All phases are built. Of point 6 of phase F, `frt-b1-app` still has to be replaced once Y3 is merged
- **Decisions:** [D1 to D9](#4-decisions) were accepted on 2026-12-28, D2 and D3 with changes
- **Waiting on you:** nothing. The [four limits of phase H](app_a2_results.md#decisions-of-phase-h) that were exceeded are decided

## 1. Goal

A developer writes an app, tests it with two people who are not always connected, and gets one signed file that the broker installs.

**Done when**

- the example of the [specification](../specs/frt_app.md#9-testing-and-tools) passes in 1,000 shuffled runs, in less than a minute,
- a mistake in an app that shows only with a certain order of messages is found, and the report says in words what happened,
- the same seed gives the same run,
- `frt build` turns a folder into a package that the broker installs, with exactly the needs that the program has, without the developer listing them,
- an app talks to the store through a channel, and all its tests give the same results as with a store in the same process,
- every planted mistake of [phase G](#11-g--prove-that-it-holds) is found.

| Part of this step | Not part of it | Comes in |
| --- | --- | --- |
| `frt new`, `frt build`, `frt test`, `frt key` | `frt run`, `frt inspect`, `frt check` | A4 |
| `#[frt::test]`, two or more devices, shuffling | Clicks and texts through the element tree | A4, with U2 |
| The app's end of the channel to the store | Drafts, repeating after a conflict | A3 |
| Reading a row with only the columns that are used | Migrations between schemas | S3b |
| Needs from queries and commands | Needs for other apps, connectors, 3D | B5, B6, U4 |

| Phase | Content | Depends on |
| --- | --- | --- |
| **A** | The tool, a new project, the key | |
| **B** | What a program needs, read from the program | A |
| **C** | Package, checks, signature | B |
| **D** | Tests with two devices | Y3 C |
| **E** | Shuffling | D |
| **F** | The channel to the store | S2 D |
| **G** | Random runs, planted mistakes | A to F |
| **H** | Measurements and decision | G |

## 2. What was checked beforehand

**How does `frt build` learn what an app needs?** Queries are known to the macros. But a command that changes a row by its key records nothing: `CommandInfo` contains only its SQL statements, and `tx.tasks().update(id, |t| t.done(true))` is ordinary Rust. I tried two ways to read it from the finished program, without starting it.

| Trial | Result |
| --- | --- |
| Entries marked with `#[used]` in a section of the program, from the app and from a library, for queries and commands | All of them are in the program, debug and release, also in code that is never called. The order changes between builds |
| **A small mark that each generated setter refers to.** Nine setters, five of them used: directly, in a closure, in a boxed closure, in a generic function, behind a condition | **In a release build with `lto = "fat"` and one unit: exactly these five.** All nine in a debug build, seven of nine without LTO |

So the linker answers the question. **It never lists too little.** A build that is not a release build lists too much, and `frt build` always makes a release build.

**Queries must work like the setters.** With `#[used]`, as in the first trial, a query that nobody calls would add a need, for example one from a library. So [D2](#4-decisions) leaves it out. That this works for whole entries is not tried yet, see below.

**In the code**

| Fact | Consequence |
| --- | --- |
| A test with a real store takes about **37 ms**: open, install, write, compare, delete (16 tests in 0.6 s, one after the other, in memory) | 1,000 runs with two devices are about 75 s on one core, and 12 s on seven |
| The adapter for the store in the same process builds one query per table that reads **all** columns. An app that may not read some of them cannot be installed | The query is built from the marks of the getters instead |
| `queries.sql` has queries, live queries (`-- live 0: …`, since phase D of S2), statements and indexes. The first three are numbered separately in each database | The build only writes them. [D3](#4-decisions) numbers in the same way |
| Statements are found by their text while the app runs | `frt build` gives numbers, and the program gets them at its start ([D3](#4-decisions)) |
| The installer has a check that runs in a sandbox (`StoreControl.Check`), and its checks are a library (`frt_store::app_schema`) | `frt build` uses the same function. What it accepts, the installer accepts |
| `frt-package` packs and signs folders already. Only tests use it | Used here |
| `done_when` other than `Saved` is only passed on | Tests can wait for `Confirmed`, as soon as Y3 reports it |

**From the plans of others**

| Fact | Consequence |
| --- | --- |
| Y3 has two or more real stores in one process, connected by a queue. The test decides about order, delay, loss, breaks and the clock | `t` is built on it |
| `SpaceState.refused` has the numbers of changes that did not apply, and `Submit` returns the number | `t.conflicts` |
| Only the home orders changes. "Ana was first" is only sure if Ana's device is the home | In a test, the first device is the home, unless it says otherwise |

**Not checked**

- Entries for queries without `#[used]`: whether the linker keeps exactly those that are used, and whether the program can still find its own list at its start. The symbols for the start and end of a section can keep all of it. Phase B begins with this.
- Whether a run can be repeated exactly. A store has several threads. Phase E begins with this.
- Marks with the linker `lld`. All trials used GNU `ld` 2.46.
- How long `lto = "fat"` takes with a complete app, UI included.

## 3. Structure

```text
frt/crates/
  frt/                    new: what an app depends on. Passes on frt-app, frt-ui, the macros
  frt-test/               new: Test, Device, the shuffler. Only for tests
    src/world.rs          stores, queue, clock
    src/choice.rs         where every random decision comes from. Pure
    src/shrink.rs         makes a failure short
    src/story.rs          what happened, in words
  frt-cli/                new: the program `frt`
    src/new.rs, build.rs, test.rs, key.rs
    templates/tasks/      the example of the specification
  frt-app/src/
    marks.rs              items and marks in the program
    remote.rs             the store behind a channel
  frt-app-macros/         marks in getters, setters, new rows; #[frt::test]
  frt-package/src/items.rs   reads the sections of a program. Nothing else understands them
```

**The path of a build:**

```text
frt.toml + src/ + schema.sql
  -> cargo build --profile frt-package
  -> read the sections .frt.items and .frt.needs of the program
  -> queries.sql, needs, manifest.toml
  -> the same check as the installer
  -> sign, write tasks-14.frt
```

### 3.1 `frt.toml`

```toml
[app]
name    = "Tasks"
version = 14

[database.tasks]
defines = "schema.sql"

[database.tasks.only]                 # narrower than the queries: a condition for reading
tasks = "not archived"

[rights]
optional = ["notifications"]

[reasons]                             # shown as a quotation in the prompt
"delete tasks" = "Removes finished tasks when you press Clean up"
```

**There is no list of needs.** The build writes it into the package, and shows what has changed since the last version:

```text
$ frt build
  needs    read tasks(space, id, title, done, owner)
         + update tasks(owner)                       new: claim_task, src/commands.rs:21
  queries  3 live, 1 other, 1 statement
  signed   ed25519:9f3c… (Tasks 14)
  target/frt/tasks-14.frt   6.1 MB
```

### 3.2 `Test`

```rust
#[frt::test(runs = 1000)]
fn two_people_claim_the_same_task(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");       // Ana's device is the home
    let task = ana.run(CreateTask { title: "Paint".into() })?.id();
    t.settle();                                        // everything has arrived

    t.disconnect(&bob);
    ana.run(ClaimTask { id: task, me: ana.id })?;
    bob.run(ClaimTask { id: task, me: bob.id })?;
    t.connect(&bob);

    assert_eq!(t.conflicts(&bob).len(), 1);            // waits until all is quiet
    t.same_everywhere();                               // both devices have the same rows
}
```

| Call | Does |
| --- | --- |
| `device(person)`, `two_devices(space)`, `invite(space, person, role)` | Real stores with real keys |
| `run`, `table(query)`, `read(query)` | As in the app |
| `disconnect`, `connect`, `stop`, `start`, `wait(time)` | What the test wants to happen |
| `settle()` | Until no message is on its way and no store has work |
| `conflicts(device)`, `state(device)` | From `SpaceState`, after `settle` |
| **`always(\|\| …)`** | A rule that is checked after **every** message, not only at the end |
| `shuffle()` | The same as `runs = …`, for a part of a test |

## 4. Decisions

**All accepted on 2026-12-28.** Two were changed: in D2, queries that nobody uses do not count, and D3 says exactly what is sorted.

| # | Decision | Why | Otherwise |
| --- | --- | --- | --- |
| **D1** | **A crate `frt` that apps depend on.** `frt-app` and `frt-ui` stay as they are inside | The spec writes `#[frt::app]` and `frt::Result`. One name, one version | Apps depend on three crates |
| **D2** | **Needs come from the program,** through the marks. **A query counts only if the program can reach it,** like a setter. `queries.sql`, the needs and the numbers all use this same list. `frt.toml` can only make the needs narrower or give reasons | Nobody has to keep a list up to date, and the prompt shows what is true. A query that nobody calls asks for nothing | The developer lists them, and the build compares. Correct too, but work after each change |
| **D3** | **Queries, live queries and statements get their numbers from their sorted texts,** separately for each kind and each database. With the same text, the types of the parameters decide. If these are the same too, it is one entry. The program computes the same numbers at its start | Nothing has to be written into the finished program, so it can be compiled again with the same result | A step after linking that changes the program |
| **D4** | **The first device of a test is the home,** and a test can say `home = bob` | Otherwise the example has two right answers | Choose at random. Then `conflicts` can only be tested for both together |
| **D5** | **Shuffling never contradicts the test.** It may delay, reorder between devices, repeat, break a connection for a moment, end and restart a store, and shift the clock. It never connects a device that the test has disconnected | A test says what must hold. Everything between the lines is free | Also change the order of the lines. Finds more, but most reports would be wrong |
| **D6** | **`#[frt::test]` alone runs 20 orders,** `runs = 1000` or `FRT_RUNS=1000` more. The first one is always the simple one, without disturbances | A normal `cargo test` stays fast, and everybody gets some shuffling without asking | Only one, until somebody asks |
| **D7** | **Tests are ordinary `cargo test`.** `frt test` only adds processes, a summary and the seed for repeating | Editors and existing tools work | A runner of our own |
| **D8** | **The key of the publisher is a file** `~/.config/frt/publisher.key`, readable only by its owner, protected with a password if the developer wants. `frt key backup` writes it as 24 words | The spec wants it to be created at the first use. Without a backup, there are no more updates | The keyring of the desktop. Not available on servers that build |
| **D9** | **`queries.sql` and the needs are also written into the project,** as `frt.lock` | A change of the needs is visible in a review. `frt build --locked` fails if it is not up to date | Only in the package |

## 5. A — The tool, a new project, the key

1. **`frt new tasks`** writes the example of the spec: schema, two queries, three commands, a screen, two tests. It compiles without a warning and its tests pass.
2. **`frt.toml`** is read with the strict parser of `frt-package`. Errors name the line and what would be right.
3. **`frt key`:** `new`, `show`, `backup`, `restore`. The first `frt build` creates one, and says once per week that there is no backup, until there is one. A file with wrong permissions is refused.
4. Until A5, the template refers to this repository with a path.
5. Moving the names: a crate `frt`, and the macros find it, also if the app has given it another name.

**Exit check.** `frt new`, `cargo test`, `cargo clippy` in an empty folder. A key survives backup and restoring. It appears in no output, no error and no file of the project, which a test searches for.

## 6. B — What a program needs

1. **First: do entries work without `#[used]`?** The trial of [section 2](#2-what-was-checked-beforehand) again, with queries: used directly, in a closure, in a generic function, only in a library, and never. A release build must keep exactly those that are used, and the program must find the same list at its start. If not, decide how to go on before anything else is built on it.
2. **Items** (`.frt.items`): one entry per query, live query and SQL statement, with name, text, parameters, place in the source. The code that runs a query refers to its entry.
3. **Marks** (`.frt.needs`): each generated function refers to its own.

   | Function | Mark |
   | --- | --- |
   | `task.title()` on a row from `get` | Read `title` |
   | `t.title(…)` in `update`, `add` | Update `title`, read `title` |
   | `NewTask::new(…)` and its setters | Insert these columns |
   | `delete(id)` | Delete |
   | A live query, a query | Read its columns, also those in conditions. From the items |

4. **`items.rs`** reads them with a small ELF reader. The program can come from a stranger's build, so the reader checks every length, like all our formats.
5. **The query for reading one row** contains the key and only the columns that some command reads. `get` returns a row whose other columns cannot be asked for, because no code does.
6. **`SELECT *` is refused** by the macros in queries of an app, if it is not already. A column that is added later would otherwise become a need by itself.
7. The profile `frt-package` is release with `lto = "fat"`, one unit, `strip`. If the marks and the queries do not fit together, the build stops: that means another linker or profile.

**Exit check.** For the app of the tests, the needs are exactly the list that I wrote by hand. In 50 variants with one more or one less setter, getter or query, exactly this need changes. A query that nobody calls, in the app or in a library, changes neither the needs nor `queries.sql`. Two queries with the same text and other parameter types get two numbers. The same program built twice in different folders gives the same list, and with D3 the same numbers.

## 7. C — Package, checks, signature

1. **Write `queries.sql`,** with `-- live N: …` for live queries. The reader in `frt-broker/src/queries_file.rs` knows them since phase D of S2, and must read exactly what was written.
2. **`frt.lock`** ([D9](#4-decisions)) and the report of what has changed, with the commands that need it.
3. **Check** with the same function as the installer, with a grant that contains exactly the needs. An expensive query gives a warning ([store](../specs/frt_store.md#41-at-installation)).
4. **Sign and write.** The version must be higher than that of the last package in the folder, or `--again`.
5. **The same source gives the same package:** paths are removed (`--remap-path-prefix`), no times. `frt build --verify other.frt` compares.
6. **Hints, not errors:** no test, a need without a reason that people will ask about (`delete`), a program above 30 MB.

**Exit check.** The package is offered, accepted and started by the broker of B3, with the page of B2 and exactly these needs. 200 broken projects each give an error with a line and no package. Two builds in different folders have the same hash.

## 8. D — Tests with two devices

1. **`world.rs`:** a store per device in a folder of its own, in memory, without `fsync`. Keys, spaces and roles as in Y3, through the same calls as the broker.
2. **`Device`** gives an app the same `Backend` as always. So a test uses commands and live tables, not something similar.
3. **`settle`:** no message in the queue, no store with work, no timer that is due. The clock then jumps to the next timer. After 10,000 steps without rest, the test fails and says who keeps sending.
4. **`conflicts`** returns the command with its values and the reason, not just a number. `Submit` gives the number of the change, and the test library remembers which command it was.
5. **`same_everywhere`** compares all tables of the space, after `settle`. It runs at the end of each test by itself. A test can switch that off.
6. **Several apps** on one device, with different needs, are possible: `t.app::<Reports>(&ana)`. That is how a developer notices a missing right.

**Exit check.** The example passes. Without `settle`, reading shows the older state, as in real life. A test with three people, one of them only a reader, passes too. 100 tests in parallel do not disturb each other.

## 9. E — Shuffling

1. **First: is it repeatable?** All random numbers, times and orders come from `choice.rs`. A store must not decide anything by which of its threads is faster. The run writes down each message with its hash. The same seed 1,000 times has to give the same list.
2. **If that fails** because of threads in the store: the test waits after each message until the store has nothing left to do. That is slower, but always possible.
3. **Choices:** which message is next, delay, repeat, break and reconnect (what was on its way is lost), end a store at a point between two messages and open it again, a clock that is wrong by up to a day, a store that is slow. Some runs disturb a lot, most only a little.
4. **Making it short:** if a run fails, leave out disturbances, one half first, until each remaining one is necessary. At most 10 s.
5. **The story:**

   ```text
   two_people_claim_the_same_task failed in run 317 of 1000

     Ana   claim_task(id: 1)            saved as 2
     Bob   claim_task(id: 1)            saved as 1, not connected
     Bob   connects
     Ana   -> Bob   log 2               arrives twice
     Bob   ends and starts again
     assertion failed: left: 2, right: 1        tests/claims.rs:14

   Repeat: FRT_SEED=0x3f9a21 cargo test two_people_claim_the_same_task
   ```

6. **Several processes:** `frt test` splits the runs. The result does not depend on their number.

**Exit check.** The example passes in 1,000 runs in less than a minute. Ten apps, each with one typical mistake (reads without checking, counts by reading and writing, expects the order of messages, takes its own change for confirmed, …), are found within 1,000 runs, 9 of them within 100. The story of each has at most 10 lines.

## 10. F — The channel to the store

1. **`remote.rs`** implements `Backend` over the channels of S2: reading a row, submitting, previews, groups of live queries, regions that are used in place.
2. **Threads** as in the [spec](../specs/frt_app.md#2-an-app): UI, channels, commands. The UI thread never waits for the store.
3. **`Busy`** is new for the library: a command waits 20, 50 and 100 ms and then gives up. Before, it failed at once.
4. **If the store ends,** calls end with `Closed`. The library connects again when the broker says so, and `LiveTable`s keep their rows until the first bundle.
5. **Same tests, both ways:** `FRT_STORE=process cargo test` runs all tests of `frt-app` with a store in another process, in the real sandbox.
6. The app of B1 and B2 (`frt-b1-app`) is replaced by one that is written with `frt`.

**Exit check.** All 16 tests with a store and the random runs of A1 have the same results both ways. An app that was built with `frt build` runs in the real sandbox and changes a row.

## 11. G — Prove that it holds

1. **Random runs (`--test app-world`):** random small programs made of ten commands and three queries, 2 to 4 devices, all disturbances. A slow model says what must come out, and `t` has to agree: conflicts, rows, state. 20,000 runs.
2. **Random projects** for `frt build`: tables, queries and commands are generated, together with the needs that they must have. 300 of them, because each has to be compiled.
3. **Hostile inputs:** changed sections in a program, 100,000 cases. A `frt.toml` with everything that TOML can do.
4. **Planted mistakes,** each in a copy of its own, plus an unchanged one:

   | # | Mistake |
   | --- | --- |
   | 1 | Leave out the mark of a setter |
   | 2 | Forget columns that occur only in a condition |
   | 3 | Take the needs from a debug build |
   | 4 | Number queries in the order of the program |
   | 5 | Check with more rights than the package names |
   | 6 | Sign before the check |
   | 7 | Print the key in an error |
   | 8 | `settle` ends while a timer is due |
   | 9 | `conflicts` counts changes that are only waiting |
   | 10 | Use the real clock at one place |
   | 11 | Connect a device again that the test has disconnected |
   | 12 | Lose a message instead of a connection |
   | 13 | Leave out a disturbance that was necessary |
   | 14 | Pass a test although `same_everywhere` could not run |
   | 15 | Give a region back while a table still reads it |
   | 16 | Repeat a command after `Busy` that was saved |

**Exit check.** All runs and tests pass, all 16 mistakes are found, and the unchanged copy has none.

## 12. H — Measure and decide

In a release build on this computer.

| | The design has to change before A3 if |
| --- | --- |
| The example, 1,000 runs, all processors | More than 60 s |
| `cargo test` of a new project, second time | More than 10 s |
| A seed that does not repeat | One |
| Finding and shortening a failure | More than 15 s |
| `frt build` of the example after a change | More than 60 s |
| The package of the example, without UI | More than 10 MB |
| Reading a row through the channel | More than 0.5 ms (p99). It was 0.2 ms until the [decision](app_a2_results.md#decisions-of-phase-h) on 2026-12-30 |
| Command, through the channel, until the row is in the `LiveTable` | More than 8 ms (p99) |
| Additional time in the UI thread compared with a store in the same process | More than 0.1 ms per bundle |

Then write `app_a2_results.md` and correct the specs: [app library](../specs/frt_app.md) (2, 9, `frt.toml`, marks), [broker](../specs/frt_broker.md#31-content) (`-- live`, reasons) and [store](../specs/frt_store.md#41-at-installation).

## 13. Checks for every phase

```sh
cargo update fdb
cargo fmt --all -- --check
cargo clippy --locked --all-targets
cargo test --locked --all-targets
cargo test --locked -p frt-app --features in-process-store
cargo run --locked --release -p frt-sim -- --test app-views --runs 2000
cargo run --locked --release -p frt-sim -- --test app-world --runs 2000   # from E
```

- Nothing in a test uses the key of the developer who runs it, or writes to `~/.config`. Tests set another folder.
- `frt-test` is never part of a package. `cargo tree` checks this.
- Each phase leaves everything passing and is one commit.

## 14. Main risks

| Risk | Where it shows | Response |
| --- | --- | --- |
| Another linker or a new compiler keeps marks that nobody uses | B | Then the prompt shows too much, never too little. The 50 variants find it with each new version |
| Runs cannot be repeated because of threads in the store | E | Wait after each message. At worst a setting of the store that does everything in one thread, only for tests |
| `lto = "fat"` makes `frt build` slow | H | Only packages need it. `frt test` and later `frt run` do not |
| Shuffling reports things that can never happen | E | Each disturbance has a counterpart in the random runs of Y3 |
| The interface of `t` changes when apps with a UI exist | A4 | Everything here is V1 and may change |
| Y3 or S2 take longer | D, F | A to C do not wait for them, and are useful for every test app of the runtime |
