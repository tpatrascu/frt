# Audit of `d9603ef` · plans/broker_b2_plan.md

Commit of 2026-12-26, range `d9603ef^..d9603ef`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 2 Low

The plan for B2 describes installing, changing and removing apps, also after a crash. It did not say what happens if an old offer is accepted late (F-001), and a slow app could cost all others their database (F-002). Both are corrected. The plan also contradicted the rule about compatibility from the same commit (F-004).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Accepting an old offer is not checked again | `plans/broker_b2_plan.md:263` |
| F-002 | Medium | Slow revocation ends the database for all apps | `plans/broker_b2_plan.md:266` |
| F-003 | Low | AppCloses grant ends while another process still runs | `plans/broker_b2_plan.md:211` |
| F-004 | Low | Plan keeps a compatibility version that AGENTS.md forbids | `plans/broker_b2_plan.md:249` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `AGENTS.md` (4)<br>`plans/broker_b2_plan.md` (352) | R-01, R-02, R-03, R-04 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Packages and rights only change as the user accepted | `sub:docs` | Partial | F-001 | plans/broker_b2_plan.md:263 |
| R-02 | Revoking leaves nothing open and does not harm others | `sub:docs` | Partial | F-002, F-003 | plans/broker_b2_plan.md:266, plans/broker_b2_plan.md:211 |
| R-03 | The plan follows the policy added in the same commit | `sub:docs` | Broken | F-004 | AGENTS.md:3, plans/broker_b2_plan.md:249 |
| R-04 | The state survives a crash at any point | `sub:docs` | Met | — | plans/broker_b2_plan.md:205 to plans/broker_b2_plan.md:207 |

## 4. Canonical findings

### F-001 · Medium · Accepting an old offer is not checked again

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-01
- **Location:** `plans/broker_b2_plan.md:263`

**Issue.** Version, needs and rights are checked when the offer is made. `accept` does not say what happens if the state has changed since. Offer v2, offer v3, accept v3, accept v2: the app goes back to v2, or gets choices computed from a right that has been revoked.

**Evidence.** `offer` plans/broker_b2_plan.md:262 (checks) → `accept` plans/broker_b2_plan.md:263 (no check of the generation)

**Fix.** Remember the state generation in the offer and compare it in `accept`.

**Test.** The sequence above; the last call must fail.

**At HEAD.** Fixed since 9549a7e ("stale offer" in crates/frt-broker/src/install.rs)

### F-002 · Medium · Slow revocation ends the database for all apps

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `architecture` / `sub:docs` / R-02
- **Location:** `plans/broker_b2_plan.md:266`

**Issue.** If the store does not confirm a removal within 5 s, the broker stops it. The plan admits that three slow queries can exceed this, and leaves stores on demand to B3. So one hostile app with queued slow queries takes the database from every app until the broker restarts. The risk table does not say so.

**Evidence.** plans/broker_b2_plan.md:266 (stop after 5 s) → plans/broker_b2_plan.md:347 (3 queries of 2 s exceed it) → plans/broker_b2_plan.md:31 (restart only in B3)

**Fix.** Start the store again after stopping it, or name the consequence.

**Test.** Revoke an app with four slow queries; a second app can still query afterwards.

**At HEAD.** Fixed by B3 (plans/broker_b3_results.md:81, "Phase C starts it again")

### F-003 · Low · AppCloses grant ends while another process still runs

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:docs` / R-02
- **Location:** `plans/broker_b2_plan.md:211`

**Issue.** The grant ends when "the holder's broker channel closes", but an app can have several processes, for example one per pane. Closing one takes the access from the others.

**Evidence.** plans/broker_b2_plan.md:211 → plans/broker_b2_plan.md:267

**Fix.** End it with the last process of the app.

**Test.** Two processes, close one, the other can still query.

**At HEAD.** Fixed (plans/broker_b3_results.md, phase A)

### F-004 · Low · Plan keeps a compatibility version that AGENTS.md forbids

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-03
- **Location:** `plans/broker_b2_plan.md:249`

**Issue.** The same commit says that everything stays V1 without backwards compatibility, but the plan demands `Broker @2`, `@since 2` and compatibility with B1. It was built that way and had to be removed later.

**Evidence.** AGENTS.md:3 → plans/broker_b2_plan.md:78 → plans/broker_b2_plan.md:249

All places: plans/broker_b2_plan.md:249 (also plans/broker_b2_plan.md:78)

**Fix.** Change `Broker @1` in place.

**Test.** None needed.

**At HEAD.** Fixed in code (crates/frt-broker/interfaces/broker.frt:175); the plan text is unchanged (plans/broker_b2_plan.md:251)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:docs`: F-001 (Accepting an old offer is not checked again); F-003 (AppCloses grant ends while another process still runs); F-004 (Plan keeps a compatibility version that AGENTS.md forbids)
- `dom:architecture`: F-002 (Slow revocation ends the database for all apps)

## 6. High-leverage tests to add

accept two offers in the wrong order; revoke with slow queries of the same app queued.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** nothing further.
