# Audit of `d4d8bae` · sim: announce the last changes before a hostile run is checked

Commit of 2027-01-01, range `d4d8bae^..d4d8bae`. Line numbers refer to this commit unless noted. HEAD is `d2643df`.

## 1. Executive summary and verdict

**Pass**

The hostile run now lets time pass before it looks at the stores, as it did before the check at the end. So a store that has just written something is no longer taken for a failure. What is checked stays the same.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:sim` | `crates/frt-sim/src/net_hostile.rs` (5) | R-01, R-02 |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The result no longer depends on whether an announcement still waits | `sub:sim` | Met | — | `crates/frt-sim/src/net_hostile.rs:942-946`: 120 simulated seconds and one tick for each store, as at line 959 |
| R-02 | The check is not weaker than before | `sub:sim` | Met | — | the conditions after it are unchanged. A store that stops or loses something is still found |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

None beyond those that are there.

## 7. Validation results and unverified areas

This commit was audited directly by the orchestrator, because it is small. The `net-hostile` run passes with the code of HEAD, in a copy outside of the repository. The failure that the commit describes depends on the seed, and I did not see it.

**Not verified:**

- Nothing else.
