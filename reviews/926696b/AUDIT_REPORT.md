# Audit of `926696b` · sync y2 implement phase F: hostile-member suite, extended Y2 random runs and planted mistakes

Commit of 2026-12-26, range `926696b^..926696b`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 2 High, 3 Medium, 3 Low

This commit adds the tests with a hostile member, and the random runs gained hostile packets, removals and joins. The runs found real mistakes that were then corrected.

One of these mistakes was not corrected but hidden: when the home restarts after a removal, offline members never get the new key, and the simulator, not the library, hands it out again (F-002). The library got this later, and the simulator no longer helps.

The runs also leave out cases that the plan names: no device is added or removed on its own, only the home changes members, and nobody writes during a join (F-001). Exactly there the library still had mistakes, among them one that lets any member stop all writing. These mistakes were corrected later, but **the runs at HEAD still contain no removal of a single device and no write during a join**. Some assertions of the hostile tests would pass even without the protection that they name (F-004), which is also still true.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | The random runs leave out removed devices, other owners and writes during a join | `crates/frt-sim/src/world.rs:111` |
| F-002 | High | The simulator hides that new keys are lost when the home restarts | `crates/frt-sim/src/world.rs:784` |
| F-003 | Medium | The runs skip a joining device that can never get in | `crates/frt-sim/src/world.rs:500` |
| F-004 | Medium | Some hostile tests would also pass without the protection | `crates/frt-sim/src/hostile.rs:488` |
| F-005 | Medium | Entries that the home no longer has are silently left out | `crates/frt-sync/src/exchange.rs:977` |
| F-006 | Low | The printed test for a failed run does not compile for two events | `crates/frt-sim/src/shorten.rs:293` |
| F-007 | Low | A key that is only late is reported as a mistake in the code | `crates/frt-sync/src/exchange.rs:182` |
| F-008 | Low | Some hostile tests accept any error | `crates/frt-sim/src/hostile.rs:1658` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-sync` | `crates/frt-sim/src/files.rs` (199)<br>`crates/frt-sim/src/hostile.rs` (1791)<br>`crates/frt-sim/src/main.rs` (18)<br>`crates/frt-sim/src/shorten.rs` (3)<br>`crates/frt-sim/src/world.rs` (1245)<br>`crates/frt-sync/src/crypto.rs` (26)<br>`crates/frt-sync/src/exchange.rs` (195) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12 |

## 3. Requirement compliance matrix

Source: plans/sync_y2_plan.md, section "10. F — Prove that it holds", as of 926696b^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) `reader_cannot_change_rows` and `writer_cannot_run_owner_governance` | `sub:frt-sim+frt-sync` | Met | — | crates/frt-sim/src/hostile.rs:172-447. Forged envelopes go straight to the home, and the refusal is checked on every node. |
| R-02 | (step 1) `forged_change_in_anas_name_is_rejected` (wrong signature, altered AAD, altered number, small-order key) | `sub:frt-sim+frt-sync` | Partial | F-004 | hostile.rs:449-590. The test exists, but three of its four named sub-cases cannot fail. |
| R-03 | (step 1) `hostile_member_cannot_stop_space_with_spoofed_have_or_entries` | `sub:frt-sim+frt-sync` | Partial | F-001 | hostile.rs:592-760 covers spoofed `Have`, `Entries` and `seen`. One ordinary governance entry still freezes the space, and nothing tests it. |
| R-04 | (step 1) `equivocating_home_is_caught_with_histories_differ` | `sub:frt-sim+frt-sync` | Met | — | hostile.rs:762-873 |
| R-05 | (step 1) `home_omitting_a_number_is_caught_with_number_missing` and `delayed_change_stays_unconfirmed` | `sub:frt-sim+frt-sync` | Met | — | hostile.rs:875-1038 |
| R-06 | (step 1) `flooding_device_is_rate_limited_and_removed_by_owner` | `sub:frt-sim+frt-sync` | Met | — | hostile.rs:1040-1194 |
| R-07 | (step 1) `short_change_touching_many_long_rows_does_not_apply_over_envelopes` | `sub:frt-sim+frt-sync` | Met | — | hostile.rs:1196-1330 |
| R-08 | (step 1) `removed_member_cannot_decrypt_new_epoch_or_apply_changes` | `sub:frt-sim+frt-sync` | Met | — | hostile.rs:1332-1680 (one assertion is vacuous, see F-004) |
| R-09 | **Extended random runs (`frt-sim --test world --store fdb`).** 10,000 runs with `fdb` and 200,000 in memory across 2 to 6 devices: real keys, encrypted envelopes, invitations, joins mid-run (with concurrent writes!), role changes, device additions/revocations, member removals + epoch rotations, crashes, lost/repeated messages, a | `sub:frt-sim+frt-sync` | Partial | F-001, F-002, F-003 | crates/frt-sim/src/world.rs:111-165. No device additions or revocations. No governance by an owner who is not the home. No writes during a join. |
| R-10 | **Planted mistakes.** Build each into an isolated copy with its own `CARGO_TARGET_DIR` (plus an unaltered control copy). Every one must fail within the test suite or 1,000 random runs: \| # \| Mistake \| \| --- \| --- \| \| 1 \| Skip Ed25519 signature verification on `Envelope` \| \| 2 \| Use non-strict Ed25519 verification or omit domain- | `sub:frt-sim+frt-sync` | Not verifiable | — | No artefacts of the 16 copies are in the repository. Only the next commit's results table claims them. |
| R-11 | Exit check: All section-12 hostile tests, 10,000 `fdb` random runs, 200,000 in-memory random runs, and all `frt-store` S1 tests pass. All 16 planted mistakes are caught, and the unaltered control copy has zero findings. | `sub:frt-sim+frt-sync` | Not verifiable | — | Run counts are only claimed. |
| R-12 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 926696b^:plans/sync_y2_plan.md`) | `sub:frt-sim+frt-sync` | N/a here | F-007 | This commit changes no plan, spec or results file. The phase F text arrives in `431d5b9`, see F-007-004 there. |

