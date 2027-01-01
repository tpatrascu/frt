# Audit of `aecf225` · sync y3 phase I: test with two devices in kind, and measurements

Commit of 2026-12-31, range `aecf225^..aecf225`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 2 Low

The test with two devices in `kind` covers installing, joining, editing, sleeping, moving and killing, and its measurements are recorded with their limits. The most important finding concerns the new pause of 5 minutes between announcements on battery: two other rules still expect one every 30 s, so each announcement ends the rest of the connection (F-001). The measured value just below the limit probably misses this. All findings are still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Announcing every 5 minutes makes resting partners reconnect each time | `crates/frt-net/src/announce.rs:45` |
| F-002 | Low | Join limit belongs to the connection, not to the partner | `crates/frt-net/src/links.rs:1664` |
| F-003 | Low | Two-device test compares only row numbers and ignores failed endings | `tests/kind/run.py:175` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+tests-kind+frt-net+tests-planted` | `crates/frt-broker/src/bin/frt-b1-app.rs` (107)<br>`crates/frt-broker/tests/device.rs` (245)<br>`tests/kind/Dockerfile` (13)<br>`tests/kind/run.py` (698)<br>`crates/frt-net/src/announce.rs` (36)<br>`crates/frt-net/src/announce_tests.rs` (26)<br>`crates/frt-net/src/links.rs` (24)<br>`crates/frt-net/src/links_tests.rs` (41)<br>`crates/frt-net/src/node.rs` (17)<br>`tests/planted/mistakes.py` (6) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/known_issues.md` (24)<br>`plans/sync_y3_plan.md` (6)<br>`plans/sync_y3_results.md` (92)<br>`specs/frt_broker.md` (2)<br>`specs/frt_sync.md` (8) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_y3_plan.md, section "13. I — Two devices, measurements and decision", as of aecf225^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **An automated test on Kubernetes, in `kind`** ([D12]). Not tried yet: systemd, bubblewrap and Landlock in a pod, and announcements over the bridge. Check these first. | `sub:frt-broker+tests-kind+frt-net+tests-planted` | Met | — | tests/kind/run.py:323-347, 350-387 |
| R-02 | It has to cover, on two devices in one network, without internet access and then with it: install, invite, join, edit on both, sleep and wake up, change the network, kill each process. The same once through a known address with announcements turned off. | `sub:frt-broker+tests-kind+frt-net+tests-planted` | Partial | F-003 | tests/kind/run.py:222-290, 409-438. "With internet" is only a default route, and the known-address pair does not move; the results say both. Rows are compared by number only |
| R-03 | **There is no test with two real computers,** decided by the user on 2026-12-31. The test in `kind` is the only one with two devices, so real Wi-Fi and real sleep stay untested. | `sub:frt-broker+tests-kind+frt-net+tests-planted` | Met | — | plans/sync_y3_results.md, section I |
| R-04 | **Measured,** in a release build with every commit safely on disk: | `sub:frt-broker+tests-kind+frt-net+tests-planted` | Partial | F-001 | all rows of the table are measured (tests/kind/run.py:493-677), but the battery value holds only if both devices announce at the same time |
| R-05 | Also without a limit: a change that has to start a store first, 100 ms delay with 2% loss, and the size of an invitation. | `sub:frt-broker+tests-kind+frt-net+tests-planted` | Met | — | tests/kind/run.py:497, 505-513, 575-591 |
| R-06 | Then write `sync_y3_results.md` and correct the specs: [sync] (contacts, invitation, energy, order of work), [sandbox] (new profile, `netlink` in the table), [broker] (person key, new interfaces) and [store] (S3 in two parts). | `sub:frt-broker+tests-kind+frt-net+tests-planted` | Met | — | — |
| R-07 | Exit check: every phase leaves all checks passing | `sub:frt-broker+tests-kind+frt-net+tests-planted` | Unverified | — | - |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show aecf225^:plans/sync_y3_plan.md`) | `sub:frt-broker+tests-kind+frt-net+tests-planted` | Partial | F-001, F-002 | the battery result, and "each partner has ten of its own" |

## 4. Canonical findings

### F-001 · Medium · Announcing every 5 minutes makes resting partners reconnect each time

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:frt-broker+tests-kind+frt-net+tests-planted` / R-04, R-08
- **Location:** `crates/frt-net/src/announce.rs:45`

**Issue.** `SAVING` is 300 s, but two rules still expect an announcement every 30 s.
- `lost_ms` is also exactly 300 s. A partner that was last announced 300 s ago counts as "new when it comes back".
- `NEAR` is 100 s. For a partner with IPv4 and link-local IPv6, the first packet drops the other address, so the list of addresses differs. The comment at node.rs:794 warns about exactly this.
- Either one calls `refresh`, which ends the rest and dials at once. So each regular announcement of a battery device ends the 5-minute rest of the connection.
- Two devices whose announcements are more than a minute apart connect about twice in 5 minutes instead of once. By the commit's own number (about 70 wakeups per connection), that is about 14 more per minute. With the measured 28.6 to 29.7, this is over the limit of 30.
- A partner on mains does the same, and wakes the battery device.

