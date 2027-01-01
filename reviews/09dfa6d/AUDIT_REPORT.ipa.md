# Audit of `09dfa6d` · broker b2 phase G: end-to-end, crash and planted-mistake tests

Commit of 2026-12-27, range `09dfa6d^..09dfa6d`. Line numbers refer to this commit unless noted. Paths without a folder are relative to `crates/frt-broker/`.

## 1. Executive summary and verdict

**Pass with Conditions** · 4 Medium, 6 Low

The tests use real signed packages and real processes in their sandboxes. Hostile packages are checked for the right reason, and the crash tests cannot pass without having reached a step. The hook for them cannot be set from outside of the process.

**Some of them prove less than they say.** The crash tests never contain a row, so a lost database would go unnoticed (F-002). They also only crash operations that succeed (F-001), and that hides F-005 of `9549a7e`. The statement that the third app goes on working after a revocation is not checked (F-003).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | No crash is tested while a failed installation is undone | `crates/frt-broker/tests/b2_crash.rs:42` |
| F-002 | Medium | The crash tests contain no row, so they would not notice lost data | `crates/frt-broker/tests/b2_crash.rs:273` |
| F-003 | Medium | That the third app goes on after a revocation is not checked | `crates/frt-broker/tests/b2.rs:764` |
| F-004 | Medium | If a package kills the worker, the test counts it as refused | `crates/frt-broker/tests/b2.rs:433` |
| F-005 | Low | The check for canonical keys can never fail, and the test does not notice | `crates/frt-broker/tests/b2.rs:543` |
| F-006 | Low | The race with a real store relies on 500 ms and does not notice if it did not happen | `crates/frt-broker/tests/b2.rs:814` |
| F-007 | Low | A grant of 3 s can end before the test needs it | `crates/frt-broker/tests/b2.rs:848` |
| F-008 | Low | Some changes of folders have no step | `crates/frt-package/src/unpack.rs:203` |
| F-009 | Low | If the child fails early, the test hangs instead of reporting it | `crates/frt-broker/tests/b2_crash.rs:462` |
| F-010 | Low | The expected result comes from the broker that is being tested | `crates/frt-broker/tests/b2_crash.rs:271` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/src/bin/frt-b1-app.rs` (147)<br>`crates/frt-broker/src/install.rs` (22)<br>`crates/frt-broker/src/reconcile.rs` (12)<br>`crates/frt-broker/src/state.rs` (20)<br>`crates/frt-broker/tests/b2.rs` (776)<br>`crates/frt-broker/tests/b2_crash.rs` (494)<br>`crates/frt-broker/tests/common/mod.rs` (217) | R-01 to R-11 |
| `sub:docs` (low risk) | `plans/broker_b2_results.md` (60) | R-12 |

## 3. Requirement compliance matrix

Source: plans/broker_b2_plan.md, section "11. G — End-to-end tests and planted mistakes".

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Installing, with hidden rows and columns | `sub:frt-broker` | Met | — | tests/b2.rs:339-401 |
| R-02 | Changed packages: every byte, every length, one more byte, other contents and keys | `sub:frt-broker` | Partial | F-004, F-005 | tests/b2.rs:404-498, :536-548 |
| R-03 | Hostile packages | `sub:frt-broker` | Met | — | tests/b2.rs:501-647, each case with its reason |
| R-04 | Updates | `sub:frt-broker` | Met | — | tests/b2.rs:85-142, :232-291, :650-709. A new channel of the running v1 is not part of the plan's list and not tested, see F-001 of `9549a7e` |
| R-05 | Revoking a grant with all that came from it, while C goes on | `sub:frt-broker` | Partial | F-003 | tests/b2.rs:712-770. All but the last part is proven |
| R-06 | Races | `sub:frt-broker` | Met | F-006 | tests/state_and_grants.rs:1868-2090 with a simulated store, tests/store_host.rs:295-508 for one batch |
| R-07 | Expiry | `sub:frt-broker` | Met | F-007 | tests/b2.rs:204-229, :836-866, tests/state_and_grants.rs:1371, :1654, :1799 |
| R-08 | Crashes at each step of all operations | `sub:frt-broker` | Partial | F-001, F-002, F-008, F-009, F-010 | tests/b2_crash.rs:42-102, :326-446. All named operations are there, but only when they succeed |
| R-09 | Removing: the data stays | `sub:frt-broker` | Met | — | tests/b2.rs:869-908 |
| R-10 | The 18 planted mistakes are found | `sub:frt-broker` | Not verified | — | All tests that the results name exist, and by reading they fit the mistakes. No script or patches are part of the commit, so the runs cannot be repeated |
| R-11 | The hook for steps cannot do harm in real use | `sub:frt-broker` | Met | — | src/install.rs:136-148 passes `None`, and `set_step_hook` is `pub(crate)` (src/state.rs:605). No variable of the environment and no message reaches it |
| R-12 | The results describe the phase truthfully | `sub:docs` | Partial | F-008 | plans/broker_b2_results.md, "Phase G". They openly name an unclean first run and two unreliable tests. "After each folder change" says too much |

## 4. Canonical findings

### F-001 · Medium · No crash is tested while a failed installation is undone

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-broker` / R-08
- **Location:** `crates/frt-broker/tests/b2_crash.rs:42`

