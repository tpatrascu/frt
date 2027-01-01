# Audit of `a10b5fc` · broker b2 phase D: state file, grant table, and timerfd expiry (frt-broker)

Commit of 2026-12-26, range `a10b5fc^..a10b5fc`. Line numbers refer to this commit unless noted. Paths without a folder are relative to `crates/frt-broker/`.

## 1. Executive summary and verdict

**Pass with Conditions** · 5 Medium, 2 Low

The state file is framed, checked and replaced as planned, and a decoded state with dangling parents, cycles or reused numbers is refused. Revoking a grant always takes everything passed on from it.

The weak place is expiry. If the clock has jumped, arming the timer reports an error although it worked, and the list of grants that have just expired is thrown away with it (F-001). In this commit the apps only miss a notice. **At HEAD the same path leaves an expired app its access to the database until the broker restarts, which makes it High there.**

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium (High at HEAD) | After a clock jump, the result of an expiry is lost | `crates/frt-broker/src/grants.rs:903` |
| F-002 | Medium | If the sync of the folder fails after the rename, disk and memory disagree, and the test hook hides it | `crates/frt-broker/src/state.rs:660` |
| F-003 | Medium | Grants that expire while another one is revoked get no notice | `crates/frt-broker/src/serve.rs:562` |
| F-004 | Medium | Closed channels never leave the capability table | `crates/frt-broker/src/grants.rs:678` |
| F-005 | Medium | The 10,000 random runs never meet a grant that is expired but not yet swept | `crates/frt-broker/tests/state_and_grants.rs:1263` |
| F-006 | Low | A named pipe at `broker/state` hangs the start instead of being refused | `crates/frt-broker/src/state.rs:964` |
| F-007 | Low | A revocation before the handshake is never reported to the app | `crates/frt-broker/src/serve.rs:367` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+glue` | `crates/frt-broker/Cargo.toml` (4)<br>`crates/frt-broker/build.rs` (6)<br>`crates/frt-broker/interfaces/b1.frt` (49, deleted)<br>`crates/frt-broker/interfaces/broker.frt` (144)<br>`crates/frt-broker/src/grants.rs` (1098)<br>`crates/frt-broker/src/lib.rs` (29)<br>`crates/frt-broker/src/serve.rs` (339)<br>`crates/frt-broker/src/state.rs` (1151)<br>`crates/frt-broker/tests/bench_g.rs` (11)<br>`crates/frt-broker/tests/state_and_grants.rs` (2051)<br>`Cargo.toml` (1) | R-01 to R-10 |
| `sub:deps` (low risk) | `Cargo.lock` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: `plans/broker_b2_plan.md`, section "8. D — State file and grant table", as of `a10b5fc^`, with decisions D5, D6 and D8 to D11.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | `BrokerState` with all listed fields, `bytes32`, depth <= 8, no `waiting` | `sub:frt-broker+glue` | Met | — | interfaces/broker.frt:11-105. Nesting depth traced by hand is at most 7; encoder and decoder both enforce 8 |
| R-02 | Grant record with holder, object, from, until, choices, and narrowed tables for `PassedOnBy` | `sub:frt-broker+glue` | Met | — | interfaces/broker.frt:39-91, src/state.rs:338-361, src/grants.rs:839-873 |
| R-03 | Loading: `flock`, all checks, only `ENOENT` starts fresh, a damaged file is refused and never overwritten, `state.new` is deleted | `sub:frt-broker+glue` | Partial | F-006 | src/state.rs:388-562, :962-1036. Implemented in `StateStore::open` (no `Broker::open` caller yet until phase F) |
| R-04 | Writing: `state.new` (`0600`), `fdatasync`, `rename`, `fsync`, on the management worker, `generation` goes up each time | `sub:frt-broker+glue` | Partial | F-002 | src/state.rs:609-672 has the right order. There is no worker yet and nothing in `src/` calls `save` (phase F) |
| R-05 | Revoking is transitive, child number > parent number, one grant per app and database | `sub:frt-broker+glue` | Met | — | src/grants.rs:770-836, :471-472, :276-283, :410-416, :463-469; src/state.rs:306 |
| R-06 | Expiry at loading and by timer, `AppCloses`, `Once`, capability table | `sub:frt-broker+glue` | Partial | F-001, F-003, F-004, F-007 | src/grants.rs:308-319, :599-607, :634-697, :816-826; src/serve.rs:685, :847. The table itself is right, the loop loses results and never removes closed channels |
| R-07 | One `timerfd`, armed only for the nearest future date, never with 0, `ECANCELED` looks at all dates again | `sub:frt-broker+glue` | Partial | F-001 | src/grants.rs:943-1097. `ECANCELED` from `read` is handled (:1004), from `timerfd_settime` it is not |
| R-08 | `FixedConfig` only fills a table in memory, a random `DeviceKey` per database, app numbers never reused | `sub:frt-broker+glue` | Partial | — | src/lib.rs:227-245, src/serve.rs:923-938, src/state.rs:724-750. `device_key` is only a field here; random generation comes with phase F |
| R-09 | Exit check | `sub:frt-broker+glue` | Partial | F-002, F-005 | Met: stop after every byte (tests/state_and_grants.rs:434-466), flip every byte and 0-byte file (:508-558), lock via `StateStore::open` (:586), 0 wakeups when idle over 2 s (:1577-1651) |
| R-10 | Results document and plan honesty | `sub:frt-broker+glue` | Partial | — | Plan is unchanged. No `broker_b2_results.md` exists at this commit; it first appears in `e2d56e2` |

## 4. Canonical findings

### F-001 · Medium · After a clock jump, the result of an expiry is lost

- **Severity / Confidence / Category / Slice / Req:** Medium, High at HEAD / high for the code path, medium for how often it happens / `security`, `concurrency` / `sub:frt-broker+glue` / R-06, R-07
- **Location:** `crates/frt-broker/src/grants.rs:903-912` (with `:1062-1068`)

**Issue.** After a discontinuous change of the clock, `timerfd_settime` with `TFD_TIMER_CANCEL_ON_SET` returns `-1`/`ECANCELED` unless somebody has read the timer before. The timer is armed all the same (see NOTES in `timerfd_create(2)`). `expire_and_sync_timer` first removes the due grants from memory, then arms the timer and leaves with `?`. The `RevokeOutcome` is the only record of what was removed, and it is dropped.

**Scenario.** Grant A ends at T1, grant B at the later T2. The computer sleeps past T1, or the time is corrected forwards. An app's `RequestDatabase` is handled before the event of the timer. A second dated grant has to remain, because disarming does not take this path.

**Evidence.** src/serve.rs:916-921 (also :592, :1041-1046) → `sync_with_grants` (src/grants.rs:1076-1085) → :903 `expire_due` removes A → :904 next is T2 → :1062-1068 `ECANCELED` → :911 `set_timer(next)?` returns `Err` → `let Ok(expired)` fails → no `Revoked` event, and the closed channels are forgotten.

**Fix.** Treat `ECANCELED` in `set_target` as armed (set `armed_unix_secs`, return `Ok`), and look at the dates once more. Let `expire_and_sync_timer` always return the outcome even when arming fails.

**Test.** Call `expire_and_sync_timer` with a due grant, a later one, and a `set_timer` that returns `ECANCELED`. The outcome must contain the due grant and its channels.

**At HEAD.** Still present, and worse (src/grants.rs:956-957, :1109, src/serve.rs:1388-1393, :1842-1843). `sync_timer` ignores the error, so `expired()` does not run and `finish_revoke` (src/install.rs:775-792) is never asked. The state keeps the grant and the store keeps the app's rights and open channels. The grant in the store has no date (src/reconcile.rs:101-108), so the app keeps its access until the broker starts again. In `Publish`, the same error also makes an `accept` fail that is already saved, before `revoke_stores(&dropped)` (src/install.rs:930-932).

### F-002 · Medium · If the sync of the folder fails after the rename, disk and memory disagree, and the test hook hides it

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker+glue` / R-04, R-09
- **Location:** `crates/frt-broker/src/state.rs:660-671`