## 4. Canonical findings

### F-001 · High · The random runs leave out removed devices, other owners and writes during a join

- **Severity / Confidence / Category / Slice / Req:** High / high / `missing-req` / `sub:frt-sim+frt-sync` / R-09, R-03
- **Location:** `crates/frt-sim/src/world.rs:111`

**Issue.** The plan requires "device additions/revocations" in the random runs. There is no such event. Every governance operation is made by the home, which is always the owner (world.rs:409, 551). `Join` runs atomically with `JoinHooks::default()` (files.rs:515), although the comment at world.rs:1377 says "with concurrent writes!". Governance and join events never crash.

What this hides, honest case: A Writer revokes their own lost laptop with `remove_device`, which the plan allows without an owner.
- `apply_gov` accepts it (governance.rs:590-595).
- The new key is signed by the Writer's person key, and `on_key_wrap` drops every package not signed by an Owner (exchange.rs:865).
- The home orders the entry and moves to epoch 2 without a key.

What this hides, hostile case: A Reader sends one signed `RemoveDevice` of its own device with `new_epoch = epoch + 1` and never sends a key. The result is the same.

Result: The home's `local` returns "waiting for epoch 2 key" forever (exchange.rs:182). Everybody else's `changes()` returns `None` silently (1069). `remove_member` and `remove_device` fail with "missing epoch key" (join.rs:310, 399), so no API function recovers the space. One member of any role permanently stops writing for all.

Attribution: The protocol hole comes from earlier phases. This commit claims the proof, and it added the silent wait.

Also hidden: Two owners who remove someone at the same time each store their own key for epoch 2. `contains_key` (exchange.rs:870) then keeps the wrong one, and the two sides drop each other's tags.

Note: No production caller of `Session` exists yet at this commit.

**Evidence.** `on_changes` exchange.rs:605 -> `order_envelopes` -> `apply_entry` -> `apply_gov` governance.rs:590 -> `apply_gov_delta` with key `None` -> exchange.rs:182.

