# Audit of `6c492ae` · sync: nobody can claim the device of somebody else

Commit of 2027-01-01, range `6c492ae^..6c492ae`. Line numbers refer to this commit unless noted. HEAD is `d2643df`.

## 1. Executive summary and verdict

**Pass**

A certificate now has two signatures: the person says that the device is theirs, and the device says whose it is. Both are checked wherever a certificate comes in. The test builds the claim with everything that an attacker can have, and it is refused.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:sync-core` | `crates/frt-sync/src`: `identity.rs` (70), `governance.rs` (51), `decide.rs` (24), `crypto.rs` (1), `join.rs` (2), and `specs/frt_sync.md` (2) | R-01 to R-03 |
| `sub:callers` | `crates/frt-broker/src/store_host.rs` (6), `crates/frt-store/src/sync.rs` (6), `rights_tests.rs` (2), `crates/frt-sim/src/net_memory.rs` (6), `links.rs` (1) | R-04 |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The device signs the certificate too, with a domain of its own | `sub:sync-core` | Met | — | `crates/frt-sync/src/identity.rs:61` |
| R-02 | Both signatures are checked | `sub:sync-core` | Met | — | `identity.rs:74`, used by `governance.rs:598` and for each request to join |
| R-03 | Nobody can claim the device of somebody else | `sub:sync-core` | Met | — | `governance.rs:723` tries three signatures that Mallory can have, and then Bob can still join |
| R-04 | The boxed answers change nothing | `sub:callers` | Met | — | only `Box` is added in `decide.rs` and removed again by the callers |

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

This commit was audited directly by the orchestrator, because it is small. If the signature of the device is not checked, two tests fail: `nobody_can_claim_the_device_of_somebody_else` and the one for certificates (tried with the code of `9de6646` in a copy).

**Not verified:**

- A store that was taken over has the key of its device, but not that of the person. So it can still say that its own device belongs to somebody else who agrees. This needs both, and harms nobody.
