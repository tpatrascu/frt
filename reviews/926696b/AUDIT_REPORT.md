# Audit of `926696b` · sync y2 implement phase F: hostile-member suite, extended Y2 random runs and planted mistakes

Commit of 2026-12-26, range `926696b^..926696b`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 2 High, 3 Medium, 1 Low

The random runs gained hostile packets, removals and joins, and the runs found real mistakes that were then corrected.

One of these mistakes was not corrected but hidden: when the home restarts after a removal, offline members never get the new key, and the simulator, not the library, hands it out again (F-001). The library got it later, and the simulator no longer helps. F-002 is still open: no run writes to a space while somebody joins it.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | The simulator hides that new keys are lost when the home restarts | `crates/frt-sim/src/world.rs:789` |
| F-002 | High | No random run writes during a join, although the plan asks for it | `crates/frt-sim/src/world.rs:112` |
| F-003 | Medium | A test for forged changes never depends on the author's signature | `crates/frt-sim/src/hostile.rs:457` |
| F-004 | Medium | Entries that the home no longer has are silently left out | `crates/frt-sync/src/exchange.rs:977` |
| F-005 | Medium | No test removes somebody on another device than the home | `crates/frt-sim/src/world.rs:405` |
| F-006 | Low | Some hostile tests accept any error | `crates/frt-sim/src/hostile.rs:1658` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-sync` | `crates/frt-sim/src/files.rs` (199)<br>`crates/frt-sim/src/hostile.rs` (1791)<br>`crates/frt-sim/src/main.rs` (18)<br>`crates/frt-sim/src/shorten.rs` (3)<br>`crates/frt-sim/src/world.rs` (1245)<br>`crates/frt-sync/src/crypto.rs` (26)<br>`crates/frt-sync/src/exchange.rs` (195) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12 |

## 3. Requirement compliance matrix

Source: plans/sync_y2_plan.md, section "10. F — Prove that it holds", as of 926696b^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) `reader_cannot_change_rows` and `writer_cannot_run_owner_governance` | `sub:frt-sim+frt-sync` | Met | — | hostile.rs:166-441; both tests go through `Session::handle` |
| R-02 | (step 1) `forged_change_in_anas_name_is_rejected` (wrong signature, altered AAD, altered number, small-order key) | `sub:frt-sim+frt-sync` | Partial | F-003 | hostile.rs:440-590 |
| R-03 | (step 1) `hostile_member_cannot_stop_space_with_spoofed_have_or_entries` | `sub:frt-sim+frt-sync` | Met | — | hostile.rs:596-747 (comment says 6 messages, 5 are sent) |
| R-04 | (step 1) `equivocating_home_is_caught_with_histories_differ` | `sub:frt-sim+frt-sync` | Met | — | hostile.rs:750-868 |
| R-05 | (step 1) `home_omitting_a_number_is_caught_with_number_missing` and `delayed_change_stays_unconfirmed` | `sub:frt-sim+frt-sync` | Met | — | hostile.rs:870-1030 |
| R-06 | (step 1) `flooding_device_is_rate_limited_and_removed_by_owner` | `sub:frt-sim+frt-sync` | Met | — | hostile.rs:1032-1177 (clock never advances, so refill is not tested) |
| R-07 | (step 1) `short_change_touching_many_long_rows_does_not_apply_over_envelopes` | `sub:frt-sim+frt-sync` | Met | — | hostile.rs:1179-1318 (the refusal reason is not checked) |
| R-08 | (step 1) `removed_member_cannot_decrypt_new_epoch_or_apply_changes` | `sub:frt-sim+frt-sync` | Met | F-006 | hostile.rs:1323-1683 |
| R-09 | **Extended random runs (`frt-sim --test world --store fdb`).** 10,000 runs with `fdb` and 200,000 in memory across 2 to 6 devices: real keys, encrypted envelopes, invitations, joins mid-run (with concurrent writes!), role changes, device additions/revocations, member removals + epoch rotations, crashes, lost/repeated messages, a | `sub:frt-sim+frt-sync` | Partial | F-001, F-002, F-004, F-005 | No device add/revoke event, no writes during a join. Run counts not verifiable from the commit |
| R-10 | **Planted mistakes.** Build each into an isolated copy with its own `CARGO_TARGET_DIR` (plus an unaltered control copy). Every one must fail within the test suite or 1,000 random runs: \| # \| Mistake \| \| --- \| --- \| \| 1 \| Skip Ed25519 signature verification on `Envelope` \| \| 2 \| Use non-strict Ed25519 verification or omit domain- | `sub:frt-sim+frt-sync` | Partial | — | The commit has no script or log of the 16 mistakes; the table is only in the 431d5b9 results |
| R-11 | Exit check: All section-12 hostile tests, 10,000 `fdb` random runs, 200,000 in-memory random runs, and all `frt-store` S1 tests pass. All 16 planted mistakes are caught, and the unaltered control copy has zero findings. | `sub:frt-sim+frt-sync` | Unverified | — | — |
| R-12 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 926696b^:plans/sync_y2_plan.md`) | `sub:frt-sim+frt-sync` | n/a | F-002 | — |

