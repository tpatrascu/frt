# Audit of `63bdd97` · add implementation plans for other components

Commit of 2026-12-25, range `63bdd97^..63bdd97`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 2 High, 6 Medium, 6 Low

The commit adds five plans: app library A1, IPC, sandbox and broker B1, synchronization Y2, and user interface U1. They cover the first steps of their specs and are mostly precise, but the plan for Y2 contradicts its own main goal. Any member can stop a space with a wrong `row_hash` (F-001), and a person who is not an owner can begin an epoch for which nobody can deliver a key (F-002). Further gaps of Y2 are removals at the same time (F-003), entries that a new device cannot read (F-004), the removal of the home (F-005), the six digits for pairing (F-006) and a home that cannot decrypt (F-007). Plan A1 weakens a promise of its spec without saying so (F-008). Today F-001 to F-005, F-009, F-010, F-012, F-013 and F-014 are fixed, F-008 is now in the spec, and F-006 and F-007 are still in the code but not used yet.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Any member can stop a space with a false hash of the rows | `plans/sync_y2_plan.md:184` |
| F-002 | High | A removal by a person who is not an owner leaves no usable key | `plans/sync_y2_plan.md:159` |
| F-003 | Medium | Of two removals at the same time, the second has no effect | `plans/sync_y2_plan.md:157` |
| F-004 | Medium | A device that joins after a removal cannot read entries with an older key | `plans/sync_y2_plan.md:198` |
| F-005 | Medium | An owner can remove the home, and then nobody orders changes anymore | `plans/sync_y2_plan.md:157` |
| F-006 | Medium | An attacker can find a key with the same six digits for pairing | `plans/sync_y2_plan.md:121` |
| F-007 | Medium | A home that cannot decrypt cannot compute the hash that it has to sign | `plans/sync_y2_plan.md:145` |
| F-008 | Medium | Values of rows that are only read are no longer checked, although the spec promises it | `plans/app_a1_plan.md:109` |
| F-009 | Low | No rule says who may add a device, or forbids a removed one | `plans/sync_y2_plan.md:158` |
| F-010 | Low | The total for the scroll bar of a large table would not compile | `plans/app_a1_plan.md:162` |
| F-011 | Low | Three phases need parts of phases that they do not name | `plans/sync_y2_plan.md:33` |
| F-012 | Low | The root of the sandbox can be written, although the plan calls it read-only | `plans/sandbox_broker_b1_plan.md:169` |
| F-013 | Low | Three checks of plan B1 cannot succeed as they are written | `plans/sandbox_broker_b1_plan.md:135` |
| F-014 | Low | The decoder would refuse every ordinary call, because its credit is zero | `plans/ipc_plan.md:130` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/app_a1_plan.md` (277)<br>`plans/ipc_plan.md` (289)<br>`plans/sandbox_broker_b1_plan.md` (292)<br>`plans/sync_y2_plan.md` (289)<br>`plans/ui_u1_plan.md` (260) | R-01, R-02, R-03, R-04, R-05 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Five plans cover the first steps named in the specs' orders of work | `sub:docs` | Met | — | `plans/app_a1_plan.md`, `plans/ipc_plan.md`, `plans/sandbox_broker_b1_plan.md`, `plans/sync_y2_plan.md` and `plans/ui_u1_plan.md` each name their step in the order of work of the spec |
| R-02 | A hostile member that is not the home can never stop a space | `sub:docs` | Broken | F-001, F-002, F-003 | The goal at `plans/sync_y2_plan.md:16` contradicts the rules at `plans/sync_y2_plan.md:184` and `159` |
| R-03 | Identity, pairing and removal work for persons without the owner role | `sub:docs` | Broken | F-002, F-003, F-005, F-006, F-009 | `plans/sync_y2_plan.md:172` demands removal without an owner, and `plans/sync_y2_plan.md:141-143` makes it impossible |
| R-04 | Plans agree with the specs or say what they change | `sub:docs` | Partial | F-004, F-007, F-008, F-010 | D4 of IPC and D5 of B1 say what they change. Plan A1 and the home that cannot decrypt do not fit the specs |
| R-05 | Checks, planted mistakes and phase order can be carried out as written | `sub:docs` | Partial | F-011, F-012, F-013, F-014 | Most checks can be carried out. Some name too few earlier phases or demand something impossible |

## 4. Canonical findings

### F-001 · High · Any member can stop a space with a false hash of the rows

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:docs` / R-02
- **Location:** `plans/sync_y2_plan.md:184`

