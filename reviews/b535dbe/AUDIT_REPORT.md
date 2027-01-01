# Audit of `b535dbe` · sync implement phase E

Commit of 2026-12-24, range `b535dbe^..b535dbe`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 1 Low

This commit adds random runs of two to five devices that lose and repeat messages, crash, and return to older files. Failing runs are shortened and printed as tests. The runs depend only on the seed, compare the end with the simple reference, and check every saved change. The commit also fixes two mistakes of `b5540b7` (sync implement phase D) in the library. One of these fixes opens a new gap: a late `Have` removes the protection of a home that has lost entries (F-001). After a return to older files, the runs accept every stop of every device, so they cannot show that a stop was wrong (F-002). One of the coverage counters also counts crashes that are not the case it names (F-003). All three are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A late `Have` lets the home give out numbers that are already used | `crates/frt-sync/src/exchange.rs:156` |
| F-002 | Medium | After one return, the runs accept every stop of every device | `crates/frt-sim/src/world.rs:329` |
| F-003 | Low | The counter for crashes before sending also counts calls that saved nothing | `crates/frt-sim/src/files.rs:177` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-sync` | `crates/frt-sim/src/device.rs` (20)<br>`crates/frt-sim/src/files.rs` (325)<br>`crates/frt-sim/src/main.rs` (30)<br>`crates/frt-sim/src/script.rs` (2)<br>`crates/frt-sim/src/shorten.rs` (271)<br>`crates/frt-sim/src/world.rs` (1003)<br>`crates/frt-sync/src/exchange.rs` (53)<br>`crates/frt-sync/src/exchange_tests.rs` (59)<br>`crates/frt-sync/src/ordered.rs` (17) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:docs` (low risk) | `plans/sync_two_stores_plan.md` (23)<br>`plans/sync_two_stores_results.md` (56) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_two_stores_plan.md, section 8 "E", at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | World in one thread, only seed-dependent (no clock, no hash-map order); steps: change, meet, deliver any, lose, duplicate, separate/reconnect, crash and reopen | `sub:frt-sim+frt-sync` | Met | — | `crates/frt-sim/src/world.rs:47-72` and `:542-588` contain all steps. Only sorted maps, and a hasher with fixed keys (`:123`) |
| R-02 | Colliding changes: few rows/values, 1-4 steps, moving titles, delete+insert same key, counters, outdated expect | `sub:frt-sim+frt-sync` | Met | — | `world.rs:591-619` with `crates/frt-sim/src/script.rs` (one to four steps, exchanged titles, replaced rows, counters, outdated `expect`) |
| R-03 | Crashes copy files in fdb's order (manifest.current first per directory, wal.log last), no checkpoint meanwhile | `sub:frt-sim+frt-sync` | Met | — | `crates/frt-sim/src/files.rs:266-308` uses `crash_copy`, which copies `manifest.current` first and `wal.log` last. Nothing calls a checkpoint |
| R-04 | Old copies: run ends equal or stops with a phase D error; never different without an error | `sub:frt-sim+frt-sync` | Partial | F-001, F-002 | `world.rs:326-341` and `:411-472` never accept a difference without an error, but they accept every stop. The library can now cause a stop itself |
| R-05 | End check: all connected, logs/rows equal and match reference, outboxes empty, each saved change exactly once and in device order, all devices agree on each result | `sub:frt-sim+frt-sync` | Met | — | `world.rs:344-390` and `:411-512` check logs, rows, hashes, outboxes, numbers, and each result against the reference |
| R-06 | Coverage counters: 10,000 runs contain at least 1,000 each of conflicts, unblocked changes, moved unique values, lost/repeated messages, crashes at every point, otherwise the test fails | `sub:frt-sim+frt-sync` | Partial | F-003 | `world.rs:686-733` and `crates/frt-sim/src/main.rs` let the test fail if something is too rare. The counter for crashes before sending also counts other crashes |
| R-07 | Failing scripts are shortened and printed with the seed as a finished test | `sub:frt-sim+frt-sync` | Met | — | `crates/frt-sim/src/shorten.rs:15-39` and `:174-225`. Two printed tests are in `world.rs:910-1002` |
| R-08 | Exit check: 10,000 fdb and 1M memory runs, 2-5 stores; 100 seeds twice give identical messages | `sub:frt-sim+frt-sync` | Unverified | — | The results claim the 10,000 runs with fdb and the million in memory. The unit test at `world.rs:839` repeats 100 seeds within one process |

## 4. Canonical findings

