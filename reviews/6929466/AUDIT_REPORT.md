# Audit of `6929466` · update fdb

Commit of 2026-12-27, range `6929466^..6929466`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The commit moves both fdb crates from `1b7c30a` to `cb8b1af`. The pin is valid and the same for both. This revision changes the format of `data.pax` and refuses every database of an older build. FRT says this nowhere (F-001), and this is still open today. The project policy allows such a change, so only the missing note is a defect.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The new fdb refuses all older databases, and no document says so | `Cargo.lock:582` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:deps` | `Cargo.lock` (4) | R-01, R-02 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Pin is valid and equal for both crates | `sub:deps` | Met | — | Cargo.lock:582 and 597 name the same commit. It is an ancestor of fdb `main`, and no `Cargo.toml` of fdb changed in between, so the locked dependencies still fit |
| R-02 | Consequences for existing databases are documented | `sub:deps` | Missing | F-001 | specs/improvements_for_fdb1.md:6-8 stops at `1b7c30a` |

## 4. Canonical findings

### F-001 · Low · The new fdb refuses all older databases, and no document says so

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:deps` / R-02
- **Location:** `Cargo.lock:582`

**Issue.** fdb `cb8b1af` changes the mark at the start of `data.pax` from `PAXDB002` to `PAXDB003`. It refuses older files with `UnsupportedFileFormat`, and there is no migration. The FRT document describes how to update to `1b7c30a`: run `CHECKPOINT`, close and update. Whoever follows this now gets a store that no longer starts. The files stay untouched, but only the old version can read or export them. The same document also still calls a damaged page with only new hints an open case, although this revision fixes it.

**Evidence.** fdb `cb8b1af`, src/page/meta.rs:18-22 and src/wal/recovery.rs, `recover`, which checks the mark before it touches the log. In FRT, specs/improvements_for_fdb1.md:6-8 has the steps and warnings, and line 164 has the case that is solved now.

**Fix.** Add one sentence on the new format, with the advice to export with the old version or to start with a fresh database. Remove the solved case from line 164.

**Test.** None needed.

**At HEAD.** Still present (specs/improvements_for_fdb1.md:6-8, 164).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:docs`: F-001 (The new fdb refuses all older databases, and no document says so)

## 6. High-leverage tests to add

- None.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- I did not build FRT with this pin.
