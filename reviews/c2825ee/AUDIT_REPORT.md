# Audit of `c2825ee` · broker: a store that must be opened again accepts no new channels

Commit of 2026-12-27, range `c2825ee^..c2825ee`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass** · no findings

A store that must be opened again no longer answers `AddApp`. Its control channel closes soon afterwards, and the broker then passes the unanswered request to the next store. The commit does what it says. The flag is always set before an app can lose its channel because of it, and the signal that ends the store always follows, so no request stays open without end. A new unit test holds the store in this state without depending on timing. The changed document describes the code correctly. I have no findings.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/src/store_host.rs` (96)<br>`crates/frt-broker/tests/b3.rs` (4) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `specs/improvements_for_fdb1.md` (6) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | A store that needs reopening accepts no new channel | `sub:frt-broker` | Met | — | crates/frt-broker/src/store_host.rs:820-826. `Store::needs_reopening` is set before the writer answers `Closed` (crates/frt-store/src/own.rs:988-995), and the app loses its channel only after that answer |
| R-02 | The broker passes the unanswered request to the next store | `sub:frt-broker` | Met | — | crates/frt-broker/src/serve.rs:1474-1486: `close` moves every pending request to `need_store`, which waits for the next start (crates/frt-broker/src/life.rs:138-145). The original time limit stays |
| R-03 | A unit test covers this state without racing the main thread | `sub:frt-broker` | Met | — | crates/frt-broker/src/store_host.rs:1173-1233. Nobody waits for `EndSignal` there, so the store stays in this state. A first `AddApp` shows that the store normally answers |
| R-04 | The end-to-end test stays below its time limit (200 rows) | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b3.rs:565 and 583 |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Several apps ask for a channel at once while the store must be opened again. Each gets exactly one usable channel from the next store.
- A grant is revoked while its `AddApp` is unanswered. The app gets `Denied`, and the next store opens no channel for it.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The document says that the test passed 240 of 240 times, and failed 27 of 240 times without the fix. I could not check these numbers by reading.
