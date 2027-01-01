# Audit of `09dfa6d` · broker b2 phase G: end-to-end, crash and planted-mistake tests

Commit of 2026-12-27, range `09dfa6d^..09dfa6d`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium

The tests cover crashes, revocation and late answers well. They leave out the two cases in which the broker of phase F fails: a channel that an old version opens after an update (F-001), and the rollback of a failed installation (F-002).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The version test avoids the case that fails | `crates/frt-broker/tests/b2.rs:663` |
| F-002 | Medium | No test runs the rollback of a failed installation | `crates/frt-broker/tests/b2_crash.rs:42` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/src/bin/frt-b1-app.rs` (147)<br>`crates/frt-broker/src/install.rs` (22)<br>`crates/frt-broker/src/reconcile.rs` (12)<br>`crates/frt-broker/src/state.rs` (20)<br>`crates/frt-broker/tests/b2.rs` (776)<br>`crates/frt-broker/tests/b2_crash.rs` (494)<br>`crates/frt-broker/tests/common/mod.rs` (217) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11 |
| `sub:docs` (low risk) | `plans/broker_b2_results.md` (60) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/broker_b2_plan.md, section "11. G — End-to-end tests and planted mistakes", as of 09dfa6d^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Installing** (`tests/b2.rs`): pack `frt-b1-app` with a manifest and `queries.sql` that give the B1 grant, including `where not archived`. Offer, accept, create space/role, start, request the database, query and submit. Hidden rows and columns stay hidden as in B1. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b2.rs:339-401 |
| R-02 | **Changed packages:** every byte of a small package, every shorter length, one appended byte. For a real package, 4,096 random positions plus every byte of header, index, signature and manifest. Contents from another validly signed package, another key, a weak/non-canonical key, a manifest naming another publisher. Each is refus | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b2.rs:445-498, 534-548 |
| R-03 | **Hostile packages:** `..`, absolute paths, empty components, NUL, `schema.sql/evil`, non-adjacent file-vs-folder prefix (`assets/a`, `assets/a-file`, `assets/a/b`), duplicate paths, a missing `bin/app`, too many entries, a total over the limit (including `u64` wrap), a size larger than the file, an unknown top-level name, a man | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b2.rs:501-646 |
| R-04 | **Updates:** same needs, installed silently (including updated `queries.sql`: running v1 keeps working while a newly started v2 calls its new query without a broker restart). Narrower needs: the running app gets `Revoked` for a dropped column; dropping a database removes rights and closes its channels. Grown needs (including wid | `sub:frt-broker` | Partial | F-001 | crates/frt-broker/tests/b2.rs:649-705. v1 never requests a database after the update |
| R-05 | **Revoking:** app A opens 3 database channels. A grant passed on from A's grant to app B (written into the table with narrowed rights, [D8]) opens 2. App C has an unrelated grant. Revoking A's grant closes all 5 channels, and both apps see the channels end and their calls fail. The store holds no grant for A or B. New requests g | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b2.rs:708-771 |
| R-06 | **Races:** revoke while `AddApp` is on its way (a test hook delays the store's answer) — the app gets `Denied` and the store closes the channel. Send `AddApp` and `Remove` in the same batch on the store control channel — no socket stays open. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b2.rs:787-835 (late and missing store answers). The same-batch case is claimed for tests/store_host.rs, which I did not read |
| R-07 | **Expiry:** a `Date` grant expiring in 1 s ends as if revoked. A `Date` or `AppCloses` grant that expired while the broker was down is revoked before the first request is answered. An `AppCloses` grant ends when the app closes its broker channel. `timerfd` `ECANCELED` and past-timestamp handling are unit tested. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b2.rs:215-229, 204-211, 257-259, 838-866. ECANCELED: crates/frt-broker/tests/state_and_grants.rs:1440 |
| R-08 | **Crashes** (`tests/b2_crash.rs`): a test hook stops the broker at each step of offer, accept, update (including a grown-needs update adding a second database), reinstall of an existing `apps/<hash>`, remove and revoke, without cleanup, then everything is opened again. Each time, the store's rights equal the active grants, no st | `sub:frt-broker` | Partial | F-002 | crates/frt-broker/tests/b2_crash.rs:326-446 covers every step of successful operations, not of a failing accept |
| R-09 | **Removing:** processes and rights end, the data stays. Restart the broker while the defining app is removed: a second app using that database still opens and queries it, and installing the defining app again gives the same app number and shows the old rows. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b2.rs:869-908 |
| R-10 | Exit check: All tests pass, all 18 planted mistakes are caught, the control copy has 0 findings, and 0 scopes are left. | `sub:frt-broker` | Partial | — | The mistakes were made in copies that are not in the commit, so I could not confirm them |
| R-11 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 09dfa6d^:plans/broker_b2_plan.md`) | `sub:frt-broker` | Met | — | The results openly report the failed control copies and the 5 s deadline |

## 4. Canonical findings

### F-001 · Medium · The version test avoids the case that fails

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-broker` / R-04
- **Location:** `crates/frt-broker/tests/b2.rs:663`

**Issue.** V1 opens both channels before the update (`until(... == 2)` at 668), and v2 keeps query 0 unchanged (669). The test therefore passes although a channel that v1 opens after the update gets v2's queries (`9549a7e` F-001). The results say "The tests found no error in the broker".

**Evidence.** Script v1 "open, rows, open, rows" → 668 waits for both → 672 updates.

All places: crates/frt-broker/tests/b2.rs:663-672

**Fix.** Give v2 a different query 0 and let v1 open again after the update.

**Test.** As described.

**At HEAD.** Still present (tests/b2.rs, same test)

### F-002 · Medium · No test runs the rollback of a failed installation

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-broker` / R-08
- **Location:** `crates/frt-broker/tests/b2_crash.rs:42`

**Issue.** All six scenarios succeed when not killed, and no test in b2.rs makes `accept` fail after its first state write. The rollback in install.rs (save the old state, repair stores, delete the database folder) never runs, so `9549a7e` F-005 stays hidden.

**Evidence.** SCENARIOS → crash_everywhere → at_every_step counts only the steps of a successful run.

All places: crates/frt-broker/tests/b2_crash.rs:42-102

**Fix.** Let the step hook return an error, and add a scenario whose store refuses `Install`.

**Test.** Fail at each step, then also kill during the rollback; compare with `before` and install again.

**At HEAD.** Still present (no rollback test found in crates/frt-broker/tests)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (The version test avoids the case that fails); F-002 (No test runs the rollback of a failed installation)

## 6. High-leverage tests to add

1. The two tests above.
2. Two launches of one app with an `AppCloses` grant: close one and state what the other may do.
3. A property test: random install, update, revoke and failure sequences, then `view` equals a model after reopening.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The table of 18 mistakes and 25 variants, because neither script nor copies are in the commit.
- "Homes now live in memory" holds only where the temporary folder is a tmpfs, as on this machine.
