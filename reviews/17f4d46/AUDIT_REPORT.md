# Audit of `17f4d46` · store share the writer thread by used time

Commit of 2026-12-25, range `17f4d46^..17f4d46`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 1 Low

Turns by used time replace turns by number, idle apps gain no credit, and every source gets its turn. The estimate of the longest turn fades only with later turns, so one slow write delays a harmless app for a long time (F-001), and hostile apps can make the store forget them (F-002). Both are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | One slow write makes a harmless app wait again and again | `crates/frt-store/src/turns.rs:85` |
| F-002 | Medium | Hostile apps can make the store forget their long batches | `crates/frt-store/src/turns.rs:106` |
| F-003 | Low | The measurement of unknown hostile apps reuses known ones | `crates/frt-sim/examples/store_times.rs:1038` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-sim` | `crates/frt-store/src/housekeeping.rs` (3)<br>`crates/frt-store/src/lib.rs` (1)<br>`crates/frt-store/src/statement_tests.rs` (2)<br>`crates/frt-store/src/store.rs` (3)<br>`crates/frt-store/src/turns.rs` (270)<br>`crates/frt-store/src/write_tests.rs` (19)<br>`crates/frt-store/src/writer.rs` (45)<br>`crates/frt-store/tests/hostile.rs` (55)<br>`crates/frt-sim/examples/store_times.rs` (22) | R-01, R-02 |
| `sub:docs` (low risk) | `plans/store_s1_results.md` (27)<br>`specs/frt_store.md` (3) | claims and pins |

## 3. Requirement compliance matrix

Source: commit message "store share the writer thread by used time", plans/store_s1_results.md at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The writer picks the next turn by used time; an app cannot collect credit by being idle nor starve others; sync and housekeeping are included | `sub:frt-store+frt-sim` | Partial | F-001, F-002 | crates/frt-store/src/turns.rs:73-109. Idle credit is prevented (:75, :93), a new app starts at `now` instead of zero, and Sync and Housekeeping have accounts. The bound "only waits for the running batch" does not hold. |
| R-02 | Order within one app is kept; no app waits forever | `sub:frt-store+frt-sim` | Met | — | Each source has a FIFO queue (writer.rs:66-70). A waiting source gets its turn once the others have used as much. Previews can wait for ever, which is documented and older. |

## 4. Canonical findings

### F-001 · Medium · One slow write makes a harmless app wait again and again

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-store+frt-sim` / R-01
- **Location:** `crates/frt-store/src/turns.rs:85`

**Issue.** One long turn sets `expected` to up to 0.5 s, and it fades by only 1/32 per own turn. It never fades with time. Until then, the app waits at every write until each other busy app has used about that much more. While it is not waiting, `now` moves up and its lead is lost (:75, :93).
- Scenario: a harmless app has one write during a disk stall. Three other apps keep sending 20 ms batches. I replayed the algorithm outside the repository (120 s, one 3 ms write every 100 ms). Its next writes wait 2.8 s, then about 1.3 s, 1.1 s and so on; 58 later writes wait longer than 150 ms. With turns by number, as before this commit, the wait was at most about 60 ms.
- This contradicts plans/store_s1_results.md:442 ("wait once for one batch of each hostile app, 1.5 s with three"). An import yesterday also slows down the first edits today.

**Evidence.** writer.rs:139 → `end` → `expected` = 500 ms → `next` compares `used + expected`.

All places: crates/frt-store/src/turns.rs:85-88, 106-107

**Fix.** Let `expected` fade with time too, and limit how long a source can be passed over, for example to one turn of each other source.

**Test.** `play` with three others at 20 ms and one slow turn; every later wait must stay under a fixed bound.

**At HEAD.** Still present (turns.rs is unchanged).

### F-002 · Medium · Hostile apps can make the store forget their long batches

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-store+frt-sim` / R-01
- **Location:** `crates/frt-store/src/turns.rs:106`

**Issue.** Hostile apps can make the store forget them with cheap batches, then all send a 0.5 s batch at once. So not "only their first ones can add up" (specs/frt_store.md:190).
- Scenario: each app sends about 170 cheap batches (for example with an `expect` that fails), which the default rate of 50 per second allows. `expected` falls below that of the harmless app. Then each sends one endless statement. In my replay, three apps cause a wait of 1.4 s every 5 s, and six apps 2.9 s every 6.5 s.

**Evidence.** :106 (500 ms fades to about 2 ms after 170 turns) → :87 (all accounts are level, so the hostile ones come first).

All places: crates/frt-store/src/turns.rs:106-107

**Fix.** Remember the longest turn for a fixed time, or give an unproven app a shorter `batch_time` while others wait.

**Test.** `play` with sources that alternate 170 short turns and one of 500 ms in step.

**At HEAD.** Still present.

### F-003 · Low · The measurement of unknown hostile apps reuses known ones

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:frt-store+frt-sim` / R-01
- **Location:** `crates/frt-sim/examples/store_times.rs:1038`

**Issue.** The column "Longest in the first 3 s" is meant to show hostile apps that the store does not know yet. But the rounds reuse `AppId(10 + no)` in one store, and accounts are never removed. With two and three hostile apps, only one is new. The reported 1.01 s for three apps is therefore too good; three unknown ones can add up to about 1.5 s, the old value.

**Evidence.** :1045 → `open_app` with the same id → turns.rs:74 finds the old account.

All places: crates/frt-sim/examples/store_times.rs:1038-1062

**Fix.** A new store or new ids for each round.

**Test.** None; repeat the measurement.

**At HEAD.** Still present (store_times.rs:1198).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (One slow write makes a harmless app wait again and again)
- `dom:security`: F-002 (Hostile apps can make the store forget their long batches)
- `sub:frt-store+frt-sim`: F-003 (The measurement of unknown hostile apps reuses known ones)

## 6. High-leverage tests to add

1. The tests of F-001 and F-002.
2. Property test: random sources that come and go; the longest wait and the difference in used time stay bounded.
3. A `Sync` turn of 0.5 s followed by many short ones, while several apps write.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - F-001 and B come from a replay of the algorithm in Python, not from the real store.
- F-001 turn counts for at most 0.5 s (turns.rs:103). With finding F-001 of 6e31c9d, an app could hold the writer for longer and pay only 0.5 s. This depends on that finding.
