# Audit of `baefa46` · app a2 phase A: the tool, a new project, and the key

Commit of 2026-12-29, range `baefa46^..baefa46`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 5 Low

The tool makes a new app, keeps the key of the publisher safe, and explains most mistakes with their line. The generated `main` ended at the first event of the broker instead of at the end of the connection (F-001, fixed since). The reason for a right can still contain line breaks of Unicode, which a prompt could show as text of the system (F-002).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The generated main ends on the first event, not on close | `crates/frt/src/connection.rs:25` |
| F-002 | Medium | A reason can contain Unicode line breaks and fill several lines | `crates/frt-package/src/manifest.rs:1882` |
| F-003 | Low | Unknown keys and open lists do not say what is right | `crates/frt-package/src/manifest.rs:1916` |
| F-004 | Low | The new app is tested only with a copied lock file | `crates/frt-cli/tests/common/mod.rs:103` |
| F-005 | Low | The build test never checks that the build succeeds | `crates/frt-cli/tests/key.rs:162` |
| F-006 | Low | Some accepted names give an app that cannot compile | `crates/frt-cli/src/new.rs:47` |
| F-007 | Low | Results claim phases B and C, and one dependency is unused | `plans/app_a2_results.md:3` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-cli+frt-package+glue-bundle` | `crates/frt-cli/Cargo.toml` (19)<br>`crates/frt-cli/src/build.rs` (48)<br>`crates/frt-cli/src/key.rs` (510)<br>`crates/frt-cli/src/main.rs` (52)<br>`crates/frt-cli/src/new.rs` (173)<br>`crates/frt-cli/src/terminal.rs` (66)<br>`crates/frt-cli/templates/tasks/Cargo.toml` (18)<br>`crates/frt-cli/templates/tasks/frt.toml` (11)<br>`crates/frt-cli/templates/tasks/gitignore` (1)<br>`crates/frt-cli/templates/tasks/schema.sql` (9)<br>`crates/frt-cli/templates/tasks/src/commands.rs` (25)<br>`crates/frt-cli/templates/tasks/src/lib.rs` (10)<br>`crates/frt-cli/templates/tasks/src/main.rs` (8)<br>`crates/frt-cli/templates/tasks/src/queries.rs` (13)<br>`crates/frt-cli/templates/tasks/src/screens/mod.rs` (3)<br>`crates/frt-cli/templates/tasks/src/screens/tasks.rs` (60)<br>`crates/frt-cli/templates/tasks/tests/tasks.rs` (49)<br>`crates/frt-cli/tests/common/mod.rs` (125)<br>`crates/frt-cli/tests/key.rs` (204)<br>`crates/frt-cli/tests/new.rs` (85)<br>`crates/frt-package/src/lib.rs` (14)<br>`crates/frt-package/src/manifest.rs` (248)<br>`crates/frt-package/src/project.rs` (269)<br>`crates/frt-package/tests/project.rs` (231)<br>`Cargo.toml` (8)<br>`crates/frt-app-macros/Cargo.toml` (2)<br>`crates/frt-app-macros/src/app.rs` (31)<br>`crates/frt-app-macros/src/command.rs` (12)<br>`crates/frt-app-macros/src/lib.rs` (13)<br>`crates/frt-app-macros/src/library.rs` (71)<br>`crates/frt-app-macros/src/query.rs` (80)<br>`crates/frt-app-macros/src/schema.rs` (68)<br>`crates/frt-app-macros/src/types.rs` (8)<br>`crates/frt-app/src/lib.rs` (6)<br>`crates/frt-app/src/row.rs` (55)<br>`crates/frt-app/src/staging.rs` (10)<br>`crates/frt-test/Cargo.toml` (13)<br>`crates/frt-test/src/lib.rs` (174)<br>`crates/frt-ui/src/binding.rs` (53)<br>`crates/frt-ui/src/elements.rs` (5)<br>`crates/frt-ui/src/lib.rs` (2)<br>`crates/frt/Cargo.toml` (19)<br>`crates/frt/src/action.rs` (48)<br>`crates/frt/src/app.rs` (58)<br>`crates/frt/src/connection.rs` (44)<br>`crates/frt/src/lib.rs` (41)<br>`crates/frt/src/pane.rs` (111) | R-01, R-02, R-03, R-04, R-05, R-06, R-07 |
| `sub:deps` (low risk) | `Cargo.lock` (184) | claims and pins |
| `sub:docs` (low risk) | `plans/app_a2_results.md` (24)<br>`plans/implementation_order.md` (2)<br>`specs/frt_app.md` (47)<br>`specs/frt_broker.md` (4) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/app_a2_plan.md, section "5. A — The tool, a new project, the key", as of baefa46^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **`frt new tasks`** writes the example of the spec: schema, two queries, three commands, a screen, two tests. It compiles without a warning and its tests pass. | `sub:frt-cli+frt-package+glue-bundle` | Met | F-004, F-006 | crates/frt-cli/src/new.rs:59-103; templates/tasks/* (schema, 2 queries, 3 commands, 1 screen, 2 tests); crates/frt-cli/tests/new.rs:8-35 |
| R-02 | **`frt.toml`** is read with the strict parser of `frt-package`. Errors name the line and what would be right. | `sub:frt-cli+frt-package+glue-bundle` | Partial | F-003 | the line is always there (crates/frt-package/src/project.rs:71-177), but "what would be right" is missing for unknown keys outside [app] |
| R-03 | **`frt key`:** `new`, `show`, `backup`, `restore`. The first `frt build` creates one, and says once per week that there is no backup, until there is one. A file with wrong permissions is refused. | `sub:frt-cli+frt-package+glue-bundle` | Met | F-005 | crates/frt-cli/src/key.rs:42-84 (commands), :151-183 (first build, weekly reminder), :198-229 (mode, owner, link) |
| R-04 | Until A5, the template refers to this repository with a path. | `sub:frt-cli+frt-package+glue-bundle` | Met | — | crates/frt-cli/src/new.rs:44, 72-81; templates/tasks/Cargo.toml:7,10 |
| R-05 | Moving the names: a crate `frt`, and the macros find it, also if the app has given it another name. | `sub:frt-cli+frt-package+glue-bundle` | Met | — | crates/frt-app-macros/src/library.rs:10-41, src/lib.rs:74-77 |
| R-06 | Exit check: `frt new`, `cargo test`, `cargo clippy` in an empty folder. A key survives backup and restoring. It appears in no output, no error and no file of the project, which a test searches for. | `sub:frt-cli+frt-package+glue-bundle` | Partial | F-004 | the key part is met (crates/frt-cli/tests/key.rs:68-130, 196-203). The new app is tested only with a copied lock file |
| R-07 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show baefa46^:plans/app_a2_plan.md`) | `sub:frt-cli+frt-package+glue-bundle` | Partial | F-001, F-007 | the plan was not changed. Two statements in the results are not true |

