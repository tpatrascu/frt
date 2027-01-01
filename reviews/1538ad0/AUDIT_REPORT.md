# Audit of `1538ad0` · app a2 phase C: package, checks, signature

Commit of 2026-12-29, range `1538ad0^..1538ad0`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 4 Medium, 2 Low

`frt build` makes a signed package with exactly the rights that the program uses, and the same source gives the same bytes. It also signs packages that the installer always refuses (F-002). Settings of Cargo in the environment can change the bytes (F-003), a removed condition for rows is not marked as new (F-001), and some mistakes in a schema are only found after compiling and without a line (F-004). All of them are still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Build report hides a removed or changed row condition | `crates/frt-cli/src/lock.rs:93` |
| F-002 | Medium | Build signs packages that the installer always refuses | `crates/frt-cli/src/build.rs:87` |
| F-003 | Medium | User's Cargo profile settings change the package | `crates/frt-cli/src/program.rs:19` |
| F-004 | Medium | Store schema limits fail late, without a line | `crates/frt-cli/src/check.rs:135` |
| F-005 | Low | "No test" hint is wrong for `#[frt::test(runs = 1000)]` | `crates/frt-cli/src/check.rs:256` |
| F-006 | Low | No test expects a hint or an installer-check error | `crates/frt-cli/tests/build.rs:62` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-cli+glue-bundle` | `crates/frt-cli/Cargo.toml` (3)<br>`crates/frt-cli/src/build.rs` (260)<br>`crates/frt-cli/src/check.rs` (257)<br>`crates/frt-cli/src/lock.rs` (128)<br>`crates/frt-cli/src/main.rs` (8)<br>`crates/frt-cli/src/new.rs` (2)<br>`crates/frt-cli/src/package.rs` (232)<br>`crates/frt-cli/src/program.rs` (160)<br>`crates/frt-cli/tests/broken.rs` (338)<br>`crates/frt-cli/tests/build.rs` (259)<br>`crates/frt-cli/tests/common/mod.rs` (155)<br>`Cargo.toml` (1)<br>`crates/frt-app-macros/src/command.rs` (2)<br>`crates/frt-app-macros/src/query.rs` (4)<br>`crates/frt-app-schema/src/params.rs` (27)<br>`crates/frt-app-schema/src/params_tests.rs` (11)<br>`crates/frt-app-schema/src/query.rs` (76)<br>`crates/frt-app-schema/src/query_tests.rs` (40)<br>`crates/frt-broker/src/lib.rs` (2)<br>`crates/frt-broker/src/queries_file.rs` (212)<br>`crates/frt-broker/src/store_host.rs` (10)<br>`crates/frt-package/src/lib.rs` (1)<br>`crates/frt-package/src/write.rs` (106)<br>`crates/frt-package/tests/manifest.rs` (42)<br>`crates/frt-store/src/app_schema.rs` (43) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:deps` (low risk) | `Cargo.lock` (3) | claims and pins |
| `sub:docs` (low risk) | `plans/app_a2_results.md` (41)<br>`plans/implementation_order.md` (4)<br>`specs/frt_app.md` (31)<br>`specs/frt_broker.md` (1)<br>`specs/frt_store.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/app_a2_plan.md, section "7. C — Package, checks, signature", as of 1538ad0^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Write `queries.sql`,** with `-- live N: …` for live queries. The reader in `frt-broker/src/queries_file.rs` knows them since phase D of S2, and must read exactly what was written. | `sub:frt-cli+glue-bundle` | Met | — | crates/frt-broker/src/queries_file.rs:242-296 (each item and the whole file are parsed again and compared); comments removed at crates/frt-app-schema/src/params.rs:94 |
| R-02 | **`frt.lock`** ([D9]) and the report of what has changed, with the commands that need it. | `sub:frt-cli+glue-bundle` | Partial | F-001 | crates/frt-cli/src/lock.rs:27-43, build.rs:183-248; a changed or removed row condition is not reported |
| R-03 | **Check** with the same function as the installer, with a grant that contains exactly the needs. An expensive query gives a warning ([store]). | `sub:frt-cli+glue-bundle` | Partial | F-002 | crates/frt-cli/src/check.rs:119-137 uses `check_package` with exactly the manifest needs; the installer's runtime-support check is not run |
| R-04 | **Sign and write.** The version must be higher than that of the last package in the folder, or `--again`. | `sub:frt-cli+glue-bundle` | Met | — | crates/frt-cli/src/package.rs:101-124, 152-173 |
| R-05 | **The same source gives the same package:** paths are removed (`--remap-path-prefix`), no times. `frt build --verify other.frt` compares. | `sub:frt-cli+glue-bundle` | Partial | F-003 | crates/frt-cli/src/program.rs:39-48, 78-124; profile settings from the environment still count |
| R-06 | **Hints, not errors:** no test, a need without a reason that people will ask about (`delete`), a program above 30 MB. | `sub:frt-cli+glue-bundle` | Partial | F-005, F-006 | crates/frt-cli/src/check.rs:208-257; hints exist, one is wrong for a planned test form, none is tested |
| R-07 | Exit check: The package is offered, accepted and started by the broker of B3, with the page of B2 and exactly these needs. 200 broken projects each give an error with a line and no package. Two builds in different folders have the same hash. | `sub:frt-cli+glue-bundle` | Partial | F-004 | tests/build.rs:40-155 (offer, accept, start, exact grant), tests/build.rs:158-172 (same bytes in two folders), tests/broken.rs:77-256 (at least 200 projects). One class of schema mistake has no line |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 1538ad0^:plans/app_a2_plan.md`) | `sub:frt-cli+glue-bundle` | Partial | F-003 | The results match the code I read. specs/frt_app.md:131 claims "on any computer", which C contradicts |

