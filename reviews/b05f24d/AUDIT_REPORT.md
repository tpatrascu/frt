# Audit of `b05f24d` · sync y3 phase D: rules of the sync service

Commit of 2026-12-29, range `b05f24d^..b05f24d`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Medium, 7 Low

The rules for whom to connect, what to pass on and when to start a store are one pure state machine, which random runs check against a model. The rules hold for honest partners. A hostile member can avoid the pauses by changing the key of its connection, and so let all others call an address of its choice (F-001). After a crash while starting, the service still sends an outdated statement of the store (F-002), and the limit for copies ends when the store restarts (F-003). These three are still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Rotating the connection key in a contact bypasses all dial pauses | `crates/frt-net/src/links.rs:1132` |
| F-002 | Medium | Old Have survives a store crash during start | `crates/frt-net/src/links.rs:486` |
| F-003 | Medium | Copy limit is forgotten whenever the store restarts | `crates/frt-sync/src/snapshot.rs:154` |
| F-004 | Low | One member can use up the join limit meant for strangers | `crates/frt-net/src/links.rs:1213` |
| F-005 | Low | Join answers can go to the wrong connection | `crates/frt-net/src/links.rs:579` |
| F-006 | Low | After a restart, smallest keys win instead of latest contacts | `crates/frt-net/src/links.rs:842` |
| F-007 | Low | Silence instead of refusal reveals an existing space after a crash | `crates/frt-net/src/links.rs:1240` |
| F-008 | Low | Messages with an unknown tag start a sleeping store | `crates/frt-net/src/links.rs:1349` |
| F-009 | Low | A store that ends right after connecting never greets | `crates/frt-net/src/links.rs:478` |
| F-010 | Low | Random model checks neither reason nor device of store starts | `crates/frt-sim/src/net.rs:2336` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-net+frt-sim+glue+frt-sync` | `crates/frt-net/Cargo.toml` (2)<br>`crates/frt-net/src/lib.rs` (13)<br>`crates/frt-net/src/links.rs` (1547)<br>`crates/frt-net/src/links_tests.rs` (830)<br>`crates/frt-net/src/news.rs` (57)<br>`crates/frt-sim/Cargo.toml` (1)<br>`crates/frt-sim/src/main.rs` (12)<br>`crates/frt-sim/src/net.rs` (2409)<br>`Cargo.toml` (3)<br>`crates/frt-sync/src/snapshot.rs` (30)<br>`crates/frt-sync/src/snapshot_tests.rs` (46) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10 |
| `sub:deps` (low risk) | `Cargo.lock` (1) | claims and pins |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/sync_y3_plan.md` (2)<br>`plans/sync_y3_results.md` (69)<br>`specs/frt_sync.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_y3_plan.md, section "8. D — Rules of the sync service", as of b05f24d^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Whom:** all devices in `Partners`, at most 32 connections. If there are more, those with the latest contact. | `sub:frt-net+frt-sim+glue+frt-sync` | Partial | F-006 | limit and order at crates/frt-net/src/links.rs:835-857, 966. "Latest contact" is lost at every service start |
| R-02 | **When:** at once after a start, a change of network, a new contact or an announcement. After a failure again after 1, 2, 4 … s, at most 15 minutes, with a random part so that not everybody comes at the same time. | `sub:frt-net+frt-sim+glue+frt-sync` | Partial | F-001 | pauses at crates/frt-net/src/links.rs:104-108, 898-906, 1052-1072. News limited to once a minute (disclosed). Pauses can be bypassed |
| R-03 | **Two connections at the same time,** because both sides began: the one that the smaller key began stays. | `sub:frt-net+frt-sim+glue+frt-sync` | Met | — | crates/frt-net/src/links.rs:952-970, 986-991; crates/frt-net/src/links_tests.rs:328 |
| R-04 | **Who may speak:** the connection key must belong to a known contact. The author of a message must be the device that this certificate names. Everything else is dropped before a store hears of it. | `sub:frt-net+frt-sim+glue+frt-sync` | Met | F-005 | crates/frt-net/src/links.rs:1295-1328. Exception for join requests |
| R-05 | **Strangers** may send exactly one `JoinRequest` of at most 4 KiB, and only while an invitation is open. At most 10 per minute from all strangers together. The answer to a wrong one is the same for "no such space", "expired" and "already used". Otherwise the connection is closed without a reason. | `sub:frt-net+frt-sim+glue+frt-sync` | Partial | F-004, F-007 | crates/frt-net/src/links.rs:687-701, 1203-1260 |
| R-06 | **Memory:** at most 4 MB received per connection and 128 MB in total. More is not read. | `sub:frt-net+frt-sim+glue+frt-sync` | Met | — | crates/frt-net/src/links.rs:863-886. 4.7 MB instead of 4 MB per partner, disclosed in results |
| R-07 | **Starting a store** needs a message from a member, a valid `space_tag`, and a difference to the last `Have` ([D9]). At most one start per database and 10 s because of the same device. | `sub:frt-net+frt-sim+glue+frt-sync` | Partial | F-008 | crates/frt-net/src/links.rs:1483-1510. An unknown tag also starts a sleeping store |
| R-08 | **The last `Have`** counts only if the store ended in order. If it crashed, the next contact starts it. | `sub:frt-net+frt-sim+glue+frt-sync` | Partial | F-002 | crates/frt-net/src/links.rs:486-493. Not after a crash while starting |
| R-09 | Exit check: 100,000 random runs of `links.rs` against a slow, simple model: no pause too short, no timer without a reason, no connection to a device that is not listed, and after the last failure every pair that can reach each other is connected within the longest pause. | `sub:frt-net+frt-sim+glue+frt-sync` | Partial | F-010 | crates/frt-sim/src/net.rs:1646-1718, 2269-2390. The named properties are checked, but the window is 15 + 2 min (crates/frt-sim/src/net.rs:1664) and full pairs are skipped (disclosed). Store starts are weakly checked |
| R-10 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show b05f24d^:plans/sync_y3_plan.md`) | `sub:frt-net+frt-sim+glue+frt-sync` | Partial | F-003 | Decisions are mostly disclosed. Not disclosed: B, F, H (start of a sleeping store), and that the copy limit ends with the store (F-003) |

