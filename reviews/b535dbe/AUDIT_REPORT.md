# Audit of `b535dbe` · sync implement phase E

Commit of 2026-12-24, range `b535dbe^..b535dbe`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 1 Low

The random world is deterministic, checks much more than equality at the end, and copies files in the order that fdb needs. This commit also corrects the defect F-001 of `b5540b7`.

A change to the library that came with it has a gap: the last `Have` to arrive counts, not the last one sent, so a delayed message removes the protection of a home that lost entries (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A delayed `Have` removes the protection of a home that lost entries | `crates/frt-sync/src/exchange.rs:156` |
| F-002 | Low | After one device returns to older files, almost every stop on every device passes | `crates/frt-sim/src/world.rs:329` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-sync` | `crates/frt-sim/src/device.rs` (20)<br>`crates/frt-sim/src/files.rs` (325)<br>`crates/frt-sim/src/main.rs` (30)<br>`crates/frt-sim/src/script.rs` (2)<br>`crates/frt-sim/src/shorten.rs` (271)<br>`crates/frt-sim/src/world.rs` (1003)<br>`crates/frt-sync/src/exchange.rs` (53)<br>`crates/frt-sync/src/exchange_tests.rs` (59)<br>`crates/frt-sync/src/ordered.rs` (17) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:docs` (low risk) | `plans/sync_two_stores_plan.md` (23)<br>`plans/sync_two_stores_results.md` (56) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_two_stores_plan.md, section 8 "E", at this commit.

| Req ID | Requirement | Slice | Status | Findings |
| --- | --- | --- | --- | --- |
| R-01 | World in one thread, only seed-dependent (no clock, no hash-map order); steps: change, meet, deliver any, lose, duplicate, separate/reconnect, crash and reopen | `sub:frt-sim+frt-sync` | Met | — |
| R-02 | Colliding changes: few rows/values, 1-4 steps, moving titles, delete+insert same key, counters, outdated expect | `sub:frt-sim+frt-sync` | Met | — |
| R-03 | Crashes copy files in fdb's order (manifest.current first per directory, wal.log last), no checkpoint meanwhile | `sub:frt-sim+frt-sync` | Met | — |
| R-04 | Old copies: run ends equal or stops with a phase D error; never different without an error | `sub:frt-sim+frt-sync` | Partial | F-001, F-002 |
| R-05 | End check: all connected, logs/rows equal and match reference, outboxes empty, each saved change exactly once and in device order, all devices agree on each result | `sub:frt-sim+frt-sync` | Met | F-002 |
| R-06 | Coverage counters: 10,000 runs contain at least 1,000 each of conflicts, unblocked changes, moved unique values, lost/repeated messages, crashes at every point, otherwise the test fails | `sub:frt-sim+frt-sync` | Met | — |
| R-07 | Failing scripts are shortened and printed with the seed as a finished test | `sub:frt-sim+frt-sync` | Met | — |
| R-08 | Exit check: 10,000 fdb and 1M memory runs, 2-5 stores; 100 seeds twice give identical messages | `sub:frt-sim+frt-sync` | Unverified | — |

## 4. Canonical findings

### F-001 · Medium · A delayed `Have` removes the protection of a home that lost entries

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sync` / R-04
- **Location:** `crates/frt-sync/src/exchange.rs:156`

**Issue.** `ends.insert(from, number)` replaces a higher end with whatever arrives last. Ana's `Have(1)` is still on its way when she reaches log 3 and the home returns to log 1. `Have(3)` arrives and blocks the home, as it should. Then the old `Have(1)` arrives, and its hash matches at entry 1, so the end becomes 1. The next local change takes number 2, which Ana already has with other content. Both logs differ for good.

**Evidence.** `on_have` passes the comparison of hashes → `ends.insert(from, 1)` (`:156`) → `known_end` is 1 (`:134`) → `local` commits a used number. Before this commit, `max` prevented it.

**Fix.** Number the `Have`s of a connection and lower an end only for a newer one.

**Test.** Deliver `Have(3)`, then the older `Have(1)`, and require that `local` is refused.

**At HEAD.** The same replacement in the order of arrival is still there (`crates/frt-sync/src/exchange.rs:736`). Whether the transport of today can deliver out of order was not checked.

### F-002 · Low · After one device returns to older files, almost every stop on every device passes

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim` / R-04, R-05
- **Location:** `crates/frt-sim/src/world.rs:329`

**Issue.** `allowed` accepts every stop except `RowsDiffer` on any device once a single one has returned. A false `NumberUsedTwice` on a device that never returned would pass. The contents of stopped devices are not compared, and if all devices stop, `check` returns without checking anything.

**Evidence.** `allowed` (`:329`): `Error::Stop(_) => self.returned`. `check`: `going_on.first()` is `None` → `Ok(())`.

**Fix.** Allow `NumberUsedTwice` for the own number only on a device that returned, and compare the rows of a stopped device with its own log and outbox.

**Test.** Plant a false stop on a device that never returned.

**At HEAD.** `allowed` is unchanged (`crates/frt-sim/src/world.rs:983`).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sync`: F-001 (A delayed `Have` removes the protection of a home that lost entries)
- `dom:testing`: F-002 (After one device returns to older files, almost every stop on every device passes)

## 6. High-leverage tests to add

1. Older `Have`s that arrive after newer ones, following a return of the home.
2. Crashes and failures between two transactions of one message. Runs of 20 to 59 events never reach 100 entries, so no message needs two.
3. Comparison of contents for devices that have stopped.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** The 10,000 runs with fdb and the million in memory, their counts, and equal messages from separate processes. The code repeats seeds only within one process.
