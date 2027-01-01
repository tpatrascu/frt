# Audit of `a10b5fc` · broker b2 phase D: state file, grant table, and timerfd expiry (frt-broker)

Commit of 2026-12-26, range `a10b5fc^..a10b5fc`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 4 Low

The state file, the table of grants and the timer work as planned, and a damaged file is refused. If the clock jumps while a grant is due, setting the timer fails and the result of the expiry is lost, so nobody is told (F-001). This is still open. The other four findings are small, and two of them are fixed today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Clock jump makes timer re-arm fail and loses the expired grants | `crates/frt-broker/src/grants.rs:903` |
| F-002 | Low | Expiries found while re-arming the timer are silently discarded | `crates/frt-broker/src/serve.rs:562` |
| F-003 | Low | Failed folder sync reports an error although new state is live | `crates/frt-broker/src/state.rs:660` |
| F-004 | Low | A FIFO at broker/state hangs startup instead of being refused | `crates/frt-broker/src/state.rs:964` |
| F-005 | Low | Capability table grows forever because closed channels are never removed | `crates/frt-broker/src/serve.rs:1078` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+glue` | `crates/frt-broker/Cargo.toml` (4)<br>`crates/frt-broker/build.rs` (6)<br>`crates/frt-broker/interfaces/b1.frt` (49)<br>`crates/frt-broker/interfaces/broker.frt` (144)<br>`crates/frt-broker/src/grants.rs` (1098)<br>`crates/frt-broker/src/lib.rs` (29)<br>`crates/frt-broker/src/serve.rs` (339)<br>`crates/frt-broker/src/state.rs` (1151)<br>`crates/frt-broker/tests/bench_g.rs` (11)<br>`crates/frt-broker/tests/state_and_grants.rs` (2051)<br>`Cargo.toml` (1) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10 |
| `sub:deps` (low risk) | `Cargo.lock` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/broker_b2_plan.md, section "8. D — State file and grant table", as of a10b5fc^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Define `BrokerState` in `interfaces/broker.frt` (using `bytes32` for keys, hashes and database IDs; wire nesting depth <= 8): generation, next app number, next grant number, known publishers with the time first seen, apps (number, publisher, name, current hash and version when installed, removed flag — no `waiting` version since | `sub:frt-broker+glue` | Met | — | crates/frt-broker/interfaces/broker.frt:12-91. Nesting depth traced by hand is at most 7; the encoder and decoder both enforce 8. |
| R-02 | A grant is `{ id, holder, object, from, until, choices }`, as in [4.1]. `object` has only `Database(id)` in B2. `from` is `Install`, `Prompt`, `Picked` or `PassedOnBy(id)`. `until` is `Revoked`, `Date(unix_secs)`, `AppCloses` or `Once`. `choices` holds spaces (all or a list), accepted optional items, and for `PassedOnBy` grants  | `sub:frt-broker+glue` | Met | — | crates/frt-broker/interfaces/broker.frt:39-80; crates/frt-broker/src/state.rs:338-361 |
| R-03 | Write `state.rs` ([D5]). At `Broker::open`, acquire an exclusive non-blocking `flock(LOCK_EX \| LOCK_NB)` on `broker/lock` (refusing startup if another broker holds it). Loading checks magic, format, length, BLAKE3 over header + payload, and exact EOF via `Decoder::new` + `decode_for` + `finish()`. Only `ENOENT` starts fresh; a 0 | `sub:frt-broker+glue` | Partial | F-003, F-004 | crates/frt-broker/src/state.rs:388-672. Lock, load and save are implemented in `StateStore::open`/`save`. There is no `Broker::open` and nothing in `src/` calls `StateStore` yet (phase F). |
| R-04 | (step 4) revoking a grant removes it and every grant passed on from it, directly or not. A child's number is always larger than its parent's, so there are no cycles, | `sub:frt-broker+glue` | Met | — | crates/frt-broker/src/grants.rs:770-836 |
| R-05 | (step 4) at most one database grant per app and database ([D8]), | `sub:frt-broker+glue` | Met | — | crates/frt-broker/src/grants.rs:410, 463; crates/frt-broker/src/state.rs:306 |
| R-06 | (step 4) a grant whose `Date` has passed counts as revoked at loading and when the timer fires; an `AppCloses` grant is revoked when the holder's broker channel closes and at every broker start; `Once` is not issued in B2 (if present, revoked on first `Granted` reply), | `sub:frt-broker+glue` | Partial | F-001, F-002 | Loading: crates/frt-broker/src/grants.rs:309-319. `AppCloses`: crates/frt-broker/src/serve.rs:685, 847. `Once`: crates/frt-broker/src/grants.rs:668. The outcome of an expiry can be lost. |
| R-07 | (step 4) the capability table maps a grant to its open channels (store, number). Revoking returns them. | `sub:frt-broker+glue` | Partial | F-001, F-002, F-005 | crates/frt-broker/src/grants.rs:634-697, 816-826. Revoking returns the channels, but serve.rs never removes closed ones. |
| R-08 | Add one `timerfd` to the broker's `epoll` set, armed only for the nearest future `Date` expiry (`CLOCK_REALTIME`, `TFD_TIMER_ABSTIME`, `TFD_TIMER_CANCEL_ON_SET`) and disarmed when there is none. Never pass `0` to `TFD_TIMER_ABSTIME` (already-due grants expire immediately instead of disarming). When `read(timerfd)` returns `ECANC | `sub:frt-broker+glue` | Partial | F-001 | crates/frt-broker/src/grants.rs:943-1097. Never passes 0, disarms, and handles `ECANCELED` from `read`, but not from `timerfd_settime`. |
| R-09 | Exit check: Seeded random sequences of grant, pass on, revoke, expire (`Date` and `AppCloses`) and restart (10,000 runs) always agree with a simple reference model. A state write stopped after any number of bytes (test hook) leaves the old state loadable. One changed byte in `state` (header, payload or hash) or a truncated 0-byte `state` refuses the start and leaves the file unchanged. A second `Broker::open` on the same home folder is refused by `broker/lock`. An idle broker with a grant that expires in one hour wakes up 0 times. | `sub:frt-broker+glue` | Met | — | crates/frt-broker/tests/state_and_grants.rs:371, 508, 586, 1155, 1577. The lock test uses `StateStore::open`, not `Broker::open`. The idle test measures 2 s. |
| R-10 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show a10b5fc^:plans/broker_b2_plan.md`) | `sub:frt-broker+glue` | Partial | — | This commit does not change the plan. No `broker_b2_results.md` exists at this commit; it first appears in e2d56e2, whose first phase heading is phase E. |

## 4. Canonical findings

### F-001 · Medium · Clock jump makes timer re-arm fail and loses the expired grants

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker+glue` / R-06, R-08
- **Location:** `crates/frt-broker/src/grants.rs:903`

