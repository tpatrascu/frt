# Audit of `6f2aa7a` · sync: test a removal that arrives long before its key

Commit of 2027-01-01, range `6f2aa7a^..6f2aa7a`. Line numbers refer to this commit unless noted. HEAD is `d2643df`.

## 1. Executive summary and verdict

**Pass**

Only a test is added. It brings a removal that the home has signed to a device that does not have the key yet, and shows that the device goes on, sends nothing with an old key, and gets the key later, also after a restart.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:sync-tests` | `crates/frt-sync/src/members_tests.rs` (50) | R-01 |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | A device that gets a removal long before its key is not stuck | `sub:sync-tests` | Met | — | `crates/frt-sync/src/members_tests.rs`, `a_removal_that_arrives_long_before_its_key_stops_nobody`: the epoch is 2 and the only key is that of 1, then an own change waits, and after meeting the home both sides have everything |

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

This commit was audited directly by the orchestrator, because it is small. The steps of the test were compared with the code. The assertion in the middle shows that the situation really exists: the device is at epoch 2 and has only key 1. So the test cannot pass by accident. It passes at `0322483` (179 tests of `frt-sync`) and with the code of HEAD (199 tests).

**Not verified:**

- Nothing else.
