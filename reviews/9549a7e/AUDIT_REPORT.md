# Audit of `9549a7e` · broker b2 phase F: manage signed app installs, launches and grant reconciliation

Commit of 2026-12-26, range `9549a7e^..9549a7e`. Line numbers refer to this commit unless noted. Paths without a folder are relative to `crates/frt-broker/src/`.

## 1. Executive summary and verdict

**Needs Remediation** · 4 High, 6 Medium, 2 Low

Installing, updating, revoking and repairing at the start follow the order of the plan, and the loop never waits for the worker. A revocation is checked again after the store has answered, and an offer that has become old is refused.

**Four paths break a promise of this step,** three of them still at HEAD: an old process can run statements of the new version (F-001), a revocation that is tried again after a failed write is reported as done but comes back (F-003), and an expired grant can keep its access (F-004). The fourth one, offers that hold up revocations (F-002), was mostly fixed in B3.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | After an update, a running v1 gets the queries and statements of v2 on every new channel | `crates/frt-broker/src/serve.rs:1286` |
| F-002 | High | An offer holds up every revocation without a limit | `crates/frt-broker/src/install.rs:227` |
| F-003 | High | Revoking again after a failed write reports success, and the grant returns at the next start | `crates/frt-broker/src/install.rs:394` |
| F-004 | High | A lost expiry now leaves the app its access until the next start | `crates/frt-broker/src/grants.rs:952` |
| F-005 | Medium | If undoing an installation is interrupted, this app can never be installed again | `crates/frt-broker/src/install.rs:633` |
| F-006 | Medium | A failed sync after the rename can leave a state with which the broker does not start | `crates/frt-broker/src/install.rs:632` |
| F-007 | Medium | An update that makes a needed `read` optional cannot be offered | `crates/frt-broker/src/install.rs:485` |
| F-008 | Medium | The worker waits for the checker without a limit, and ended launches are never removed | `crates/frt-broker/src/reconcile.rs:198` |
| F-009 | Medium | One bad or slow database keeps the whole broker from starting | `crates/frt-broker/src/install.rs:310` |
| F-010 | Medium | The paths on which something fails have no test | `crates/frt-broker/tests/b2.rs:147` |
| F-011 | Low | Reading the output of a running app can block the worker for ever | `crates/frt-broker/src/lib.rs:304` |
| F-012 | Low | If one of several processes of an app ends, the others lose an `AppCloses` grant | `crates/frt-broker/src/serve.rs:963` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/Cargo.toml` (1)<br>`crates/frt-broker/src/bin/frt-b1-app.rs` (40)<br>`crates/frt-broker/src/grants.rs` (89)<br>`crates/frt-broker/src/install.rs` (758)<br>`crates/frt-broker/src/lib.rs` (7)<br>`crates/frt-broker/src/process.rs` (36)<br>`crates/frt-broker/src/reconcile.rs` (390)<br>`crates/frt-broker/src/serve.rs` (471)<br>`crates/frt-broker/tests/b2.rs` (424) | R-01 to R-09 |
| `sub:deps` (low risk) | `Cargo.lock` (1) | claims and pins |
| `sub:docs` (low risk) | `plans/broker_b2_results.md` (21) | R-10 |

## 3. Requirement compliance matrix

Source: `plans/broker_b2_plan.md`, section "10. F — Broker: offer, accept, update, remove, revoke", as of `9549a7e^`, with the diagram in section 3 and decisions D5 to D11.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | One management worker next to the loop, which never blocks | `sub:frt-broker` | Partial | F-002, F-008, F-011 | install.rs:171-186, serve.rs:94-105. Offers run on the worker too |
| R-02 | `Broker::open`: lock, expire, clean up, start stores, reconcile, then answer | `sub:frt-broker` | Partial | F-006, F-009 | install.rs:136-195, :298-317, reconcile.rs:306-389. The grants are published last, but one slow or broken store stops the whole start |
| R-03 | `offer` checks everything and shows everything, and declining deletes staging | `sub:frt-broker` | Partial | F-002, F-007 | install.rs:439-549 |
| R-04 | `accept` in the order of the diagram, undo after an error, repair after a crash | `sub:frt-broker` | Partial | F-005, F-006 | install.rs:551-660, reconcile.rs:141-177. The key of the device is random, `schema.sql` is `0444`, but an interrupted rollback is not repaired |
| R-05 | Updates: running v1 keeps its queries, narrower needs apply at once, grown ones wait | `sub:frt-broker` | Broken | F-001, F-007 | install.rs:236-251, :446-486, :662-742, reconcile.rs:306-389. Only channels that are already open keep v1 |
| R-06 | `remove_app` ends grants, processes and rights, the data stays | `sub:frt-broker` | Partial | F-004 | install.rs:407-437 |
| R-07 | `revoke`: memory first, then state, `Remove` and the event, and a silent store ends after 5 s | `sub:frt-broker` | Partial | F-002, F-003, F-004 | install.rs:256-266, :389-405, reconcile.rs:293-302 |
| R-08 | `RequestDatabase` with the names of the running package, second check, `ChannelClosed`, `AppCloses` | `sub:frt-broker` | Met | F-001, F-012 | serve.rs:1222-1330, :1358-1428, :1021-1040. `ChannelClosed` now removes entries, which corrects F-004 of `a10b5fc` |
| R-09 | `start_app` from the package folder, JIT only if accepted, `FixedConfig` only in memory | `sub:frt-broker` | Met | F-001, F-008, F-011 | install.rs:333-376, lib.rs:241-262 (`worker: None`). The hash of the running package is recorded, but only used for diagnostics |
| R-10 | The results describe the phase truthfully, and exit check (phase G and B1 tests) | `sub:docs` | Partial | F-001, F-010 | plans/broker_b2_results.md says that phase G does the crash tests; plan file unchanged; no B1 test file changed. It does not say that an offer holds up revocations, and nothing tests the end of a silent store |

## 4. Canonical findings

### F-001 · High · After an update, a running v1 gets the queries and statements of v2 on every new channel

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-broker` / R-05, R-08
- **Location:** `crates/frt-broker/src/serve.rs:1286` (with `crates/frt-broker/src/store_host.rs:468`, `crates/frt-broker/src/reconcile.rs:378-386`)

