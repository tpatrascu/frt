# Audit of `f708a92` · escape: the broker also starts if the kernel has no IPv6

Commit of 2027-01-01, range `f708a92^..f708a92`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The check of the sandbox now skips IPv6 if the kernel has no address for it or does not have it at all, and it always requires IPv4. So the broker also starts with the kernel option `ipv6.disable=1`. F-002 of `883bbad` is corrected. I found no defect.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-escape` | `crates/frt-escape/src/sync.rs` (70) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-002 of `883bbad` (High) is corrected completely, for every way that the finding names: Broker refuses to start on computers without IPv6 support | Met | — | `udp` skips `EADDRNOTAVAIL` and `EAFNOSUPPORT` only for `::1` (crates/frt-escape/src/sync.rs:46-71). The other attacks on IPv6 expect the refusal of the sandbox, which comes before the kernel looks for the protocol (sync.rs:73-122). The sync service itself also treats IPv6 as optional (crates/frt-net/src/endpoint.rs:225) |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | Every other error is still a breakout, also for IPv6. IPv4 may no longer be missing, as the message says |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | `a_computer_without_ipv6_is_fine_but_not_one_without_ipv4` (sync.rs:320) fails without the correction and also checks that `EPERM` is not skipped |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- One start of the broker on a virtual machine with `ipv6.disable=1`.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- Nobody has tried it on a computer with this kernel option. `reviews/REMEDIATION_STATE.md` says so too.
