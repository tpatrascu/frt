# Audit of `63bdd97` · add implementation plans for other components

Commit of 2026-12-25, range `63bdd97^..63bdd97`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 3 Medium, 3 Low

Five plans, for the app library, IPC, sandbox and broker, sync Y2, and the UI. The plan for Y2 contradicted its own aim: every member could stop a space with `RowsDiffer` (F-001). The six digits for pairing can be guessed by trying keys (F-003). F-001 and F-002 are corrected; the function for the six digits is unchanged, but nothing uses it yet.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Any member can stop a space through RowsDiffer | `plans/sync_y2_plan.md:184` |
| F-002 | Medium | Self-revoked device leaves the space without a usable key | `plans/sync_y2_plan.md:159` |
| F-003 | Medium | Six-digit pairing code can be ground by an attacker | `plans/sync_y2_plan.md:121` |
| F-004 | Medium | Rows only read are silently dropped from preconditions | `plans/app_a1_plan.md:109` |
| F-005 | Low | Launch command leaves the root writable although called empty | `plans/sandbox_broker_b1_plan.md:169` |
| F-006 | Low | Some B1 checks cannot behave as the plan demands | `plans/sandbox_broker_b1_plan.md:233` |
| F-007 | Low | Frame credit rule and phase dependencies contradict themselves | `plans/ipc_plan.md:130` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/app_a1_plan.md` (277)<br>`plans/ipc_plan.md` (289)<br>`plans/sandbox_broker_b1_plan.md` (292)<br>`plans/sync_y2_plan.md` (289)<br>`plans/ui_u1_plan.md` (260) | R-01, R-02, R-03, R-04, R-05 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Five plans cover the first steps named in the specs' orders of work | `sub:docs` | Met | — | the five new files in plans/ |
| R-02 | A hostile member that is not the home can never stop a space | `sub:docs` | Broken | F-001 | plans/sync_y2_plan.md:16, plans/sync_y2_plan.md:184 |
| R-03 | Identity, pairing and removal work for persons without the owner role | `sub:docs` | Broken | F-002, F-003 | plans/sync_y2_plan.md:159, plans/sync_y2_plan.md:172 |
| R-04 | Plans agree with the specs or say what they change | `sub:docs` | Partial | F-004 | plans/app_a1_plan.md:109, specs/frt_app.md:156 |
| R-05 | Checks, planted mistakes and phase order can be carried out as written | `sub:docs` | Partial | F-005, F-006, F-007 | plans/sandbox_broker_b1_plan.md, plans/ipc_plan.md |

## 4. Canonical findings

### F-001 · High · Any member can stop a space through RowsDiffer

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:docs` / R-02
- **Location:** `plans/sync_y2_plan.md:184`

**Issue.** `RowsDiffer` triggers when any "active member" sends a signed `Have` with the same verified `HomeCheckpoint` and another `row_hash`. A hostile Reader replays the genuine checkpoint and signs its own `Have` with a wrong hash. Honest devices then stop syncing. This contradicts the goal and decision D5 of the same plan.

**Evidence.** Goal plans/sync_y2_plan.md:16 → D5 plans/sync_y2_plan.md:107 → rule plans/sync_y2_plan.md:184 → exception kept in the risk table plans/sync_y2_plan.md:288

All places: plans/sync_y2_plan.md:184 (also plans/sync_y2_plan.md:288)

**Fix.** Only the authenticated home's `Have` may stop a device; others only cause a warning.

**Test.** A Reader sends a valid checkpoint with a wrong `row_hash`, and nobody stops.

**At HEAD.** Fixed (crates/frt-sync/src/exchange.rs:721)

### F-002 · Medium · Self-revoked device leaves the space without a usable key

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-03
- **Location:** `plans/sync_y2_plan.md:159`

**Issue.** A person without the owner role may author `RemoveDevice` and advance the epoch. But an `EpochKeyPackage` must be signed by a `Role::Owner`, and recipients refuse others. After the removal nobody has an accepted key for the new epoch until an owner rotates again.

**Evidence.** plans/sync_y2_plan.md:159 (author may be the person) → exit check plans/sync_y2_plan.md:172 ("without an owner") → plans/sync_y2_plan.md:142 (owner signs) → plans/sync_y2_plan.md:143 (recipients verify `Role::Owner`)

**Fix.** Bind a tag of the new key into the signed removal, so that the sender of the key does not matter.

**Test.** A Writer revokes an own device, then all remaining devices exchange a change.

**At HEAD.** Fixed (specs/frt_sync.md:98; "A removal names the tag of its new key" in plans/sync_y3_results.md, phase B)

### F-003 · Medium · Six-digit pairing code can be ground by an attacker

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-03
- **Location:** `plans/sync_y2_plan.md:121`

**Issue.** The code is six digits of BLAKE3 over person key, device key and nonce, with no commitment before the values are exchanged. An attacker between the devices tries about a million keys or nonces until both screens show the same digits, and gets a certificate as a device of that person.