## 4. Canonical findings

### F-001 · High · The simulator hides that new keys are lost when the home restarts

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-sim+frt-sync` / R-09
- **Location:** `crates/frt-sim/src/world.rs:789`

**Issue.** Rotated-key wraps exist only in `Session.pending_key_wraps` (memory). The random runs hit the loss of these wraps, and the "fix" went into the simulator: `World::reopen` re-wraps all epochs with the owner's secret. No library code does this.
Failure: the home commits `RemoveMember` and restarts before Ana reconnects. Ana gets the epoch-1 entries including the removal, moves to epoch 2 without its key, and is locked out for good, with no error. She keeps editing, and nothing is exchanged.

**Evidence.** `Session::new` starts empty (:88) → `on_have` finds no package (:555-560) → `entries(max_epoch = 1)` sends the removal → Ana's `best_epoch_in_map` keeps advertising epoch 1 → the home's epoch-2 batches are held back (:1018) → her `changes()` returns `None` (:1069-1072). Before this commit, the missing key gave `Error::Bug`; now it is silent. `queue_key_wraps` has only two non-test callers, join.rs:359 and :441.

All places: crates/frt-sim/src/world.rs:789-811; crates/frt-sync/src/exchange.rs:535-582

**Fix.** Derive wraps from `frt_epochs` when a peer reports an older epoch, or persist them. Remove the harness re-wrap.

**Test.** Remove a member, reopen the home with a plain `Session::new`, connect a lagging peer, expect convergence.

**At HEAD.** Fixed (exchange.rs:599-617 wraps on demand; world.rs:898-905 no longer re-wraps)

### F-002 · High · No random run writes during a join, although the plan asks for it

- **Severity / Confidence / Category / Slice / Req:** High / high / `missing-req` / `sub:frt-sim+frt-sync` / R-09
- **Location:** `crates/frt-sim/src/world.rs:112`

**Issue.** The plan asks for device additions/revocations and "joins mid-run (with concurrent writes!)". No event issues `AddDevice` or `RemoveDevice` on its own; `AddDevice` only occurs inside an invitation. `join_from` runs to completion in one thread with `JoinHooks::default()`, so nothing is ever written during a join, although the comment at world.rs:1377 says so. Governance and join events also never carry a `Trouble`, so no crash hits them.
Failure: a joiner that loses a donor commit made between snapshot and import, or a wrong `RemoveDevice` rotation, passes all 210,000 runs. The plan's risk table names the first case for exactly these runs.

**Evidence.** All places: world.rs:112-160, 1377-1422; files.rs:503-524

**Fix.** Write on the donor from `on_donor_chunk`/`on_import_portion`; add `AddDevice`/`RemoveDevice` events; allow `Trouble` on governance.

**Test.** A world seed with a donor write at chunk 1.

**At HEAD.** Still present for joins (files.rs:664) and for device events in `world`

### F-003 · Medium · A test for forged changes never depends on the author's signature

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-sync` / R-02
- **Location:** `crates/frt-sim/src/hostile.rs:457`

**Issue.** `forged_change_in_anas_name_is_rejected` never depends on the AAD or on the envelope signature.
Failure: with `space_tag`, `epoch` and `number` removed from the AAD, or with exchange.rs:631 deleted, this test still passes. The check at exchange.rs:756 is the only protection against a hostile home that orders a change forged in Ana's name, and I found no test for it in `frt-sync` or `frt-sim`.