**Issue.** In all six operations, the call succeeds. So the undo in `accept` never runs, neither with nor without a crash. It has a mistake that these tests would find: if the broker ends after the old state is written and before the folder of the new database is deleted, the app can never be installed again (F-005 of `9549a7e`).

**Evidence.** src/install.rs:653 `save(before)` → crash at "state renamed" → :667 is not reached. `only_known_files` (tests/b2_crash.rs:254) would notice the folder.

**Fix.** Add an operation whose `accept` fails after the reservation, for example with a store stopped by `SIGSTOP`.

**Test.** Kill it at every step, start again, and install again with a healthy store.

**At HEAD.** Still present. tests/b2_crash.rs has no such operation.

### F-002 · Medium · The crash tests contain no row, so they would not notice lost data

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-broker` / R-08, R-09
- **Location:** `crates/frt-broker/tests/b2_crash.rs:273`

**Issue.** No operation creates a space or a row, and `usable` expects zero rows. `View` compares versions, grants and rights, but not the records of the databases.

**Scenario.** A later change makes the repairing start create the folder of a database anew. The rights are installed again from the state, the query returns 0 rows, and all tests pass although everything of the user is gone. That the data stays is only tested without a crash (tests/b2.rs:869).

**Evidence.** tests/b2_crash.rs:206-239 (`View`), :273 `rows 0 0 7`.

**Fix.** Add a row in `two_apps`, expect it in `usable`, and compare the records of databases that existed before.

**Test.** Planted mistake: delete the database folder while repairing. The tests must find it.

**At HEAD.** Still present (crates/frt-broker/tests/b2_crash.rs:318).

### F-003 · Medium · That the third app goes on after a revocation is not checked

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-broker` / R-05
- **Location:** `crates/frt-broker/tests/b2.rs:764`

**Issue.** The comment says "C still sees changes". The test only checks that `app_pid` is `Some`. The table keeps this entry after the process has ended, so this is always true. The output of C is never read. If the revocation took C's rights too, C would repeat its query for 8 s, and the test would be over before that.

**Evidence.** src/process.rs:59-61, and entries leave the table only through `take_app`. `script_query` in src/bin/frt-b1-app.rs:360-379 repeats on every answer that it does not want, also on `Revoked`.

**Fix.** Let C end after `rows 0 1 7`, and check it with `success`.

**Test.** As above.

**At HEAD.** Weaker, but still present (crates/frt-broker/tests/b2.rs:815). `app_pid` is `None` after the end now, but a C that still repeats its query passes.

### F-004 · Medium · If a package kills the worker, the test counts it as refused

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-broker` / R-02
- **Location:** `crates/frt-broker/tests/b2.rs:433`

**Issue.** `refused` only wants an error and unchanged files. Offers run on the management thread. If a changed byte makes it panic, this offer and all later ones give an error, and the files stay the same. So the test passes, although nobody can install or revoke anything any more. The test with the real package ends with a valid offer and would notice, the two parts with the small one do not.

**Evidence.** tests/b2.rs:433 → src/install.rs:238 `manage` → :219-223 gives an error if the thread is gone.

**Fix.** Offer the unchanged package at the end of each part, and check the kind of the error.

**Test.** Planted mistake: panic for one certain length.

**At HEAD.** Mostly fixed, because offers run on the thread of their caller. The check itself is the same (crates/frt-broker/tests/b2.rs:486).

### F-005 · Low · The check for canonical keys can never fail, and the test does not notice

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker` / R-02
- **Location:** `crates/frt-broker/tests/b2.rs:543`

