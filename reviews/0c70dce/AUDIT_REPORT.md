# Audit of `0c70dce` · sim: random runs remove single devices, and write during a join

Commit of 2027-01-01, range `0c70dce^..0c70dce`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium

The commit extends the random runs. A person can have two devices, each of them can remove the other one, an owner can remove a single device, and the donor changes something while another device joins. The new events really happen, because the runs count them. Two parts of the finding are still missing: no run adds a device to a person who is already a member, and decisions about members and joins never crash (F-001). That is still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | No run adds a second device to a member, or crashes during a decision | `crates/frt-sim/src/world.rs:586` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim` | `crates/frt-sim/src/files.rs` (77), `crates/frt-sim/src/shorten.rs` (79), `crates/frt-sim/src/world.rs` (281) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `926696b` (High) is corrected completely, for every way that the finding names: The random runs leave out removed devices, other owners and writes during a join | Partial | F-001 | Removal of an own device, removal by an owner and writes during a join are covered (crates/frt-sim/src/world.rs:667, :739). Adding a device and crashes are not |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | The message describes exactly what the new events do |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | `too_rare` lets the runs fail if the new events do not happen (crates/frt-sim/src/device.rs:466, :759) |

## 4. Canonical findings

### F-001 · Medium · No run adds a second device to a member, or crashes during a decision

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim` / R-01
- **Location:** `crates/frt-sim/src/world.rs:586`

**Issue.** The finding says that the plan requires additions of devices, and that decisions and joins never crash. In the runs, every device still joins as the only device of a new member or with its own person. Nobody uses `AddDevice` for a person who is already in the space. Removals, invitations, changes of roles and joins also never get a crash or a failing database. Errors in the order of the writes, for example between a removal and its new key, would not be found.

**Evidence.** `invite` always uses `person_secret(joiner)` (world.rs:586). The only `AddDevice` in the runs is a forged one (crates/frt-sim/src/hostile.rs:552). `remove` (world.rs:739), `decide_at_home` (:511) and `invite` (:568) do not use the step that can crash, and `join_device` gives `called` no crash and no trouble (:726).

**Fix.** Add an event in which an active device adds the second device of its person. Let removals, invitations and joins use the same crash points as other calls.

**Test.** Counters for "device added to a member" and "crash during a removal" in `too_rare`.

**At HEAD.** Still present (crates/frt-sim/src/world.rs:586, :726, :739).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (No run adds a second device to a member, or crashes during a decision)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. The orchestrator compared every finding above Low with the code again. Nothing was built or run.

**Not verified:**

- Whether any run has a member who removes an own device and never sends the new key. I found no such case by name among the hostile kinds.
