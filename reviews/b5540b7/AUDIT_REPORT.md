# Audit of `b5540b7` · sync implement phase D

Commit of 2026-12-24, range `b5540b7^..b5540b7`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 1 Medium, 2 Low

The exchange follows the plan and comes to rest, and each rule has a test. One High defect was in this commit: after a change had been committed, a failing read for the message made the call report "nothing was saved", so a user would repeat the change (F-001). The next commit, `b535dbe`, corrected it.

What is left concerns a home that returned to older files. It blocks itself as soon as somebody claims a longer log, before the hashes were compared (F-002), and it forgets after a crash that entries are missing (F-003).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A failure after the commit is reported as "not saved" | `crates/frt-sync/src/exchange.rs:84` |
| F-002 | Medium | The home blocks itself for a longer log before the hashes were compared | `crates/frt-sync/src/exchange.rs:141` |
| F-003 | Low | The home forgets after a crash that it lacks entries | `crates/frt-sync/src/exchange.rs:50` |
| F-004 | Low | A device sends its changes before it has seen that it used a number twice | `crates/frt-sync/src/exchange.rs:156` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sync+frt-sim` | `crates/frt-sync/src/apply.rs` (4)<br>`crates/frt-sync/src/change.rs` (45)<br>`crates/frt-sync/src/errors.rs` (5)<br>`crates/frt-sync/src/exchange.rs` (335)<br>`crates/frt-sync/src/exchange_tests.rs` (817)<br>`crates/frt-sync/src/lib.rs` (4)<br>`crates/frt-sync/src/message.rs` (380)<br>`crates/frt-sync/src/ordered.rs` (43)<br>`crates/frt-sync/src/ordered_tests.rs` (48)<br>`crates/frt-sync/src/tx.rs` (30)<br>`crates/frt-sync/src/tx_fdb.rs` (97)<br>`crates/frt-sync/src/tx_mem.rs` (19)<br>`crates/frt-sync/src/tx_tests.rs` (46)<br>`crates/frt-sim/src/device.rs` (7)<br>`crates/frt-sim/src/run.rs` (17)<br>`crates/frt-sim/src/store.rs` (6) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:docs` (low risk) | `plans/sync_two_stores_plan.md` (11)<br>`plans/sync_two_stores_results.md` (50) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_two_stores_plan.md, section 7 "D", at this commit.

| Req ID | Requirement | Slice | Status | Findings |
| --- | --- | --- | --- | --- |
| R-01 | Messages Have/Changes/Entries; Have answered with entries after its number and, if it is the home, outbox changes after `seen`; at most 500 entries or 4 MB per message | `sub:frt-sync+frt-sim` | Met | — |
| R-02 | After each saved batch a new Have is sent; no other acknowledgement; the exchange comes to rest | `sub:frt-sync+frt-sim` | Met | — |
| R-03 | Running hashes compared at the shorter log -> HistoriesDiffer; same number -> row hashes compared -> RowsDiffer | `sub:frt-sync+frt-sim` | Partial | F-002 |
| R-04 | Own entry back with other content or a number never given out -> NumberUsedTwice | `sub:frt-sync+frt-sim` | Met | F-004 |
| R-05 | A home that lost its last entries takes them over first, gives out no numbers until then, and its own entries among them raise next_number | `sub:frt-sync+frt-sim` | Partial | F-002, F-003 |
| R-06 | Only what is safely on disk is sent; `SyncStore::open` refuses sync_on_commit=false except for tests | `sub:frt-sync+frt-sim` | Partial | F-001 |
| R-07 | A stopped space keeps its data and can be read | `sub:frt-sync+frt-sim` | Met | — |
| R-08 | Exit check: a test per rule; duplicates, reverse order, other portions, lost answer, third store, both sending at once | `sub:frt-sync+frt-sim` | Met | F-002 |

## 4. Canonical findings

