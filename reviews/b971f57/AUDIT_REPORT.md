# Audit of `b971f57` · add specs/improvements_for_fdb1.md

Commit of 2026-12-26, range `b971f57^..b971f57`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High

The document lists what the store must change for the improvements of fdb. One piece of advice was dangerous: after an `Io` error, the store may go on. If a sync fails, that loses changes that were already confirmed (F-001). The next commit names the problem, and it is corrected today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Advice to treat Io as harmless loses acknowledged commits | `specs/improvements_for_fdb1.md:55` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `specs/improvements_for_fdb1.md` (89) | R-01 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | After a failed write the store never loses acknowledged commits | `sub:docs` | Broken | F-001 | specs/improvements_for_fdb1.md:55 |

## 4. Canonical findings

### F-001 · High · Advice to treat Io as harmless loses acknowledged commits

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:docs` / R-01
- **Location:** `specs/improvements_for_fdb1.md:55`

**Issue.** The text says an `Io` alone no longer requires opening again. If `fdatasync` fails, Linux reports it only once; the next sync succeeds although the data never reached the disk. The store goes on, acknowledges further commits, and a power failure removes them without an error. fdb's own report shows 3 of 11 saved rows left.

**Evidence.** specs/improvements_for_fdb1.md:55 (`Io` becomes `Device`) → specs/improvements_for_fdb1.md:65 (the store goes on after `Device`) → reproduced in the fdb repository, review/66196af/BUG_REPORT.md, `log_many_pages`

All places: specs/improvements_for_fdb1.md:55 (also specs/improvements_for_fdb1.md:65)

**Fix.** A failed sync must be an error of its own that stops writing until the database is opened again.

**Test.** Fail one sync, commit 8 more, simulate a power failure; every acknowledged batch must be there.

**At HEAD.** Fixed (fdb 51f530f; specs/improvements_for_fdb1.md section 5; crates/frt-store/tests/failed_sync.rs). The next commit, d2ed7dc, already documents the problem.

**Checked.** The text says "`Io` can go back to `Device`" (line 55) and that the store goes on after `Device` (line 65).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:docs`: F-001 (Advice to treat Io as harmless loses acknowledged commits)

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** nothing further.