**Issue.** `RowsDiffer` should stop a device when any "active member" presents a signed `Have` with the same verified `HomeCheckpoint` and a different `row_hash`. The checkpoint proves only the log, not the rows.
1. A hostile Reader receives the real checkpoint of the home, as everybody does.
2. They send a `Have` with this checkpoint and an invented `row_hash`, signed with their own valid device key.
3. Each honest device that has the same log number finds the difference and stops the space. A `Stop` is saved, so it survives a restart.

One message per device is enough. The plan calls exactly this the hole that D5 closes, and the exit check of phase D demands the opposite.

**Evidence.** The goal is `plans/sync_y2_plan.md:16`, decision D5 is `plans/sync_y2_plan.md:107`, the exit check is `plans/sync_y2_plan.md:190`. The rule is `plans/sync_y2_plan.md:184`, and the table of risks exempts it on purpose at `plans/sync_y2_plan.md:288`. In the code that the plan builds on, `crates/frt-sync/src/exchange.rs:151-152` returns `Stop::RowsDiffer`, and `crates/frt-sync/src/exchange.rs:124-125` saves it.

**Fix.** Only the authenticated home may cause `RowsDiffer`. A different hash from any other device is at most a line in the log.

**Test.** A Reader sends a valid checkpoint with a wrong `row_hash`. No honest device may stop.

**At HEAD.** Fixed in `9f6b7db` (only a `Have` of the home with a matching verified checkpoint counts, `crates/frt-sync/src/exchange.rs:721`).

### F-002 · High · A removal by a person who is not an owner leaves no usable key

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:docs` / R-02, R-03
- **Location:** `plans/sync_y2_plan.md:159`

**Issue.** A person may remove their own device, and this begins a new epoch. But a key package for an epoch must come from a person with `Role::Owner`, and all devices refuse others.
1. Bob is a Writer with two devices. He removes one of them.
2. The log advances the epoch on all devices. From now on, everybody must encrypt with the new key.
3. Bob can make a key, but all others refuse his packages. The plan does not let an owner make a key for the removal of somebody else.
4. Nobody can send a readable change anymore. An owner cannot repair it with another removal, because that removal needs the missing key too.

A hostile Reader can do this on purpose with a second device of their own. It also breaks the exit check that a person can remove devices without an owner. For the same reason, a device that such a person adds gets no key before an owner is online.

**Evidence.** `plans/sync_y2_plan.md:159` allows `RemoveDevice` by `person` and advances the epoch. `plans/sync_y2_plan.md:141-143` requires the signature of an owner and a check of `Role::Owner`. `plans/sync_y2_plan.md:208` describes the new key only for an owner. Planted mistake 5 (`plans/sync_y2_plan.md:234`) forbids the old key. The exit check is `plans/sync_y2_plan.md:172`.

**Fix.** Put a tag of the new key into the signed removal. Then it does not matter who delivers the key, and the home accepts the removal only together with the key.

**Test.** A Writer removes one of their devices while no owner is online. All remaining devices must exchange a change afterwards.

**At HEAD.** Fixed in `f92446a` (`GovOp` names `new_tag`, and whoever has the key passes it on, `crates/frt-sync/src/governance.rs`, `plans/sync_y3_results.md` phase B).

### F-003 · Medium · Of two removals at the same time, the second has no effect

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-02, R-03
- **Location:** `plans/sync_y2_plan.md:157`

**Issue.** A removal contains the number of its new epoch, and it applies only if this is exactly the current one plus one.
1. Ana and Eva are owners. Both remove somebody at epoch 4, for example Bob and Carl.
2. The home orders the removal of Bob first. The epoch is now 5.
3. The removal of Carl also says 5, so it is recorded with `applied = false`. Carl stays a member and can read everything.

The plan has no step that tells Eva or tries again. A member who expects to be removed can also remove devices of their own again and again, so that the removal by an owner comes too late each time.

**Evidence.** `plans/sync_y2_plan.md:157` demands `new_epoch == current_epoch + 1`. `plans/sync_y2_plan.md:168` records a refused entry and changes nothing. Commit `a3cd554` implements it like this and returns `WrongEpoch`.

**Fix.** Leave the number out of the operation. Each removal that applies advances the epoch by one.

**Test.** Two owners remove different members while the home is away. After the exchange, both members must be gone and the epoch must be two higher.

**At HEAD.** Fixed in `f92446a` (the operation has no number anymore, and `apply_gov` computes it).

### F-004 · Medium · A device that joins after a removal cannot read entries with an older key

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-04
- **Location:** `plans/sync_y2_plan.md:198`

**Issue.** A new device gets only the key of the current epoch. But the plan also lets entries with an older key into the log after the epoch has changed.
1. Bob is offline and has an envelope that is encrypted with the key of epoch 1.
2. An owner removes Carl, so epoch 2 begins. Then Dora joins with a copy of the space and the key of epoch 2.
3. Bob comes back, and the home orders his envelope. The old devices read it with the key that they kept.
4. Dora has never had this key. She cannot read the entry, cannot check the hash of the log, and stays behind for ever.

The removed Carl, on the other hand, could still read this new change.

**Evidence.** `plans/sync_y2_plan.md:198` sends a `KeyWrap` for the current epoch only. `plans/sync_y2_plan.md:201` does not copy `frt_epochs`. `plans/sync_y2_plan.md:286` keeps past keys "for decrypting older entries" that race with a change of the epoch.

**Fix.** The home refuses envelopes of an older epoch. Their author gets the new key and encrypts the changes again.

**Test.** Ana changes the epoch while Bob is offline with an own change, Dora joins, then Bob comes back. Dora must have his change.

**At HEAD.** Fixed in `9f6b7db` (the home answers an old epoch with the key and its `Have`, and the author encrypts again, `crates/frt-sync/src/exchange.rs:850`).

### F-005 · Medium · An owner can remove the home, and then nobody orders changes anymore

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:docs` / R-03
- **Location:** `plans/sync_y2_plan.md:157`

