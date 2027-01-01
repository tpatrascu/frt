# Audit of `3719d76` · init specs

Commit of 2026-12-23, range `3719d76^..3719d76`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 4 High, 5 Medium

The first specifications describe a consistent system, and their links are correct. The rules for synchronization had a real gap: a change that failed on the device that made it blocked all later changes of that device (F-001, corrected one commit later). Moving the home has no way back for devices that are ahead (F-002). Each device needs the key of the person, so a stolen one can admit others (F-003). A copy for a new device is not proven (F-005); this could be reproduced later in the code, see `f92446a`.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A change that fails locally blocks all later ones | `specs/frt_sync.md:157` |
| F-002 | High | After a move of the home, copies can stay different | `specs/frt_sync.md:186` |
| F-003 | High | Each device needs the key of the person | `specs/frt_sync.md:30` |
| F-004 | High | An expensive live query slows down everything | `specs/frt_store.md:74` |
| F-005 | Medium | A joiner trusts the copy of any member | `specs/frt_design_v1.md:650` |
| F-006 | Medium | One counter for two ways makes false gaps | `specs/frt_sync.md:56` |
| F-007 | Medium | Log entries are deleted before every device has them | `specs/frt_design_v1.md:724` |
| F-008 | Medium | SQL of a package runs before the user agrees | `specs/frt_broker.md:86` |
| F-009 | Medium | A mailbox server sees hashes of the contents | `specs/frt_sync.md:76` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `AGENTS.md` (9)<br>`specs/frt_app.md` (251)<br>`specs/frt_broker.md` (272)<br>`specs/frt_design_v1.md` (961)<br>`specs/frt_ipc.md` (237)<br>`specs/frt_sandbox.md` (178)<br>`specs/frt_server.md` (181)<br>`specs/frt_store.md` (274)<br>`specs/frt_sync.md` (343)<br>`specs/frt_ui.md` (523) | R-01, R-02, R-03, R-04, R-05 |
| not reviewed | 3 files in an ignored directory (`AGENTS.md`) | — |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | hostile apps contained | `sub:docs` | Partial | F-004, F-008 | specs/frt_store.md:74 |
| R-02 | same log gives same rows, nothing lost | `sub:docs` | Broken | F-001, F-002, F-006, F-007 | specs/frt_sync.md:157,176 |
| R-03 | stolen device or hostile member contained | `sub:docs` | Partial | F-003, F-005 | specs/frt_sync.md:30-37 |
| R-04 | servers learn only metadata | `sub:docs` | Partial | F-009 | specs/frt_server.md:47 |
| R-05 | documents agree | `sub:docs` | Partial | F-007 | specs/frt_design_v1.md:724 |

## 4. Canonical findings

### F-001 · High · A change that fails locally blocks all later ones

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:docs` / R-02
- **Location:** `specs/frt_sync.md:157`

**Issue.** A change that fails locally leaves the outbox. If the home never received it, its number is missing forever and the home ignores all later changes of that device.

**Evidence.** specs/frt_sync.md:157 → specs/frt_sync.md:176 → specs/frt_sync.md:137

All places: specs/frt_sync.md:157,176

**Fix.** Keep it as "blocked"; only the log decides.

**Test.** Local failure before the first send.

**At HEAD.** Fixed by 3c79a81, which measured 9,143 of 10,000 model runs stuck.

### F-002 · High · After a move of the home, copies can stay different

- **Severity / Confidence / Category / Slice / Req:** High / high / `architecture` / `sub:docs` / R-02
- **Location:** `specs/frt_sync.md:186`

**Issue.** After a home move, entries the new home lacks "become unconfirmed again". Devices that already applied them cannot undo them: the log stores no old rows, and the algorithm undoes only own changes. Copies diverge, and *Confirmed* is not final.

**Evidence.** specs/frt_sync.md:186 → specs/frt_sync.md:128 → specs/frt_sync.md:149

All places: specs/frt_sync.md:186; specs/frt_design_v1.md:728

**Fix.** Resynchronize by comparing with the new home.

**Test.** Unplanned move while a third device is ahead.

**At HEAD.** Spec fixed (specs/frt_sync.md:252-257), not built.

### F-003 · High · Each device needs the key of the person

- **Severity / Confidence / Category / Slice / Req:** High / medium / `security` / `sub:docs` / R-03
- **Location:** `specs/frt_sync.md:30`

**Issue.** The person key certifies devices, and any existing device can add or remove others, so each device needs that key. A stolen laptop can certify new devices or remove the good ones. Removal rotates only space keys; no rotation of the person key is described.

**Evidence.** specs/frt_sync.md:30 → specs/frt_sync.md:36 → specs/frt_sync.md:37

All places: specs/frt_sync.md:30,36-37

**Fix.** Per-device authority or a rotation procedure.

**Test.** Stolen device certifies another after its removal.

**At HEAD.** Still present (specs/frt_sync.md:36-37). Adding a second device is postponed (sync_y3_plan.md:229, which confirms the key must be on both).

### F-004 · High · An expensive live query slows down everything

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:docs` / R-01
- **Location:** `specs/frt_store.md:74`

