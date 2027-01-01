# Audit of `a199640` · sync y3: note a known gap in the greeting at its place in the code

Commit of 2026-12-31, range `a199640^..a199640`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The commit only adds a comment and a line in the known issues. Both describe the gap correctly: a store that ends before it hears of a new connection is not in `unheard`, so nobody greets for it.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-net` | `crates/frt-net/src/links.rs` (7) | R-01, R-02 |
| `sub:docs` (low risk) | `plans/known_issues.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The comment agrees with the code | `sub:frt-net` | Met | — | crates/frt-net/src/links.rs, `speak_for` and `tell_stores` |
| R-02 | The known issues name the gap and why it was left | `sub:frt-net` | Met | — | plans/known_issues.md |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Two stores that both end between the start of a connection and its message to them. Afterwards, both sides must learn what the other one has.

## 7. Validation results and unverified areas

This commit was audited by the orchestrator alone: the complete diff of the code, and the code that calls it or that it calls. Nothing was built or tested.

**Not verified:** nothing further.