**Issue.** When `fsync_fd` fails (for example `EIO`), the new state already has its final name (`broker/state`), but the caller gets an error and `state.generation` stays old. The next save then writes other content with the same generation. The simulated fault `FailAfterRenameBeforeDirSync` does the opposite and sets the new generation first (:663), and tests/state_and_grants.rs:498 expects exactly that. So the test passes for a behaviour that a real failure does not have.

**Evidence.** :658-660 `renameat_fd` ok → :669 `fsync_fd(..)?` gives `EIO` → returns before :670.

**Fix.** Advance the generation right after the rename and report "committed, durability unknown" as a distinct result, so that the caller can take over the state or write it again. Let the hook fail inside the real path.

**Test.** Make `fsync_fd` itself fail. The generation that the caller holds must equal the one on disk, and the next save must be higher.

**At HEAD.** Still present (src/state.rs:723-725). There it can keep the broker from starting: `accept` compares generations to decide whether to write the old state back (src/install.rs:904), skips that, and deletes the database folder and `schema.new` (:917-924). If the broker ends before the next save, the start loads the reserved database, finds neither schema (src/reconcile.rs:289-298), and fails.

### F-003 · Medium · Grants that expire while another one is revoked get no notice

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-broker+glue` / R-06
- **Location:** `crates/frt-broker/src/serve.rs:562`

**Issue.** Four places call `sync_with_grants` and ignore what it returns (`let _ =` at :562, :688, :850, :1085). That call also expires every grant that is due.

**Scenario.** Grant A ends at T. At T, a `RevokeGrant(B)` is handled before the event of the timer. Line 558 revokes B, and line 562 expires A without telling anybody. A's holder and all that A was passed on to get no `Revoked`, and the answer to the caller does not name A. Arming the timer again clears its event, so nothing makes up for it.

**Fix.** Pass every returned outcome of `sync_with_grants` to `notify_revoked_apps`, through one helper.

**Test.** Two holders, one grant due now. Revoke the other one in the same round. Both must get `Revoked`.

**At HEAD.** Fixed when arming succeeds (src/serve.rs:1388-1393). The error path is F-001.

### F-004 · Medium · Closed channels never leave the capability table

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-broker+glue` / R-06
- **Location:** `crates/frt-broker/src/grants.rs:678` (with `crates/frt-broker/src/serve.rs:1078-1083`)

