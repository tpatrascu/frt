# Audit of `6bda8c4` · FDB2 B: use recovery, writable space and checkpoint outcomes from fdb

Commit of 2026-12-27, range `6bda8c4^..6bda8c4`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The store stops guessing in four places and asks fdb: whether it must be opened again, how much can still be written, whether the log began again, and whether a query was cancelled.

The riskiest change removes the store's own check for cancelled queries. Before, a cancelled query could look complete. In the pinned fdb `aaaf375`, the token is checked before and after every batch and at the end, and always gives `Cancelled` (`src/sql/executor.rs`, `next_batch_inner`). So the check was no longer needed.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store` | `crates/frt-store/src/app.rs` (31)<br>`crates/frt-store/src/own.rs` (29)<br>`crates/frt-store/src/reader.rs` (18)<br>`crates/frt-store/src/reopen_tests.rs` (3)<br>`crates/frt-store/src/rights_tests.rs` (19)<br>`crates/frt-store/src/writer.rs` (45)<br>`crates/frt-store/tests/failed_sync.rs` (5) | R-01 to R-05 |
| `sub:docs` (low risk) | `plans/improvements_for_fdb2_results.md` (18) | R-06 |

## 3. Requirement compliance matrix

Source: `specs/improvements_for_fdb2.md`, sections 6 and 8. The plan was only added in `b4f0a21`.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | After an `Io`, ask `needs_recovery()` instead of trying a second checkpoint | `sub:frt-store` | Met | — | crates/frt-store/src/own.rs:1144-1149. The test compares the size of the log before and after (src/reopen_tests.rs:266-269) |
| R-02 | `writable_bytes` replaces the store's own calculation | `sub:frt-store` | Met | — | crates/frt-store/src/own.rs:1169-1175. In fdb it is the same limit that admits writes (`src/storage/usage.rs`) |
| R-03 | `wal_truncated` replaces the guess about a new log | `sub:frt-store` | Met | — | crates/frt-store/src/own.rs:964-968 |
| R-04 | The store's own check for cancelled queries goes | `sub:frt-store` | Met | — | crates/frt-store/src/reader.rs:662-712, checked against fdb `aaaf375` |
| R-05 | The log names the reason of this call, never an older one | `sub:frt-store` | Met | — | crates/frt-store/src/app.rs:478, :586-591, :753-763. `before_cleanup` keeps the reason before the rollback clears it. The test uses one session for a failure, a success and another failure (src/rights_tests.rs:428-436) |
| R-06 | The results describe the change truthfully | `sub:docs` | Met | — | plans/improvements_for_fdb2_results.md, "B — Recovery and pooled calls". The second batch stays until H, as stated |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. Cancel a query at every batch, also between the first and the second one. The receiver gets either all rows or an error, never a shorter result without one.

## 7. Validation results and unverified areas

This commit was audited by reading, directly by the orchestrator because it is small. It was neither built nor tested.

**Not verified:**

- The tests named in the results were not run.
- fdb was read only for the calls that this commit uses.
