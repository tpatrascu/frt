# Audit of `17f4d46` · store share the writer thread by used time

Commit of 2026-12-25, range `17f4d46^..17f4d46`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 1 Low

The writer now gives the next turn to whoever would have used the least time after it, and no longer counts turns. Apps that were idle get no credit, and changes from other devices and housekeeping have accounts too. Under a constant attack an app with short batches waits only for the batch that is running. But the expected time of an app fades with the number of its turns and not with time. So hostile apps can hide their long batches behind many short ones (F-001), and one slow write makes a harmless app wait again and again (F-002). Both are still open today, and the measurement for unknown hostile apps is too good (F-003).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Hostile apps can hide long batches behind short ones, so their waits add up | `crates/frt-store/src/turns.rs:106` |
| F-002 | Medium | One slow write makes a harmless app wait again and again | `crates/frt-store/src/turns.rs:107` |
| F-003 | Low | The measurement of unknown hostile apps uses known ones | `crates/frt-sim/examples/store_times.rs:1045` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-sim` | `crates/frt-store/src/housekeeping.rs` (3)<br>`crates/frt-store/src/lib.rs` (1)<br>`crates/frt-store/src/statement_tests.rs` (2)<br>`crates/frt-store/src/store.rs` (3)<br>`crates/frt-store/src/turns.rs` (270)<br>`crates/frt-store/src/write_tests.rs` (19)<br>`crates/frt-store/src/writer.rs` (45)<br>`crates/frt-store/tests/hostile.rs` (55)<br>`crates/frt-sim/examples/store_times.rs` (22) | R-01, R-02 |
| `sub:docs` (low risk) | `plans/store_s1_results.md` (27)<br>`specs/frt_store.md` (3) | claims and pins |

## 3. Requirement compliance matrix

Source: commit message "store share the writer thread by used time", plans/store_s1_results.md at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The writer picks the next turn by used time; an app cannot collect credit by being idle nor starve others; sync and housekeeping are included | `sub:frt-store+frt-sim` | Partial | F-001, F-002, F-003 | crates/frt-store/src/turns.rs:73-109: `wait` lifts an account to `now`, so nobody saves up time, and `Sync` and `Housekeeping` have accounts. The promised bound for short batches does not hold |
| R-02 | Order within one app is kept; no app waits forever | `sub:frt-store+frt-sim` | Met | — | crates/frt-store/src/writer.rs:57: one queue in order for each source. A waiting app gets its turn once the others have used as much time. Only a `Preview` can wait for ever, and turns.rs says so |

## 4. Canonical findings

### F-001 · Medium · Hostile apps can hide long batches behind short ones, so their waits add up

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-store+frt-sim` / R-01
- **Location:** `crates/frt-store/src/turns.rs:106`

**Issue.** `expected` loses one part in 32 with each turn of the app, no matter how short the turn is. An app can make the store forget its long batch with cheap ones.
1. Several apps send about 170 batches each that take 1 ms, for example statements that find nothing. The default limit of 50 per second allows this in less than 4 s. `expected` falls from 500 ms to a few ms.
2. In the meantime `now` moves on, and `wait` lifts all accounts to it. So the long batches from before no longer count.
3. Then all of them send a batch of 0.5 s at the same moment. Each of them now looks cheaper than a harmless app with batches of 12 ms, so all of them come first.
4. They start again with step 1.

I replayed the rule with numbers, outside of the repository. With two hostile apps, the harmless one waits for 0.9 s every 4.4 s. With three it waits for 1.4 s every 4.9 s, and with six for 2.9 s every 6.4 s. The commit message, the results and the spec say that only the first batches of hostile apps can add up.

**Evidence.** `end` at turns.rs:102-108 lets `expected` fade per turn → `next` at 84-88 compares `used + expected` → `wait` at 73-76 lifts `used` to `now`. Claims: specs/frt_store.md:190, plans/store_s1_results.md:440. The tests `short_batches_wait_only_for_the_running_one` (turns.rs:165) and `several_hostile_apps_do_not_add_up` only use apps whose batches are always long.

**Fix.** Let `expected` fade with the time that has passed or with the time that the app has used, and not with the number of turns. An alternative is a shorter `batch_time` for an app that exceeds its expected time while others wait. Correct the spec.

**Test.** In `play`, use three apps that alternate between 170 turns of 1 ms and one of 500 ms, all in step. The modest app must not wait much longer than 0.5 s after the first round.