**Issue.** The store keeps one current version for each app. An update replaces it, and `AddApp` does not say which package the asking process runs. The plan says a running v1 keeps "v1 `Arc<App>`", while plan line 247 (`AddApp` attaches the "current" app) is the source of the gap.

**Scenario.** v1 runs and has not opened its database yet, or opens a second channel. Meanwhile v2 is installed silently, and its queries or statements have other numbers. v1 sends statement 0, by which it means "mark as done". In v2, statement 0 deletes the row. If the parameters have the same types, this is saved within v1's rights. Otherwise the call fails or returns the wrong rows.

**Evidence.** `accept` → reconcile.rs:378-386 `OpenApp` → store_host.rs:468 `current.insert(app, v2)`. Later: serve.rs:1286-1291 `AddApp { app_id: launch.holder }` → store_host.rs:597 `current.get(app_id)` gives v2 → store_host.rs:631 `app.query(number)`. `Launch.package_hash` (serve.rs:81) is read only by `PackageHash` / `launched_package`.

**Fix.** Send the hash of the package with `OpenApp`, `Install` and `AddApp`, and keep one `Arc<App>` per hash while it has launches. Or deny a new channel to a process of an old version with "restart needed".

**Test.** Start v1 without a channel (or let it open another after update), update to v2 with queries/statements 0 and 1 swapped, then let v1 open the database and query/submit. It must get v1's result or `Denied`, never v2's.

**At HEAD.** Still present (crates/frt-broker/src/serve.rs:2376-2391, crates/frt-broker/src/store_host.rs:643, :896-898). It should be easier to reach there, because stores stop and start on demand and channels are opened again more often.

### F-002 · High · An offer holds up every revocation without a limit

- **Severity / Confidence / Category / Slice / Req:** High / high / `concurrency` / `sub:frt-broker` / R-01, R-03, R-07
- **Location:** `crates/frt-broker/src/install.rs:227` (with `:439-440`)

**Issue.** `offer` runs on the only worker, the same one that saves revocations and sends `Remove`. While it unpacks and syncs up to 1 GiB, a revocation only denies new requests. Open channels of a revoked or expired grant go on reading and writing until the worker is free. The limit of 5 s only begins then. If the path is on a stalled mount or is a named pipe without a writer, the worker waits for ever, and so do revocations, removals and the end of the broker.