**Issue.** `timerfd_settime` returns -1/`ECANCELED` if the clock jumped and the fd was not read first, although the timer is re-armed (timerfd_create(2), NOTES). `set_target` treats this as a failure.
- Grant G1 has `Date` T and G2 has a later `Date`. The clock jumps past T.
- An app's `RequestDatabase` is handled before the timer event.
- G1, its descendants and their channels are removed from the table. Then `set_timer(next)?` returns `Err` and the `RevokeOutcome` is dropped.
- No holder gets `Revoked`, and the closed channels are never returned. The timer event cannot repair this, because the grants are already gone.
- It needs one remaining future `Date` grant; disarming does not hit this error.

**Evidence.** crates/frt-broker/src/serve.rs:916-921 (also 1041-1046) → crates/frt-broker/src/grants.rs:1076-1085 → 903 `expire_due` → 911 `set_timer(next)?` → 1062-1067 `Err` → `let Ok(expired)` fails

All places: crates/frt-broker/src/grants.rs:903-912 (with 1062-1067)

**Fix.** Treat `ECANCELED` from `timerfd_settime` as armed (set `armed_unix_secs`, return `Ok`), and return the outcome even when arming fails.

**Test.** `expire_and_sync_timer` with one due and one future grant and a `set_timer` that returns `ECANCELED`; the outcome must still contain the due grant and its channels.

**At HEAD.** Still present (crates/frt-broker/src/grants.rs:957, 1109; crates/frt-broker/src/serve.rs:1388-1393). There the lost outcome also means `Work::Expired` is not sent, so that event does not trigger the store-side revocation.

**Checked.** `set_timer(next)?` at grants.rs:911 returns before `Ok(outcome)`, after `expire_due` has already removed the grants. `on_readable` handles `ECANCELED` of `read` only; the manual page `timerfd_create(2)` names the same error for `timerfd_settime`.

### F-002 · Low · Expiries found while re-arming the timer are silently discarded

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker+glue` / R-06, R-07
- **Location:** `crates/frt-broker/src/serve.rs:562`

**Issue.** `sync_with_grants` also expires due grants, but these callers use `let _ =` even on `Ok`. G1 is revoked by command in the second in which unrelated G2 becomes due, before the timer event is handled. G2 and its channels are removed, its holder never gets `Revoked`, and the timer event later finds nothing.

**Evidence.** crates/frt-broker/src/serve.rs:557-564 → crates/frt-broker/src/grants.rs:1076 → 903 `expire_due` removes G2 → outcome dropped at crates/frt-broker/src/serve.rs:562

**Fix.** Pass every returned outcome to `notify_revoked_apps`, through one helper.

**Test.** Revoke G1 while G2 is due and the timer event is still pending; G2's holder must receive `Revoked`.

**At HEAD.** Fixed (crates/frt-broker/src/serve.rs:1388-1393, `sync_timer` calls `expired`), except for the error case in A.

### F-003 · Low · Failed folder sync reports an error although new state is live

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker+glue` / R-03
- **Location:** `crates/frt-broker/src/state.rs:660`

