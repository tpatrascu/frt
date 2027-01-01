# Audit of `d9d91c8` · reviews: audits of 12 commits, from a44bfbd to ab2a780

Commit of 2027-01-01, range `d9d91c8^..d9d91c8`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 4 Low

The commit adds the audit reports of 12 commits and changes nothing else. An independent reviewer tried to refute their 18 findings. All 18 are confirmed, with their locations and severities, and no other serious mistake turned up. But some statements around them are wrong or go too far: the cause of a failing test (F-001), how much is lost after an error (F-002), a number (F-003) and a correction that does not do what it says (F-004).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | One cause is given for three kinds of failures | `reviews/ab2a780/AUDIT_REPORT.md:126` |
| F-002 | Low | Two findings about the watcher of the network go too far | `reviews/ab2a780/AUDIT_REPORT.md:79` |
| F-003 | Low | Eight locations lead nowhere, not seven | `reviews/a44bfbd/AUDIT_REPORT.md:34` |
| F-004 | Low | A proposed correction does not do what the report says | `reviews/c25910c/AUDIT_REPORT.md:55` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:reviews` | `12 files reviews/<commit>/AUDIT_REPORT.md` (994) | R-01, R-02, R-03, R-04, R-05 |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Every commit up to `ab2a780` has a report | `sub:reviews` | Met | — | 197 commits, none without a report |
| R-02 | 4 pass and 8 pass with conditions, with 3 Medium and 15 Low findings | `sub:reviews` | Met | — | counted in the files |
| R-03 | Locations and slice maps are right | `sub:reviews` | Met | — | all files exist in the audited commits, and the line counts are those of `git show --numstat` |
| R-04 | What the reports say is right | `sub:reviews` | Partial | F-001, F-002, F-003, F-004 | all 18 findings confirmed in the code |
| R-05 | The numbers agree with the logs of the runs | `sub:reviews` | Met | — | numbers of tests, random runs, planted mistakes and repeated runs compared |

## 4. Canonical findings

### F-001 · Low · One cause is given for three kinds of failures

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:reviews` / R-04
- **Location:** `reviews/ab2a780/AUDIT_REPORT.md:126`

**Issue.** The report says that the endless `read_sync` is the cause why `a_service_that_was_taken_over_cannot_start_stores_all_the_time` fails. The 13 failures at `ab2a780` are of three kinds: 8 times "no answer within 5s", 2 times "timed out", and 3 times a wrong number of starts (6, 6 and 2, where 3 to 5 are allowed). A broker that is busy reading explains the first ten. It does not obviously explain why a store starts more often than it may.
The report also does not say that its result contradicts F-010 of `5f38a7e`, which says that the attacker in this test does not show the problem.

**Evidence.** Output of the 14 runs. crates/frt-broker/tests/sync.rs:748 checks the number of starts, and :225 is where the answer is missing.

**Fix.** List the three kinds, give the cause only for the first two, and call the third one not explained.

**Test.** Run the test 20 times without optimization after `read_sync` has a limit. If the wrong number of starts remains, it has another cause.

**At HEAD.** Still present at `fcb0fe6`.

### F-002 · Low · Two findings about the watcher of the network go too far

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:reviews` / R-04
- **Location:** `reviews/ab2a780/AUDIT_REPORT.md:79`

**Issue.** F-003 of this report says that after an error, changes of the network are never noticed again until the service starts again. But the announcer looks at the networks with each announcement anyway, and the node looks again after each sleep. What is really lost is that connections end at once.
F-002 says that only `tests/net/node.sh` runs the watcher. `tests/net/announce.sh` does too, in its case `moved`. That script was not run for the audit, although the commit changes mainly `announce.rs`, and the list of things that were not verified does not say so.

**Evidence.** crates/frt-net/src/announce.rs:503-508 at ab2a780: `look` runs without `changes`. crates/frt-net/src/node.rs:937 `look_often` in `on_slept`. tests/net/announce.sh:76.

**Fix.** Limit F-003 to ending connections at once, name both scripts in F-002, and add `announce.sh` to what was not verified.

**Test.** Run `tests/net/announce.sh` for `ab2a780`.

**At HEAD.** Still present at `fcb0fe6`.

### F-003 · Low · Eight locations lead nowhere, not seven

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:reviews` / R-04
- **Location:** `reviews/a44bfbd/AUDIT_REPORT.md:34`

**Issue.** One is missing: line 62 of the report of `a152c14` names `plans/sync_y3_results.md:453`, a file that was only added later, without saying so. So there are eight locations in seven reports.

**Evidence.** `git show a152c14:plans/sync_y3_results.md` does not exist. The script of the audit had listed it, but it was overlooked.

**Fix.** Correct the number at :9, :13, :29 and :34, and add a row to the table.

**Test.** The check of locations that this report proposes.

**At HEAD.** Still present at `fcb0fe6`.

### F-004 · Low · A proposed correction does not do what the report says

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:reviews` / R-04
- **Location:** `reviews/c25910c/AUDIT_REPORT.md:55`

**Issue.** F-001 of this report proposes to take the time again after a copy was written, and adds that this also keeps the waiting devices from looking gone. The opposite is true: they count as gone if they have not asked for 30 s, so a later time makes them look gone sooner.
A condition is missing too. Two devices can only take the copy from each other if it has more than one part, so more than 1 MiB. With a single part, a device has everything after the first answer.

**Evidence.** crates/frt-store/src/copies.rs:215 at c25910c: `now_ms.saturating_sub(next.asked_ms) < GONE_MS`. crates/frt-sync/src/message.rs:48 `MAX_PART_BYTES`. crates/frt-store/src/outside.rs:861-870: a complete copy is moved in at once.

**Fix.** Delete the sentence and add the condition. Whoever corrects the code should not count the time in which the host itself was writing for devices that wait.

**Test.** Two devices join while writing takes 61 s, once with a copy of one part and once with several.

**At HEAD.** Still present at `fcb0fe6`.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:reviews`: F-001 (One cause is given for three kinds of failures); F-002 (Two findings about the watcher of the network go too far); F-003 (Eight locations lead nowhere, not seven); F-004 (A proposed correction does not do what the report says)

## 6. High-leverage tests to add

A script that checks each location of a report in the audited commit, before reports are committed.

## 7. Validation results and unverified areas

The orchestrator wrote these 12 reports. So an independent reviewer (effort xhigh) checked each of the 18 findings in the audited commit and compared the numbers with the logs of the runs. The orchestrator then checked the four findings above in the code.

**Not verified:**

- The nine code commits were not audited completely a second time.
- These reproductions have no log: F-002 of `12063b3`, F-001 of `ab2a780` with a limit of 20,480 bytes, and F-004 of `c25910c`.