**Issue.** Each `Granted` adds an entry to two maps (src/serve.rs:1078 → src/grants.rs:662-666), but `remove_channel` has no caller in `src/`. Only revoking removes entries.

**Scenario.** An app in its sandbox asks for the database and closes the channel repeatedly. The memory of the most trusted process grows without a limit, and `open_channel_count` is wrong. Closing the app (:682-690) or losing the store (:775-790) does not remove them either for a grant from installation. The event `ChannelClosed` belongs to phase E, so this gap is temporary between phases.

**Fix.** Remove entries on `ChannelClosed` and when a store disconnects.

**Test.** 1,000 request/close cycles; `open_channel_count` must return to 0.

**At HEAD.** Fixed (src/serve.rs:2089-2090, and `forget_store` in src/grants.rs).

### F-005 · Medium · The 10,000 random runs never meet a grant that is expired but not yet swept

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-broker+glue` / R-09
- **Location:** `crates/frt-broker/tests/state_and_grants.rs:1263`

**Issue.** The clock moves forward only in steps 7 and 9, and both sweep expired grants at once. So at every comparison, all grants in the table are still valid. The checks of the date in `is_active` (src/grants.rs:369-373), when passing on (:448) and in `active_database_grant` (:512) never decide anything. They protect the time between the end of a grant and the timer. The model's own `is_active` (:795-811) is also a copy of the code that it should check.

**Evidence.** tests/state_and_grants.rs:1263-1273 (`now` changes, then `expire_due(now)`), :1293-1303 (`now` changes, then `from_state(.., now)`), :1311 (comparison after each step).

**Fix.** Add a step that only moves the clock, and compute in the model in another way whether a grant is active, for example by following all children down from the expired ones.

**Test.** Remove the check of the date in `is_active` as a planted mistake. The random runs must find it.

**At HEAD.** Still present (tests/state_and_grants.rs:1324-1333, :1354).

### F-006 · Low · A named pipe at `broker/state` hangs the start instead of being refused

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker+glue` / R-03
- **Location:** `crates/frt-broker/src/state.rs:964-970`