**Issue.** `validate_publisher_key` compares `vk.to_bytes()` with the bytes it was given. `ed25519-dalek` 3.0.0 returns exactly the bytes that it got, so both are always equal. The test uses y = p + 1. That is also a weak key, and its message contains the expected words "publisher key" as well. A key that is not canonical and not weak would be accepted. No attack was found, because somebody would need the secret key for one of very few points.

**Evidence.** crates/frt-package/src/lib.rs:114-125. In the library: `from_bytes` keeps `compressed`, and `to_bytes` returns it (src/verifying.rs:130, :175-183).

**Fix.** Compare with the point after encoding it again, `vk.to_edwards().compress()`.

**Test.** A key with y >= p that is not weak must give `InvalidPublisherKey`.

**At HEAD.** Still present (crates/frt-package/src/lib.rs:123). The same check is in crates/frt-sync/src/crypto.rs:187 and crates/frt-box/src/account.rs:77.

### F-006 · Low · The race with a real store relies on 500 ms and does not notice if it did not happen

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker` / R-06
- **Location:** `crates/frt-broker/tests/b2.rs:814`

**Issue.** If the app has not asked within 500 ms, the grant is gone already and it gets `Denied` directly. The test passes without the race. The test with a simulated store covers the case reliably.

**Fix.** Wait until the broker has sent `AddApp`.

**Test.** As above.

**At HEAD.** Still present (crates/frt-broker/tests/b2.rs:866).

### F-007 · Low · A grant of 3 s can end before the test needs it

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `test-gap` / `sub:frt-broker` / R-07
- **Location:** `crates/frt-broker/tests/b2.rs:848`

**Issue.** Within these 3 s, the test accepts one app, installs a second one, starts the first and opens three channels. The results themselves report more than 5 s for one command on a busy computer.

**Fix.** Set the date when the channels are open.

**Test.** Run it next to a build.

**At HEAD.** Still present (crates/frt-broker/tests/b2.rs:895).

### F-008 · Low · Some changes of folders have no step

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker` / R-08, R-12
- **Location:** `crates/frt-package/src/unpack.rs:203`

**Issue.** The results say that the broker is killed "after each folder change". There is no step while the staging folder of a package that already exists is deleted, inside `stage_schema`, between two folders of the cleanup, and while an offer is declined. By reading, the next start repairs all of these.

**Evidence.** The steps are in src/install.rs:323-634, src/reconcile.rs:152-396 and src/state.rs:647-689.

**Fix.** Add steps, or correct the sentence.

**Test.** As above.

**At HEAD.** Still present.

### F-009 · Low · If the child fails early, the test hangs instead of reporting it

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker` / R-08
- **Location:** `crates/frt-broker/tests/b2_crash.rs:462`

**Issue.** The test opens a named pipe for writing and waits for the reader. If the child ends before, for example because a store was too slow, nobody ever reads, and the message of the child is never shown.

**Fix.** Open the pipe with `O_NONBLOCK` in a loop that also looks whether the child still runs.

**Test.** Let the child fail before it opens the pipe.

**At HEAD.** Still present (crates/frt-broker/tests/b2_crash.rs:529).

### F-010 · Low · The expected result comes from the broker that is being tested

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker` / R-08
- **Location:** `crates/frt-broker/tests/b2_crash.rs:271`

**Issue.** Whether an app must get its database is decided by `has_active_grant`, the same table that answers the app. If the start forgot to publish a grant, the test would expect `denied` and pass.

**Fix.** Decide from `view.grants`.

**Test.** Planted mistake: leave out one grant when publishing.

**At HEAD.** Still present (crates/frt-broker/tests/b2_crash.rs:316).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 and F-002 first. Together with the correction of F-005 of `9549a7e`
- `dom:testing`: F-003, F-010, F-006, F-007, F-009, F-008
- `dom:security`: F-005, at all three places
- Nearly nothing to do at HEAD: F-004

## 6. High-leverage tests to add

1. `accept` fails at each command after the reservation, and the broker is killed at each step of the undo. Then start and install again.
2. All crash tests with rows. Compare all rows, roles and records of databases before and after.
3. Two crashes in a row: kill the repairing start at each step after each crash.
4. Revoke while a third app reads and writes on channels that it opened before. It must end successfully.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- Whether the tests pass, how often they fail, and whether each of the 25 variants was really found.
- Whether two of the refusals (tests/b2.rs:634-646) contain the expected word because of the missing right, or because the message repeats the SQL.
- `Home::new` uses the folder for temporary files. Where that is on a disk, the problem with the 5 s from the results can come back.
- Power failures, which the results exclude.