**Issue.** No rule protects the device that is the home. An owner can remove it, or the person it belongs to, if there is another owner. All devices then ignore its messages, because its device is not active. Moving the home belongs to step Y4, so the space stands still for ever, and the plan does not mention this.

**Evidence.** `plans/sync_y2_plan.md:157-159` lists all conditions for removals and does not name the home. `plans/sync_y2_plan.md:178` ignores senders that are not active. `plans/sync_y2_plan.md:24` moves "Moving the home" to Y4. The random runs of Y3 found that this was possible (`plans/sync_y3_results.md`, phase B, today).

**Fix.** Refuse the removal of the home and of its person until the home can move.

**Test.** A second owner removes the home. The entry must be refused on all devices, and the space must go on.

**At HEAD.** Fixed in `f92446a` (`GovRefusal::IsHome`).

### F-006 · Medium · An attacker can find a key with the same six digits for pairing

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:docs` / R-03
- **Location:** `plans/sync_y2_plan.md:121`

**Issue.** The six digits are a hash of the key of the person, the key of the new device and a nonce. The plan does not say that both sides commit to these values before they see them. An attacker between the two devices can therefore try new keys or nonces until the digits on both screens are equal. That takes about a million hashes, which is less than a second. The user compares equal digits, and the person key signs the device of the attacker.

**Evidence.** `plans/sync_y2_plan.md:121` defines `pairing_code(person_pub, new_device_pub, nonce)` with only six digits and names no order of messages. Plan Y3 later says the same in its decision D10.

**Fix.** First exchange a hash of key and nonce, then the values themselves, and compute the digits from both nonces.

**Test.** One side changes its key after the commitment. Pairing must end with an error.

**At HEAD.** Still present (`crates/frt-sync/src/identity.rs:186`), but only its own unit test calls it. Phase G of `plans/ui_u2_plan.md:283` replaces it.

### F-007 · Medium · A home that cannot decrypt cannot compute the hash that it has to sign

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `architecture` / `sub:docs` / R-04
- **Location:** `plans/sync_y2_plan.md:145`

**Issue.** The plan says that the home signs envelopes "without needing to decrypt them", so that a mailbox server can be the home in step O2. But the signature covers `after_hash`, the running hash of the log, and this hash is computed from the decrypted payload of each entry. A server without the key cannot compute it, so it can sign neither an `OrderBatch` nor a `HomeCheckpoint`. Such a home also cannot notice an envelope that nobody can decrypt or decode. If it orders one, every device gets stuck at this entry, and the plan has no rule for that.

**Evidence.** `plans/sync_y2_plan.md:145` and `146` put `after_hash` and `log_hash` into the signatures. `plans/sync_y2_plan.md:127` computes `after_entry` from `payload_bytes`, and the payload is the plaintext body (`plans/sync_y2_plan.md:136`). `plans/sync_y2_plan.md:185` promises the blind home again.

**Fix.** Compute the hash from the signed envelope, its first and last entry, and the header. Define that an entry which cannot be read counts as not applied on all devices.

**Test.** A home with no key orders three envelopes, one of them with a damaged body. All devices must get the same log hash and go on.

**At HEAD.** Still present (`crates/frt-sync/src/hash.rs:26`, `crates/frt-sync/src/exchange.rs:1070`). The home of today is always a device with the key. Step O2 has no plan yet and needs this change.

### F-008 · Medium · Values of rows that are only read are no longer checked, although the spec promises it

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:docs` / R-04
- **Location:** `plans/app_a1_plan.md:109`