All places: crates/frt-sim/src/world.rs:111 (`enum Event`), 405, 536, 1378-1420; crates/frt-sync/src/exchange.rs:182-187, 1069-1072

**Fix.** Order a rotation only once the home holds its key, and accept the key from whoever was authorised to rotate. Add `AddDevice`, `RemoveDevice`, a second owner and mid-join writes to the events.

**Test.** A Reader sends a bare `RemoveDevice` of itself. Home and Ana must still confirm a change.

**At HEAD.** Protocol fixed (f92446a; exchange.rs:909, 1147). World runs now have a second owner, but still no device revocation event in world.rs.

**Checked.** Checked in the code: `enum Event` has no event for a device, `set_role` and `remove_member` always use the home, and `join_from` uses `JoinHooks::default()`. The mistakes that this hides are described in `a3cd554` F-001, `64e2a74` F-001 and `64e2a74` F-003.

### F-002 · High · The simulator hides that new keys are lost when the home restarts

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-sim+frt-sync` / R-09
- **Location:** `crates/frt-sim/src/world.rs:784`

**Issue.** The runs found that rotated keys are lost on restart. The repair was made only in the simulator. `pending_key_wraps` lives in memory and starts empty. After a crash, `reopen` itself calls `wrap_epoch_key_for_devices` and `queue_key_wraps`. Nothing in frt-sync does this, and `Session`'s documentation does not ask callers to.

Scenario: The home removes Bob while Ana is offline, then the home restarts. Ana connects with epoch 1.
- The home has no package for her (exchange.rs:543-570).
- It sends only batches up to epoch 1, which include the removal. After that, `entries` returns `None` (1018-1024, 1056).
- Ana is in epoch 2 without a key. She never receives or sends again, and sees no error.

Related: Restoring the home from a copy made before the removal loses the key itself. Peers never hold a package for the home. Old-copy runs exclude all Y2 events (world.rs:1378), so this is not exercised.

**Evidence.** `Session::new` exchange.rs:88 -> `on_have` 543-581 -> `entries` 1018-1056 -> `changes` 1069.

All places: crates/frt-sim/src/world.rs:784-812 (`reopen`); crates/frt-sync/src/exchange.rs:60, 88

**Fix.** Persist undelivered packages, or rebuild them in frt-sync from `frt_epochs`. Delete the workaround.

**Test.** Removal, a new home `Session` on the same store, then the offline peer connects and must converge.

**At HEAD.** Fixed (f92446a; no re-wrapping left in world.rs).

### F-003 · Medium · The runs skip a joining device that can never get in

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-sync` / R-09
- **Location:** `crates/frt-sim/src/world.rs:500`

**Issue.** `if donor_meta.epoch != pkg.epoch { return Ok(()) }` silently skips a real dead end.

Scenario: A joiner is admitted in epoch 1. Another member is removed before the joiner takes its snapshot.
- Every up-to-date donor now fails with "donor epoch does not match" (join.rs:938).
- The invitation is used up, and a new one is refused because the device is already known (join.rs:225).
- That device key can never join.

**Evidence.** world.rs:500 hides join.rs `validate_donor_snapshot` -> 938; `redeem_invitation` -> 225.

**Fix.** Let an already admitted device ask again and get a package for the current epoch. Make the run retry and fail if the joiner never gets in.

**Test.** Invite, remove another member, then join from the home.

**At HEAD.** Fixed in the protocol (the joiner can ask again). The guard itself remains in world.rs.