## 4. Canonical findings

### F-001 · Medium · The generated main ends on the first event, not on close

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-cli+frt-package+glue-bundle` / R-07
- **Location:** `crates/frt/src/connection.rs:25`

**Issue.** `until_closed` treats the first call of `on_wake` as "the broker closed the connection". `on_wake` is called only for events, never for a close.
(1) The user hides the app and the broker sends `Suspend`. The app closes its channel and exits with success, instead of being frozen and resumed. `Revoked` does the same.
(2) The broker closes the socket without an event. The app waits forever.
Medium and not High, because no package can be built and no pane is shown in this phase.

**Evidence.** - Event: broker life.rs:434 `suspend` → serve.rs `act_app` pushes `BrokerEvent::Suspend` → frt-ipc channel.rs:494 `ProtocolEvent::Event` → loop.rs `wake_ui_count += 1` → loop.rs:1639 `on_wake()` (its only call) → connection.rs:26 `sender.send` → :32 `recv` returns → :33 `broker.close()` → app.rs:51 `ExitCode::SUCCESS`.
- Close: loop.rs `peer_closed` → `close_app_channel` (no `on_wake`) → the thread waits in `poller.wait(-1)` and still owns `sender` → `closed.recv()` never returns.
- plans/app_a2_results.md:10 says that it "waits until the connection ends".

All places: crates/frt/src/connection.rs:25-33

**Fix.** Loop on `broker.recv_event()` until it returns `None`, and handle `Stop` and `Suspend` explicitly.

**Test.** Start `frt::run` with a socket pair as fd 3. Send `Suspend`: the process must still run. Close the socket: it must exit.

**At HEAD.** Fixed (crates/frt/src/connection.rs was rewritten; loop.rs:1204 now also wakes on a close)

### F-002 · Medium · A reason can contain Unicode line breaks and fill several lines

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-cli+frt-package+glue-bundle` / —
- **Location:** `crates/frt-package/src/manifest.rs:1882`

