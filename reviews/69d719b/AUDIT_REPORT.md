# Audit of `69d719b` · plans/broker_b3_plan.md

Commit of 2026-12-27, range `69d719b^..69d719b`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 4 Low

This commit adds the plan for step B3: noticing exits, stores on demand, freezing, limits and restarts. The facts about the code that I checked are right, and the rules for revoking cover every state of a store. Two rules had gaps that a hostile app could use. An app that never connects was never frozen (F-002), and memory pressure inside one app could end all hidden apps (F-001). Four smaller steps could not work as written (F-003 to F-006). The later phases fixed all of them except F-003, which is documented but still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | One app over its own memory limit can end all hidden apps | `plans/broker_b3_plan.md:249` |
| F-002 | Medium | A hidden app that never connects is never frozen | `plans/broker_b3_plan.md:151` |
| F-003 | Low | A new database that opens in more than 5 s can never be installed | `plans/broker_b3_plan.md:201` |
| F-004 | Low | Dropping the broker cannot stop a running offer | `plans/broker_b3_plan.md:192` |
| F-005 | Low | Starting a store cannot work with the threads as described | `plans/broker_b3_plan.md:97` |
| F-006 | Low | The loop writes to cgroup files, which can block it longer than 5 ms | `plans/broker_b3_plan.md:71` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/broker_b3_plan.md` (351) | R-01, R-02, R-03 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Rules for starting, freezing and ending are complete | `sub:docs` | Partial | F-001, F-002 | plans/broker_b3_plan.md:106-156, 199-215, 233-238, 255-261. Two cases are missing |
| R-02 | Revoking works in every state within its limit | `sub:docs` | Met | — | plans/broker_b3_plan.md:165, 167, 202-208, 237. The worker waits for a store at most 5 s, so a revocation behind it is not blocked for long |
| R-03 | Steps and time limits can be built as written | `sub:docs` | Partial | F-003, F-004, F-005, F-006 | plans/broker_b3_plan.md:71, 97, 192, 201 |

## 4. Canonical findings

### F-001 · Medium · One app over its own memory limit can end all hidden apps

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-01
- **Location:** `plans/broker_b3_plan.md:249`

**Issue.** The plan ends a frozen app at every event of `/proc/pressure/memory`. It has no second condition. This file also counts waiting inside a group that has only reached its own limit. So a visible app that works at its own limit creates events although the computer has enough memory. Every 2 s, the broker would then end another hidden app. Until step A3 there are no drafts, so those apps lose what is on the screen.

**Evidence.** plans/broker_b3_plan.md:248 registers the trigger for the whole computer → :249 ends the longest hidden app at every event → :170 (D9) says what is lost. The measurement in phase E confirms it: one app over its limit of 128 MiB raised the value by 277 ms in 9 s while 14 GB were available (plans/broker_b3_results.md, section E). The threshold that reports a real shortage is 1%, which is 20 ms in 2 s.

**Fix.** Also require that little memory is available in the whole system.

**Test.** Three frozen apps and a visible one that works at its own memory limit, with enough free memory. No frozen app may end.

**At HEAD.** Fixed in `11839b5` (crates/frt-broker/src/pressure.rs:124 also needs less than 10% available memory).

### F-002 · Medium · A hidden app that never connects is never frozen

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-01
- **Location:** `plans/broker_b3_plan.md:151`

**Issue.** The plan leaves the state `Starting` only when the channel is ready. A hidden app is suspended only after that. An app that never opens its channel to the broker stays in `Starting` for ever. It can use the processor while it is hidden. That breaks the first goal of the plan, which also counts for hostile apps.

**Evidence.** plans/broker_b3_plan.md:151 (the only way out of `Starting`) → :234-235 (freezing begins with `Suspend`, which needs a channel) → :181 covers only a channel that closes, not one that never opened → goal at :17.

**Fix.** Give the start a time limit. Freeze a hidden app that has not connected by then, without `Suspend`.

**Test.** Start an app that never connects, hide it and check that it is frozen after the limit.

**At HEAD.** Fixed in `80a0a79` (crates/frt-broker/src/life.rs:544 sets a time for freezing, and crates/frt-broker/src/process.rs:52 makes it 10 s).

### F-003 · Low · A new database that opens in more than 5 s can never be installed

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:docs` / R-03
- **Location:** `plans/broker_b3_plan.md:201`

