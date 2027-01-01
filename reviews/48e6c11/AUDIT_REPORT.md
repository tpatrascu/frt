# Audit of `48e6c11` · update sync stores plan

Commit of 2026-12-23, range `48e6c11^..48e6c11`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium

The plan and the specifications match the new version of fdb. Two limits were missing: a derived database whose rights were taken away stays readable until the next event (F-001, still open, not built), and all apps shared one memory for views (F-002, corrected).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Revoking has no effect on a quiet source | `specs/frt_store.md:327` |
| F-002 | Medium | One app can use up the memory for views | `specs/frt_store.md:44` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/sync_two_stores_plan.md` (27)<br>`specs/frt_design_v1.md` (49)<br>`specs/frt_ipc.md` (1)<br>`specs/frt_server.md` (2)<br>`specs/frt_store.md` (66)<br>`specs/frt_sync.md` (4)<br>`specs/frt_ui.md` (4) | R-01, R-02, R-03 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | claims about fdb hold | `sub:docs` | Met | — | rights costs, million-statement comparison, `check_zset` and ten commits match fdb |
| R-02 | revoking takes effect at once | `sub:docs` | Partial | F-001 | specs/frt_store.md:327 |
| R-03 | live views bounded per app | `sub:docs` | Partial | F-002 | specs/frt_store.md:265 |

## 4. Canonical findings

### F-001 · Medium · Revoking has no effect on a quiet source

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:docs` / R-02
- **Location:** `specs/frt_store.md:327`

**Issue.** FRT's own source calls `SlotRights::check` "for every event". On a quiet table no event comes, so a revoked derived database stays readable indefinitely. fdb's own source also checks when a wait ends without an event (src/ingest/source.rs, `next`); the spec drops that.

**Evidence.** All places: specs/frt_store.md:327; specs/frt_design_v1.md:343

**Fix.** Check after every wait, and on every change of rights.

**Test.** Revoke with an idle source.

**At HEAD.** Still present (specs/frt_store.md:461), not built.

### F-002 · Medium · One app can use up the memory for views

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-03
- **Location:** `specs/frt_store.md:44`

**Issue.** All apps share one view budget that "fdb does not divide", with room for four default views, while each app may have 100 live queries. No share per app is defined, only "open", so one app can make the others' live queries fail.

**Evidence.** All places: specs/frt_store.md:44,264-265

**Fix.** Budget per app.

**Test.** One app fills the budget, another opens a query.

**At HEAD.** Fixed (64 MiB pool per app).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (Revoking has no effect on a quiet source); F-002 (One app can use up the memory for views)

## 6. High-leverage tests to add

1. Take away the rights while a source is idle. The receiver must be told within a second.
2. One app fills the memory for views. The live query of another one must still open.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** specs/frt_store.md:69 ends an app's live queries before changing its rights, but does not say new ones are refused in between. At HEAD this no longer applies, because views are not shared.