### F-001 · Medium · A late `Have` lets the home give out numbers that are already used

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-sync` / R-04
- **Location:** `crates/frt-sync/src/exchange.rs:156`

**Issue.** The home must give out no numbers while somebody has more entries than it. Until this commit, the highest reported end counted. Now the end that arrives last counts, even if it is older than the one before. This sequence breaks the rule:
1. Ana has sent `Have` with the number 2, which is still on its way. Meanwhile, she has reached 5.
2. The home returns to a copy with 2 entries, and both meet. Ana says 5, and the home refuses changes, as it should.
3. The old `Have` with the number 2 arrives. Its hash agrees, so the home now believes that Ana has only 2 entries.
4. The user of the home makes a change. It becomes entry 3, although Ana has another entry 3.
At the next message, a device stops with `HistoriesDiffer`, and the space needs a repair that does not exist yet.

**Evidence.** `on_have` → the comparison at number 2 succeeds (`exchange.rs:148`) → `self.ends.insert(from, number)` (`:156`) → `known_end` is 2 (`:134`) → `has_lost_entries` is false → `local` saves a used number. The plan expects messages that are late and in any order. In the random runs, messages from before a crash still arrive (`crates/frt-sim/src/world.rs:242-243`).

**Fix.** Put a growing number into each `Have` of a session, and ignore those that are older than the last one. A lower end then only counts if the partner has really said it later.

**Test.** Deliver a `Have` with the number 5 to a home with 2 entries, then an older one with the number 2. Require that `local` is still refused.

**At HEAD.** Still present. `ends` is still replaced in the order of arrival (`crates/frt-sync/src/exchange.rs:736`). Whether the connections of today can deliver an older message later was not checked.

### F-002 · Medium · After one return, the runs accept every stop of every device

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-sync` / R-04
- **Location:** `crates/frt-sim/src/world.rs:329`

**Issue.** As soon as one device has returned to older files, every stop except `RowsDiffer` passes on all devices. Nobody asks whether it had a reason. The contents of a stopped device are not checked either, and if all have stopped, nothing is checked at all. So these runs cannot show that the recovery of the home works. If `on_entries` always stopped the home instead of taking back its lost entries, all runs would still pass. The counter "equal in spite of older files" would not help, because it is also reached by returns that lose nothing. The results say "always equal or stopped with an error", which hides such a stop without need.

**Evidence.** `allowed` has `Error::Stop(_) => self.returned` (`world.rs:329`). `check` returns `Ok(())` if nobody goes on (`:415-417`), skips stopped devices (`:435-437`), and requires empty outboxes only if all go on (`:443`). One unit test in `exchange_tests.rs` covers the simple recovery.

**Fix.** Work out from the events which stops are possible. For example, if only the home has returned and has made no change before its lost entries were back, the run must end equal. Also compare the rows of a stopped device with its own log and outbox.

**Test.** Plant the mistake that the home stops when it gets lost entries, and require that the runs with old copies find it.

**At HEAD.** Still present (`crates/frt-sim/src/world.rs:987`). `3f13753` added `noticed`, which finds two kinds of missing stops, but no wrong ones.

### F-003 · Low · The counter for crashes before sending also counts calls that saved nothing

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim+frt-sync` / R-06
- **Location:** `crates/frt-sim/src/files.rs:177`

**Issue.** The dangerous case is a crash after the commit and before the message is sent. Its counter also includes every planned crash in a call that wrote nothing, whatever its planned moment was. The results show 11,040 such crashes, but only 1,543 just after a commit, although both moments are chosen equally often. So most of them are calls without a write. The minimum of 1,000 would be reached even if the real case never happened. The results mention that such calls are included, but the check that should protect this case does not work.

**Evidence.** `copy.unwrap_or_else(|| (self.copy(), Moment::Later))` in both databases (`files.rs:177` and `:306`) → "crashes before sending" (`world.rs:266`) → `too_rare` (`:724-733`).

**Fix.** Count calls that wrote nothing under a name of their own, without a minimum.

**Test.** Remove `Trouble::Crash(Moment::Later)` from `random_event`, and require that `too_rare` reports it.

**At HEAD.** Still present (`crates/frt-sim/src/files.rs:324` and `:573`, `crates/frt-sim/src/world.rs:922`).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sync`: F-001 (A late `Have` lets the home give out numbers that are already used)
- `dom:testing`: F-002 (After one return, the runs accept every stop of every device); F-003 (The counter for crashes before sending also counts calls that saved nothing)

## 6. High-leverage tests to add

- Random runs in which one message needs several transactions. Runs of 20 to 59 events never have 100 new entries, so crashes and failures between two portions never happen. A smaller portion for tests would be enough.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The numbers of the runs and of the counted events in the results, and equal messages from separate processes. This audit runs no programs.
