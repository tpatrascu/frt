# Audit of `6929466` · update fdb

Commit of 2026-12-27, range `6929466^..6929466`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The commit takes over a newer version of fdb. That one has a new format of its file and refuses older databases, which neither the message nor a document says (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | New database file format is not mentioned anywhere | `Cargo.lock:582` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:deps` | `Cargo.lock` (4) | R-01, R-02 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Pin is valid and equal for both crates | `sub:deps` | Met | — | Cargo.lock |
| R-02 | Consequences for existing databases are documented | `sub:deps` | Missing | F-001 | specs/improvements_for_fdb1.md:6, specs/improvements_for_fdb1.md:164 |

## 4. Canonical findings

### F-001 · Low · New database file format is not mentioned anywhere

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:deps` / R-02
- **Location:** `Cargo.lock:582`

**Issue.** Fdb cb8b1af changes the format of `data.pax` (PAXDB002 → PAXDB003) and refuses older databases with `UnsupportedFileFormat`. Whoever follows the documented steps (checkpoint, close, update) still gets a refused database. The files stay untouched, and the policy allows the change, but neither message nor document says it. The document also still lists the page with only new hints as open, which this revision fixes.

**Evidence.** Cargo.lock:582 → specs/improvements_for_fdb1.md:8 (steps only for 1b7c30a) → specs/improvements_for_fdb1.md:164 (case listed as open)

**Fix.** Add one line about the new format and remove the solved case.

**Test.** None needed.

**At HEAD.** Still present (specs/improvements_for_fdb1.md:164)

**Checked.** `PAXDB003` occurs in fdb `cb8b1af` and not in `1b7c30a`.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:deps`: F-001 (New database file format is not mentioned anywhere)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** nothing further.