**Issue.** The file is opened `O_RDONLY` without `O_NONBLOCK`. If `broker/state` is a FIFO without a writer, `openat` blocks forever while `broker/lock` is held, so the `S_IFREG` check at :994 is never reached, although the comment of `NotRegularFile` (:89) names FIFOs as handled. The folder is `0700`, so only the user's own processes can cause this.

**Fix.** Open with `O_NONBLOCK` (as `src/person.rs` does at HEAD); it has no effect on regular files.

**Test.** `mkfifo broker/state`; `open` must return `NotRegularFile` within a time limit. The existing test covers only a directory and a symlink.

**At HEAD.** Still present (src/state.rs:1025).

### F-007 · Low · A revocation before the handshake is never reported to the app

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker+glue` / R-06
- **Location:** `crates/frt-broker/src/serve.rs:367`

**Issue.** If a grant is revoked before the broker has read the app's `Hello`, there is no version yet, and the event is dropped instead of kept. The app learns of it only from a later `Denied`.

**Fix.** Keep the event until the version is known.

**Test.** Revoke before `Hello` is read, then finish the handshake. The app must get `Revoked`.

**At HEAD.** Fixed (src/serve.rs:1542-1553). Phase E (`e2d56e2`) corrected it with a test.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:concurrency-perf`: F-001, because it is High at HEAD. It also closes what is left of F-003

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker+glue`: F-002 together with its test hook and the rollback in `accept`; F-006
- `dom:testing`: F-005
- Nothing to do at HEAD: F-003 (when arming succeeds), F-004, F-007

## 6. High-leverage tests to add

1. Run the loop of the broker with a simulated clock and a `set_timer` that returns `ECANCELED` at random, mixing commands, app disconnects and `Date` expiries in the same tick. Every grant that leaves the table must be in exactly one delivered outcome and produce one `Revoked` to a connected v2 holder.
2. Let each system call of `save` fail in turn (open, write, `fdatasync`, rename, `fsync` of the folder), then open again. What the caller holds equals what is on disk, and no generation appears twice.
3. Extend the 10,000 runs with a step that only moves the clock, with `update_choices`, and with finding a passed-on grant by name.
4. `validate_state` cases that isolate one rule and check the error message. "app id >= next_app_id" and "removed app with installed version" (tests/state_and_grants.rs:659, 672) also break other rules, so they pass even if the named check is deleted. Unknown holder, too many spaces, duplicate grant ID and grant ID outside its range are not covered.
5. At HEAD: let every step of `accept` fail, including the syncs, then start again. The broker must always start.

## 7. Validation results and unverified areas

This commit was audited by reading: independent reviewers per slice, then verification of findings in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- `ECANCELED` from `timerfd_settime` was not provoked, because changing the clock needs root. F-001 rests on the manual page and on how the kernel is known to work, also for waking up from sleep and for clearing the event of the timer.
- Whether the planted mistake of F-005 really survives was concluded from reading the test.
- `pass_on` and `validate_state` do not check that a child is narrower than its parent (src/grants.rs:437-485). A child with `spaces: None` under a parent with `Some([7])`, or with empty `explicit_tables`, is accepted. Only tests call `pass_on` here and at HEAD, and the plan leaves passing on to B5, so it is not counted.
- A newly created home folder's entry in its parent is never synced (src/state.rs:524-529). Whether a power loss could then lose the whole folder depends on the file system.
- The generated code of the interface was not read, only the encoder and decoder that it uses.
- The behaviour of the rename after a real power failure.