**Issue.** `rename` succeeds, then `fsync(broker/)` fails (for example `EIO`). `save` returns `Err` with `state.generation` unchanged, but `broker/state` already holds the new state. The caller keeps the old state, and a restart loads the change that was reported as failed. The next save reuses the same generation number for different content. The test hook `FailAfterRenameBeforeDirSync` does advance the generation (crates/frt-broker/src/state.rs:663), so the test at crates/frt-broker/tests/state_and_grants.rs:498 asserts behaviour that the real error path lacks.

**Evidence.** crates/frt-broker/src/state.rs:660 rename → 669 `fsync_fd(..)?` returns → 670 never runs

All places: crates/frt-broker/src/state.rs:660-671

**Fix.** Advance the generation right after the rename, and return a distinct "committed, durability unknown" error.

**Test.** Make the real directory sync fail; the in-memory generation must equal the generation on disk.

**At HEAD.** Still present (crates/frt-broker/src/state.rs:724)

### F-004 · Low · A FIFO at broker/state hangs startup instead of being refused

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker+glue` / R-03
- **Location:** `crates/frt-broker/src/state.rs:964`

**Issue.** The file is opened `O_RDONLY` without `O_NONBLOCK`. If `broker/state` is a FIFO without a writer, `openat` blocks forever while `broker/lock` is held. The `S_IFREG` check is never reached, although the comment at crates/frt-broker/src/state.rs:89 names FIFOs as handled. Only the user's own processes can create this.

**Evidence.** crates/frt-broker/src/state.rs:543 lock → 547 → 965 `openat` blocks → 994 never reached

All places: crates/frt-broker/src/state.rs:964-970

**Fix.** Add `O_NONBLOCK`; it has no effect on regular files.

**Test.** `mkfifo broker/state`; `open` must return `NotRegularFile` within a time limit. The existing test covers only a directory and a symlink.

**At HEAD.** Still present (crates/frt-broker/src/state.rs:1025)

### F-005 · Low · Capability table grows forever because closed channels are never removed

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-broker+glue` / R-07
- **Location:** `crates/frt-broker/src/serve.rs:1078`

**Issue.** Each `Granted` adds an entry to two maps, but `remove_channel` has no caller in `src/`. An app that repeatedly requests a database and closes the channel grows broker memory without limit. Entries also survive when the app or the store disconnects. The plan delivers `ChannelClosed` in phase E, so this gap is temporary.

**Evidence.** crates/frt-broker/src/serve.rs:1078 → crates/frt-broker/src/grants.rs:662-666; no removal in the app close (682-690) or store close (775-790) paths

All places: crates/frt-broker/src/serve.rs:1078-1083

**Fix.** Remove entries on `ChannelClosed` and when a store disconnects.

**Test.** 1,000 request/close cycles; `open_channel_count` must return to 0.

**At HEAD.** Fixed (crates/frt-broker/src/serve.rs:2089-2090; `forget_store` in src/grants.rs)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker+glue`: F-001 (Clock jump makes timer re-arm fail and loses the expired grants); F-002 (Expiries found while re-arming the timer are silently discarded); F-003 (Failed folder sync reports an error although new state is live); F-004 (A FIFO at broker/state hangs startup instead of being refused)
- `dom:concurrency-perf`: F-005 (Capability table grows forever because closed channels are never removed)

## 6. High-leverage tests to add

1. A real or injected `ECANCELED` from `timerfd_settime`, with due and future grants together. Current timer tests use closures that always return `Ok`.
2. A `BrokerLoop` property test that mixes commands, app disconnects and `Date` expiries in the same tick. Every grant that leaves the table must produce exactly one `Revoked` to a connected v2 holder.
3. `validate_state` cases that isolate one rule and check the error message. "app id >= next_app_id" and "removed app with installed version" (crates/frt-broker/tests/state_and_grants.rs:659, 672) also break other rules, so they pass even if the named check is deleted. Unknown holder, too many spaces, duplicate grant ID and grant ID outside its range are not covered.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- `pass_on` and `validate_state` do not check that a child is narrower than its parent. A child with `spaces: None` under a parent with `Some([7])`, or with empty `explicit_tables`, is accepted. Spec 4.3 requires a narrower copy, but `PassOn` belongs to B5 and only tests call `pass_on`, also at HEAD.
- A newly created home folder's entry in its parent is never synced (crates/frt-broker/src/state.rs:524-529). Whether a power loss could then lose the whole folder depends on the file system.
- How often A happens in practice. The trace is certain, but it needs an app or store event to be handled between the clock jump and the timer read.
