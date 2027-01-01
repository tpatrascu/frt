# Audit of `c25910c` · sync y3: a device that stops joining no longer blocks the others

Commit of 2027-01-01, range `c25910c^..c25910c`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 3 Low

A copy that nobody has asked for in the last minute is given up if somebody else wants one. In the normal case this works as the specification says, and only members can cause it. But the time is taken before a copy is written. If writing takes a minute or more, two devices delete each other's copies until both are locked out (F-001, reproduced). Three smaller mistakes are at the same place.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | If writing a copy takes a minute, two devices take it from each other until nobody can join | `crates/frt-sync/src/snapshot.rs:323` |
| F-002 | Low | The minute is measured with a clock that can jump | `crates/frt-store/src/copies.rs:176` |
| F-003 | Low | After a minute, whoever asks first is served, and not the first in the queue | `crates/frt-sync/src/snapshot.rs:204` |
| F-004 | Low | A device that gets nothing still deletes the copy of another one | `crates/frt-sync/src/snapshot.rs:209` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sync+frt-store` | `crates/frt-sim/src/net_memory.rs` (16)<br>`crates/frt-store/tests/joining.rs` (47)<br>`crates/frt-sync/src/snapshot.rs` (12)<br>`crates/frt-sync/src/snapshot_tests.rs` (46)<br>`tests/planted/mistakes.py` (2) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:docs` (low risk) | `plans/known_issues.md` (6)<br>`plans/sync_y3_results.md` (4)<br>`specs/frt_sync.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, specs/frt_sync.md:335 as changed by it, and the known issue that it removes (plans/known_issues.md at c25910c^).

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The host gives up a copy that nobody has asked for in the last minute, if somebody else wants one | `sub:frt-sync+frt-store` | Partial | F-002, F-004 | crates/frt-sync/src/snapshot.rs:201-210 |
| R-02 | A slow device keeps its copy, because it asks again every 10 s | `sub:frt-sync+frt-store` | Partial | F-001 | only if the copy was written in less than a minute |
| R-03 | Others get theirs in the order in which they came | `sub:frt-sync+frt-store` | Partial | F-003 | the queue of `e0b50e4` keeps the order, but giving up a copy bypasses it |
| R-04 | Somebody who is not a member cannot take a copy away | `sub:frt-sync+frt-store` | Met | — | snapshot.rs:195-200 comes first, and snapshot_tests.rs checks it |
| R-05 | Whoever comes back begins anew | `sub:frt-sync+frt-store` | Met | — | snapshot.rs:232-233, and both new tests |
| R-06 | The new tests fail without the correction (planted mistake 42) | `sub:frt-sync+frt-store` | Met | — | run: `a_device_that_is_gone_holds_up_others_for_a_minute` fails with mistake 42 and passes without it |

## 4. Canonical findings

### F-001 · Medium · If writing a copy takes a minute, two devices take it from each other until nobody can join

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sync+frt-store` / R-02
- **Location:** `crates/frt-sync/src/snapshot.rs:323`

**Issue.** `give` takes the time once, before the copy is written. After writing, this old time is saved as the last request. If writing took a minute or more, the copy is already "left" when the thread looks at the next request.
1. A and B want a copy. Writing the one for A takes 61 s. B asks again every 10 s, so its request is already waiting.
2. The request of B runs. A's copy has had no request for 61 s, so it is deleted, although A has just got its first part. A copy for B is written, for 61 s again.
3. The next request of A does the same to B.
4. After five copies each, both get "not now" for up to an hour.

A million rows take 0.33 to 0.44 s (plans/sync_y3_results.md:129), so this needs a very large space or a disk that is very busy. The results name cases in which a busy disk made small work take 18 to 30 s. Before this commit, the limit was an hour, and A would have got its copy.

**Evidence.** crates/frt-store/src/copies.rs:176 `now_ms` → :225 `give_copy` → snapshot.rs:184 `answer` → `write`, :323 `last_request_ms: now_ms`, and again :231 → next request: :203 `is_left` → :209 `close`.

**Fix.** Take the time again after writing, and use that one for `last_request_ms`. This also keeps the devices in the queue of `copies.rs` from looking gone.

