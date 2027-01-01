# Audit of `2fc5586` · app a2 phase G: random runs and planted mistakes

Commit of 2026-12-30, range `2fc5586^..2fc5586`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Low

Random tests now cover whole apps on several devices, generated projects and project files, and a script plants 16 mistakes that the tests must notice. The method is sound by reading, and no run was repeated for this audit. Three small gaps remain, and all are still in the code of today: a shortened failure can hide its first reason (F-001), and two comparisons would not notice something that is missing (F-002, F-003).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | A shortened `app-world` failure can hide the original reason | `crates/frt-sim/src/app_world.rs:134` |
| F-002 | Low | A dropped `only` condition or reason passes the TOML comparison | `crates/frt-package/tests/project.rs:357` |
| F-003 | Low | Random projects never check `tx.sql` statements in the package | `crates/frt-cli/tests/random.rs:535` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-cli+frt-package+frt-sim+glue+frt-test` | `crates/frt-cli/src/check.rs` (69)<br>`crates/frt-cli/tests/random.rs` (688)<br>`crates/frt-package/Cargo.toml` (3)<br>`crates/frt-package/tests/items.rs` (165)<br>`crates/frt-package/tests/project.rs` (190)<br>`crates/frt-sim/Cargo.toml` (1)<br>`crates/frt-sim/src/app_world.rs` (165)<br>`crates/frt-sim/src/app_world.sql` (17)<br>`crates/frt-sim/src/app_world/model.rs` (523)<br>`crates/frt-sim/src/app_world/order.rs` (282)<br>`crates/frt-sim/src/app_world/program.rs` (550)<br>`crates/frt-sim/src/main.rs` (14)<br>`Cargo.toml` (1)<br>`crates/frt-test/src/lib.rs` (2)<br>`crates/frt-test/src/run.rs` (58)<br>`crates/frt-test/src/world.rs` (7)<br>`crates/frt-test/tests/mistakes.py` (245)<br>`crates/frt-test/tests/shuffling.rs` (6)<br>`crates/frt-test/tests/two_devices.rs` (21) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:deps` (low risk) | `Cargo.lock` (2) | claims and pins |
| `sub:docs` (low risk) | `plans/app_a2_plan.md` (2)<br>`plans/app_a2_results.md` (47)<br>`plans/implementation_order.md` (4) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/app_a2_plan.md, section "11. G — Prove that it holds", as of 2fc5586^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Random runs (`--test app-world`):** random small programs made of ten commands and three queries, 2 to 4 devices, all disturbances. A slow model says what must come out, and `t` has to agree: conflicts, rows, state. 20,000 runs. | `sub:frt-cli+frt-package+frt-sim+glue+frt-test` | Met | F-001 | Ten commands and three queries: crates/frt-sim/src/app_world/model.rs:20-133. 2 to 4 devices: crates/frt-sim/src/app_world/program.rs:40-115. Disturbances are active from the start: crates/frt-sim/src/app_world.rs:90,103. Conflicts, rows and state are compared: crates/frt-sim/src/app_world/program.rs:448-509. The order search and its second check (crates/frt-sim/src/app_world/order.rs:92-253) are sound by reading. The 20,020 runs are only a claim |
| R-02 | **Random projects** for `frt build`: tables, queries and commands are generated, together with the needs that they must have. 300 of them, because each has to be compiled. | `sub:frt-cli+frt-package+frt-sim+glue+frt-test` | Met | F-003 | Generator and hand-written needs: crates/frt-cli/tests/random.rs:211-594. 300 projects as an ignored test: crates/frt-cli/tests/random.rs:684-688 |
| R-03 | **Hostile inputs:** changed sections in a program, 100,000 cases. A `frt.toml` with everything that TOML can do. | `sub:frt-cli+frt-package+frt-sim+glue+frt-test` | Met | F-002 | 100,000 sections: crates/frt-package/tests/items.rs:177-252. `frt.toml`: 77 changes alone, in pairs and with CRLF. The arithmetic gives the claimed 3,080 files: crates/frt-package/tests/project.rs:235-421 |
| R-04 | **Planted mistakes,** each in a copy of its own, plus an unchanged one: \| # \| Mistake \| \| --- \| --- \| \| 1 \| Leave out the mark of a setter \| \| 2 \| Forget columns that occur only in a condition \| \| 3 \| Take the needs from a debug build \| \| 4 \| Number queries in the order of the program \| \| 5 \| Check with more rights than the pack | `sub:frt-cli+frt-package+frt-sim+glue+frt-test` | Met | — | All 16 mistakes, plus variants, make 22 cases: crates/frt-test/tests/mistakes.py:43-154. I checked read-only that every edit's old text occurs exactly once in this snapshot |
| R-05 | Exit check: All runs and tests pass, all 16 mistakes are found, and the unchanged copy has none. | `sub:frt-cli+frt-package+frt-sim+glue+frt-test` | Unverified | — | plans/app_a2_results.md, "Verification". I may not run anything |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 2fc5586^:plans/app_a2_plan.md`) | `sub:frt-cli+frt-package+frt-sim+glue+frt-test` | Met | — | Deviations (mistake 6 planted together with 2, `version` above 2^63, two wrong expectations, rare number 11) are disclosed. The plan's requirements were not changed |

## 4. Canonical findings

### F-001 · Low · A shortened `app-world` failure can hide the original reason

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-cli+frt-package+frt-sim+glue+frt-test` / R-01
- **Location:** `crates/frt-sim/src/app_world.rs:134`