## 4. Canonical findings

### F-001 · Medium · Rotating the connection key in a contact bypasses all dial pauses

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-net+frt-sim+glue+frt-sync` / R-02
- **Location:** `crates/frt-net/src/links.rs:1132`

**Issue.** A hostile member signs contact n with a fresh random connection key and up to 8 addresses of a victim, then n+1 with another key, and so on. Each key becomes a new `Peer` without failures, `earliest` or `refreshed`. So every member that takes the contact dials the victim at once. The 1/2/4 s pauses and `refresh_ms` never apply. The plan (section 12) promises "the usual pauses" for foreign addresses in a contact.

**Evidence.** crates/frt-sync/src/exchange.rs:997-1012 (any higher number is taken; the connection key does not co-sign, crates/frt-sync/src/identity.rs:123-133) → `set_space` → `list_again` drops the old peer (1132), creates a default one (1148) → `refresh` with `refreshed: None` (1153, 327-331) → `dial` (841).

All places: crates/frt-net/src/links.rs:1132-1154

**Fix.** Keep pause and refresh limit per (database, device) across key changes.

**Test.** 20 contacts of one device with 20 keys within 1 s cause at most one Dial per pause.

**At HEAD.** Still present (crates/frt-net/src/links.rs:1584)

**Checked.** A key that is not listed any more drops its `Peer` (links.rs:1132), and a new one begins without failures and without `refreshed` (links.rs:1148).

### F-002 · Medium · Old Have survives a store crash during start

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-net+frt-sim+glue+frt-sync` / R-08
- **Location:** `crates/frt-net/src/links.rs:486`

**Issue.** The store ends in order with Have H. News starts it, and it crashes before `opened`. The triggering message is dropped. The partner disconnects before the pause ends, so the owed start is forgotten. When it reconnects, the service sends H and does not start the store. The rule and the module comment (line 10) say that after a crash there is no Have and the next contact starts it. If the store committed anything before it crashed, H is also outdated.

**Evidence.** `want` → Starting, `haves` kept (1492-1497) → `ended(Crashed)` does not clear `haves`; only `opened` does (447) → `hold_again` drops the message (1426) → `forget_debts` (1106) → `greet` finds H (1025).

All places: crates/frt-net/src/links.rs:486-493

**Fix.** Clear `entry.haves` in the `Crashed` arm.