**Test.** A hook for the frames that moves the clock by 61 s, and two devices that join. Each one must get along with one copy.

**At HEAD.** Still present (copies.rs:176, snapshot.rs:323).

**Checked.** Reproduced with a test in a copy of the repository that calls the donor as `give` does, with 70 s for each copy: ten copies were written in turn, each device got only first parts, and then both got `NotNow`.

### F-002 · Low · The minute is measured with a clock that can jump

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sync+frt-store` / R-01
- **Location:** `crates/frt-store/src/copies.rs:176`

**Issue.** `give` uses `unix_ms`, the time of day. `SnapshotDonor::answer` says that its time "only has to go forward". If the time is set back by an hour, a device that is gone blocks the others for that hour again. If it is set forward, or after the host has slept, an active device loses its copy.
The time of day was used here before, but then only for the limit of an hour.

**Evidence.** copies.rs:176 → crates/frt-store/src/sync.rs:209 `SystemTime`. `Exchange::now_ms` (sync.rs:480, "Goes only forward") exists and is what `outside.rs` uses.

**Fix.** Use `sync.now_ms()` in `give`.

**Test.** Needs a clock for tests whose two times differ. With the one of now, both are equal.

**At HEAD.** Still present.

### F-003 · Low · After a minute, whoever asks first is served, and not the first in the queue

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:frt-sync+frt-store` / R-03
- **Location:** `crates/frt-sync/src/snapshot.rs:204`

**Issue.** Only a request gives up an old copy, and the device that asks gets the new one directly. Somebody who asks for the first time at this moment overtakes everybody who waits. This contradicts the sentence that this commit adds to the specification. Whoever waits asks every 10 s, so the time in which this can happen is short.

**Evidence.** copies.rs:225 `give_copy` for the device that asks → snapshot.rs:204-210 `close` → `write` for the same device. `waiting` is not looked at before.

**Fix.** If a copy is given up, put the device at the end of the queue and serve its front.

**Test.** A is silent, B waits since 50 s, and C asks for the first time after 60 s. B must be served first.

**At HEAD.** Still present.

### F-004 · Low · A device that gets nothing still deletes the copy of another one

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sync+frt-store` / R-01
- **Location:** `crates/frt-sync/src/snapshot.rs:209`

**Issue.** The old copy is deleted before the donor knows whether the other device can have one. If that one has used up its five copies of this hour, or has the key of another epoch, it gets "not now", and the copy is gone for nothing. The first device, for example after a break of a minute in its connection, has to begin anew and uses up another one of its own five.

**Evidence.** snapshot.rs:204-210 `close` → :220 `had_too_many` → `NotNow`, and :298 in `write` → `None` → `NotNow`.

**Fix.** Check the limit, the key and the proof first, and give up the old copy only then.

**Test.** A device with five copies asks when the other one was silent for a minute. The copy must survive.

**At HEAD.** Still present.

**Checked.** Reproduced with a test in a copy of the repository: the second device gets `NotNow`, and the copy of the first one is gone.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (If writing a copy takes a minute, two devices take it from each other until nobody can join)
- `sub:frt-store`: F-002 (The minute is measured with a clock that can jump); F-003 (After a minute, whoever asks first is served, and not the first in the queue)
- `sub:frt-sync`: F-004 (A device that gets nothing still deletes the copy of another one)

## 6. High-leverage tests to add

1. Two devices join while writing a copy takes 61 s (F-001).
2. A member asks for the same part every 59 s for two hours while another one wants to join. Nothing demands progress, so it keeps the only place. This was possible before too.
3. The time of day is set back by an hour in the middle of a join.

## 7. Validation results and unverified areas

This commit was audited by one independent reviewer and by the orchestrator, who both read the complete diff and the code around it. The orchestrator then checked every finding in the code. Everything was built from a clean copy of `ab2a780`, outside of the repository, without optimization. All 12 tests of snapshots and all 17 of `joining` pass. 570 short random runs of `--test net` in memory passed, which include the change in `net_memory.rs`. F-001 and F-004 were reproduced.

**Not verified:**

- How long writing a copy really takes on a slow disk.
- The random runs know the minute, but neither the queue nor the time that writing takes, so they cannot find F-001 or F-003.
