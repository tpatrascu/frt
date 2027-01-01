# Audit of `c2825ee` · broker: a store that must be opened again accepts no new channels

Commit of 2026-12-27, range `c2825ee^..c2825ee`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

A store that has to be opened again leaves `AddApp` unanswered, and the broker passes the request on. The changed documents describe exactly this.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/src/store_host.rs` (96)<br>`crates/frt-broker/tests/b3.rs` (4) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `specs/improvements_for_fdb1.md` (6) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | A store that needs reopening accepts no new channel | `sub:frt-broker` | Met | — | crates/frt-broker/src/store_host.rs:820-826 |
| R-02 | The broker passes the unanswered request to the next store | `sub:frt-broker` | Met | — | serve.rs, `close(Store)`, `pending.drain` |
| R-03 | A unit test covers this state without racing the main thread | `sub:frt-broker` | Met | — | crates/frt-broker/src/store_host.rs:1173 |
| R-04 | The end-to-end test stays below its time limit (200 rows) | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b3.rs:565, 583 |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. Several apps send `AddApp` at once while the store must reopen. Each gets exactly one usable channel from the next store.
2. Revocation while such an `AddApp` is unanswered (see `3b541c8` F-001).

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The "240 of 240" and "27 of 240" run counts.