**Test.** InOrder(F-008), news, `ended(Crashed)` without `opened`, close, reconnect after the pause; expect Start and no Send. The existing test (crates/frt-net/src/links_tests.rs:459) always calls `opened` first.

**At HEAD.** Still present (crates/frt-net/src/links.rs:568)

**Checked.** Only `opened` clears `haves` (links.rs:447). The branch for a crash (links.rs:486) does not, also not today (links.rs:568).

### F-003 · Medium · Copy limit is forgotten whenever the store restarts

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `perf` / `sub:frt-net+frt-sim+glue+frt-sync` / —
- **Location:** `crates/frt-sync/src/snapshot.rs:154`

**Issue.** The "5 copies per hour" are counted only in the memory of `SnapshotDonor`, which is created when the database opens. The plan ends an idle store after 2 minutes. A member takes 5 copies, waits until the store ends, and its next `SnapshotRequest` starts the store (crates/frt-net/src/news.rs:27 is always news) with an empty list. That allows roughly 100 or more full reads per hour. Copies that fail while being written (`?` at 206) are not counted either. The spec states the limit without this condition.

**Evidence.** `open` → `written: VecDeque::new()` (154) → `had_too_many` (236) sees nothing.

All places: crates/frt-sync/src/snapshot.rs:154, 203-209

**Fix.** Persist times per device, or keep the limit in the service or broker, and count attempts before writing.

**Test.** Reopen the donor after 5 copies; the sixth must be `NotNow`.

**At HEAD.** Still present (crates/frt-sync/src/snapshot.rs:154; opened by crates/frt-store/src/own.rs:1204)

**Checked.** `written` is an empty list in memory after each `open` (snapshot.rs:154), and `?` in line 206 leaves before the copy is counted.

### F-004 · Low · One member can use up the join limit meant for strangers

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:frt-net+frt-sim+glue+frt-sync` / R-05
- **Location:** `crates/frt-net/src/links.rs:1213`

**Issue.** Requests over partner links count in the same global list. While an invitation is open, a partner sends 10 `JoinRequest`s per minute for an invented space. It only gets `Refuse` and stays connected, and every real joiner is closed without an answer. The plan limits "all strangers together".

**Evidence.** `arrived` (721) → `on_request` → `requests.push_back` (1226) without checking `is_stranger` → stranger: `too_many` → close (1220).

All places: crates/frt-net/src/links.rs:1213-1226

**Fix.** Count partners separately, per link.

**Test.** 10 requests from a partner, then a stranger is still delivered.

**At HEAD.** Fixed

### F-005 · Low · Join answers can go to the wrong connection

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `security` / `sub:frt-net+frt-sim+glue+frt-sync` / R-04
- **Location:** `crates/frt-net/src/links.rs:579`

**Issue.** An answer is matched only by `Voice` and goes to the lowest `LinkId`. The service does not check that a requester owns the device it names. A partner with an older link, who knows the joiner's device key, sends a forged request for it while the real one is with the store. The real `Accepted` goes to the attacker's link, which becomes a guest for that device. The refusal of the forged one closes the real joiner. Signatures and key encryption still protect contents, so the harm is a disturbed join.

**Evidence.** `on_request` sets `asked` from unverified fields (1247) → `answered` finds the first match (580) → `guests.insert` (602).

All places: crates/frt-net/src/links.rs:579-581

**Fix.** Match answers by `MessageId` or `LinkId`, or refuse a second request for the same voice.

**Test.** Two links ask for one device; each gets its own answer.

**At HEAD.** Still present (crates/frt-net/src/links.rs:691)

### F-006 · Low · After a restart, smallest keys win instead of latest contacts

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:frt-net+frt-sim+glue+frt-sync` / R-01
- **Location:** `crates/frt-net/src/links.rs:842`

**Issue.** `last_contact` is only in memory, and `Links::new` cannot take it. With 40 online partners, a restart leaves every value `None`, so the 32 smallest keys take all places and usual partners with large keys stay out.

**Evidence.** `Links::new` (421) → `Peer::default` (1148) → sort by (None, key) (842-844).

**Fix.** Save last contacts, or fall back to the contact number.

**Test.** 40 partners with saved times, new `Links`, the 32 latest are dialed.

**At HEAD.** Still present (crates/frt-net/src/links.rs:1202)