## 4. Canonical findings

### F-001 · Medium · Build report hides a removed or changed row condition

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-cli+glue-bundle` / R-02
- **Location:** `crates/frt-cli/src/lock.rs:93`

**Issue.** `frt.lock` has `read tasks(...) where not done`. The developer deletes `[database.tasks.only]`, so the app may now read every row. `frt build` prints the need with a blank mark and no "new". The broker counts the same change as grown needs. specs/frt_app.md says the report marks what is new.

**Evidence.** build.rs:195 `rights(need)` → lock.rs:93 `Read { table, columns, .. }` drops `condition` → build.rs:196-200 finds nothing new, mark `' '`. Broker side: frt-package/src/manifest.rs:995-1005 `WhereRemoved`/`WhereChanged` go to `added` → `NeedsChange::Grew`.
Note: the text of `frt.lock` does change, so a git diff and `--locked` still show it.

**Fix.** Keep the old condition per table in `Lock::needs`, and mark a removed or changed one with `+`.

**Test.** Build with `only`, remove it, expect a `+ read tasks(...)` line that names the old condition.

**At HEAD.** Still present (crates/frt-cli/src/lock.rs:93)

### F-002 · Medium · Build signs packages that the installer always refuses

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:frt-cli+glue-bundle` / R-03
- **Location:** `crates/frt-cli/src/build.rs:87`

**Issue.** `frt.toml` has `[rights] needs = ["notifications"]`, or `[[wants]]`, `[[provides]]` or `[[outside]]` without `optional = true`. `frt build` signs the package without an error or hint. `Broker::offer` then always fails with "package requires capabilities not available in this runtime". Plan section 2 says: "What it accepts, the installer accepts".

**Evidence.** build.rs:87 `manifest()` copies rights, wants, provides and outside → build.rs:90 only `check::package` per database → build.rs:123 writes. Broker: offer.rs:213-214 `check_runtime_support().ensure_installable()` → manifest.rs:743-811 (only `jit` and `background` are supported).

All places: crates/frt-cli/src/build.rs:87-92

**Fix.** Call `manifest.check_runtime_support().ensure_installable()` before compiling, with the `frt.toml` line.

**Test.** broken.rs case `needs = ["notifications"]` expects an error and no package.

**At HEAD.** Still present (crates/frt-cli/src/build.rs:87-92)

**Checked.** Only the broker calls `ensure_installable` (offer.rs:214); a search today finds no caller in `frt-cli`.

### F-003 · Medium · User's Cargo profile settings change the package

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-cli+glue-bundle` / R-05
- **Location:** `crates/frt-cli/src/program.rs:19`

**Issue.** Only `inherits`, `lto`, `codegen-units` and `strip` are fixed. `opt-level`, `panic`, `overflow-checks` and `debug-assertions` still come from `CARGO_PROFILE_*` or `[profile.release]` in `~/.cargo/config.toml`. A verifier with `opt-level = 2` there gets a different `bin/app`, and `--verify` says the package "was not built from this source, or with other versions of Rust or its linker". A publisher can also sign such a build unnoticed. The comment at program.rs:39-40 and specs/frt_app.md:131 claim the opposite.

**Evidence.** program.rs:34-48 passes the environment on and sets four values. The repo's own tests use this gap: tests/common/mod.rs:137 sets `CARGO_PROFILE_FRT_PACKAGE_OPT_LEVEL=1` for `frt build`.

All places: crates/frt-cli/src/program.rs:19-24

**Fix.** Also fix the remaining profile values with `--config`, and remove `CARGO_PROFILE_*` from cargo's environment (with an explicit switch for tests).

**Test.** Build once with `CARGO_PROFILE_RELEASE_OPT_LEVEL=1` and once without; the bytes must be equal.

**At HEAD.** Still present (crates/frt-cli/src/program.rs:19-24)

### F-004 · Medium · Store schema limits fail late, without a line

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-cli+glue-bundle` / R-07
- **Location:** `crates/frt-cli/src/check.rs:135`

