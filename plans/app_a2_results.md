# App library A2 results

Belongs to the [plan](app_a2_plan.md) and the [app library specification](../specs/frt_app.md). All phases are described here. Four limits of phase H are exceeded. What follows from that was [decided](#decisions-of-phase-h) on 2026-12-30.

## Phase A — Tool, new project, key

### Choices

- **[`frt`](../crates/frt/src/lib.rs)** passes on the library, the macros, and the elements as `frt::ui`. The macros write a place for the name of the library and [replace it at the end](../crates/frt-app-macros/src/library.rs), so an app can rename the crate. The feature `ui` can be switched off for programs without a window.
- **`#[frt::app]` makes a `main` that connects to the broker** and waits until the connection ends. Nobody shows its panes yet, because that needs the UI service of U2. `App::open` builds a pane without a window, so that tests can use it.
- **The parser of `frt-package` reads `frt.toml` and `manifest.toml`.** Both have the same subset of TOML. An error names its file, its line, and what would be right.
- **`[reasons]` is also a section of the manifest**, because the prompt needs it. The broker does not show it before B4.
- **[`frt-test`](../crates/frt-test/src/lib.rs) already has a device with a real store**, although the plan has it in phase D. The two tests of the example need it. A test cannot connect two devices yet.
- **[The key](../crates/frt-cli/src/key.rs) is a text file with mode 0600.** It is written under another name first and then linked, so that it is never there in part and never replaces another one. With `--password`, Argon2id (64 MiB, 3 rounds) and XChaCha20-Poly1305 protect it. The public key is part of what is protected, so nobody can exchange it unnoticed.
- **An error about the words of a backup names only the position** of a wrong word, because the word could be right.
- `KeyFolder` follows `XDG_CONFIG_HOME`. The tests set it to a temporary folder and `HOME` to a path that cannot exist, so a mistake in them fails instead of touching the key of the developer.

### Verification

- [A new app](../crates/frt-cli/tests/new.rs) in an empty folder passes `cargo fmt --check`, `cargo clippy` with all warnings denied, and its own two tests. A second test renames the library.
- [The key](../crates/frt-cli/tests/key.rs) is the same after backup and restore, also with a password. The test searches all output, all errors, the locked file and the folder of the app for parts of the secret, as hexadecimal digits, as numbers and as words.
- [`frt.toml`](../crates/frt-package/tests/project.rs): 29 mistakes, each with its line and the hint, and 20,000 changed files without a panic.
- **All tests of the workspace**, `fmt`, `clippy`, the documentation, `frt-app` with a store in its process, and 2,000 runs of `app-views` pass, with one exception: `a_hidden_app_is_frozen_when_it_is_ready_or_after_its_time` in the broker missed its limit of 110 ms by 2 ms next to the other tests of its program. It passes three times in a row alone, and is [known](store_s2_results.md) to depend on the load. The program of the commit before this phase fails in the same test, three times out of three.
- The tests of `frt-store`, `frt-sync` and `frt-sim` ran in a release build. In a debug build, next to each other, tests that measure time failed here, and three simulations took over 25 minutes, as in [A1](app_a1_results.md).

## Phase B — What a program needs

### Choices

- **The trial of point 1 succeeded.** With fat link-time optimization and one unit, a program has exactly the items of the code that it can reach: used directly, in a closure, in a generic function or from a library. The program finds the same list at its start.
- **Items and marks share one section**, `frt_items`, instead of `.frt.items` and `.frt.needs`. A name without a dot lets the linker give the program the start and the end of the section. [`frt-items`](../crates/frt-items/src/lib.rs) has the format, and both the program and the [reader for files](../crates/frt-package/src/items.rs) use it.
- **`frt build` sets the profile itself**, so a changed `Cargo.toml` cannot make the list too long. One item belongs to code that nobody can reach. If it is in the program, the build stops.
- **An item names its database by the hash of the schema.** A path would differ between the app and its libraries, and between two folders.
- **The columns of a query are found by trying:** [each column is renamed in turn](../crates/frt-app-schema/src/used.rs), and fdb plans the query again. If the plan is not the same, the query uses the column. This has no list of SQL constructs that could be incomplete.
- **`NewTask` is built with `new` and setters**, and counters are functions (`|t| t.votes()`), because only functions can leave marks. A column with a default that is called `new` is refused, because its setter would have the name of the constructor.
- **A new row remembers which values it was given.** Changing a default with `update` in the same area is an error (`NotGiven`). My first attempt sent an insert and then an update, as the marks say. The store refused that, because fdb checks the finished row, and only the right to insert a column allows another value than its default. So an app would have failed only once it is installed.
- **`expect_unchanged` on a table that no command updates stops the build.** A batch that only checks rows needs the right to update them. Next to a change, the right to read is enough since 2027-01-01.

### Verification

- [One program with 52 tables](../crates/frt-cli/tests/needs.rs): two hand-written apps, and 25 variants of each with one getter, setter, query, condition, statement, counter or `delete` more or less. The needs of each table equal the list by hand. The plan has 50 programs. One program with a table for each checks the same, and takes minutes instead of hours.
- The same test has a query, a command and a function that nobody uses, and a library with an unused query. None of them appears. Two queries with the same text and other types have two numbers.
- The program prints its own numbers. They equal those that `frt build` finds in the file. The same app in another folder has the same list.
- A program without the profile is recognized.
- [Damaged files](../crates/frt-package/tests/items.rs) give an error and never a panic.
- [In a real store](../crates/frt-app/tests/in_process.rs), a new row with exactly the rights from the marks is saved, and with one less it is refused. The error for late values comes with every grant.
- **All checks as in phase A** pass, with the same exception in the broker, which passes three times in a row alone.

## Phase C — Package, checks, signature

### Choices

- **The writer of `queries.sql` is [next to its reader](../crates/frt-broker/src/queries_file.rs)** in the broker. It reads each query and the whole file again, and only returns a file that gives the same. [The manifest](../crates/frt-package/src/write.rs) is written in the same way.
- **The macros remove comments from SQL.** A line in it that begins with `--` would otherwise look like one of the lines between the queries. An app with a comment more or less now has the same package.
- **The check is the function of the installer,** `check_package`. It now says which query it is about, so `frt build` can name the query and its line. The conditions of `frt.toml` go through the same function before anything is compiled.
- **`frt.lock` is `queries.sql` with the needs above it,** as lines of text, so that a review shows single needs and queries. The version is not in it. Otherwise it would change with each release.
- **A reason for something that the app does not need is an error.** The installer refuses such a manifest anyway.
- **The version is compared with all packages of this app in `target/frt`** that have a valid signature of this key. A new file replaces an old one only as a whole.
- **All paths of the computer are replaced in the program,** also those of the compiler and of libraries: `/app`, `/cargo`, `/packages/frt`, `/rust`, `/target`. The options contain the folder of the app, so an app that is moved is compiled again completely.
- **`--verify` takes the publisher from the other package.** So anybody with the source can compare, without the key.
- **Two shapes count as expensive** for a live query: `OVER (...)`, and tables that no `=` connects.
- **No indexes yet.** Nothing in an app says which it wants. The file can contain them, and `frt build` writes none.

### Verification

- **[The real broker](../crates/frt-cli/tests/build.rs)** offers, accepts and starts the app of `frt new`. Its store has exactly the rights that I wrote by hand. The app runs in the sandbox until the broker ends it.
- [Broken projects](../crates/frt-cli/tests/broken.rs): over 200 with one mistake each, in `frt.toml`, `schema.sql` and the source. Each gives an error with file and line, and no package. Afterwards, the same project without a mistake becomes a package.
- Two builds in different folders, each with its own compiled libraries, are equal byte by byte, with the signature. The package contains neither the folder of the app, nor that of this repository, nor the home folder. `--verify` accepts the package of the other folder, and names each file that differs after a change.
- The same test changes the app: the report shows a wider need, a new one and one that is gone, and `--locked` fails.
- `queries.sql`: what looks like a line between queries is only accepted inside of texts and comments. 100,000 random and changed manifests stay the same if they can be read at all.
- An app contains neither `frt-test` nor the store nor the storage of fdb.
- **All checks as in phase A** pass. The timing test of the broker failed once and passed when its program was repeated.

### How long it takes

The app of `frt new`, with nothing else running, on 16 cores:

| `frt build` | Time |
| --- | --- |
| First, with all libraries | 390 s |
| After a change in one command | 113 s |
| Without a change (`--again`) | 0.7 s |

The package has 9.7 MB. Linking needs 1.8 GB of memory.

**Almost all of the 113 s is one thread that optimizes the whole program,** including the user interface. The needs are only exact because of that, so it cannot simply be switched off. For a package this is acceptable. For `frt run` in A4 it is not: a restart after each change needs the ordinary profile, and could take the needs from the last `frt build`. The tests of this phase use a lower optimization, which changes no needs.

## Phase F — The channel to the store

### Choices

- **[`Remote`](../crates/frt-app/src/remote.rs) is the `Backend` of an installed app.** It reads rows, submits, previews and queries over the `Database` channel. [`LiveQueries`](../crates/frt-app/src/live.rs) is the group of live queries over the `LiveGroup` channel. The app and the store generate their code from the same `store.frt`, so an app contains nothing of the store.
- **A live query never waits.** `take` returns a bundle, or that there is nothing, or that something is on its way. For that, `frt-ipc` has calls whose reply is [picked up later](../specs/frt_ipc.md#2-channels), and a channel that closes wakes its owner.
- **A batch keeps its number when it is sent again.** A store that has saved it already answers with the same version. If three stores end during one command, it fails with `Closed`. If the right is gone after the batch was sent, the answer is also `Closed` and not `Denied`, because it may have been saved.
- **A link is given up as soon as one call says that the store has ended.** Before, all three tries could go to the same dead store, because the socket closes a moment later. The random runs found this.
- **The number of the link is part of each batch number in the app.** Two stores use the same numbers for different memory. A table that lets go of an old batch must not free a new one.
- **`Busy` waits only in commands.** A form in the user interface gets the answer at once, because its thread must not sleep.
- **`#[frt::app]` reads the names of the databases from `frt.toml`** when the app is compiled, and the compiler runs it again when the file changes. It is only a small reader. `frt build` still checks the file strictly.
- **`App::on_start` and `Running` are new.** Until the UI service of U2 exists, this is how an app does something in the sandbox. `Pane::follow` connects a pane with live queries, and a [test](../crates/frt/tests/pane.rs) draws it without a window.
- **A store that ends while it is starting is only one of three tries.** The broker refuses the waiting requests then, although it starts another store. **If the work of `on_start` panics, the app ends.** The first run in the real sandbox showed both: a command failed because of one unlucky moment, and then the app stayed without its work.
- **Corrected from phase A:** the app ended at any event of the broker, also when it was only told that a right is gone. Now it ends when the broker says so, or when the broker is gone.

### Different from the plan

- **`frt-b1-app` still exists.** The tests of the broker need it for things that `frt` does not let an app do: wrong messages, floods of calls, and numbers of queries that do not exist. Y3 also changes these tests at the moment. An app that is written with `frt` is now tested [next to it](../crates/frt-cli/tests/build.rs). What remains is to move those broker tests that do nothing unusual.
- **The library asks for a new store itself,** with pauses of 1 to 60 seconds. The broker has no event for it.

### Verification

- **All 17 tests with a store pass in three ways:** in the process of the test, behind channels, and with the store in its real sandbox (`FRT_STORE=process`). The plan has 16. One was added in phase B.
- **[Random runs](../crates/frt-app/tests/remote.rs)** do the same 150 steps with a store that is called directly and with one behind channels, which is killed now and then. Results, previews, conflicts and the rows of all live queries are equal. 57 repeats with other seeds pass, while a compiler used the other processors.
- Commands go on while the store is killed 15 times. The row has exactly one vote for each command that was reported as saved.
- A store that follows a script answers late, in another order, or not at all. Each call of the user interface returns within 100 ms, although it is a debug build.
- **[An app from `frt build`](../crates/frt-cli/tests/build.rs)** runs in the real sandbox of the broker: it inserts and changes rows, gets the error for a row that exists, and sees its live query change. A second start inserts 200 rows while its store is killed three times. All 200 are there once. A third one sees them, and ends when the user closes it.
- **Nine planted mistakes** are each noticed by a test, for example a new number for a batch that is sent again, or memory that is never given back. Two of them needed a new test first.
- A store in the sandbox allows 500 ms for a batch. Without optimization and next to a compiler, that was once too short. The tests repeat a command after exactly this answer, because nothing was saved then.
- **All checks as in phase A** pass: the tests of the whole workspace, `fmt`, `clippy`, the documentation, and 2,000 runs of `app-views`. The broker tests ran alone, also the one that measures time. `scope_and_bwrap` of `frt-launch` failed once next to a compiler and passed when it was repeated.
- An app still contains neither the store nor the storage of fdb. Only tests do, so the check is `cargo tree -e normal,build`.

## Phase D — Tests with two devices

### Choices

- **[`world.rs`](../crates/frt-test/src/world.rs) has a store for each device, a queue and one clock.** After each message and each command, it waits until the stores have nothing left to do. So the order of everything is known, and the real clock decides nothing.
- **Time passes only when the test says so.** `settle` jumps to the next message or the next timer. The store tells when that is ([`next_sync_ms`](../crates/frt-store/src/store.rs)), so nothing is due any more when it returns.
- **`two_devices` begins with a space that both already have,** because a test should not wait for a join that it is not about. `invite` is a real join: invitation, request, certificate, and a copy of all rows.
- **The store now keeps why an own change was refused.** Before, only its number was there. The table `frt_refused` has a [column for the reason](../crates/frt-sync/src/apply.rs), so it is still known after a restart. `t.conflicts` makes words of it: "claim_task(…) did not count: 'owner' in 'tasks' has changed meanwhile". A3 can show the same.
- **The test library finds the number of a change by comparing** the last own change of each space before and after a command. So `frt-app` stays as it is. A3 needs the number in `Saved`.
- **`#[frt::test]`** finds the schema in `frt.toml`. With several databases, `database = tasks` says which one. `home = bob` works as planned.
- **At the end of a test, everybody is connected** and started, and then all rows are compared. `may_end_different()` switches that off. `same_everywhere()` in the middle of a test fails if somebody is not connected, instead of passing without a comparison.
- **`t.app::<Reports>(&ana)`** takes the needs as `frt build` writes them, or a whole `frt.lock`. The other app gets every query and command of the test program that its rights allow. Everything else fails with `Denied`, and the output names the missing right.
- **`frt new` writes a third test,** with two people who claim the same task.
- `device` now needs the name of a person, and `me` of a device is called `id`, as in the spec.

### Verification

- The example of the plan passes. The [other tests](../crates/frt-test/tests/two_devices.rs) are about each reason for a conflict, three people of whom one only reads, a role that is taken away while somebody writes without a connection, a person who is removed, a store that stops and starts, a person in several spaces, rules after every message, and two more apps with fewer rights, also after a restart.
- 100 tests at the same time do not disturb each other. In all of them, the same happens at the same time.
- `frt-test` is no part of `frt`, `frt-cli` or the broker (`cargo tree -e normal,build`).
- **All tests of the workspace,** `fmt`, `clippy`, the tests of `frt-app` with a store in its process, and 2,000 runs of `app-views` pass. `frt-store`, `frt-sync` and `frt-sim` ran in a release build, all others in a debug build.
- Six tests that measure time failed first, next to compilers and other tests, and passed when they ran again with less load: `fair_use` and `crash_200_kills` of `frt-server`, `no_limit_can_be_exceeded_alone` of `frt-store`, `portions_of_a_new_space_give_views_more_time` of `frt-sync`, and `memory_pressure_ends_the_apps_that_were_hidden_longest` and `real_frt_store_runs_in_store_sandbox_with_zero_refused_syscalls` of `frt-broker`. The last one failed twice in a row, and then passed three times on a quiet computer.

## Phase E — Shuffling

### Choices

- **It is repeatable,** because the test waits after each message until the stores have nothing left to do (point 2 of the plan). The same seed gave the same list of messages 1,000 times. The hash of a message leaves out what is random by purpose: signatures and encrypted contents. The numbers and hashes of the log are in it.
- **Each choice depends only on the seed, on what it is about, and on how often the same was asked before** ([`choice.rs`](../crates/frt-test/src/choice.rs)). So leaving out one disturbance changes the others as little as possible.
- **Each run leaves out some kinds of disturbance completely** and has others rarely or often. Otherwise a run with everything would hide mistakes that need something to work.
- **Between two lines of a test, time can pass.** "Everything between the lines is free" ([D5](app_a2_plan.md#4-decisions)). This finds most of the ten mistakes, because one device then sees only a part of what another one did. A test that needs a message not to have arrived must disconnect the device.
- **Shortening first tries each disturbance alone,** because nearly all failures need only one. Only then it leaves out halves, as planned. It tries up to eight runs at the same time. Without both, 10 s were not enough in a debug build on a busy computer.
- **Processes only with `frt test`,** as decided. The test itself starts them and gives each a part of the runs. The earliest run that fails counts, so the result does not depend on their number. Below 20 runs per process, they do not help.
- **A run that fails only once** is reported as such: something in the test itself is random.
- **The libraries for signatures are optimized in debug builds** too, here and in apps from `frt new`. They needed most of the time of a test. Optimizing fdb as well would make the runs 2.4 times as fast, but takes over 6 minutes to compile (next to other work), so I left it out.

### Verification

- **The example passes in 1,000 runs in 23 s,** in a release build with 14 processes, next to a compiler. In a debug build, it took 95 s. The 20 runs of a normal `cargo test` take 6 s for this test in a debug build.
- **[Ten apps with one typical mistake each](../crates/frt-test/tests/mistakes.rs)** are found in run 2 to 31. All of them pass the simple run. Eight stories need one disturbance and two need two. The longest has 7 lines. A correct app with the same commands passed 600 runs.
- A failure takes 4 s from the start of the test until its story, in a debug build.
- 1, 2 and 5 processes give the same story, and the seed at its end repeats it ([tests](../crates/frt-test/tests/shuffling.rs)).
- `frt test` in a new app shares 60 runs, writes the summary, and names a test that fails.
- **Four planted mistakes** in the library are noticed: losing a message without its connection, `settle` that ends too early, the real clock, and connecting a device that the test has disconnected. The last one needed a better test first. The complete list belongs to phase G.
- **All checks as in phase D** pass. `no_limit_can_be_exceeded_alone` and `memory_pressure_ends_the_apps_that_were_hidden_longest` failed again next to other programs, and passed alone.

## Phase G — Prove that it holds

### Choices

- **`app-world` runs random programs through the interface of `t`,** as the test of an app would: [ten commands and three queries](../crates/frt-sim/src/app_world/model.rs), 2 to 4 devices that join, disconnect, stop and change roles, and all disturbances. 5% of the runs have no disturbance, and 10% are done twice and compared message by message.
- **The model does not know the order in which the home has put the changes.** It knows only what each device has shown, which commands were refused, and why. It then [searches](../crates/frt-sim/src/app_world/order.rs) for one order that explains all of it. So it shares no code with the store. Because it checks every device at each step, it finds the order or proves that there is none; no run needed the limit on dead ends.
- **A failure is shortened twice:** first the program, then its disturbances. For this, a test in `frt-test` can now also be a closure.
- **[Random projects](../crates/frt-cli/tests/random.rs) write down their needs while they are generated.** Their tables share the names of columns, results are called like other columns, and about a quarter of the queries and commands is never reached. Four projects are part of the normal tests. All 300 are an ignored test, because each needs about 70 s of processor time.
- **[Changed sections](../crates/frt-package/tests/items.rs)** have other items, other bytes and wrong lengths. Whatever can still be read must have queries that can be numbered.
- **[`frt.toml`](../crates/frt-package/tests/project.rs) is compared with `toml_edit`,** a complete parser: 77 changes, alone, in pairs and with other line ends. What we accept must mean the same there. It is only a dependency of the tests.
- **[A script](../crates/frt-test/tests/mistakes.py) plants the mistakes,** each in a copy, and expects a certain error text. Failing for another reason does not count.

### What it found

- **Inviting two people directly after each other failed** in `frt-test`. The home makes one copy at a time and waits until the new device has confirmed it, which the test library did not do. The store was right. Fixed, with [a test](../crates/frt-test/tests/two_devices.rs).
- **Nothing checked the clock of the stores** in `frt-test`, so mistake 10 was not found at first. The test looked only at the clock of the world. Now it also looks at the time of the last contact.
- **Nothing checked that a package is tested with exactly its own rights** (mistake 5). Now [a test](../crates/frt-cli/src/check.rs) does.
- `frt build` had no mistake. Where it and the generator differed, the generator was wrong. One example is `SELECT owner AS title ... ORDER BY title`: it sorts by `owner`, so the app does not need the column `title`.

### Different from the plan

- **Mistake 6** (sign before the check) is planted together with mistake 2. The macros already refuse whatever the installer would, so only another mistake in `frt build` can reach that check.
- **A `version` above 2^63 is not compared with `toml_edit`.** We read 64 bits, and TOML leaves such numbers to each reader.

### Verification

| Check | Result |
| --- | --- |
| 20,020 runs of `app-world` | All agree with the model. 37 minutes on 7 processors, next to a compiler. Each kind of conflict occurred over 900 times |
| 300 random projects | All need exactly what they use. 111 minutes with 4 workers, next to other work. For two of them the expectation was wrong; after correcting it, these two were built again. The sources of all others stayed the same |
| 100,000 changed sections | No panic, and the same result with and without the program around them |
| `frt.toml` with everything that TOML can do | 3,080 files are refused with a line, or mean the same in both parsers |
| 16 planted mistakes in 18 variants | All found, each with its own error text. The unchanged copies pass the same tests before and after |
| Mistakes 8, 9, 11 and 12, looked for only by random programs | All found, with the right reason. Number 11 is rare: five of seven parts with up to 300 programs found it |
| `frt-store`, `frt-sync`, `frt-sim`, release build | 489 tests pass |
| All other tests of the workspace, debug build | 618 tests pass, also those that measure time, on a quiet computer |
| `frt-app` with a store in its process | 101 tests pass |
| 2,000 runs each of `app-views` and `app-world` | Pass, in 236 s and 870 s next to each other |
| `fmt`, `clippy` | No findings |

- **The first 20,020 runs agreed too, but two kinds of conflict were too rare** in five of seven parts, below the limit of 20. So the programs now let two devices do the same at once.
- **With these programs, the search of the model gave up** for six seeds, because it compared the other devices only with complete orders. The library was right each time. The numbers above are from the improved search.

### Open

- **`app-world` takes 0.4 s per run,** so the 2,000 runs of [section 13](app_a2_plan.md#13-checks-for-every-phase) need several minutes. A process that is pinned to one processor is nearly twice as fast (`taskset`). The reason was not examined.

## Phase H — Measure and decide

Measured on 2026-12-30 in a virtual machine with 14 processors of an i5-1240P. Nothing else was running except the desktop.

### Limits of the plan

| | Limit | Measured | |
| --- | --- | --- | --- |
| The example, 1,000 runs, all processors | 60 s | 14 to 15 s. 53 s in a debug build with `frt test --runs 1000` | Kept |
| `cargo test` of a new project, second time | 10 s | 3.2 s. 14 s after a change in a command | Kept |
| A seed that does not repeat | None | None in 1,000 repeats of one seed, and in 2,040 random programs of phase G | Kept |
| Finding and shortening a failure | 15 s | 0.6 to 3.5 s for the ten typical mistakes, 1.5 to 11.7 s in a debug build. All ten were searched at the same time | Kept |
| `frt build` of the example after a change | 60 s | **67 to 70 s.** 337 s the first time | **Exceeded** |
| The package of the example, without UI | 10 MB | 9.9 MB, and that is with the UI | Kept |
| Reading a row through the channel, p99 | 0.2 ms | **0.33 to 0.37 ms.** Median 0.12 to 0.13 ms, p95 0.19 to 0.21 ms | **Exceeded** |
| Command until the row is in the `LiveTable`, p99 | 8 ms | **11.1 to 11.7 ms,** median 3.9 to 4.1 ms. Without a disk 6.2 to 6.7 ms | **Exceeded** with this disk |
| Additional time in the UI thread for each bundle | 0.1 ms | **Median 0.14 to 0.17 ms** for one changed row, 0.23 ms for 100 | **Exceeded** |

The last three come from [`channel_times`](../crates/frt-app/examples/channel_times.rs). It uses the whole way of an installed app: `CommandRunner`, `Remote`, `LiveQueries` and a `LiveTable` with 200 rows, and a store in its real sandbox.

### What it found: a mistake in the store

**A row was read by its key in 14 ms instead of 0.07 ms,** with 10,000 rows, until nobody had written for 10 s. A command that reads a row first took 18 ms.

- The store prepares the queries of an app when it is installed, so for empty tables. For an empty table, fdb expects 0 rows from any index that begins with `space`, and 1 row from the complete key. So with `UNIQUE (space, title)`, it chose the index of the titles, which finds all rows of the space.
- The store prepared them again only after its housekeeping, which waits for a pause.
- **Corrected in [`own.rs`](../crates/frt-store/src/own.rs):** it prepares them again after 64 new rows in a table, and whenever their number has doubled. A test counted this. The median of that command is now 4.5 ms.
  **Since then,** fdb plans a prepared query again by itself when a table has grown, and the store no longer counts rows ([measured](../../fdb/plans/statistics_results.md)).
- **Joining a space** (Y3 phase G) brings in rows on another way that was not counted. Noticed when both were merged. The store then also prepared the queries again after that.
  **This is no longer needed either:** since fdb `4dbc924`, fdb plans all of them again by itself, also recursive ones ([why](../specs/improvements_for_fdb3.md)).
- A1 did not notice it, because its table has no second index.
- **fdb could avoid the cause:** an index of which the complete key is known should always win over one of which only a part is known. That would be a small change in `pick_index`, now proposed as [FI-51](../../fdb/specs/frt_improvements_9.md). An ordinary second index causes the same as a `UNIQUE` one.

### Where the time goes

| | Median | p95 | p99 |
| --- | --- | --- | --- |
| Read a row, store in the same process | 0.065 ms | 0.10 ms | 0.15 to 0.18 ms |
| Read a row, through the channel | 0.12 to 0.13 ms | 0.19 to 0.21 ms | 0.33 to 0.37 ms |
| The same with 100,000 rows, one run | 0.12 ms | 0.23 ms | 0.96 ms |
| Add to a column, until it is in the table | 3.9 to 4.1 ms | 8.7 to 9.4 ms | 11.1 to 11.7 ms |
| Read, check and update | 4.5 ms | 9.5 to 10.7 ms | 11.3 to 14.2 ms |
| Change 100 rows in SQL | 10.7 ms | 18.6 ms | 24.0 ms |
| Add to a column, without a disk | 1.6 ms | 4.6 to 5.3 ms | 6.2 to 6.7 ms |
| Read, check and update, without a disk | 2.0 ms | 6.8 ms | 9.0 ms |
| The disk alone: write 4 KB and sync | 1.8 to 2.1 ms | 3.5 to 6.1 ms | 5.7 to 13.2 ms |

**The UI thread mostly waits.** For one changed row, `take` needs 0.14 to 0.17 ms, of which it computes only 0.06 ms. The rest is the way to the store and back. Applying rows from the shared memory takes as long as applying rows of the own process.

### Decisions of phase H

The plan says that the design has to change before A3 if a limit is exceeded. Decided on 2026-12-30:

1. **UI thread: ask as soon as the store tells of a change, not when the frame begins.** Then the bundle is there when the frame needs it. Measured this way, the additional time is 0.07 ms, p95 0.12 ms and p99 0.17 ms. `take` with a time of zero can do that already. What was missing is a call of it in the loop of the window, so it belonged to U2 ([UI document](../specs/frt_ui.md#42-one-frame)), which has [built it](ui_u2_results.md#asking-early). The price: what is saved between asking and the frame is shown one frame later.
2. **Commands: accepted.** The disk is the reason, as in [S1](store_s1_results.md#accepted-after-verification), where up to 11.0 ms was accepted. Without it, a command that reads a row first is still at 9.0 ms p99.
3. **Reading a row: accepted, and the limit is now 0.5 ms.** A command reads few rows, and saving takes many times longer. It also runs outside of the UI thread.
4. **`frt build`: accepted.** Nearly all of the time is one thread that optimizes the whole program, and only this makes the needs exact. Only packages need it.

### Other results

- **The specs of the [broker](../specs/frt_broker.md#31-content) and the [app library](../specs/frt_app.md) already agreed with the code,** because phases A to F had changed them. New are the measurements, and [when the store plans again](../specs/frt_store.md#41-at-installation).
- **The package is close to its limit,** and it grew from 9.7 MB in phase C. `frt build` only gives a hint above 30 MB.

### Verification

- **After the change in the store,** all checks of [section 13](app_a2_plan.md#13-checks-for-every-phase) ran again: 490 tests of `frt-store`, `frt-sync` and `frt-sim` in a release build, 617 others in a debug build, 101 of `frt-app` with a store in its process, 2,000 runs of `app-views`, and 2,000 of `app-world` in two processes. `fmt` and `clippy` have no findings.
- **One test failed once:** `every_end_is_noticed_at_once_with_its_reason` of `frt-broker`. It then passed 27 times.

### Open

- **The broker once called an app `Crashed` that had run out of memory.** That is what the failed test showed. It reads the counter of the kernel only after the process has ended, and systemd soon removes that counter. Whether this is the reason was not examined. The app ends in both cases, but the user would see the wrong reason.
- **`frt-b1-app`** still has to be replaced once Y3 is merged, see [phase F](#phase-f--the-channel-to-the-store).