**Evidence.** - (a) fails `wire.verify` (exchange.rs:329).
- (b) returns at `env.from != from` (:628), before the signature check (:631).
- (c) `space_tag` is dropped as an unknown tag (:368). `epoch = 2` returns at :638. `number = 2` does reach `open`, but without the AAD check it would only become `Taken::Gap` (ordered.rs:634), so row 99 is still absent.
- (d) calls only the helper `DeviceKey::verify`; malleable S is not tested here.
- Only (e) tests what it says.

All places: hostile.rs:457-527

**Fix.** Transplant a body to the next expected number; send a home-signed `OrderBatch` whose envelope says `from = ana` but is signed by Bob, and expect no new entry.

**At HEAD.** Still present (hostile.rs:490-533)

### F-004 · Medium · Entries that the home no longer has are silently left out

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-sync` / R-09
- **Location:** `crates/frt-sync/src/exchange.rs:977`

**Issue.** `entries()` now returns `Ok(None)` when the log does not reach back far enough. If the home returned to an older copy and only a snapshot joiner has the newer entries, the space freezes without a `Stop`.
Failure: home and joiner J are at 10 (J joined at 10). The home is restored to 3. J's `Have` carries a valid checkpoint 10 → `ends[J] = 10` (:529-531) → `has_lost_entries` → `local` always fails (:173) and `on_changes` drops everything (:622). J answers the home's `Have` with nothing. Before, J reported `Error::Bug`. The runs exclude it: `unjoined` requires `!old_copies`.

**Evidence.** All places: exchange.rs:977-979; world.rs:1694

**Fix.** Report that the entries cannot be fetched, and offer a new join or a term change. Allow joins in old-copy runs.

**Test.** The scenario above; expect a visible state instead of "first fetches the entries" forever.

**At HEAD.** Still present (exchange.rs:1314, 563; world.rs:1910)

### F-005 · Medium · No test removes somebody on another device than the home

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-sync` / R-09
- **Location:** `crates/frt-sim/src/world.rs:405`

**Issue.** This commit adds key relay for owners who are not the home, but every caller of `remove_member`/`remove_device` in tests and simulator is the home, although runs hand out `Role::Owner` to others.
What it hides (partly older code): after a removal by another owner, the home's `tell_all` (exchange.rs:710) uses the epoch-2 tag, which other connected devices do not know, so they drop it (:368). They learn of the removal only when they next send something.

**Evidence.** All places: world.rs:405-443, 536-580; exchange.rs:256-277, 543-560

**Test.** Three connected devices, the non-home owner removes a fourth; the third must reach epoch 2 without a new contact.

**At HEAD.** Gap closed (world.rs:1562, "removals by another owner"); the `tell_all` behaviour was not checked

### F-006 · Low · Some hostile tests accept any error

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim+frt-sync` / R-08, R-09
- **Location:** `crates/frt-sim/src/hostile.rs:1658`

**Issue.** Some checks accept a failure.
- The mid-join case accepts any `Err`, also one from its own hook, and never checks that the removal happened. Its twin at join.rs:1811 does check that the hook ran.
- `remove_member` in the world ignores every `Error::Device`, also when nobody returned to old files.
- "hostile packets rejected" counts every packet that does not stop the target, also from removed or unjoined attackers that fail at the membership check.

**Evidence.** All places: hostile.rs:1658-1677; world.rs:571, 711-726

**Fix.** Assert the specific error and the removal; count by the reason for the drop.

**At HEAD.** hostile.rs case still present; others not checked

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-sim+frt-sync`: F-001 (The simulator hides that new keys are lost when the home restarts); F-002 (No random run writes during a join, although the plan asks for it)

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-003 (A test for forged changes never depends on the author's signature); F-005 (No test removes somebody on another device than the home); F-006 (Some hostile tests accept any error)
- `sub:frt-sim+frt-sync`: F-004 (Entries that the home no longer has are silently left out)

## 6. High-leverage tests to add

1. Home restart after a rotation with a plain `Session::new` and a lagging peer (F-001).
2. Home-signed batch with a forged author envelope, and a transplanted body at the next number (F-003).
3. World runs that combine a snapshot joiner with a home returning to old files (F-004).

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - 10,000 `fdb` and 200,000 memory runs, and the 16 planted mistakes: no artefacts in the commit, and I ran nothing.
