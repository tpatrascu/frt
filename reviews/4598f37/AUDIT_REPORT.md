# Audit of `4598f37` · sync: one member cannot fill a space with its devices

Commit of 2027-01-01, range `4598f37^..4598f37`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium

The commit limits a person to 64 devices, and a space to 4,096 devices or members. So one member can no longer make the state of every device too long to read. The rule is part of the decisions that all devices check in the same way. The finding also says that each new device brings its own limits against flooding. This part stays open, and neither the message nor the list of corrections mentions it (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | One member still gets 64 times the limits against flooding | `crates/frt-sync/src/limits.rs:160` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sync` | `crates/frt-sync/src/governance.rs` (87), `crates/frt-sync/src/message.rs` (3) | R-01 to R-03 |
| `sub:docs` | `specs/frt_sync.md` (2) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-008 of `9f6b7db` (High) is corrected completely, for every way that the finding names: With more than 4,096 devices, nobody can send its state anymore | Partial | F-001 | crates/frt-sync/src/governance.rs:633-637 refuses more devices, and crates/frt-sync/src/message.rs:612 agrees with the limit. The quota for each device is unchanged |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | The message is right. Removed devices count too, because their numbers stay |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | crates/frt-sync/src/governance.rs:986 tests both limits up to the last allowed device |

## 4. Canonical findings

### F-001 · Medium · One member still gets 64 times the limits against flooding

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:frt-sync` / R-01
- **Location:** `crates/frt-sync/src/limits.rs:160`

**Issue.** The limits against flooding belong to a device, not to a person. A member adds 63 own devices without an owner, and each of them gets the full share. Together they may ask for 8 GB of the log at once and then for 2 GB/s, and may send 64 times the messages and bytes. The home works on all of this on one thread. The finding names this multiplication, and `reviews/REMEDIATION_STATE.md` calls the finding corrected.

**Evidence.** `FloodGuard.devices` has one entry for each `DeviceKey` (limits.rs:160). `AddDevice` needs only the key of the same person (crates/frt-sync/src/governance.rs:626-628). The limit of 64 is at :634.

**Fix.** Give each person one common share in addition to that of each device, for example twice the share of a device.

**Test.** A member with 64 devices lets each of them ask for the whole log. Require that all of them together get no more than the share of the person.

**At HEAD.** Still present (crates/frt-sync/src/limits.rs:160, crates/frt-sync/src/governance.rs:634).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (One member still gets 64 times the limits against flooding)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. The orchestrator compared every finding above Low with the code again. Nothing was built or run.

**Not verified:**

- Nothing further.
