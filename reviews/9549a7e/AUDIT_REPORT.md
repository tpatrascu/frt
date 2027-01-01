# Audit of `9549a7e` · broker b2 phase F: manage signed app installs, launches and grant reconciliation

Commit of 2026-12-26, range `9549a7e^..9549a7e`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 4 Medium, 1 Low

Installing, updating and removing apps survive a crash at every step of a successful run. An old version that is still running gets the queries of the new version for each channel that it opens after an update (F-001), so it can read wrong rows or run a wrong statement within its rights. Repeating a revocation after a failed save reports success although nothing was saved (F-002). Both are still open, as is F-005.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A running old version gets the new version's queries | `crates/frt-broker/src/serve.rs:1286` |
| F-002 | Medium | Repeating a failed revocation reports success but saves nothing | `crates/frt-broker/src/install.rs:394` |
| F-003 | Medium | Revocation waits without limit behind package unpacking | `crates/frt-broker/src/install.rs:227` |
| F-004 | Medium | One slow or broken database keeps the whole broker from starting | `crates/frt-broker/src/install.rs:310` |
| F-005 | Medium | An interrupted rollback blocks installing that app forever | `crates/frt-broker/src/install.rs:643` |
| F-006 | Low | Every app launch leaves records behind until shutdown | `crates/frt-broker/src/install.rs:359` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/Cargo.toml` (1)<br>`crates/frt-broker/src/bin/frt-b1-app.rs` (40)<br>`crates/frt-broker/src/grants.rs` (89)<br>`crates/frt-broker/src/install.rs` (758)<br>`crates/frt-broker/src/lib.rs` (7)<br>`crates/frt-broker/src/process.rs` (36)<br>`crates/frt-broker/src/reconcile.rs` (390)<br>`crates/frt-broker/src/serve.rs` (471)<br>`crates/frt-broker/tests/b2.rs` (424) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11 |
| `sub:deps` (low risk) | `Cargo.lock` (1) | claims and pins |
| `sub:docs` (low risk) | `plans/broker_b2_results.md` (21) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/broker_b2_plan.md, section "10. F — Broker: offer, accept, update, remove, revoke", as of 9549a7e^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **`Broker::open(home, paths)`:** acquire `broker/lock`, run B1 startup checks, load `BrokerState`, expire overdue `Date` grants and any `AppCloses` grants (persisting state if any expired), clean up `.staging-*` and unreferenced `apps/<hash>` using `remove_readonly_tree` ([C step 5]), start a store for each database, call `Open( | `sub:frt-broker` | Partial | F-004 | crates/frt-broker/src/install.rs:136-195, 298-317. The order is right, but one slow or broken store stops the whole start |
| R-02 | **`offer(file) -> Offer`,** on a worker thread so the `epoll` thread never waits. Verify and stream-unpack to staging. Check identity and version against the installed app. For each declared database, locate `schema.sql` (staging for `defines`, `databases/<id>/schema.sql` for `uses`; refuse if a `uses` database does not exist),  | `sub:frt-broker` | Met | — | crates/frt-broker/src/install.rs:439-549. It runs on the management worker, which causes C |
| R-03 | **`accept(offer, choices)`:** on the serialized management worker, in the order of the diagram in [section 3] (for a new defining database, generate a fresh random `DeviceKey` and write `databases/<id>/schema.sql` `0444`; for a grown-needs update, also `Remove` any dropped database, `ChangeGrant` + `OpenApp` on existing database | `sub:frt-broker` | Partial | F-005 | crates/frt-broker/src/install.rs:551-660. An interrupted rollback is not repaired |
| R-04 | **Updates.** Same key and name and a higher version. For the defining app, `schema.sql` must be byte-identical to `databases/<id>/schema.sql` ([D10]). Both silent and interactive updates run `--check` with the preserved user choices (spaces and still-valid accepted optional items) first. Equal or narrower needs (including unchan | `sub:frt-broker` | Partial | F-001 | crates/frt-broker/src/install.rs:236-251, crates/frt-broker/src/reconcile.rs:306-389. A running v1 does not keep its queries for new channels |
| R-05 | **`remove_app(app)`:** serialized on the management worker: write state marking the app removed and dropping its grants (and any grants passed on from them), mark revoked in memory on the `epoll` thread, stop the app's scopes off the `epoll` thread, then send `Remove` to each affected store. `databases/<id>/` and `databases/<id> | `sub:frt-broker` | Met | — | crates/frt-broker/src/install.rs:407-437 |
| R-06 | **`revoke(grant)`:** mark the grant and its descendants as revoked in memory on the `epoll` thread at once, so every new request is denied immediately. On the management worker, write the state, send `Remove` for each affected app and database, and send `event Revoked(grant)` on the holder's broker channel (if negotiated version | `sub:frt-broker` | Partial | F-002, F-003 | crates/frt-broker/src/install.rs:256-266, 389-405; crates/frt-broker/src/reconcile.rs:293-302 |
| R-07 | **`RequestDatabase(name)`:** resolve `name` through the running process's launched manifest (or passed-on grant metadata), find the active grant, and send `AddApp` with a new channel number. When the store answers `Ok`, check the grant again. If it was revoked in the meantime, drop the app socket end and reply `Denied` (letting  | `sub:frt-broker` | Met | — | crates/frt-broker/src/serve.rs:1222-1330, 1365-1428 |
| R-08 | **`start_app(app)`:** spawn the app off the `epoll` thread with `MountLayout::AppPackage` on `apps/<current hash>`, `Profile::AppJit` only if the user accepted `jit`, default limits, then register its broker channel, launched package hash and seccomp listener on the `epoll` thread. | `sub:frt-broker` | Met | F-001 | crates/frt-broker/src/install.rs:333-376. The package hash is recorded but never used to pick queries |
| R-09 | **`FixedConfig`** fills an in-memory grant table and is never written ([D9]). | `sub:frt-broker` | Met | — | crates/frt-broker/src/lib.rs:241-262 (`worker: None`) |
| R-10 | Exit check: The tests of [phase G] pass, and all B1 tests pass unchanged. | `sub:frt-broker` | Partial | — | The commit changes no B1 test file. Phase G is a later commit; test results not checked |
| R-11 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 9549a7e^:plans/broker_b2_plan.md`) | `sub:frt-broker` | Met | — | The results describe the code correctly. The plan file is unchanged |

## 4. Canonical findings

### F-001 · High · A running old version gets the new version's queries

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-broker` / R-04
- **Location:** `crates/frt-broker/src/serve.rs:1286`

**Issue.** V1 is running. v2 has equal needs but reordered `queries.sql`, and `update()` installs it silently. v1 then requests the database again, or for the first time. Its new channel is bound to v2's queries, so v1's "query 0" or "statement 0" runs whatever v2 put at that number. The app gets wrong rows, or runs the wrong write within its rights. The plan says a running v1 keeps "v1 `Arc<App>`". Plan line 247 (`AddApp` attaches the "current" app) is the source of the gap.

**Evidence.** Update → reconcile sends OpenApp (crates/frt-broker/src/reconcile.rs:378) → crates/frt-broker/src/store_host.rs:468 replaces `current[app]` → v1 calls RequestDatabase → crates/frt-broker/src/serve.rs:1286 sends AddApp with only `app_id` → crates/frt-broker/src/store_host.rs:597 takes `current` → crates/frt-broker/src/store_host.rs:631 `app.query(number)`. `Launch.package_hash` (crates/frt-broker/src/serve.rs:81) is read only by `PackageHash`.

All places: crates/frt-broker/src/serve.rs:1286-1291 (with crates/frt-broker/src/reconcile.rs:378-386)

**Fix.** Send the launched package hash in AddApp and keep one `Arc<App>` per hash while it has launches, or deny with "restart needed".

**Test.** Start v1, update to a v2 with queries 0 and 1 swapped, let v1 open a channel, and expect v1's result for query 0.

**At HEAD.** Still present (crates/frt-broker/src/serve.rs:2385-2388, crates/frt-broker/src/store_host.rs:897)

**Checked.** `AddApp` carries only `app_id` (serve.rs:1286, today serve.rs:2385), and the store takes `self.current` (store_host.rs:597, today store_host.rs:897), which `OpenApp` has replaced.

### F-002 · Medium · Repeating a failed revocation reports success but saves nothing

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker` / R-06
- **Location:** `crates/frt-broker/src/install.rs:394`

**Issue.** `revoke(g)` fails to write the state (disk full), so the caller gets an error. The user frees space and revokes again. The loop's table no longer has `g`, so the outcome is empty and `finish_revoke` returns Ok. `self.state` and the file still contain `g`. At the next start the grant is active and reconcile installs the rights again. Any later save also writes `g` back.

**Evidence.** crates/frt-broker/src/install.rs:261 revoke_grant → crates/frt-broker/src/grants.rs:812-834 empty outcome → crates/frt-broker/src/install.rs:394 Ok. The first call left `self.state` unchanged (save, 326-331). Next start: crates/frt-broker/src/install.rs:313 → crates/frt-broker/src/reconcile.rs:359.

All places: crates/frt-broker/src/install.rs:394-396

**Fix.** Compute the revoked set from `self.state` for the requested id (plus descendants), not only from the loop's outcome.

**Test.** Inject a write fault, revoke (error), revoke again (Ok), reopen, and expect no grant and no store rights.

**At HEAD.** Still present (crates/frt-broker/src/install.rs:234-245, 775-791)

**Checked.** `finish_revoke` filters by `self.state` (install.rs:392) but gets its list from the table of the loop, where the first call has already removed the grant. The second list is empty, and line 395 returns `Ok`.

### F-003 · Medium · Revocation waits without limit behind package unpacking

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-broker` / R-06
- **Location:** `crates/frt-broker/src/install.rs:227`

**Issue.** `offer` runs on the same worker that saves revocations and sends `Remove`. While it unpacks, open channels of a revoked or expired grant stay usable. The 5 s stop rule does not help, because its clock starts only when the worker gets there. A package path on a stalled mount, or a FIFO, blocks the worker for as long as the read blocks.

**Evidence.** Work::Run(offer) → unpack_file. Revoke only queues finish_revoke (crates/frt-broker/src/install.rs:262); expiry only queues Work::Expired (crates/frt-broker/src/serve.rs:542-543). Phase H measured 128 to 143 ms median and 7.6 s once.

All places: crates/frt-broker/src/install.rs:227-230, 439-440

**Fix.** Unpack and check outside the worker.

**Test.** Offer from a FIFO that is never completed, revoke, and expect the channels to end within a bound.

**At HEAD.** Fixed (crates/frt-broker/src/offer.rs:97-101 runs on the caller's thread)

### F-004 · Medium · One slow or broken database keeps the whole broker from starting

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker` / R-01
- **Location:** `crates/frt-broker/src/install.rs:310`

**Issue.** Every database is opened in sequence with `?`, and `Open` has the general 5 s limit (crates/frt-broker/src/serve.rs:97). If one store needs longer, or one schema or package folder is damaged, `Broker::open` fails. Then no app works, and `remove_app` cannot be called for the broken one. Phase G's results (line 97) name the slow-disk case.

**Evidence.** Open → manage(startup) → start_store (crates/frt-broker/src/reconcile.rs:221) → Err → Broker dropped (crates/frt-broker/src/install.rs:193).

All places: crates/frt-broker/src/install.rs:310-314

**Fix.** Leave a failing database offline and go on; give `Open` a longer limit.

**Test.** Two databases, damage one `schema.sql`, open, and expect the other app to work.

**At HEAD.** Partly fixed. Stores start on demand with 60 s (crates/frt-broker/src/process.rs:49), but `startup` still checks every schema with `?`

### F-005 · Medium · An interrupted rollback blocks installing that app forever

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker` / R-03
- **Location:** `crates/frt-broker/src/install.rs:643`

**Issue.** The first installation of a defining app fails after state write 1. The rollback saves the old state, then stops the store and deletes `databases/<id>`. If the broker dies in between, or `stop_store` returns an error (`?` at 644), the folder stays but no state names it. Every later accept returns "unregistered database directory exists". Startup only visits `state.databases` (310), so nothing removes the folder.

**Evidence.** 633 save(before) → 644/647 not reached → restart → accept → 576.

All places: crates/frt-broker/src/install.rs:643-649, 576-578

**Fix.** At startup, remove or quarantine folders under `databases/` that the state does not name.

**Test.** Make `Install` fail, kill at the step after `save(before)`, reopen, install again.

**At HEAD.** Still present (crates/frt-broker/src/install.rs:842-843)

### F-006 · Low · Every app launch leaves records behind until shutdown

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `perf` / `sub:frt-broker` / R-08
- **Location:** `crates/frt-broker/src/install.rs:359`

**Issue.** `ProcessTable.apps`, `launches` and the loop's listener entry are removed only by `remove_app`. Without a `wait_app` call, the exited child also stays a zombie. A broker that runs for weeks keeps growing.

**Evidence.** start_app → insert_app, launches.insert. On exit, crates/frt-broker/src/serve.rs:960 removes only the channel; listener cleanup (crates/frt-broker/src/serve.rs:744) covers stores only.

All places: crates/frt-broker/src/install.rs:359, 374

**Fix.** Collect ended launches and keep a bounded history.

**Test.** 200 short launches without `wait_app`, then no zombies.

**At HEAD.** Partly fixed (ended processes hold no handles; entries stay, crates/frt-broker/src/process.rs:392)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-broker`: F-001 (A running old version gets the new version's queries)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker`: F-002 (Repeating a failed revocation reports success but saves nothing); F-004 (One slow or broken database keeps the whole broker from starting); F-005 (An interrupted rollback blocks installing that app forever)
- `dom:concurrency-perf`: F-003 (Revocation waits without limit behind package unpacking); F-006 (Every app launch leaves records behind until shutdown)

## 6. High-leverage tests to add

1. v1 opens a database after a v2 with renumbered queries was installed.
2. Revoke with a failed state write, revoke again, reopen.
3. `accept` failing at each store command after write 1, with a crash inside the rollback.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- After a crash, fdb retries its lock for only about 0.5 s. A store that is still saving could make the next `Broker::open` fail. Not traced to a concrete duration.
- `check()` waits for the checker's exit without a limit (crates/frt-broker/src/reconcile.rs:198). It needs a checker that answers and then never ends. HEAD uses a limit.
