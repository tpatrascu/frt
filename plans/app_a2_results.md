# App library A2 results

Belongs to the [plan](app_a2_plan.md) and the [app library specification](../specs/frt_app.md). Phases A to C are described here. D to H are not implemented.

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
- **All tests of the workspace**, `fmt`, `clippy`, the documentation, `frt-app` with a store in its process, and 2,000 runs of `app-views` pass, with one exception: `a_hidden_app_is_frozen_when_it_is_ready_or_after_its_time` in the broker missed its limit of 110 ms by 2 ms next to the other tests of its program. It passes three times in a row alone, and is [known](store_s2_results.md) to depend on the load. Phase A changes nothing in the broker, the store or the sandbox.
- The tests of `frt-store`, `frt-sync` and `frt-sim` ran in a release build. In a debug build, next to each other, tests that measure time failed here, and three simulations took over 25 minutes, as in [A1](app_a1_results.md).