**Evidence.** install.rs:261 `revoke_grant` (memory) → :262 `manage(finish_revoke)` waits behind `Work::Run(offer)` → `Call::Remove` only afterwards; expiry only queues `Work::Expired` (serve.rs:542-543). The results of phase H measured 128 to 143 ms median and 7.6 s once.

**Fix.** Let offers run outside the worker on a thread of their own. Open the file with `O_NONBLOCK` and require a regular file.

**Test.** Revoke while an offer is stopped in the middle of unpacking or reading from a FIFO. The open channel must end within 5 s.

**At HEAD.** Fixed for the worker in `e9370d1` (crates/frt-broker/src/offer.rs:97-101 runs on the caller's thread). A named pipe still blocks the thread of its caller and all later offers (crates/frt-broker/src/offer.rs:203).

### F-003 · High · Revoking again after a failed write reports success, and the grant returns at the next start

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-broker` / R-07
- **Location:** `crates/frt-broker/src/install.rs:394`

**Issue.** If the state cannot be written, for example because the disk is full, the grant is gone from memory and from the store, but not from the file (`self.state` is unchanged on failed `save`, :326-331). The caller gets an error, frees space, and tries again. Now the loop's table no longer knows the grant, so the outcome is empty and `finish_revoke` answers `Ok` although nothing was written. At the next start, the grant is loaded and reconcile gives the store the rights again. Any later save or update of the app before that brings them back as well.

**Evidence.** First call: :400 `save` fails, `self.state` keeps the grant. Second call: install.rs:261 `revoke_grant` → grants.rs:812-834 returns an empty outcome → install.rs:394-396 returns `Ok(())`. Next start: install.rs:313 `from_state` → reconcile.rs:349-359 `Install`.

**Fix.** Compute what to remove from `self.state` for the requested id (plus descendants), not only from what the loop reports. Remember revocations that were not saved, and write them with the next save.

**Test.** Inject a write fault before the rename, revoke (error), revoke again, and open the broker again. The grant and store rights must be gone, or the second call must fail.

**At HEAD.** Still present (crates/frt-broker/src/install.rs:234-245, :775-791).

### F-004 · High · A lost expiry now leaves the app its access until the next start

- **Severity / Confidence / Category / Slice / Req:** High / medium / `security` / `sub:frt-broker` / R-06, R-07
- **Location:** `crates/frt-broker/src/grants.rs:952`

**Issue.** This is F-001 of `a10b5fc`: after a clock jump, arming the timer reports `ECANCELED`, and the list of expired grants is dropped. From this commit on, that list is the only thing that makes the worker save the state and take the rights from the store. The grant is gone from memory, so it never expires a second time. Open channels go on.

**Scenario.** The computer wakes up after the end of a grant, while another grant with a later date exists, and a request or command is handled before the event of the timer. There are two more ways, because `Publish` passes the error on to the worker. `remove_app` stops at :419, after the state says "removed", but before the processes end and the rights go, and a second try says "app not installed". `accept` stops at :657, before the rights to dropped databases are taken away.

**Evidence.** `sync_with_grants` returns the error → serve.rs:966, :1153, :1225 `if let Ok(..)` do nothing → `Work::Expired` is never sent.

**Fix.** Always deliver the list, and treat an error of the timer on its own. An error of `publish` must not end `remove_app` or `accept` early.

**Test.** Let `set_timer` fail once in `Publish` and once in `RequestDatabase` while a grant is due. The rights in the store must go in both cases.

**At HEAD.** Still present (crates/frt-broker/src/grants.rs:956, crates/frt-broker/src/serve.rs:1388-1393, :1842-1843, crates/frt-broker/src/install.rs:806, :931).

### F-005 · Medium · If undoing an installation is interrupted, this app can never be installed again

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker` / R-04
- **Location:** `crates/frt-broker/src/install.rs:633` (with `:643-649`, `:576-578`)

**Issue.** The undo first writes the old state, then stops the store, then deletes the folder of the new database. If the broker ends in between, or `stop_store` fails (`?` at :644-645), the folder stays and no record names it. Every later `accept` fails with "unregistered database directory exists", and startup only visits `state.databases` (:310), so nothing ever cleans `databases/`.

**Evidence.** :633 `save(before)` → :644-645 `stop_store(..)?` returns, or a crash → :647-648 `remove_readonly_tree` does not run → next `accept` → :576-578.

**Fix.** At startup, remove or quarantine folders under `databases/` that the state does not name, or delete the folder before the old state is written. Do not leave the undo early with `?`.

**Test.** Let `Install` fail, end the broker at every step of the undo (including after `save(before)`), open it again and install again.

**At HEAD.** Still present (crates/frt-broker/src/install.rs:842-844, :904-923). The crash tests of phase G only cover operations that succeed.

### F-006 · Medium · A failed sync after the rename can leave a state with which the broker does not start

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker` / R-02, R-04
- **Location:** `crates/frt-broker/src/install.rs:632`

**Issue.** This makes F-002 of `a10b5fc` reachable. `save` reports an error although the new state is already in place. The undo compares generations, concludes that nothing was saved, and does not write the old state back. But it deletes `schema.new` or the new `apps/<hash>`, which the state on disk names.

**Evidence.** New database: :599 `save(reserved)` fails after the rename → :632 generations are equal → :650 `discard_schema` → next start: `finish_schema` finds neither file (reconcile.rs:155-162) → `Broker::open` fails each time. Silent update: the same with `apps/<hash>` (:651-653) and `manifest()`.

**Fix.** After any error of `save`, assume that the disk may have either state. Write the old one again, and delete nothing if that fails.

**Test.** Use `FailAfterRenameBeforeDirSync` for the first write and for the write of a silent update, then open again.

**At HEAD.** Still present (crates/frt-broker/src/install.rs:901-928, :655-657). For the silent update, only the app concerned fails there.

### F-007 · Medium · An update that makes a needed `read` optional cannot be offered

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker` / R-03, R-05
- **Location:** `crates/frt-broker/src/install.rs:485`

**Issue.** Accepted optional items are carried over one by one, without checking whether they still fit together.

**Scenario.** v1 needs `read t(a)` and has the optional `update t(a)`, which the user accepted. In v2 both are optional. Only `update` is carried over, and a write right without `read` is refused. `offer` and `update` fail before the user can choose anything. Only removing and installing again helps.

**Evidence.** :485 `preserve_accepted_optional` → :545 `store_grant` → `table_grants` gives "requires accepting 'read'" (crates/frt-package/src/manifest.rs:604-613).

**Fix.** Leave out preserved items whose `read` is missing, or count a former need as accepted.

**Test.** The two manifests above.

**At HEAD.** Still present (crates/frt-broker/src/offer.rs:252-259, :326).

### F-008 · Medium · The worker waits for the checker without a limit, and ended launches are never removed

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-broker` / R-01, R-09
- **Location:** `crates/frt-broker/src/reconcile.rs:198` (with `crates/frt-broker/src/install.rs:359, 374`)

**Issue.** The checker reads SQL that nobody has checked. If it is taken over, it can answer `Ok` and never end. Then `wait()` blocks the worker for ever; the 5 s limit covers only the RPC answer. Also, every `start_app` adds entries to `ProcessTable.apps`, `launches`, and the loop's listener table, and nothing removes them until `remove_app`. Without `wait_app`, each exited child stays a zombie, `remove_app` stops all of them again, and a long-running broker grows without bound.

**Evidence.** reconcile.rs:196 `rpc` with a limit → :198 `child.scoped.wait()?` without one. install.rs:359 `insert_app`, :374 `launches.insert`; on exit serve.rs:960 removes only the channel, and listener cleanup (serve.rs:744) covers stores only.

**Fix.** Wait for the checker with a limit, then stop the scope. Collect ended launches and keep a bounded history.

**Test.** A checker that answers and sleeps. 200 short launches without `wait_app` must leave no zombies.

**At HEAD.** Fixed for the checker (crates/frt-broker/src/offer.rs:370-373). Ends of processes are noticed since `52dd43e` and hold no handles, though entries stay (crates/frt-broker/src/process.rs:392).

### F-009 · Medium · One bad or slow database keeps the whole broker from starting

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `architecture` / `sub:frt-broker` / R-02
- **Location:** `crates/frt-broker/src/install.rs:310`

**Issue.** `startup` opens all databases in sequence with `?`, and `Open` uses the general 5 s limit (serve.rs:97), whereas the plan sets 5 s only for `Remove`. If one store needs longer (as phase G's results note for a slow disk), or one schema or package folder is damaged, `Broker::open` fails and drops the broker. Then no app works, and `remove_app` cannot be called for the broken one.

**Evidence.** `open` → `manage(startup)` → :310-314 `start_store` (reconcile.rs:221) with `?` → `Err` → `Broker` dropped (install.rs:193).

**Fix.** Leave a failing database offline, report it, and open the others; give `Open` a longer limit.

**Test.** Two databases, damage one `schema.sql`, open, and expect the other app to work.

**At HEAD.** Mostly fixed, because stores start on demand with a 60 s limit (crates/frt-broker/src/process.rs:49). A missing or changed `schema.sql` of one database still stops `startup` with `?` (crates/frt-broker/src/install.rs:655-657).

### F-010 · Medium · The paths on which something fails have no test

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-broker` / R-10
- **Location:** `crates/frt-broker/tests/b2.rs:147`

**Issue.** Not tested: the undo of `accept` with one or two databases, a store that does not confirm `Remove`, a new channel of v1 after an update, and a revocation during `accept`. The running v1 in this test opens all its channels before the update, which hides F-001. The results describe the end of a silent store as given.

**Fix.** Add these cases. The hook for steps from phase G can also return errors.

**Test.** As above.

**At HEAD.** Phase G added the silent store and crash tests, but not the undo and not the new channel of v1.

### F-011 · Low · Reading the output of a running app can block the worker for ever

- **Severity / Confidence / Category / Slice / Req:** Low / high / `concurrency` / `sub:frt-broker` / R-01
- **Location:** `crates/frt-broker/src/lib.rs:304`

**Issue.** `take_app_output` holds the lock of all processes while it reads to the end. If the app still runs, `remove_app` waits for this lock and cannot end the app, so neither goes on. Only callers that start an app with `Piped` can cause this. `start_app` does not.

**Evidence.** lib.rs:304-313 `read_to_string` under the lock, install.rs:429 `processes.lock()`.

**Fix.** Take the pipes out under the lock and read afterwards.

**Test.** Remove a running app while another thread reads its output.

**At HEAD.** Fixed (crates/frt-broker/src/lib.rs:442-446).

### F-012 · Low · If one of several processes of an app ends, the others lose an `AppCloses` grant

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker` / R-08
- **Location:** `crates/frt-broker/src/serve.rs:963`

**Issue.** An app can run several times. When the first process ends, its grant is revoked for all, and their channels close. The text of the plan can be read either way.

**Fix.** Revoke only when no process of the app is left.

**Test.** Two processes, one ends, the other must keep its channel.

**At HEAD.** Fixed (crates/frt-broker/src/serve.rs:2142-2148).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-broker`: F-001. The hash of the package has to reach the store
- `dom:security`: F-004 together with F-001 of `a10b5fc`, then F-003. Both are about a revocation that must not get lost between memory, file and store
- Nothing to do at HEAD: F-002, except for the named pipe

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker`: F-005 and F-006 together, because both are about the undo of `accept`
- `sub:frt-broker`: F-007
- `dom:testing`: F-010
- `dom:architecture`: what is left of F-009
- Nearly nothing to do at HEAD: F-008 (ended launch entries), F-011, F-012

## 6. High-leverage tests to add

1. **Mixed versions:** v1 and v2 with exchanged numbers, and a random order of updates, new channels, queries and changes from both. Each process only ever gets the SQL of its own package.
2. **A fault at every step, also in the undo:** an error or a kill at each write, rename and command of `accept`, `revoke` and `remove_app`. The broker opens again, the rights in the stores equal the grants, and the same operation then works.
3. **A model with real threads:** revoke, expire, update, remove, start and end at random. Once `revoke` has returned `Ok`, the grant is never active again, also after a restart.
4. **Random pairs of manifests with random accepted options:** an offer never fails because of what was carried over, and a silent update never gives more than before.

## 7. Validation results and unverified areas

This commit was audited by reading: independent reviewers per slice, then verification of findings in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- `ECANCELED` of the timer was not provoked, because changing the clock needs root (F-004).
- Whether a realistic package has two statements with the same parameter types under one number (F-001). Nothing prevents it.
- How long opening a store takes with a large log (F-009), and after a crash fdb retries its lock for only about 0.5 s, so a store still saving could make the next `Broker::open` fail.
- Three small points that cannot matter in B2: a name whose own grant is gone falls back to a passed-on grant of the same name (serve.rs:1241-1248), revoking a `Once` grant would also close the channel it has just given, and the undo gives a used app number free again (D11).
- No result named in the document was repeated.
