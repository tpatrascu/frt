# Audit of `dc8d3c6` · deps: update fdb to 9d1cf28

Commit of 2027-01-01, range `dc8d3c6^..dc8d3c6`. Line numbers refer to this commit unless noted. HEAD is `d2643df`.

## 1. Executive summary and verdict

**Pass**

Only `Cargo.lock` changes: four packages of `fdb` move from `6b7bcbc` to `9d1cf28`, and five packages use another version of `windows-sys`, which is never built on Linux. Both revisions are on `main` of `fdb`, and the new one follows the old one.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:deps` | `Cargo.lock` (+9 −9) | R-01, R-02 |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | All packages of `fdb` are at `9d1cf28` | `sub:deps` | Met | — | `Cargo.lock`: four entries with the same revision |
| R-02 | Nothing that is built on Linux changes besides `fdb` | `sub:deps` | Met | — | the other five lines are about `windows-sys` |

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

This commit was audited directly by the orchestrator, because it is small. All 179 tests of `frt-sync` at `0322483`, which uses exactly this revision of `fdb`, pass in a copy outside of the repository. The other crates were only tested with the later revision of `8e9a311`.

**Not verified:**

- The 78 commits of `fdb` in this range. They belong to another repository and were not reviewed.
- The statement that all tests pass in a debug build with exactly this revision. HEAD uses a later one.
