# Audit of `c2825ee` · broker: a store that must be opened again accepts no new channels

Commit of 2026-12-27, range `c2825ee^..c2825ee`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

A store that must be opened again leaves `AddApp` unanswered. When its channel closes, the broker asks the next store. The unit test brings a store into this state without depending on time.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/src/store_host.rs` (96)<br>`crates/frt-broker/tests/b3.rs` (4) | R-01 to R-03 |
| `sub:docs` (low risk) | `specs/improvements_for_fdb1.md` (6) | R-04 |

## 3. Requirement compliance matrix

Source: the commit message, and `specs/improvements_for_fdb1.md`, section 2 "Open the database again after a failed write".

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | A store that must be opened again gives no new channel | `sub:frt-broker` | Met | — | crates/frt-broker/src/store_host.rs:820-826. If the store fails just after the check, the app gets a useless channel as before and asks again, which the app handles |
| R-02 | The request is not lost | `sub:frt-broker` | Met | — | `must_reopen` ends the thread of the writer, which calls `on_reopen` (crates/frt-store/src/writer.rs), and the main thread ends the process. The broker then passes the request on |
| R-03 | The test does not hide the mistake by saving fewer rows | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b3.rs:565-583 still expects exactly 2 openings |
| R-04 | The documents describe the change truthfully | `sub:docs` | Met | — | specs/improvements_for_fdb1.md:51-64 |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. Send `AddApp` at many moments around a failing sync. The app never needs more than two channels, and never waits longer than one restart of the store.

## 7. Validation results and unverified areas

This commit was audited by reading, directly by the orchestrator because it is small. It was neither built nor tested.

**Not verified:**

- The numbers in the spec (240 of 240 runs, and 27 of 240 failures without the change) were not repeated.