**Issue.** The spec says that each value that a command reads becomes an `expect`, and that the answer is "a conflict, never a wrong write". Decision D4 does this only for rows that the command also changes.
1. A command reads `list.closed`, checks it with `ensure!`, and adds a task to the list.
2. Another device closes the list between the reading and the commit.
3. Both changes are saved, and an open task is in a closed list.

The plan names the reason, which is the right to change that the store demands. It does not say that the promise of the spec no longer holds, and the library gives the developer no sign.

**Evidence.** The promise is in `specs/frt_app.md:154-158`. `plans/app_a1_plan.md:109` and `plans/app_a1_plan.md:194-195` leave these rows out unless the command calls `expect_unchanged`.

**Fix.** Correct the spec, and say in the documentation of `Stage` when `expect_unchanged` is needed.

**Test.** The example above, once without and once with `expect_unchanged`. The second one must end with a conflict.

**At HEAD.** The behaviour is kept on purpose. Since `f40f15c` the spec says it (`specs/frt_app.md:287`), and so does `crates/frt-app/src/stage.rs:35`.

**Checked.** D4 itself names `expect_unchanged(id)` for such rows. What is missing is that the promise of the spec changes with it.

### F-009 · Low · No rule says who may add a device, or forbids a removed one

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:docs` / R-03
- **Location:** `plans/sync_y2_plan.md:158`

**Issue.** For `AddDevice`, the plan demands only a valid certificate of an active member. It does not say who may sign the operation. It also does not forbid a device that was removed before. So any member can add a stolen and removed device of another person again with its old certificate, and an owner then sends it the new key.

**Evidence.** `plans/sync_y2_plan.md:158` names two conditions. The other operations at `plans/sync_y2_plan.md:155-159` name their authors.

**Fix.** Allow only the person themselves or an owner, and never accept a device key twice.

**Test.** A Writer adds a removed device of another person with the old certificate. All devices must refuse it.

**At HEAD.** Fixed when it was built in `a3cd554` (`NotAuthorized` and `DeviceAlreadyKnown` in `crates/frt-sync/src/governance.rs`).

### F-010 · Low · The total for the scroll bar of a large table would not compile

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-04
- **Location:** `plans/app_a1_plan.md:162`

**Issue.** Every `live_query!` on a table with the mark `large` must have a `window:`. But the scroll bar of such a list needs a second live query with `COUNT(*)`, which has one row and no column for a window. The compiler would refuse the query that the spec and phase A of the same plan demand.

**Evidence.** `plans/app_a1_plan.md:161-162` demands `key:` and `window:` without an exception. `specs/frt_app.md:115` and `plans/app_a1_plan.md:130` need the total.

**Fix.** Do not demand a window for totals and for queries with `LIMIT`, and allow an empty key.

**Test.** A program with `COUNT(*)` on a large table must compile.

**At HEAD.** Fixed in `d502054` (`plans/app_a1_results.md:84` and `86`).

### F-011 · Low · Three phases need parts of phases that they do not name

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-05
- **Location:** `plans/sync_y2_plan.md:33`

**Issue.** Whoever follows the tables of phases cannot finish three exit checks.
1. Phase B of Y2 needs only A, but it must check `Role::Owner` and deliver keys to all remaining devices. Roles and members come in phase C.
2. Phase B of IPC needs only A, but its exit check negotiates versions. The handshake comes in phase C.
3. U1 names only phase A of A1, but its phase D uses `LocalViewTable`, which is phase D of A1.

**Evidence.** `plans/sync_y2_plan.md:33` and `143`. `plans/ipc_plan.md:32`, `160` and `165`. `plans/ui_u1_plan.md:4`, `162` and `plans/app_a1_plan.md:33`.

**Fix.** Correct the three tables, or move the checks into the phase that has what they need.

**Test.** None needed.

**At HEAD.** Still present in the texts (`plans/sync_y2_plan.md:33`, `plans/ipc_plan.md:32`, `plans/ui_u1_plan.md:4`). All of these phases are built, so it has no effect anymore.

### F-012 · Low · The root of the sandbox can be written, although the plan calls it read-only

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:docs` / R-05
- **Location:** `plans/sandbox_broker_b1_plan.md:169`

