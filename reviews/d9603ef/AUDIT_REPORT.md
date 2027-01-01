# Audit of `d9603ef` · plans/broker_b2_plan.md

Commit of 2026-12-26, range `d9603ef^..d9603ef`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 5 Medium, 2 Low

The commit adds the plan for step B2 of the broker (signed packages, grants in a file, revoking) and a rule against backwards compatibility in `AGENTS.md`. The plan is detailed, and what it says about the present code of `frt-store` and `frt-ipc` was right where I checked it. Its order of steps leaves a database without a schema if the broker crashes during an installation (F-002). It does not say that an old offer must be refused (F-001), and three rules about revoking harm other apps or leave something open (F-003, F-004, F-005). F-007 contradicts the rule from the same commit. The code that followed corrects all of them, so nothing is open today. Only the text of the plan is unchanged.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | An old offer can still be accepted and bring back an old version | `plans/broker_b2_plan.md:263` |
| F-002 | Medium | A crash during an installation leaves a database without its schema | `plans/broker_b2_plan.md:135` |
| F-003 | Medium | Revoking a busy app can take the database from all other apps | `plans/broker_b2_plan.md:266` |
| F-004 | Medium | Open channels stay usable while the broker unpacks a package | `plans/broker_b2_plan.md:256` |
| F-005 | Medium | A passed-on grant keeps rights that its source has lost | `plans/broker_b2_plan.md:264` |
| F-006 | Low | An `AppCloses` grant ends while another process of the app still runs | `plans/broker_b2_plan.md:211` |
| F-007 | Low | The plan demands a compatible second version that `AGENTS.md` forbids | `plans/broker_b2_plan.md:249` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `AGENTS.md` (4)<br>`plans/broker_b2_plan.md` (352) | R-01, R-02, R-03, R-04 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Packages and rights only change as the user accepted | `sub:docs` | Partial | F-001 | `plans/broker_b2_plan.md:262-264`. Needs are compared and shown, but an old offer is not checked again |
| R-02 | Revoking leaves nothing open and does not harm others | `sub:docs` | Partial | F-003, F-004, F-005, F-006 | `plans/broker_b2_plan.md:256, 264, 266, 267` |
| R-03 | The plan follows the policy added in the same commit | `sub:docs` | Broken | F-007 | `AGENTS.md:3-5` against `plans/broker_b2_plan.md:78, 249, 266` |
| R-04 | The state survives a crash at any point | `sub:docs` | Partial | F-002 | The file itself is safe (`plans/broker_b2_plan.md:207`), but the state can name a database whose schema was never written |

## 4. Canonical findings

### F-001 · Medium · An old offer can still be accepted and bring back an old version

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-01
- **Location:** `plans/broker_b2_plan.md:263`

**Issue.** The broker checks identity, version, needs and choices when it makes the offer. The plan does not say that `accept` checks them again, although other changes can happen in between.
1. Version 1 is installed. The user opens the packages of version 2 and version 3, so there are two offers.
2. The user accepts version 3, then version 2. Both were newer than version 1 when they were offered.
3. The app is back at version 2, although versions may only go up. The page also compared its needs with version 1 and not with what is installed.
The same happens if a grant is revoked between the offer and the acceptance. The choices then come from a grant that no longer exists.

**Evidence.** `plans/broker_b2_plan.md:262` (all checks are in `offer`) → 263 (`accept` begins with the changes) → 256 (the state has a `generation`, but nothing compares it).

**Fix.** Keep the `generation` of the state in the `Offer`, and refuse `accept` if it has changed.

**Test.** The sequence above. Accepting version 2 must fail, and version 3 must stay.

**At HEAD.** Fixed in `9549a7e` (`accept` refuses a "stale offer"). Today in crates/frt-broker/src/install.rs:186 and crates/frt-broker/src/offer.rs:114.

### F-002 · Medium · A crash during an installation leaves a database without its schema

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-04
- **Location:** `plans/broker_b2_plan.md:135`

**Issue.** For a new database, the plan first writes the state with the database and only then `databases/<id>/schema.sql`.
1. The broker crashes or the computer loses power between these two steps.
2. At the next start, the broker deletes the staging folder, which has the only other copy of the schema.
3. It then starts a store for each database of the state and opens `databases/<id>/schema.sql`, which does not exist.
The plan does not say what happens then. It claims that one rule repairs every crash during an installation, but this rule only compares the rights in the stores. The plan also does not ask for the file to be synced. After a power failure it can be empty although the state already counts the app as installed.

**Evidence.** `plans/broker_b2_plan.md:135-136` (order of the steps) → 258 (the start deletes `.staging-*` and opens the schema of each database) → 152 (D6 claims to repair every crash). 198 and 207 ask for syncing packages and state, but 263 does not for `schema.sql`.

**Fix.** Write and sync a temporary copy of the schema before the first write of the state. At the start, finish its renaming if the hash fits the state.

**Test.** End the broker directly after the first write of the state and open it again. The start must succeed, and a second attempt must install the package.

**At HEAD.** Fixed in `9549a7e` (`stage_schema` writes and syncs `databases/schema.new` before the state, and `finish_schema` completes it at the start). Today in crates/frt-broker/src/reconcile.rs:274 and 289.

### F-003 · Medium · Revoking a busy app can take the database from all other apps

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `architecture` / `sub:docs` / R-02
- **Location:** `plans/broker_b2_plan.md:266`

