# Audit of `79013c0` · broker: say that a busy disk can keep a store from starting in time

Commit of 2027-01-01, range `79013c0^..79013c0`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The error of a store that does not start in time now says that the disk may be busy and that one can try again. The limit of 5 s is unchanged, a known reason still comes first, and the test in `kind` waits until its images are on the disk. The message and the results say openly that the cause of the first failure is not proven.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/src/serve.rs` (5)<br>`tests/kind/run.py` (2) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `plans/known_issues.md` (4)<br>`plans/sync_y3_results.md` (4) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the message of the commit and from the known issue 3 that it removes (plans/known_issues.md at 79013c0^).

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The error says what to do | `sub:frt-broker` | Met | — | crates/frt-broker/src/serve.rs:1483-1486 |
| R-02 | The limit of 5 s stays, and a known reason comes first | `sub:frt-broker` | Met | — | only the text is changed, and `last_failure` is still used before it |
| R-03 | An installation that fails like this leaves nothing behind, so it can be repeated | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b3.rs:415-424 checks the error, the scope and the folder, and installs again. It passes |
| R-04 | The test in `kind` waits until its images are on the disk | `sub:frt-broker` | Met | — | tests/kind/run.py:387-388 `sync`, with a limit of 600 s |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

Install an app while another program writes a few gigabytes. Check the error, and that repeating works.

## 7. Validation results and unverified areas

This commit was audited by one independent reviewer and by the orchestrator, who both read the complete diff and the code around it. The orchestrator then checked every finding in the code. Everything was built from a clean copy of `ab2a780`, outside of the repository, without optimization. `b3` passed with 39 tests.

**Not verified:**

- That the disk was the reason for the first failure. The commit does not claim it either.
- `tests/kind/run.py` was not run.
