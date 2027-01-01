# Audit of `7d30eae` · sync: what a home signs for one space counts for nothing in another

Commit of 2027-01-01, range `7d30eae^..7d30eae`. Line numbers refer to this commit unless noted. HEAD is `d2643df`.

## 1. Executive summary and verdict

**Pass**

The ID of the space is now signed in each `HomeCheckpoint` and `OrderBatch`. All places that check such a signature pass their own space, so a proof from another space of the same home counts for nothing. The test fails without the change.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:sync-core` | `envelope.rs` (85), `exchange.rs` (6), `join.rs` (2), `message.rs` (4), `ordered.rs` (2), `exchange_tests.rs` (93), all in `crates/frt-sync/src`, and `specs/frt_sync.md` (2) | R-01 to R-04 |
| `sub:sim` | `apps.rs` (2), `hostile.rs` (4), `world.rs` (11), `examples/times.rs` (1) in `crates/frt-sim` | R-04 |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The space is signed in checkpoints and batches | `sub:sync-core` | Met | — | `crates/frt-sync/src/envelope.rs:531`, `:702` |
| R-02 | Whoever checks a signature says which space it is for | `sub:sync-core` | Met | — | `exchange.rs:698`, `:1001`, `:1024` and `join.rs:736` pass the own space. There is no other check |
| R-03 | A proof of another space stops nobody, and the home does not wait because of it | `sub:sync-core` | Met | — | `exchange_tests.rs:1388` for the home and for a member, with both tags, at known numbers and far ahead |
| R-04 | Everything else works as before | `sub:sync-core` | Met | — | only an argument is added at each call |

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

This commit was audited directly by the orchestrator, because it is small. If the space is taken out of both signatures again, `what_the_home_signed_for_another_space_counts_for_nothing` fails (tried with the code of `9de6646` in a copy).

All other structures with a signature were looked at as well. `RemovedNotice`, `LeaveRequest`, `JoinRequest`, `SignedGovOp` and `EpochKeyPackage` already contain the space. An `Envelope` and a `WireMessage` contain the tag, which is made from the key and the space.

**Not verified:**

- Whether two spaces can have the same ID. It is a random number with 64 bits, so this is not to be expected.