**Evidence.** Pace::sent (announce.rs:132-135) → Worker::on_found (node.rs:796-811) → Links::announced `is_new` (links.rs:781) → Peer::refresh/forget_failures: `rests = false`, `next = now` (links.rs:374-385) → dial (links.rs:1195). With the 30 s pause before this commit, neither condition was true.
Why the measurement missed it (inferred): `rest()` starts both devices and switches both to battery together (tests/kind/run.py:664-676), so both announce within about 30 s, and `refresh_ms` (60 s) merges them.

All places: crates/frt-net/src/announce.rs:45; crates/frt-net/src/node.rs:46, 799; crates/frt-net/src/links.rs:105, 781-786

**Fix.** Make `NEAR` and `lost_ms` clearly longer than `SAVING`, for example 11 minutes, and derive them from it. Correct the comment at node.rs:44-45.

**Test.** `Links` with a resting partner. Call `announced` with the same address 300 s and 301 s after the last one: no `Dial`. In `Worker`, an IPv4 and an IPv6 packet every 300 s must not change the addresses.

**At HEAD.** Still present (crates/frt-net/src/node.rs:46, 799; crates/frt-net/src/links.rs:105, 782; crates/frt-net/src/announce.rs:45)

**Checked.** `SAVING` and `lost_ms` are both 300 s (announce.rs:45, links.rs:105), so `last + lost_ms <= now` is true at each regular announcement. `NEAR` is 100 s (node.rs:46). `refresh` then sets `rests` to false and `next` to now (links.rs:381). The number of additional wakeups is calculated and not measured.

### F-002 · Low · Join limit belongs to the connection, not to the partner

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker+tests-kind+frt-net+tests-planted` / R-08
- **Location:** `crates/frt-net/src/links.rs:1664`

**Issue.** The times are kept in `Link`, and each new connection begins with an empty list.
- A listed partner that reconnects gets ten new requests each time, so there is no limit per minute. Before, the ten for everybody limited it.
- An accepted device that is not listed yet loses its `guests` entry with the connection. It returns as a stranger and uses the shared ten again. That is the case the results call corrected ("they ask again whenever a connection is replaced").
- After eight joins in a minute, two such returns fit. The third is closed without an answer.

**Evidence.** Accepted → Link::new (requests and guests empty) → open: not in `peers`, so `stranger` is set (links.rs:1398-1411) → on_request uses `self.requests` (1665-1666) → `too_many` → close (1675-1677).
The new test says "because their connection was replaced", but asks again over the same link.

All places: crates/frt-net/src/links.rs:1664-1669, 2075; crates/frt-net/src/links_tests.rs:722

**Fix.** Keep the times and recently accepted devices by `ConnectionKey` for one minute.

**Test.** The same test, with `closed` and `accepted` between the two rounds.

**At HEAD.** Still present (crates/frt-net/src/links.rs:401, 2075)

### F-003 · Low · Two-device test compares only row numbers and ignores failed endings

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker+tests-kind+frt-net+tests-planted` / R-02
- **Location:** `tests/kind/run.py:175`

**Issue.** - `ids` hashes only the first column, and both sides only insert. A wrong title, or an update that differs on the two devices, still counts as "equal". The results say "both must have the same rows".
- `end()` ignores the exit code, so a panic in `Broker::shutdown` is not noticed.
- `crash()` says that everything the broker started has to end too, but nothing checks it.
- `measure` and `rest` end with 0 even if a limit is exceeded (run.py:687-688).

**Evidence.** Equal → ids → script `ids` → `row[0]` only.

All places: tests/kind/run.py:175-190, 133-145; crates/frt-broker/src/bin/frt-b1-app.rs `ids`

**Fix.** Hash all columns, change and delete the same rows on both sides, check the exit code, and use `nothing_runs` from crates/frt-broker/tests/common/mod.rs:258 after a crash.

**Test.** Plant a mistake that applies foreign changes with another title. `run.py test` has to fail.

**At HEAD.** Still present (tests/kind/run.py:133-145; crates/frt-broker/src/bin/frt-b1-app.rs:637)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker+tests-kind+frt-net+tests-planted`: F-001 (Announcing every 5 minutes makes resting partners reconnect each time); F-002 (Join limit belongs to the connection, not to the partner)
- `dom:testing`: F-003 (Two-device test compares only row numbers and ignores failed endings)

## 6. High-leverage tests to add

1. Two `Links` with simulated time over one hour on battery, with every offset between their announcements: at most one connection per 5 minutes.
2. Many joins with random replacement of connections before and after listing: everybody gets an answer within a set time.
3. `run.py rest` with the second device switched to battery 150 s later.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The real number of wakeups with shifted announcements: calculated from the commit's own figures, not measured.
- `wakeups` adds up only threads that exist at that moment (crates/frt-broker/tests/device.rs). If a helper thread of the runtime (up to 4, crates/frt-net/src/main.rs:71) ends in between, its count is missing. I did not find out whether any start while idle.
- Measured times, and whether the kernel settings are put back completely, need a run.
