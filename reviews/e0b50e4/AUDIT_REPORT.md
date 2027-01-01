# Audit of `e0b50e4` · sync y3: whoever waits for a copy gets it as soon as the last one is done

Commit of 2027-01-01, range `e0b50e4^..e0b50e4`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Low

The host now remembers up to 64 devices that want a copy, and answers the next one as soon as the last copy is deleted. This works: with five devices at once, nobody waits for the 10 s anymore. Rights are checked again when a request is answered later. Three small things are left: closing a store can begin a whole new copy first (F-001), a device whose connection is gone keeps its place for up to 30 s (F-002), and the limits of the queue have no test (F-003).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Closing a store can first write a whole new copy | `crates/frt-store/src/copies.rs:212` |
| F-002 | Low | A device whose connection is gone keeps its place in the queue | `crates/frt-store/src/copies.rs:215` |
| F-003 | Low | Limits and order of the queue have no test | `crates/frt-store/tests/joining.rs:131` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store` | `crates/frt-store/src/copies.rs` (147)<br>`crates/frt-store/src/outside.rs` (2)<br>`crates/frt-store/tests/joining.rs` (28)<br>`crates/frt-sync/src/snapshot.rs` (5)<br>`tests/planted/mistakes.py` (4) | R-01, R-02, R-03, R-04, R-05 |
| `sub:docs` (low risk) | `plans/known_issues.md` (6)<br>`plans/sync_y3_results.md` (8) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the message of the commit and from the known issue 1 that it removes (plans/known_issues.md at e0b50e4^).

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The next device is answered as soon as a copy is deleted | `sub:frt-store` | Met | F-001 | crates/frt-store/src/copies.rs:212-218, after each request and each look at the time |
| R-02 | The host remembers up to 64 devices, in the order in which they came | `sub:frt-store` | Met | F-002, F-003 | copies.rs:23, :228-237. Whoever asks again keeps its place |
| R-03 | Whoever has not asked again for 30 s is taken for gone | `sub:frt-store` | Met | F-002 | copies.rs:25, :215 |
| R-04 | The rights of a device are checked again when it is answered later | `sub:frt-store` | Met | — | copies.rs:225 → `give_copy` → `SnapshotDonor::answer` → `is_member` |
| R-05 | The new test fails without the correction (planted mistake 41) | `sub:frt-store` | Met | — | run: `many_join_at_once_without_waiting_for_nothing` fails with mistake 41 and passes without it |

## 4. Canonical findings

### F-001 · Low · Closing a store can first write a whole new copy

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-store` / R-01
- **Location:** `crates/frt-store/src/copies.rs:212`

**Issue.** `close` is meant to "finish the current answer and delete the copy". It drops the sender and waits for the thread. The channel still gives out requests that are already in it. If the last request of a joiner is among them, its copy is deleted, and the loop for those that wait begins a complete copy for the next one. Only then does `close` delete it again.
Before this commit, up to eight requests in the channel could do the same. Now a single one is enough if somebody waits.

**Evidence.** copies.rs:149 `drop(requests)` → `recv_timeout` still returns what is buffered → `Answer::Done` → `serves()` is `None` → :213 `pop_front` → :225 `give_copy` → `SnapshotDonor::write`.

**Fix.** A flag that `close` sets. Check it in the loop and before a copy is written.

**Test.** Three devices join. Close the store when the first one has everything, and assert that no second copy is written.

**At HEAD.** Still present (copies.rs:212-218).

### F-002 · Low · A device whose connection is gone keeps its place in the queue

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-store` / R-02, R-03
- **Location:** `crates/frt-store/src/copies.rs:215`

**Issue.** `Exchange::lost` tells `Outside`, but not `Copies`. So a device that disappears while it waits is still served if that happens within 30 s. The host writes a copy for nobody, and this copy takes the only place. In this commit, all others then wait for up to an hour.

**Evidence.** crates/frt-store/src/sync.rs `lost` calls `outside.lost` and `session.disconnect` only. copies.rs:213-217 serves whoever asked within `GONE_MS`.

**Fix.** Remove the waiting requests of a device when its connection is lost.

**Test.** B waits, its connection breaks, and A finishes. C must get its copy at once.

**At HEAD.** Still present, but since `c25910c` the others wait for about a minute and not for an hour.

### F-003 · Low · Limits and order of the queue have no test

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-store` / R-02
- **Location:** `crates/frt-store/tests/joining.rs:131`

**Issue.** The new test shows that nobody waits for nothing. Nothing checks the order, the limit of 64, the end after 30 s, or a device that is removed from the space while it waits. The store in memory of `frt-sim` has no queue, so the random runs cannot find mistakes in it either.

**Evidence.** tests/joining.rs:131-153 is the only test of it. crates/frt-sim/src/net_memory.rs answers a second device with nothing, as before.

**Fix.** Add the tests of section 6, and the queue to `net_memory.rs`.

**Test.** See section 6.

**At HEAD.** Still present.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (Closing a store can first write a whole new copy)
- `sub:frt-store`: F-002 (A device whose connection is gone keeps its place in the queue)
- `dom:testing`: F-003 (Limits and order of the queue have no test)

## 6. High-leverage tests to add

1. 66 devices ask while one copy is given, and one of them is removed from the space meanwhile. It must get the notice of its removal and no part, and the others must be served in order.
2. Close the store with a full queue and a slow disk, and limit the time that this takes.
3. Writing fails (full disk) while 64 devices wait. Each one is tried once and then dropped. Limit how long this holds up other requests.

## 7. Validation results and unverified areas

This commit was audited by one independent reviewer and by the orchestrator, who both read the complete diff and the code around it. The orchestrator then checked every finding in the code. Everything was built from a clean copy of `ab2a780`, outside of the repository, without optimization. All 17 tests of `joining` and all 24 of `two_stores` pass.

**Not verified:**

- How long the broker waits for a store that closes before it kills it (F-001).
- The 30 s for eight devices in the message. They come from an earlier measurement.