### F-004 · Medium · Some hostile tests would also pass without the protection

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-sync` / R-02, R-08
- **Location:** `crates/frt-sim/src/hostile.rs:488`

**Issue.** These assertions pass even if the protection is removed.
- Altered `number = 2`: if the AAD check were gone, the home would see a gap (first 2, expected 1) and apply nothing.
- Altered `epoch = 2`: rejected at exchange.rs:638, before decryption.
- Altered `space_tag`: the message tag is unknown, so `handle` drops it first.
- Small-order key with an all-zero signature: non-strict verification rejects it too, because R is not the identity encoding. The comment also promises a malleable-S case, which is missing.
- `pkg.open(&a.bob_d)` fails on the device comparison, before any HPKE.

Mitigation: Unit tests in envelope.rs and crypto.rs cover the primitives, so only the end-to-end claim is hollow.

**Evidence.** All places: crates/frt-sim/src/hostile.rs:488-525, 527-536, 1385

**Fix.** Order Ana's #1 first and replay its body as #2. Use R = identity and S = 0 for the weak key.

**Test.** Run the suite with an empty AAD; this case must fail.

**At HEAD.** Still present for the altered AAD and small-order cases (hostile.rs:490-532). The HPKE line was not checked.

**Checked.** The earlier report names one more gap of the same test. If the check of the author's signature on an envelope were removed (`exchange.rs:631`), it would still pass, because the sender is compared first (`:628`).

### F-005 · Medium · Entries that the home no longer has are silently left out

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-sync` / R-09
- **Location:** `crates/frt-sync/src/exchange.rs:977`

**Issue.** `entries()` now returns `Ok(None)` when the log does not reach back far enough. If the home returned to an older copy and only a snapshot joiner has the newer entries, the space freezes without a `Stop`.
Failure: home and joiner J are at 10 (J joined at 10). The home is restored to 3. J's `Have` carries a valid checkpoint 10 → `ends[J] = 10` (:529-531) → `has_lost_entries` → `local` always fails (:173) and `on_changes` drops everything (:622). J answers the home's `Have` with nothing. Before, J reported `Error::Bug`. The runs exclude it: `unjoined` requires `!old_copies`.

**Evidence.** All places: exchange.rs:977-979; world.rs:1694

**Fix.** Report that the entries cannot be fetched, and offer a new join or a term change. Allow joins in old-copy runs.

**Test.** The scenario above; expect a visible state instead of "first fetches the entries" forever.

**At HEAD.** Still present (exchange.rs:1314, 563; world.rs:1910)

### F-006 · Low · The printed test for a failed run does not compile for two events

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sim+frt-sync` / -
- **Location:** `crates/frt-sim/src/shorten.rs:293`

**Issue.** New events are printed with `{event:?}`. `SetRole` and `Invite` therefore print `role: Writer` instead of `Role::Writer`, so the generated regression test does not compile.

**Fix.** Print these two events explicitly.

**Test.** Check that `rust_test` output for a script with `SetRole` contains `Role::Writer`.

**At HEAD.** Still present (shorten.rs:294).

### F-007 · Low · A key that is only late is reported as a mistake in the code

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sim+frt-sync` / -
- **Location:** `crates/frt-sync/src/exchange.rs:182`

**Issue.** Only `local` got the "waiting for epoch key" check. On a home without the key, `local_gov` and `redeem_invitation` still return `Error::Bug` (ordered.rs:405, 509), and so does `remove_member` (join.rs:310). A temporary state is reported as a mistake in the code.

**Fix.** Use the same guard in all entry points.

**Test.** Call each of them on a home that lacks the current key and expect `Error::Device`.

**At HEAD.** Not checked.

### F-008 · Low · Some hostile tests accept any error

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

- `sub:frt-sim`: F-001 (The random runs leave out removed devices, other owners and writes during a join)

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-004 (Some hostile tests would also pass without the protection)
- `sub:frt-sync`: F-005 (Entries that the home no longer has are silently left out); F-007 (A key that is only late is reported as a mistake in the code)
- `sub:frt-sim`: F-006 (The printed test for a failed run does not compile for two events); F-008 (Some hostile tests accept any error)

Nothing to do at HEAD: F-002, F-003

## 6. High-leverage tests to add

1. World events for `AddDevice`, `RemoveDevice`, a non-home owner and simultaneous rotations, with crashes inside each.
2. Restart of every role between a rotation and the delivery of its keys, without help from the harness.
3. For each removed device, check every epoch after its removal. world.rs:1110 checks only the last one, so a leaked epoch 2 key goes unnoticed once epoch 3 exists.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The 10,000 and 200,000 runs and the 16 planted mistakes: I ran nothing, and no logs are in the repository.