**Evidence.** plans/sync_y2_plan.md:121 (inputs known, 6 digits) → attacker varies device key or nonce offline → both codes equal

**Fix.** Commit to key and nonce first, and reveal them before computing the digits.

**Test.** Changing a value after the commitment aborts pairing.

**At HEAD.** Function unchanged (crates/frt-sync/src/identity.rs:186), but only its own unit test calls it. plans/sync_y3_plan.md D10 says that it does not suffice alone.

### F-004 · Medium · Rows only read are silently dropped from preconditions

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-04
- **Location:** `plans/app_a1_plan.md:109`

**Issue.** The spec in the same commit says all noted values become `expect`. D4 does this only for changed rows. A command reads `list.closed` and inserts a task while another device closes the list; both commit. The contradiction is not announced.

**Evidence.** specs/frt_app.md:154 (each read column is noted) → specs/frt_app.md:156 (they become `expect`) → plans/app_a1_plan.md:109 (never for rows only read)

**Fix.** Correct the spec and require an explicit check for such rows.

**Test.** Write skew on a row that is only read, with and without `expect_unchanged`.

**At HEAD.** Behaviour kept on purpose; the spec now says so (specs/frt_app.md:287)

### F-005 · Low · Launch command leaves the root writable although called empty

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:docs` / R-05
- **Location:** `plans/sandbox_broker_b1_plan.md:169`

**Issue.** `--dir /tmp` creates a directory on bwrap's writable root tmpfs. Only Landlock then prevents writing, so one of the intended layers is missing.

**Evidence.** plans/sandbox_broker_b1_plan.md:95 → plans/sandbox_broker_b1_plan.md:169, no `--remount-ro /`

All places: plans/sandbox_broker_b1_plan.md:169 (also plans/sandbox_broker_b1_plan.md:95)

**Fix.** Add `--remount-ro /`.

**Test.** Writing to /tmp fails with Landlock switched off.

**At HEAD.** Fixed (plans/sandbox_broker_b1_results.md, "Bugs caught" 1)

### F-006 · Low · Some B1 checks cannot behave as the plan demands

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:docs` / R-05
- **Location:** `plans/sandbox_broker_b1_plan.md:233`

**Issue.** (1) Planted mistake 4 omits `--cap-drop ALL`, but bwrap 0.11.1 drops capabilities anyway, so no test can catch it. (2) "Every single one returns EPERM/ENOSYS" is impossible for calls 335 and 336, which the kernel exempts from seccomp. (3) Filter 2 exists only for App and AppJit, so a profile without it keeps `seccomp`, against "zero extra syscalls".

**Evidence.** plans/sandbox_broker_b1_plan.md:131 and plans/sandbox_broker_b1_plan.md:132 → exit check plans/sandbox_broker_b1_plan.md:135; plans/sandbox_broker_b1_plan.md:190

**Fix.** Replace mistake 4, name the two exceptions, apply Filter 2 to every profile with a listener.

**Test.** Compare Filters 1+2 with the list for every profile.

**At HEAD.** All three handled (plans/sandbox_broker_b1_results.md)

### F-007 · Low · Frame credit rule and phase dependencies contradict themselves

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-05
- **Location:** `plans/ipc_plan.md:130`

**Issue.** The decoder rule demands credit > 0 on `Call`, but ordinary calls have 0 and the hostile test needs "0-credit streams". Phase B is said to need only A, but its exit check needs negotiation, which phase C builds. U1 names only phase A of A1, but uses `LocalViewTable` from phase D.

**Evidence.** plans/ipc_plan.md:104 → plans/ipc_plan.md:130 → plans/ipc_plan.md:221; plans/ipc_plan.md:32 → plans/ipc_plan.md:160; plans/ui_u1_plan.md:4 → plans/ui_u1_plan.md:162 → plans/app_a1_plan.md:33

**Fix.** Require credit > 0 only on `Credit`; correct the dependency lists.

**Test.** A `Call` with credit 0 decodes, a `Credit` with 0 is refused.

**At HEAD.** Credit rule fixed (crates/frt-ipc/src/frame.rs:367); dependency texts not checked

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-001 (Any member can stop a space through RowsDiffer)

**Tier 2: optional and polish (Medium, Low)**

- `sub:docs`: F-002 (Self-revoked device leaves the space without a usable key); F-004 (Rows only read are silently dropped from preconditions); F-007 (Frame credit rule and phase dependencies contradict themselves)
- `dom:security`: F-003 (Six-digit pairing code can be ground by an attacker); F-005 (Launch command leaves the root writable although called empty)
- `dom:testing`: F-006 (Some B1 checks cannot behave as the plan demands)

## 6. High-leverage tests to add

hostile `Have` with a replayed checkpoint; self-revocation without an owner; write skew on a row that is only read.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** timings and trial results in the "checked beforehand" sections.