**Issue.** Seed S fails with a rare model disagreement. While events are left out, a smaller program fails for another reason. The shrinker accepts any failure, so it follows the second one. The report then shows only that one. Repeating the seed gives the same report, so the first reason is never shown.

**Evidence.** - `run` passes `message` to `failure` (crates/frt-sim/src/app_world.rs:108).
- `attempt` returns `.err()` of any failure (:139-142), and the reason from `shorten_events` is dropped (:143).
- `shorten_events` also replaces the panic hook with a no-op (crates/frt-sim/src/shorten.rs:44-45). `catch` in `frt-test` needs its own hook to record the message (crates/frt-test/src/run.rs:465-494), so every attempt says "the test ended without a message".
- The success branch prints only `failure.text` (crates/frt-sim/src/app_world.rs:146). `message` is used only at :147.

All places: crates/frt-sim/src/app_world.rs:134-149

**Fix.** Always print the original `message` first, as `Seeded::play` does. Better, accept only attempts that fail at the same place, which needs the hook of `frt-test` to stay installed.

**Test.** A program with two independent failures, where the smaller one appears only after shortening. The report must contain the first message.

**At HEAD.** Still present (crates/frt-sim/src/app_world.rs:143-147)

### F-002 · Low · A dropped `only` condition or reason passes the TOML comparison

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-cli+frt-package+frt-sim+glue+frt-test` / R-03
- **Location:** `crates/frt-package/tests/project.rs:357`

**Issue.** `only` and `reasons` are compared in one direction: for each entry that we read, TOML has the same. Entries that we lose are not noticed. If the parser lost `[database.tasks.only]` for one accepted spelling, `database.only` would be empty, the loop would run zero times, and the test would pass. The app would then ask for more rows than the developer wrote. I found no such mistake in the parser.

**Evidence.** `assert_same_values` compares the number of databases (:351-356) and the whole optional list (:365-376), but iterates only over `database.only` (:360) and `project.reasons` (:377) without comparing lengths.

All places: crates/frt-package/tests/project.rs:357-383

**Fix.** Compare the lengths of `only` and `reasons` with the tables of `toml_edit`.

**Test.** The same test, run against a parser that returns `only: Vec::new()`, must fail.

**At HEAD.** Still present (crates/frt-package/tests/project.rs:357-383)

### F-003 · Low · Random projects never check `tx.sql` statements in the package

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-cli+frt-package+frt-sim+glue+frt-test` / R-02
- **Location:** `crates/frt-cli/tests/random.rs:535`

**Issue.** The generator writes `tx.sql` commands (:387-413), but `Part` has no field for their text. `check` compares only live and single queries. If `queries.sql` lost its `-- statement` part, or kept one that nobody reaches, the needs would still be right and all 300 projects would pass. An installed app would then name statements that the store does not have. No other test closes this gap from `frt build` to the file: the package in crates/frt-cli/tests/build.rs:55 has 0 statements, and crates/frt-cli/tests/needs.rs:382 compares the numbering only with the program.

**Evidence.** `command` (:319-446) sets only `code`, `uses` and `call` → `Project::new` collects only `live` and `single` (:475-487) → `check` (:535-554).

All places: crates/frt-cli/tests/random.rs:535-554

**Fix.** Record statement text and types in `Part`. Compare the `-- statement N:` block in full, as is done for live queries, and add unreached ones to `unused`.

**Test.** Leave out `(Kind::Statement, ...)` when writing the file. A random project must fail.

**At HEAD.** Still present (file unchanged)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-cli+frt-package+frt-sim+glue+frt-test`: F-001 (A shortened `app-world` failure can hide the original reason)
- `dom:testing`: F-002 (A dropped `only` condition or reason passes the TOML comparison); F-003 (Random projects never check `tx.sql` statements in the package)

## 6. High-leverage tests to add

1. `app-world`: count each kind of disturbance (Pass, Delay, Repeat, Break, Restart, Slow, Clock) in `EXPECTED`. Today nothing would notice if one kind never reached this test.
2. `app-world`: add a command with `tx.sql`, whose steps depend on rows that another device changes at the same time.
3. A differential test of `frt build`: statements in `queries.sql` against the generator, with types and numbers.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- All run counts and times in the results (20,020 runs, 300 projects, 16 mistakes found).
- Not a defect of this commit: at HEAD, crates/frt-test/tests/mistakes.py:171 copies only `Cargo.toml`, `Cargo.lock`, `crates` and `specs`. Since 47f7c99, Cargo.toml:58 also names `third_party/accesskit_unix`, which crates/frt-shell uses. The copies probably no longer build there. I did not run it.
- - The script with the planted mistakes copies only `Cargo.toml`, `Cargo.lock`, `crates` and `specs`. That was enough at this commit. Since `47f7c99` it is not, so the script does not work today. See the report of that commit.