**Issue.** An expensive live query only warns the developer, who may be the attacker. Synchronous views run in every commit: `ROW_NUMBER()` costs 47 ms (specs/frt_design_v1.md:577), 100 are allowed, so about 4.7 s per commit for all apps and for synchronization.

**Evidence.** All places: specs/frt_store.md:74,187

**Fix.** Enforced time budget per app.

**Test.** 100 such views next to a second app that writes.

**At HEAD.** Fixed (50 ms per app, specs/frt_store.md section 8).

### F-005 · Medium · A joiner trusts the copy of any member

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-03
- **Location:** `specs/frt_design_v1.md:650`

**Issue.** A joiner copies rows and `members` from *any* member's store. Copied rows carry no author signatures, so a hostile reader can hand over altered rows or roles. This bypasses "every device refuses it" (specs/frt_sync.md:289); only a later hash comparison shows it.

**Evidence.** All places: specs/frt_design_v1.md:650-653

**Fix.** Check the copy against a home-signed row digest.

**Test.** Reader as donor changes one row.

**At HEAD.** Still present (specs/frt_design_v1.md:704). `HomeCheckpoint` has no row digest (crates/frt-sync/src/envelope.rs:517-523).

### F-006 · Medium · One counter for two ways makes false gaps

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `architecture` / `sub:docs` / R-02
- **Location:** `specs/frt_sync.md:56`

**Issue.** One counter per device and space covers two routes. Ordered change #1 goes to the home, merged message #2 goes directly to Bob. Bob sees a false gap, and merged data waits for the home although it should need none.

**Evidence.** All places: specs/frt_sync.md:56,91-92; specs/frt_design_v1.md:707

**Fix.** Separate counters.

**Test.** Alternate both kinds with the home offline.

**At HEAD.** Still present (specs/frt_sync.md:58); merging is not built.

### F-007 · Medium · Log entries are deleted before every device has them

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-02,R-05
- **Location:** `specs/frt_design_v1.md:724`

**Issue.** The design deletes log entries once every *member* has them, and "received" means one device per member (specs/frt_design_v1.md:662). Bob's second device then misses entries. The sync spec says every *device*.

**Evidence.** All places: specs/frt_design_v1.md:724,741 against specs/frt_sync.md:218,259

**Fix.** Say "device" everywhere.

**Test.** Member with two devices, one offline.

**At HEAD.** Log rule fixed; merged-row sentence still present (specs/frt_design_v1.md:795).

### F-008 · Medium · SQL of a package runs before the user agrees

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-01
- **Location:** `specs/frt_broker.md:86`

**Issue.** The store prepares a package's SQL, in a session with that app's rights, before the user accepts. Hostile SQL reaches fdb's parser inside the process holding the data, although specs/frt_design_v1.md:264 says it cannot.

**Evidence.** All places: specs/frt_broker.md:86-87; specs/frt_store.md:71; specs/frt_design_v1.md:264

**Fix.** Check in a process without a database.

**Test.** Declined package leaves no trace.

**At HEAD.** Fixed (specs/frt_broker.md:143-145).

### F-009 · Medium · A mailbox server sees hashes of the contents

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:docs` / R-04
- **Location:** `specs/frt_sync.md:76`

**Issue.** A mailbox server is an ordinary exchange partner, so it sees `Need { object hash }`, the plaintext hash, and the row sum that specs/frt_sync.md:277 puts into `Have` (missing from the struct at specs/frt_sync.md:76). It can test whether a team has a known file.

**Evidence.** All places: specs/frt_sync.md:76-80,277; specs/frt_server.md:47; specs/frt_store.md:199

**Fix.** Key these hashes with the epoch key.

**Test.** Search server traffic for plain hashes.

**At HEAD.** Still present (specs/frt_sync.md:83).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:docs`: F-001 (A change that fails locally blocks all later ones)
- `dom:architecture`: F-002 (After a move of the home, copies can stay different)
- `dom:security`: F-003 (Each device needs the key of the person); F-004 (An expensive live query slows down everything)

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-005 (A joiner trusts the copy of any member); F-008 (SQL of a package runs before the user agrees); F-009 (A mailbox server sees hashes of the contents)
- `dom:architecture`: F-006 (One counter for two ways makes false gaps)
- `sub:docs`: F-007 (Log entries are deleted before every device has them)

## 6. High-leverage tests to add

1. A reader gives a new device a copy with one changed row. The joiner must refuse it.
2. The home moves without a plan while a third device is ahead of the new home. All copies must become equal.
3. A change fails locally before it was sent the first time. Later changes of the device must still be ordered.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** all measurements; kernel and CVE statements.
