# Audit of `343a8d3` · all: nothing left for clippy to say about the last fixes

Commit of 2027-01-01, range `343a8d3^..343a8d3`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The commit follows the advice of clippy in three files. It allows a function with many arguments, copies a small value without `clone`, and splits bytes into parts of a fixed length in another way. None of this changes what the code does. I found nothing wrong, and nothing is open.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/src/store_host.rs` (1) | R-01 |
| `sub:frt-sync` | `crates/frt-sync/src/carry.rs` (2), `crates/frt-sync/src/tx_fdb.rs` (6) | R-01 |

## 3. Requirement compliance matrix

Source: the message of the commit.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | Only the form of the code changes, not what it does | Met | — | `as_chunks` in crates/frt-sync/src/tx_fdb.rs:1862 still refuses bytes that do not divide evenly. `Carried` can be copied (crates/frt-sync/src/carry.rs:101). crates/frt-broker/src/store_host.rs:663 only gets an attribute |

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
