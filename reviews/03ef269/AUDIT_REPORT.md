# Audit of `03ef269` · sync: large proofs count when the log is read

Commit of 2027-01-01, range `03ef269^..03ef269`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The commit counts the proof of each log entry when the log is read, and not only its contents. So a few hundred tiny changes with huge envelopes no longer make the home read gigabytes at once. Each row is read one by one, and the reading ends when the limit is reached. I found nothing wrong, and nothing is open.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sync` | `crates/frt-sync/src/exchange.rs` (8), `crates/frt-sync/src/exchange_tests.rs` (41), `crates/frt-sync/src/tx.rs` (5), `crates/frt-sync/src/tx_fdb.rs` (6), `crates/frt-sync/src/tx_mem.rs` (3), `crates/frt-sync/src/tx_tests.rs` (6) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-005 of `9f6b7db` (High) is corrected completely, for every way that the finding names: Tiny changes in large envelopes make the home read gigabytes at once | Met | — | Both stores count the contents and `order_sig` (crates/frt-sync/src/tx_fdb.rs:1480-1492, crates/frt-sync/src/tx_mem.rs:158-163). `entries` reads at most 8 MB and one more entry (crates/frt-sync/src/exchange.rs:1684-1690) |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | Honest envelopes that repeat a part are still accepted, as the message says, and their author pays for their size |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | crates/frt-sync/src/exchange_tests.rs:1000 reads such entries in parts, and would get all of them at once before |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- Nothing further.