**Issue.** A store may take 60 s to open, but `accept` waits for it only 5 s. For an existing database that is fine, because the start goes on and the second attempt works. For a new database, `accept` undoes everything and removes the files. The next attempt begins from nothing. On a disk that is always that slow, the app cannot be installed. The plan does not mention this.

**Evidence.** plans/broker_b3_plan.md:165 (60 s for opening) → :201 (the worker waits at most 5 s, and `accept` undoes everything). The results of phase C confirm the consequence. In phase H, a store once needed over 8 s because the disk stalled.

**Fix.** Let the store of a new database finish opening before `accept` starts on the worker, or keep the prepared database for the next attempt.

**Test.** Delay the opening of a new database by 8 s. The installation must succeed at the latest on the second attempt.

**At HEAD.** Still present (crates/frt-broker/src/install.rs:621-639 waits, and 917-923 removes the new database). plans/broker_b3_results.md describes it openly.

### F-004 · Low · Dropping the broker cannot stop a running offer

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:docs` / R-03
- **Location:** `plans/broker_b3_plan.md:192`

**Issue.** An offer runs on the thread of its caller and borrows the broker. Rust then does not allow dropping the broker, so `drop` can never ask the offer to stop. Asking only between two files would also wait for a whole large file.

**Evidence.** plans/broker_b3_plan.md:189 (the offer runs on the thread of the caller) → :192 (dropping asks it to stop). The results of phase B say the same.

**Fix.** Offer a separate function that stops offers, and check it at every read.

**Test.** Stop an offer in the middle of a large file and check that no staging folder is left.

**At HEAD.** Fixed in `e9370d1` (`Broker::stop_offers`, crates/frt-broker/src/offer.rs:146).

### F-005 · Low · Starting a store cannot work with the threads as described

- **Severity / Confidence / Category / Slice / Req:** Low / high / `concurrency` / `sub:docs` / R-03
- **Location:** `plans/broker_b3_plan.md:97`

**Issue.** Two parts of the start contradict the code around them.
- The plan opens a store on a thread for this start. The sandbox uses `--die-with-parent`, and the kernel applies that to the thread that started it. When the thread ends after opening, the kernel kills the store.
- For `accept`, the worker waits for the store "the same way". But only the worker can set the rights, and the store is ready only after that. A worker that simply waits blocks itself until the limit.

**Evidence.** First part: plans/broker_b3_plan.md:97 and 129-137 → crates/frt-sandbox/src/bwrap.rs:261. Second part: plans/broker_b3_plan.md:137-139 (the worker reconciles) → :201 (the worker waits for the same start).

**Fix.** Keep the thread until the store ends. While the worker waits, it must go on with the tasks that belong to a start.

**Test.** Install an app with a new database, wait 1 s and query it.

**At HEAD.** Fixed in `3b541c8` (crates/frt-broker/src/reconcile.rs:337 keeps the thread, and crates/frt-broker/src/install.rs:631-634 handles the start while waiting).

### F-006 · Low · The loop writes to cgroup files, which can block it longer than 5 ms

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `perf` / `sub:docs` / R-03
- **Location:** `plans/broker_b3_plan.md:71`

**Issue.** The plan lets the loop freeze and end processes itself, because such writes are normally fast. A write can still wait for the kernel. Then all apps wait for the broker, and the limit of 5 ms in section 12 is broken. The plan itself measured up to 3.7 ms for freezing when idle.

**Evidence.** plans/broker_b3_plan.md:71 and :162 (the loop writes itself) → :322 (the limit of 5 ms). In phase H, 17 writes took more than 1 ms, the longest 8.0 ms.

**Fix.** Do these writes in order on a thread of their own.

**Test.** Count the write calls of the loop while apps are frozen, thawed and ended. There must be none.

**At HEAD.** Fixed in `a43e15f` (crates/frt-broker/src/cgroups.rs).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:architecture`: F-003 (A new database that opens in more than 5 s can never be installed)

Nothing to do at HEAD: F-001, F-002, F-004, F-005, F-006

## 6. High-leverage tests to add

- The tests are named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- I did not repeat the measurements about cgroups, `pidfd` and memory pressure.
