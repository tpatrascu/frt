# Audit of `3a85af3` · sync: a copy has to be the state that the home has signed

Commit of 2027-01-01, range `3a85af3^..3a85af3`. Line numbers refer to this commit unless noted. HEAD is `d2643df`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium · 1 Low

Each checkpoint of the home now signs a hash over the epoch, the members, the devices, the newest numbers and the sum of the rows. A joiner computes it from the copy before the import and compares the rows after it. So a donor can change nothing anymore. The code is right, but two checks are without a test now. One of them is the check that keeps rows of other spaces out. Its test from `8f078cd` still passes if the check is removed.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The check against rows of other spaces is no longer tested | `crates/frt-sync/src/snapshot_tests.rs:572` |
| F-002 | Low | No test notices if a copy without a checkpoint is accepted | `crates/frt-sync/src/join.rs:736` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:sync-core` | `crates/frt-sync/src`: `envelope.rs` (48), `hash.rs` (52), `ordered.rs` (29), `message.rs` (4), `crypto.rs` (1), `exchange_tests.rs` (8), `tx_tests.rs` (1), and `specs/frt_sync.md` (4) | R-01, R-02 |
| `sub:sync-join` | `crates/frt-sync/src`: `join.rs` (55), `snapshot.rs` (5), `snapshot_tests.rs` (61) | R-03, R-04 |
| `sub:sim` | `crates/frt-sim`: `world.rs` (20), `hostile.rs` (12), `links.rs` (1), `examples/times.rs` (1) | R-05 |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The home signs a hash over epoch, members, devices, newest numbers and rows | `sub:sync-core` | Met | — | `crates/frt-sync/src/hash.rs:51`, signed at both places that make batches (`ordered.rs:339`, `:704`) |
| R-02 | It is the state after the batch, not before it | `sub:sync-core` | Met | — | `ordered.rs:1138` adds what is about to be written |
| R-03 | The joiner takes nothing if the state differs | `sub:sync-join` | Met | F-001 | `join.rs:758` before the import, and the sum of the rows after it (`:505`, `:680`) |
| R-04 | A copy without a checkpoint is refused | `sub:sync-join` | Met | F-002 | `join.rs:736`, and the donor does not offer one (`snapshot.rs:295`) |
| R-05 | The random runs compare the hash on every device | `sub:sim` | Met | — | `crates/frt-sim/src/world.rs:1238` |

## 4. Canonical findings

### F-001 · Medium · The check against rows of other spaces is no longer tested

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:sync-join` / R-03
- **Location:** `crates/frt-sync/src/snapshot_tests.rs:572`

**Issue.** `8f078cd` has added a check that refuses rows of other spaces, and a test for it. The copy in this test also has a changed sum of the rows. Since this commit, such a copy is refused earlier, because its state is not the one that the home has signed. So the test never comes to the check anymore.

The check is still needed. A donor can leave the sum as the home has signed it, and only put the foreign row into its outbox. Without the check, the row is written. The sum is wrong only after the import, and then only the rows of the own space are deleted again. The foreign row stays in the other space.

**Evidence.** Tried in copies. In `8f078cd`, the test fails without the check. With the code of `9de6646`, it passes without it. If the line `meta.row_lthash.add_row(TASKS, &foreign)` is left out of the test, the copy comes to the check: with it, the other space stays empty, and without it, the other space has the row.

**Fix.** Leave that line out of the test, and compare the text of the error. Then a later change cannot hide the check again.

**Test.** The test itself, and a planted mistake that removes `check_space`.

**At HEAD.** Still present.

### F-002 · Low · No test notices if a copy without a checkpoint is accepted

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:sync-join` / R-04
- **Location:** `crates/frt-sync/src/join.rs:736`

**Issue.** The commit says that a copy without a checkpoint is refused too. Until then, one with an empty log was accepted without. A donor that leaves the checkpoint out avoids the whole check of the state, so this line is as important as the comparison itself. But no test sends such a copy.

**Evidence.** If `join.rs:736` accepts such a copy, all 27 tests for copies and joining still pass (tried with the code of `9de6646` in a copy). The text "missing HomeCheckpoint" appears nowhere else in the crate.

**Fix.** Nothing in the code.

**Test.** In `a_donor_cannot_change_what_the_home_has_signed`, add a lie that sets `meta.checkpoint` to `None`, and one that takes the real checkpoint of an older log number.

**At HEAD.** Still present.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (The check against rows of other spaces is no longer tested), F-002 (No test notices if a copy without a checkpoint is accepted)

## 6. High-leverage tests to add

1. A foreign row in the outbox of a donor that leaves the sum as it was signed (F-001).
2. A copy without a checkpoint, and one with an older checkpoint (F-002).
3. The time for one own change of the home in a space with 1,000 devices, before and after this commit.

## 7. Validation results and unverified areas

This commit was audited directly by the orchestrator, because it is small. Without the comparison of the state, `a_donor_cannot_change_what_the_home_has_signed` fails (tried with the code of `9de6646` in a copy).

The parts of the hash cannot move into each other: each has a fixed length, or its length comes first.

**Not verified:**

- What the hash costs. `state_after` reads and decodes all members, devices and numbers for each own change of the home and for each batch. This was not measured with 1,000 devices.
- A member that already has the space never compares `state` with its own. Only the random runs do. This is phase G of the [Y4 plan](../../plans/sync_y4_plan.md), so it is not a finding here.
