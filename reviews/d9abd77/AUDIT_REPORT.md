# Audit of `d9abd77` · sync: answers from the log have a limit for each device

Commit of 2027-01-01, range `d9abd77^..d9abd77`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium · 1 Low

The commit limits how many bytes of the log each device gets as answers, with 128 MB at once and then 32 MB/s. It also removes the limit for bytes in flight and the fair queue, which nobody called. The limit works for every answer that is sent. But it does not count a question whose answer is read and then not sent, so a hostile member can still keep the home busy (F-001). The documents still describe the removed parts (F-002). Both are still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A question whose answer is not sent still makes the home read 8 MB for free | `crates/frt-sync/src/exchange.rs:953` |
| F-002 | Low | The results still list the limit for bytes in flight and the fair queue | `plans/sync_y2_results.md:56` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim` | `crates/frt-sim/examples/times.rs` (3), `crates/frt-sim/src/hostile.rs` (2) | R-01 to R-03 |
| `sub:frt-sync` | `crates/frt-sync/src/exchange.rs` (6), `crates/frt-sync/src/exchange_tests.rs` (52), `crates/frt-sync/src/limits.rs` (206) | R-01 to R-03 |
| `sub:docs` | `specs/frt_sync.md` (2) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-007 of `9f6b7db` (High) is corrected completely, for every way that the finding names: The limit for bytes in flight and the fair queue have no caller | Partial | F-001 | The unused helpers are gone, and answers have a limit (crates/frt-sync/src/exchange.rs:938, :956). The expensive part, which is the reading, is free in one case |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Partial | F-001 | "Nothing counted that" is now solved only for answers that are really sent. An honest device that was ignored hears a second later what the other one has |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Partial | F-002 | crates/frt-sync/src/limits.rs:377 tests the limit. The plan and the results still name the removed parts |

## 4. Canonical findings

### F-001 · Medium · A question whose answer is not sent still makes the home read 8 MB for free

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-sync` / R-01, R-02
- **Location:** `crates/frt-sync/src/exchange.rs:953`

**Issue.** A hostile member sends a `Have` with an old epoch and the number of the last entry of this epoch. The home reads up to 8 MB of its log, decodes the first proof, sees that it belongs to a newer epoch, and sends nothing of it. The member gets only the next key. This costs nothing of the limit, so the member can repeat it 64 times per second. All of this happens on the thread that writes, so every app and every other device has to wait. It needs one removal in the log and long entries after it.

**Evidence.** `can_answer` only asks whether anything is left (exchange.rs:938). `entries` reads before it looks at the epoch (:1690-1696, :1741), and then returns `None`. Only the branch with an answer calls `answered` (:956). The other branch sends the key and counts nothing.

**Fix.** Let `entries` say how many bytes it has read, and count them in both branches. Or look at the epoch of the first entry before the rest is read.

**Test.** A log with a removal and then 8 MB of entries. Send the same old `Have` 1,000 times, and require that the home stops reading once the limit is used up.

**At HEAD.** Still present (crates/frt-sync/src/exchange.rs:941, :959, :1746).

### F-002 · Low · The results still list the limit for bytes in flight and the fair queue

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-03
- **Location:** `plans/sync_y2_results.md:56`

**Issue.** The results of Y2 name both parts as built, and the plan requires them. The finding asks to mark the requirement as open if the parts are removed. Nothing says that they are gone or why they are not needed.

**Evidence.** plans/sync_y2_results.md:56 and plans/sync_y2_plan.md:187.

**Fix.** Correct the line in the results, and write next to the requirement why no queue is needed.

**Test.** None.

**At HEAD.** Still present (plans/sync_y2_results.md:56).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (A question whose answer is not sent still makes the home read 8 MB for free)
- `sub:docs`: F-002 (The results still list the limit for bytes in flight and the fair queue)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. The orchestrator compared every finding above Low with the code again. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- Nothing further.