### F-007 · Low · Silence instead of refusal reveals an existing space after a crash

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:frt-net+frt-sim+glue+frt-sync` / R-05
- **Location:** `crates/frt-net/src/links.rs:1240`

**Issue.** While the store of an invited space is in a crash pause above 10 s, a request naming that space is closed without `Refuse`. An unknown space gets `Refuse` (1234). The function's own comment says that the answer must not depend on what is wrong. The random space number limits the harm.

**Evidence.** All places: crates/frt-net/src/links.rs:1240-1245

**Fix.** Send `Refuse` here too.

**Test.** Compare both action lists during a crash pause.

**At HEAD.** Still present (crates/frt-net/src/links.rs:1697)

### F-008 · Low · Messages with an unknown tag start a sleeping store

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:frt-net+frt-sim+glue+frt-sync` / R-07
- **Location:** `crates/frt-net/src/links.rs:1349`

**Issue.** The plan requires a valid `space_tag`. A member that sends any random tag starts the store, up to once per 10 s. The results mention only that the store "says again what it has".

**Evidence.** `on_message` (1304-1305) → `on_unknown_tag` → `want` → Start.

All places: crates/frt-net/src/links.rs:1349-1352

**Fix.** Send the saved Have instead of starting, or change the plan.

**Test.** Random tag to a sleeping store with a Have; expect Send, no Start.

**At HEAD.** Still present (crates/frt-net/src/links.rs:1815)

### F-009 · Low · A store that ends right after connecting never greets

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-net+frt-sim+glue+frt-sync` / —
- **Location:** `crates/frt-net/src/links.rs:478`

**Issue.** A connection opens while the store runs, so `greet` skips it and only emits `Reached`. If the store ends in order before handling that, nobody sends its Have. If this happens on both sides, both stay silent until the next write or reconnect.

**Evidence.** All places: crates/frt-net/src/links.rs:478-485, 1022

**Fix.** Remember voices the store has not spoken to, and greet for them in `ended`.

**Test.** `Reached`, then InOrder without a sent Have; expect Send.

**At HEAD.** Partly fixed (`speak_for`, crates/frt-net/src/links.rs:1946); the code there documents this exact case as a known gap

### F-010 · Low · Random model checks neither reason nor device of store starts

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-net+frt-sim+glue+frt-sync` / R-09
- **Location:** `crates/frt-sim/src/net.rs:2336`

**Issue.** The model only bounds total starts by the number of devices plus one. With six members, one device could start a store six times in 10 s and pass. No start is checked for a cause, so B and H are invisible.

**Evidence.** All places: crates/frt-sim/src/net.rs:2336-2345

**Fix.** Let the model compute allowed causes for each start.

**Test.** A mutant with the per-device limit removed must fail.

**At HEAD.** Still present (crates/frt-sim/src/links.rs:2404)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-net+frt-sim+glue+frt-sync`: F-006 (After a restart, smallest keys win instead of latest contacts); F-008 (Messages with an unknown tag start a sleeping store)

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (Rotating the connection key in a contact bypasses all dial pauses); F-004 (One member can use up the join limit meant for strangers); F-005 (Join answers can go to the wrong connection); F-007 (Silence instead of refusal reveals an existing space after a crash)
- `sub:frt-net+frt-sim+glue+frt-sync`: F-002 (Old Have survives a store crash during start); F-009 (A store that ends right after connecting never greets)
- `dom:concurrency-perf`: F-003 (Copy limit is forgotten whenever the store restarts)
- `dom:testing`: F-010 (Random model checks neither reason nor device of store starts)

## 6. High-leverage tests to add

1. Random runs in which members change connection keys, with dial pauses checked per device.
2. Model of allowed start causes, with crashes before `opened` followed by a disconnect and reconnect.
3. Differential test: every kind of failed join request, in every store state (asleep, starting, running, crash pause), gives equal actions.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The 100,800 runs, 16 planted mistakes and test results (read-only review).
- Waiting offers have no limit in `crates/frt-net/src/links.rs`. The results leave the stream limit to phase E. At HEAD, a test expects at most 8 incoming streams (crates/frt-net/src/endpoint_tests.rs:37).
- C and I depend on store behaviour that did not exist in this commit. The donor is wired at HEAD, but I did not measure real restart timing.