### F-001 · High · A failure after the commit is reported as "not saved"

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-sync` / R-06
- **Location:** `crates/frt-sync/src/exchange.rs:84`

**Issue.** `Session::local` commits the change and then reads the database again to build its message. If this read fails, the caller gets `Error::Device`, which `errors.rs` defines as "nothing was written, try again later". The user or the app repeats "+1 vote", and it counts twice.

**Evidence.** `member.local` commits (`:84`) → `tell_all` or `tell` (`:87`, `:90`) → `have` → `tx.meta()` / `tx.seen()` return `Err(Device)` → `?` drops the outcome `Applied`.

**Fix.** Read everything that the message needs before the commit.

**Test.** Let each database call during `local` fail once, and require that an error always means that nothing was saved.

**At HEAD.** Fixed by `b535dbe` (`crates/frt-sync/src/exchange.rs:271`).

### F-002 · Medium · The home blocks itself for a longer log before the hashes were compared

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sync` / R-05, R-03
- **Location:** `crates/frt-sync/src/exchange.rs:141`

**Issue.** The plan lets the home fetch lost entries only if "the hashes agree up to there". Here, every `Have` with a higher number raises `lost_up_to`. A home that returned to log 1 and then made another entry 2 receives `Have(4)` from Ana, who notices `HistoriesDiffer` and stops without telling anybody. From then on, the home refuses every local change and silently drops the changes of all other devices, and it records no stop itself.

**Evidence.** `on_have` (`:141`) → `has_lost_entries` is true → `local` refuses (`:78`), `on_changes` returns an empty answer (`:182`).

**Fix.** Treat the reported end as provisional until matching entries have arrived, or tell the partner about the stop.

**Test.** `different_histories_stop_the_longer_log` uses a home that is as long or longer. Add one that is shorter and forked, and a third device with waiting changes.

**At HEAD.** Partly present. Only ends signed by the home count now, but they are still noted before the hashes agree (`crates/frt-sync/src/exchange.rs:736`).

### F-003 · Low · The home forgets after a crash that it lacks entries

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sync` / R-05
- **Location:** `crates/frt-sync/src/exchange.rs:50`

**Issue.** `lost_up_to` exists only in the session. If the home has fetched 500 of 1,000 lost entries and crashes, a local change before the next contact takes number 501. The next exchange then ends in a permanent `HistoriesDiffer`, although the device had already known better.

**Evidence.** `Session::new` sets 0 → `has_lost_entries` is false → `local` appends to the log.

**Fix.** Save the known end together with the numbers of the space.

**Test.** Crash between two portions of `Entries`, reopen, call `local`, and require a refusal.

**At HEAD.** Still present (`ends` starts empty, `crates/frt-sync/src/exchange.rs:153`).

### F-004 · Low · A device sends its changes before it has seen that it used a number twice

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sync` / R-04
- **Location:** `crates/frt-sync/src/exchange.rs:156`

**Issue.** Ana restores a copy at number 1 and makes 2', 3' and 4'. The home already has another 2 and tells her so. She sends 3' and 4' at once, and the home orders them permanently. Only when the entries arrive does she stop with `NumberUsedTwice`. The log now holds changes that were built on a 2' that nobody has.

**Evidence.** `on_have` (`:156`) → `changes(last = 2)` → `order` on the home (`:185`). The test at `exchange_tests.rs:563` runs this case but does not look at the log of the home.

**Fix.** Send changes only once the own log has caught up with the home.

**Test.** Require in that test that the log of the home is unchanged.

**At HEAD.** Fixed (`number <= meta.log_number` in `crates/frt-sync/src/exchange.rs:798`).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-sync`: F-001 (A failure after the commit is reported as "not saved")

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sync`: F-002 (The home blocks itself for a longer log before the hashes were compared); F-003 (The home forgets after a crash that it lacks entries); F-004 (A device sends its changes before it has seen that it used a number twice)

## 6. High-leverage tests to add

1. A home that is both forked and shorter, with a third device that has waiting changes.
2. A crash of the home between two portions of fetched entries, followed by a local change.
3. The log of the home after a device with reused numbers has connected.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** The 27 planted mistakes claimed in the results, because no script for them is in the commit. A forged `Have` can stop a space or block the home; the results say so and leave it to Y2, so it is not a finding.
