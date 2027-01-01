# Audit of `a9aac48` · store add plan for step S1

Commit of 2026-12-25, range `a9aac48^..a9aac48`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 2 Low

The plan for S1 is complete and can be carried out. It did not limit the number of sessions of an app (F-001, corrected). The used bytes of an app include its changes and are never given back, so an app that only updates rows is full at some time (F-002, still open).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Nothing limits the number of sessions | `plans/store_s1_plan.md:122` |
| F-002 | Medium | Used bytes only grow when rows are updated | `plans/store_s1_plan.md:175` |
| F-003 | Low | An exit check contradicts the limit for repeats | `plans/store_s1_plan.md:135` |
| F-004 | Low | A preview can wait for ever | `plans/store_s1_plan.md:205` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/store_s1_plan.md` (279)<br>`specs/frt_store.md` (9) | R-01, R-02, R-03, R-04 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | an app cannot exceed a limit | `sub:docs` | Partial | F-001, F-002 | plans/store_s1_plan.md:174-175 |
| R-02 | repeating is safe | `sub:docs` | Met | — | plans/store_s1_plan.md:174 |
| R-03 | exit checks can be met | `sub:docs` | Partial | F-003 | plans/store_s1_plan.md:135,138 |
| R-04 | fair writer | `sub:docs` | Partial | F-004 | plans/store_s1_plan.md:205 |

## 4. Canonical findings

### F-001 · Medium · Nothing limits the number of sessions

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-01
- **Location:** `plans/store_s1_plan.md:122`

**Issue.** `frt_answers` keeps 32 rows per session, but the app chooses session numbers and nothing limits sessions. A new session per batch grows the table without end, outside the used bytes (plans/store_s1_plan.md:175).

**Evidence.** All places: plans/store_s1_plan.md:122,174

**Fix.** Limit sessions per app.

**Test.** 10,000 sessions with one batch each.

**At HEAD.** Fixed (32 sessions).

### F-002 · Medium · Used bytes only grow when rows are updated

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-01
- **Location:** `plans/store_s1_plan.md:175`

**Issue.** Used bytes include each encoded change and are never credited when the log is shortened. An app that only updates rows eventually gets `Full`: at 50 changes/s of about 100 bytes, 1 GiB is gone in about 2.5 days.

**Fix.** Credit shortened entries.

**Test.** Endless updates of one row.

**At HEAD.** Still present (plans/store_s1_plan.md:198; crates/frt-store/src/writer.rs:568-576).

**Checked.** Today the store adds what was written and subtracts only what was removed (writer.rs:573). I did not check whether something corrects the number elsewhere.

### F-003 · Low · An exit check contradicts the limit for repeats

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:docs` / R-03
- **Location:** `plans/store_s1_plan.md:135`

**Issue.** Calls repeat "at most three times", but 1,000 changes of rights must "never" cause an error. Each change invalidates all apps' statements, so four during one call fail it.

**Evidence.** All places: plans/store_s1_plan.md:135 against plans/store_s1_plan.md:138

**At HEAD.** Fixed; after three, the next change waits.

### F-004 · Low · A preview can wait for ever

- **Severity / Confidence / Category / Slice / Req:** Low / high / `concurrency` / `sub:docs` / R-04
- **Location:** `plans/store_s1_plan.md:205`

**Issue.** `Preview` runs only after all waiting changes. An app that keeps one batch queued starves the previews of others.

**Fix.** Let previews age.

**Test.** Preview during a steady stream of batches.

**At HEAD.** Still present (crates/frt-store/src/turns.rs:84-90, whose comment says it "can wait for ever").

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (Nothing limits the number of sessions)
- `sub:docs`: F-002 (Used bytes only grow when rows are updated)
- `dom:testing`: F-003 (An exit check contradicts the limit for repeats)
- `dom:concurrency-perf`: F-004 (A preview can wait for ever)

## 6. High-leverage tests to add

1. Update one row without end, with a limit of a few megabytes. The app must not become `Full`.
2. Ask for a preview while another app always has a batch waiting.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** nothing further.