**Issue.** A column `note VARCHAR(4000)` passes `AppSchema::parse`, but the store refuses tables whose indexable columns can exceed 4,064 bytes. The developer waits for the whole compile (390 s the first time, per the results), then gets "[database.tasks]: the tables cannot be used: ..." with no file or line. If the database has an `only` condition, the error comes early but blames that line of `frt.toml`. The exit check wants a line for each mistake, and specs/frt_app.md:119 says schemas are checked before compiling.

**Evidence.** program.rs:178 `AppSchema::parse` has no such limit (frt-app-schema/src/parse.rs:371-405) → check.rs:78-79 loops only over `only` → after `compile`, check.rs:130 → frt-store/src/app_schema.rs:191 `store_schema` → frt-sync/src/schema.rs:166-177 → `Error::Schema` → check.rs:135. With `only`: check.rs:92-93 adds `frt.toml line N`.

**Fix.** Call `store_schema` for each database in `schemas()`, and report the schema path with the table's line.

**Test.** broken.rs case with `title VARCHAR(4000)` expects `schema.sql line`.

**At HEAD.** Still present (crates/frt-cli/src/check.rs:93, 135)

### F-005 · Low · "No test" hint is wrong for `#[frt::test(runs = 1000)]`

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-cli+glue-bundle` / R-06
- **Location:** `crates/frt-cli/src/check.rs:256`

**Issue.** `has_test` looks for the text `test]`. The plan's main example (section 3.2) is `#[frt::test(runs = 1000)]`, which does not contain it. An app with only such tests is told that it has none. The macro itself came in a later phase.

**Evidence.** check.rs:235-239 → has_test → `text.contains("test]")`.

**Fix.** Also accept `test(` inside an attribute.

**Test.** A unit test of `has_test` with both forms, and with `#[cfg(test)]` alone.

**At HEAD.** Still present (crates/frt-cli/src/check.rs:256), and now reachable, because frt-app-macros/src/test.rs:33 accepts `runs`

### F-006 · Low · No test expects a hint or an installer-check error

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-cli+glue-bundle` / R-03, R-06
- **Location:** `crates/frt-cli/tests/build.rs:62`

**Issue.** The only assertion about hints is that a good app prints none, so an empty `check::hints` passes every test. `costs()` has unit tests, but not its use in the build. All SOURCE cases in broken.rs fail in the compiler, so the mapping from a query number to its name and place (check.rs:131-135, 180-204) never runs. Swapped lists there would go unnoticed.

**Evidence.** tests/build.rs:62; tests/broken.rs:258-338.

**Fix.** Build an app with an `OVER (...)` live query, an unexplained `delete` and no tests, and expect three hints. Unit-test `check::package` with one missing right per kind.

**At HEAD.** Partly fixed (a unit test in check.rs covers `check::package`); hints are still untested

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-cli+glue-bundle`: F-001 (Build report hides a removed or changed row condition); F-002 (Build signs packages that the installer always refuses); F-003 (User's Cargo profile settings change the package); F-004 (Store schema limits fail late, without a line); F-005 ("No test" hint is wrong for `#[frt::test(runs = 1000)]`)
- `dom:testing`: F-006 (No test expects a hint or an installer-check error)

## 6. High-leverage tests to add

1. Differential: for random `frt.toml` files (rights, wants, outside, wide columns), `frt build` succeeds exactly when `Broker::offer` accepts. Finds B and similar gaps.
2. Reproducibility under hostile settings: different `CARGO_PROFILE_*`, a `[profile.release]` in `CARGO_HOME/config.toml`, and another absolute path of the `frt` checkout.
3. Property: for random pairs of old and new needs, the report shows a `+` exactly when `compare_needs` says `Grew`.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- Whether two checkouts of the `frt` repository at different absolute paths give the same `bin/app`. From my knowledge of Cargo, the full path of a dependency outside the workspace goes into `-C metadata`, which `--remap-path-prefix` does not change. If so, `--verify` fails between two developers until A5. Both test apps use the same checkout, so no test would show it. Needs a build.
- Whether the full app with UI contains paths of the computer. The test for this uses an app without the UI feature.
- Timings, package size and "all checks pass" in the results: nothing was run.