**Issue.** If a store does not confirm a `Remove` within 5 s, the broker stops the whole store. The store answers database calls on one thread, and the plan itself says that three slow queries of 2 s each are enough to exceed the limit. Starting stores on demand and after crashes comes only in B3. So an app with a few slow queries in the queue causes the stop when its grant is revoked, and every other app loses this database until the broker starts again. The list of risks names the delay, but not this consequence.

**Evidence.** `plans/broker_b2_plan.md:266` (stop after 5 s) → 347 (the limit can be exceeded) → 31 and 156 (no restart before B3).

**Fix.** Start the store again after it was stopped for this reason. Otherwise name the consequence and accept it for B2.

**Test.** App A queues four slow queries. Revoke its grant. App B must still be able to use the database afterwards, without a restart of the broker.

**At HEAD.** Fixed in `3b541c8` (stores start again when somebody needs them). Today `discard_store` in crates/frt-broker/src/reconcile.rs:391 ends the store, and it starts again on demand.

### F-004 · Medium · Open channels stay usable while the broker unpacks a package

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:docs` / R-02
- **Location:** `plans/broker_b2_plan.md:256`

**Issue.** One worker does all changes one after the other, also a silent update. Such an update verifies, unpacks and checks a whole package, which may have up to 1 GiB. If the user revokes a grant meanwhile, new requests are denied at once. The state write and the `Remove` in the store wait for the worker. Until then, the app goes on reading and writing through the channels it already has. The plan measures revoking only without other work, so its own limit of 100 ms does not find this.

**Evidence.** `plans/broker_b2_plan.md:256` (the operations of the one worker) → 264 (a silent update runs the complete check first) → 266 (`Remove` runs on the same worker) → 323 (the measurement). `plans/broker_b2_results.md` later measured 128 to 143 ms, and once 7.6 s on a slow disk, for an offer on this worker.

**Fix.** Verify, unpack and check on another thread. Only the change of the state and of the stores needs the worker.

**Test.** Hold an update in the middle of unpacking and revoke a grant of another app. Its channels must end before the update goes on.

**At HEAD.** Fixed in `e9370d1` (offers run on the thread of the caller, and `update` only looks at the state again).

### F-005 · Medium · A passed-on grant keeps rights that its source has lost

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-02
- **Location:** `plans/broker_b2_plan.md:264`

**Issue.** An app can pass on a narrower copy of its own grant. The plan stores the rights of such a grant as a fixed list, so that nothing overwrites them. If an update takes a column or a whole database from the source, the plan changes only the grant of the updated app.
1. App A may read `tasks(title, notes)` and has passed this on to app B.
2. Version 2 of A no longer needs `notes`. The update runs without a question.
3. `ChangeGrant` takes `notes` from A. B keeps it, also after a restart, because the start takes the stored list as correct.
B then has more than the grant that it came from. In B2 only tests can create such grants, so this would become real with B5.

**Evidence.** `plans/broker_b2_plan.md:206` (fixed list for `PassedOnBy`) → 264 (narrower needs change only the app itself, and a dropped database causes only its own `Remove`) → 152 (the start uses the stored list). `specs/frt_broker.md`, section 4.3, calls the new grant a narrower copy.

**Fix.** If an update changes the rights of a grant, revoke the grants that were passed on from it, or reduce them in the same step.

**Test.** Pass on a grant with a column, update the source to a version without this column, and query the column from the second app. It must be refused.

**At HEAD.** Fixed in `9549a7e` (`plan_grants` revokes derived grants if the rights of their source change). Today in crates/frt-broker/src/install.rs:936.

### F-006 · Low · An `AppCloses` grant ends while another process of the app still runs

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:docs` / R-02
- **Location:** `plans/broker_b2_plan.md:211`

**Issue.** The grant ends when "the holder's broker channel closes". An app can have several processes, and the plan itself lets an old and a new version run at the same time. Each process has its own channel to the broker. If one of them ends, the others lose their access although the app is still open.

**Evidence.** `plans/broker_b2_plan.md:211` and 267 (one closed channel ends the grant) → 264 (two versions run side by side).

**Fix.** End the grant with the last process of the app.

**Test.** Start an app twice and end one process. The other one must still be able to query.

**At HEAD.** Fixed in `52dd43e` (crates/frt-broker/src/serve.rs:2146-2148 looks for other processes of the app first).

### F-007 · Low · The plan demands a compatible second version that `AGENTS.md` forbids

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-03
- **Location:** `plans/broker_b2_plan.md:249`

**Issue.** The same commit adds the rule that interfaces stay at version 1 and need no backwards compatibility. The plan demands `Broker @2`, an event with `@since 2` and compatibility with `Broker @1` of B1. An app with the old version would also never learn that its grant was revoked. This was built, needed extra code and a test for the negotiated version, and was removed two steps later.

**Evidence.** `AGENTS.md:3-5` against `plans/broker_b2_plan.md:78` (`Broker @2`), 249 (compatible with B1) and 266 (`Revoked` only if the version is at least 2).

**Fix.** Change `Broker @1` in place and send `Revoked` to every app.

**Test.** None needed.

**At HEAD.** Fixed in `80a0a79` (crates/frt-broker/interfaces/broker.frt:175 is `Broker @1`). The text of the plan still says `@2`.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

Nothing to do at HEAD: F-001, F-002, F-003, F-004, F-005, F-006, F-007

## 6. High-leverage tests to add

- End the broker after every single step of an installation, an update and a revocation, and open it again. Each time, the versions, the grants and the rights in the stores must together be those from before or after the operation.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- Whether the files survive a power failure. The later crash tests only end the process, which keeps the page cache.
- I compared the plan with the code that followed only for the points above, not line by line.