**Issue.** `--dir /tmp` creates a folder in the root that `bwrap` makes, and this root is a file system in memory that can be written. The plan says "(read-only)" but has no option that makes it so. Only Landlock then prevents writing. The plan wants each layer to hold alone.

**Evidence.** `plans/sandbox_broker_b1_plan.md:95` and `169` list the options without `--remount-ro /`.

**Fix.** Add `--remount-ro /` after all mounts.

**Test.** With Landlock switched off, writing to `/tmp/x` must fail.

**At HEAD.** Fixed in `d891b06` (`crates/frt-sandbox/src/bwrap.rs:433`).

### F-013 · Low · Three checks of plan B1 cannot succeed as they are written

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:docs` / R-05
- **Location:** `plans/sandbox_broker_b1_plan.md:135`

**Issue.** The plan demands three results that the kernel or its own design rules out.
1. Filters 1 and 2 together must match the list of every profile. But only `App` and `AppJit` get Filter 2, so the profile of the store keeps `seccomp` from Filter 1.
2. Every forbidden call must return `EPERM` or `ENOSYS`. Linux exempts the calls 335 and 336 from seccomp.
3. Planted mistake 4 leaves out `--cap-drop ALL`. Without rights of root, `bwrap` drops them anyway, so no breakout test can find it.

**Evidence.** `plans/sandbox_broker_b1_plan.md:131-132` and `135`. `plans/sandbox_broker_b1_plan.md:190`. `plans/sandbox_broker_b1_plan.md:233` and `247`. The results confirm the second and third point (`plans/sandbox_broker_b1_results.md:60` and `119`, today).

**Fix.** Give every profile with a listener a second filter, name the two calls as exceptions, and check the option itself for mistake 4.

**Test.** Compare both filters with the list for each profile, also for `Store`.

**At HEAD.** All three were handled while building (`plans/sandbox_broker_b1_results.md:25`, `60` and `119`).

### F-014 · Low · The decoder would refuse every ordinary call, because its credit is zero

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `integration` / `sub:docs` / R-05
- **Location:** `plans/ipc_plan.md:130`

**Issue.** The rule for the header demands `credit > 0` for both `Call` and `Credit`. An ordinary call has no stream, so its credit is 0. The hostile test of phase F also sends "0-credit streams", which the decoder would never let through. The description of the header demands a positive number only for `Credit`.

**Evidence.** `plans/ipc_plan.md:104` against `plans/ipc_plan.md:130` and `plans/ipc_plan.md:221`.

**Fix.** Demand a positive number only for `Credit`.

**Test.** A `Call` with credit 0 decodes, and a `Credit` with 0 is refused.

**At HEAD.** Fixed in `f9bf045` (`crates/frt-ipc/src/frame.rs:367`).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-app`: F-008 (Values of rows that are only read are no longer checked, although the spec promises it)

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-006 (An attacker can find a key with the same six digits for pairing)
- `dom:architecture`: F-007 (A home that cannot decrypt cannot compute the hash that it has to sign); F-011 (Three phases need parts of phases that they do not name)
- `dom:testing`: F-013 (Three checks of plan B1 cannot succeed as they are written)

Nothing to do at HEAD: F-001, F-002, F-003, F-004, F-005, F-009, F-010, F-012, F-014

## 6. High-leverage tests to add

- Random runs in which members without the owner role add and remove their own devices, and two owners remove at the same time (F-002, F-003, F-005).
- A device joins between a change of the epoch and the return of an author who was offline (F-004).

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The times and the small programs in the sections "What was checked beforehand". I did not run anything.
- The plan sets no time limit for the slot of a donor whose joiner never comes back (`plans/sync_y2_plan.md:204`). fdb limits how much it keeps, but I did not follow what happens then.
