# Audit of `69d719b` · plans/broker_b3_plan.md

Commit of 2026-12-27, range `69d719b^..69d719b`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 1 Low

The rules for starting, freezing and ending processes are complete. The plan gives two different times for waiting for a store (F-001), and an offer could not be stopped as described (F-002, corrected).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Waiting time for an opening store is contradictory | `plans/broker_b3_plan.md:201` |
| F-002 | Low | Dropping the broker cannot stop a running offer | `plans/broker_b3_plan.md:192` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/broker_b3_plan.md` (351) | R-01, R-02, R-03 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Rules for starting, freezing and ending are complete | `sub:docs` | Met | — | plans/broker_b3_plan.md sections 4 and 5 |
| R-02 | Revoking works in every state within its limit | `sub:docs` | Partial | F-001 | plans/broker_b3_plan.md:165, plans/broker_b3_plan.md:201 |
| R-03 | Steps and time limits can be built as written | `sub:docs` | Partial | F-001, F-002 | plans/broker_b3_plan.md:192 |

## 4. Canonical findings

### F-001 · Medium · Waiting time for an opening store is contradictory

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `concurrency` / `sub:docs` / R-02
- **Location:** `plans/broker_b3_plan.md:201`

**Issue.** D4 gives an opening store 60 s, but the worker that needs it for `accept` "waits at most 5 s". With 5 s, accepting fails on a slow disk; with 60 s, a revocation behind it on the same worker waits up to a minute. The plan does not say which one holds.

**Evidence.** plans/broker_b3_plan.md:165 → plans/broker_b3_plan.md:201 → consequence recorded in plans/broker_b3_results.md:80

**Fix.** Open stores on a thread of their own, so that the worker never waits for it.

**Test.** Revoke while a new database takes 30 s to open; it finishes within 5 s.

**At HEAD.** plans/broker_b3_results.md:80 assigns the solution to phase C; code not checked

### F-002 · Low · Dropping the broker cannot stop a running offer

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:docs` / R-03
- **Location:** `plans/broker_b3_plan.md:192`

**Issue.** A running offer borrows the broker, so Rust does not allow dropping it meanwhile, and the stop signal in `drop` is never reached. Asking only "between two files" also waits for a whole large file.

**Evidence.** plans/broker_b3_plan.md:192 → plans/broker_b3_results.md:67

**Fix.** A separate function that stops offers, checked at each read.

**Test.** Stop an offer in the middle of a large file.

**At HEAD.** Fixed with `Broker::stop_offers` (plans/broker_b3_results.md:67)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (Waiting time for an opening store is contradictory)
- `dom:architecture`: F-002 (Dropping the broker cannot stop a running offer)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** the measured facts about cgroups and pidfds.
