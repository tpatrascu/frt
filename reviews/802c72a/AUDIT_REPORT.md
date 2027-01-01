# Audit of `802c72a` · sync: the home orders only what fits into a readable batch

Commit of 2027-01-01, range `802c72a^..802c72a`. Line numbers refer to this commit unless noted. HEAD is `d2643df`.

## 1. Executive summary and verdict

**Pass**

The home begins a new batch before the limit, and refuses to sign one that is too large. Both use the same length as the encoder. A single envelope always fits, so there is always progress.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:sync-core` | `crates/frt-sync/src/envelope.rs` (22), `ordered.rs` (8), `exchange_tests.rs` (46) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | A batch is never larger than what others can read | `sub:sync-core` | Met | — | `crates/frt-sync/src/ordered.rs:637` stops before the limit, and `envelope.rs:797` refuses to sign |
| R-02 | A single envelope always fits | `sub:sync-core` | Met | — | `envelope.rs:37` leaves 256 KiB more than the longest body, and `ordered.rs:637` never stops before the first one |
| R-03 | What did not fit is ordered next | `sub:sync-core` | Met | — | `take_changes` comes again for the same message. The test has both orders (`exchange_tests.rs:522`) |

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

This commit was audited directly by the orchestrator, because it is small. Without the two limits, `envelopes_that_do_not_fit_into_one_batch_are_ordered_in_two` fails (tried with the code of `9de6646` in a copy).

**Not verified:**

- Logs from before this commit that already contain a batch that is too large. The project does not keep old files, so this does not matter.
