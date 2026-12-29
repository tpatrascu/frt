# App library A2 results

Belongs to the [plan](app_a2_plan.md) and the [app library specification](../specs/frt_app.md). Phases A and B are described here. The others are not implemented.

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
- **`expect_unchanged` on a table that no command updates stops the build.** The store checks conditions only for those who may update the table.

### Verification

- [One program with 52 tables](../crates/frt-cli/tests/needs.rs): two hand-written apps, and 25 variants of each with one getter, setter, query, condition, statement, counter or `delete` more or less. The needs of each table equal the list by hand. The plan has 50 programs. One program with a table for each checks the same, and takes minutes instead of hours.
- The same test has a query, a command and a function that nobody uses, and a library with an unused query. None of them appears. Two queries with the same text and other types have two numbers.
- The program prints its own numbers. They equal those that `frt build` finds in the file. The same app in another folder has the same list.
- A program without the profile is recognized.
- [Damaged files](../crates/frt-package/tests/items.rs) give an error and never a panic.
- [In a real store](../crates/frt-app/tests/in_process.rs), a new row with exactly the rights from the marks is saved, and with one less it is refused. The error for late values comes with every grant.
- **All checks as in phase A** pass, with the same exception in the broker, which passes three times in a row alone.