**At HEAD.** Still present (crates/frt-store/src/turns.rs:106, the file is unchanged; the claim is at specs/frt_store.md:266).

**Checked.** The orchestrator replayed the rule of `turns.rs` with fixed times. With two, three and six hostile apps, an app that writes 12 ms every 100 ms waits for 1.0, 1.5 and 3.0 s, again in every round. If the hostile apps always send long batches, it waits for at most 0.5 s, as the commit promises.

### F-002 · Medium · One slow write makes a harmless app wait again and again

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-store+frt-sim` / R-01
- **Location:** `crates/frt-store/src/turns.rs:107`

**Issue.** One long turn sets `expected` to up to 0.5 s. After that it fades only by one part in 32 per own turn, and never with time. Until then the app must wait at each write until every other busy app has used about that much more time. When it does not wait, `now` moves on, and the time that the others have used in between no longer helps it.
1. A harmless app writes 3 ms every 100 ms. Three other apps send harmless batches of 20 ms all the time.
2. The disk stalls during one write of the first app, so the store expects 0.5 s from it.
3. In my replay of the rule, its next write waits for 2.8 s. The ones after it wait for 1.4, 1.3, 1.3 and 1.3 s. In total, 58 writes wait for longer than 150 ms. With only one other app the waits are 0.9 s and then about 0.45 s.

With turns by number, as before this commit, each wait would be at most about 60 ms. A large import has the same effect, and it also slows down the first edits on the next day if others write then. The results say that a slow batch makes an app wait only once, for 1.5 s with three others.

**Evidence.** writer.rs:139 `end` → turns.rs:103-107 sets `expected` → 84-88 chooses by `used + expected` → 75 and 93 lift the account to `now` while the app is idle. Claim: plans/store_s1_results.md:442. The test `a_slow_disk_costs_no_more_than_the_longest_turn` (turns.rs:178) does not use others with short batches.

**Fix.** Let `expected` fade with time as well. Also limit how long a source can be passed over, for example to one turn of each other source. This should be solved together with F-001, because a faster fading alone would make F-001 easier.

**Test.** In `play`, use three others with 20 ms and one slow turn of the modest app. All waits after the next one must stay below a fixed bound.

**At HEAD.** Still present (crates/frt-store/src/turns.rs:107, the file is unchanged).

**Checked.** The orchestrator replayed this too. If the app pauses for about 100 ms after each write, the numbers of the issue come out exactly. If it writes at fixed times instead, the first wait is the same (2.9 s), but the next ones are shorter (0.5 s and less), and 10 writes wait for longer than 150 ms.

### F-003 · Low · The measurement of unknown hostile apps uses known ones

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-store+frt-sim` / R-01
- **Location:** `crates/frt-sim/examples/store_times.rs:1045`

**Issue.** The column "Longest in the first 3 s" should show hostile apps that the store does not know yet. But each round uses the same store and the same app numbers again. In the rounds with two and three hostile apps, only one of them is new. So the reported 1.01 s for three apps is too good. Three unknown apps can add up to about 1.5 s, as before the commit.

**Evidence.** store_times.rs:1038 runs the rounds in one store → 1045 `AppId(10 + no)` → 1048 `open_app` for an existing app. Nothing removes its account, and only turns of 0.5 s came before. Table: plans/store_s1_results.md:437-438.

**Fix.** Use a new store or new app numbers for each round, and repeat the measurement.

**Test.** None, it is a program for measuring. The unit test for F-001 can also check the first round with unknown apps.

**At HEAD.** Still present (crates/frt-sim/examples/store_times.rs:1198).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (Hostile apps can hide long batches behind short ones, so their waits add up); F-002 (One slow write makes a harmless app wait again and again)
- `dom:testing`: F-003 (The measurement of unknown hostile apps uses known ones)

## 6. High-leverage tests to add

- A property test for `Turns`: random sources that come and go with short and long turns. The longest wait of a modest app and the difference in used time must stay bounded.
- One `Sync` turn of 0.5 s followed by many short ones, while several apps write. Check how long the changes from other devices wait.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

For F-001 and F-002, the rule of `turns.rs` was copied into a small simulation with fixed times and run with several patterns. Everything else rests on reading.

**Not verified:**

- The waiting times in F-001 and F-002 come from a replay of the rule with fixed durations, and not from the real store.
- I did not repeat the measurements in the results.