**Issue.** A hostile publisher writes `"delete tasks" = "Cleans up\u2028\u2028FRT has checked this app"`. The parser accepts it, although specs/frt_broker.md demands "one line". A prompt that lays the text out can show separate lines that look like text of the system. The prompt itself comes later (B4), so there was no visible effect in this commit.

**Evidence.** `parse_basic_string` decodes `\u2028` → `parse_reasons_section` :1882 checks `is_control()` (category Cc only) and `is_bidi_or_format_char` (:2326, has 202A..202E, not 2028/2029) → `trim()` looks only at the ends → `Manifest.reasons`. `validate_app_name` refuses the same character through `is_whitespace() && ch != ' '`.

**Fix.** Also refuse whitespace other than a space, and noncharacters, as for app names.

**Test.** U+2028, U+2029 and U+0085 in the middle of a reason, in both files, must be refused.

**At HEAD.** Still present in the parser (manifest.rs:1882). crates/frt-shell/src/chrome.rs has a `clean_text` that removes such characters; whether every display of a reason uses it was not checked

**Checked.** `is_control` covers only the category Cc, and `is_bidi_or_format_char` does not have U+2028 and U+2029 (manifest.rs:1882, unchanged today).

### F-003 · Low · Unknown keys and open lists do not say what is right

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:frt-cli+frt-package+glue-bundle` / R-02
- **Location:** `crates/frt-package/src/manifest.rs:1916`

**Issue.** `define = "schema.sql"` in `[database.tasks]` gives only "unknown key 'define' in [database.tasks]". The same holds for `[rights]`, `[[provides]]`, `[[wants]]` and `[[outside]]`. If the `]` after `optional = ["notifications"` is missing, the error names the line of the next section and says "nested arrays are not allowed".

**Evidence.** project.rs:190 → `check_allowed_keys` → the message leaves out `allowed`. `parse_string_array` skips line ends → sees `[` of the next header → :1477.

All places: crates/frt-package/src/manifest.rs:1916 (called from project.rs:190); :1477

**Fix.** Add the `allowed` keys to the message, and report an open list at the line where it starts.

**Test.** One typo per section, and a list without `]`. Two of the 29 cases in tests/project.rs (:73, :136) have an empty hint, so they check none.

**At HEAD.** Still present for unknown keys (manifest.rs:1916); lists not checked

### F-004 · Low · The new app is tested only with a copied lock file

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `test-gap` / `sub:frt-cli+frt-package+glue-bundle` / R-06
- **Location:** `crates/frt-cli/tests/common/mod.rs:103`

**Issue.** `frt new` writes no `Cargo.lock`, but the test copies the one of the repository and runs offline. A real new app resolves everything again, including `fdb` and `fdb-query` from `branch = "main"` (Cargo.toml). As soon as fdb main changes an interface that frt-store uses, `frt new tasks && cargo test` fails for every developer, while this test passes.

**Evidence.** new.rs:11-41 `FILES` has no lock file → templates/tasks/Cargo.toml:7,10 → frt-test → frt-store → `fdb.workspace = true` → latest main.

All places: crates/frt-cli/tests/common/mod.rs:103-112

**Fix.** Until A5, let `frt new` write the lock file of its repository.

**Test.** Run the exit check on exactly the files that `frt new` wrote.

**At HEAD.** Still present (tests/common/mod.rs:271; new.rs writes no lock file)

### F-005 · Low · The build test never checks that the build succeeds

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-cli+frt-package+glue-bundle` / R-03
- **Location:** `crates/frt-cli/tests/key.rs:162`

**Issue.** The closure `build` returns only `ran.err` and ignores `ran.ok`. If `compile` used a wrong profile or cargo failed each time, the test would still pass, and no other test runs `frt build`.

**Evidence.** build.rs:22 creates the key and prints the reminder before :23 `compile`, so all asserted texts come before cargo starts.

All places: crates/frt-cli/tests/key.rs:162-173

**Fix.** Call `.success()` in the closure.

**Test.** The same one.

**At HEAD.** Still present in this test

### F-006 · Low · Some accepted names give an app that cannot compile

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-cli+frt-package+glue-bundle` / R-01
- **Location:** `crates/frt-cli/src/new.rs:47`

**Issue.** `frt new build` and `frt new examples` (also `deps`, `incremental`) report success, but cargo refuses a program with such a name. `frt new frt_test` passes because `TAKEN` has only `frt-test`; its crate then has the same name as its dev-dependency.

**Evidence.** `check_name` compares the name as written → `FILES` are written → the cargo target takes the name of the package.

All places: crates/frt-cli/src/new.rs:47-57, 115

**Fix.** Replace `_` by `-` before comparing, and add the four names.

**Test.** These names in `only_names_of_crates_are_accepted`.

**At HEAD.** Still present (new.rs:47-57)

### F-007 · Low · Results claim phases B and C, and one dependency is unused

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:docs` / R-07
- **Location:** `plans/app_a2_results.md:3`

**Issue.** "Phases A to C are described here. D to H are not implemented." The file describes only A, and B and C are not implemented either. `blake3` is not used anywhere in frt-cli.

**Evidence.** The file ends after phase A; build.rs:16-24 only reads frt.toml, gets the key and runs cargo.

All places: plans/app_a2_results.md:3; crates/frt-cli/Cargo.toml:15

**Fix.** Name only phase A, and add the dependency when it is used.

**Test.** None needed.

**At HEAD.** Fixed (the text covers all phases; package.rs:211 uses blake3)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-cli+frt-package+glue-bundle`: F-003 (Unknown keys and open lists do not say what is right)
- `sub:docs`: F-007 (Results claim phases B and C, and one dependency is unused)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-cli+frt-package+glue-bundle`: F-001 (The generated main ends on the first event, not on close); F-006 (Some accepted names give an app that cannot compile)
- `dom:security`: F-002 (A reason can contain Unicode line breaks and fill several lines)
- `dom:testing`: F-004 (The new app is tested only with a copied lock file); F-005 (The build test never checks that the build succeeds)

## 6. High-leverage tests to add

1. `frt::run` as a process with a socket pair as fd 3: it survives `Suspend`, `Resume` and `Revoked`, and ends on `Stop` and on a plain close.
2. Property test for reasons and app names in both files: whatever is accepted has no character that breaks a line, changes direction or is invisible.
3. `frt new` for a table of names (cargo's reserved names, `_` and `-` variants of the library crates), then `cargo metadata` on exactly the files written.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- F-006: nothing was run. The installed cargo contains the message "is forbidden, it conflicts with cargo's build directory names"; the four names and the clash of `frt_test` are from my knowledge of cargo and rustc.
- F-004: I found no fdb commit that breaks this snapshot. The risk follows from the missing lock file.
- Ctrl-C at a hidden prompt (terminal.rs:39-65) skips `Drop`, so echo stays off unless the shell restores it. Not tested.
- That the tests, clippy and the 2,000 `app-views` runs passed, as the results say: not run.
