# Audit of `2254ec2` · clarify specs

Commit of 2026-12-23, range `2254ec2^..2254ec2`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 3 Medium, 1 Low

The commit writes down decisions and adds connectors, changes of a schema, writing with SQL, and large spaces. That a migration reads only its own space is checked by the build tool, which the attacker controls (F-001, still open, not built). Unsigned receipts of others could make a device delete the only original (F-002, corrected in the specification).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Only the build tool checks what a migration reads | `specs/frt_store.md:225` |
| F-002 | Medium | Receipts of other devices are passed on without signature | `specs/frt_sync.md:101` |
| F-003 | Medium | SQL of apps can hold up the only writer | `specs/frt_store.md:163` |
| F-004 | Medium | The end of an approval depends on the clock | `specs/frt_sync.md:245` |
| F-005 | Low | Adding to a column also expects its old value | `specs/frt_store.md:171` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `specs/frt_app.md` (92)<br>`specs/frt_broker.md` (94)<br>`specs/frt_design_v1.md` (141)<br>`specs/frt_ipc.md` (31)<br>`specs/frt_sandbox.md` (21)<br>`specs/frt_server.md` (33)<br>`specs/frt_store.md` (153)<br>`specs/frt_sync.md` (68)<br>`specs/frt_ui.md` (51) | R-01, R-02, R-03, R-04 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | one schema version per space, safely | `sub:docs` | Broken | F-001 | specs/frt_store.md:225 |
| R-02 | hundreds of members | `sub:docs` | Partial | F-002 | specs/frt_sync.md:101 |
| R-03 | staged SQL writes | `sub:docs` | Partial | F-003, F-005 | specs/frt_store.md:171-178 |
| R-04 | joint approval | `sub:docs` | Partial | F-004 | specs/frt_sync.md:245 |

## 4. Canonical findings

### F-001 · High · Only the build tool checks what a migration reads

- **Severity / Confidence / Category / Slice / Req:** High / medium / `security` / `sub:docs` / R-01
- **Location:** `specs/frt_store.md:225`

**Issue.** Migrations may read only rows of their space, but only "the build tool checks this", and the attacker runs the build tool. The store applies migrations from log entries, and its code for foreign changes runs without a user (specs/frt_store.md:63). A hostile migration could copy other apps' tables into its own.

**Evidence.** specs/frt_store.md:225 → specs/frt_store.md:63

**Fix.** The store validates migrations and runs them with the app's rights.

**Test.** Package built without `frt` whose migration reads a foreign table.

**At HEAD.** Still present (specs/frt_store.md:342), not built.

### F-002 · Medium · Receipts of other devices are passed on without signature

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-02
- **Location:** `specs/frt_sync.md:101`

**Issue.** Devices relay other devices' receipts unsigned. One hostile device can claim everybody has everything, so logs are shortened early and *Received by everyone*, meant for "deleting the only original" (specs/frt_design_v1.md:700), is false.

**Fix.** Signed receipts.

**Test.** Forged receipt has no effect.

**At HEAD.** Spec fixed (specs/frt_sync.md:117), not built.

### F-003 · Medium · SQL of apps can hold up the only writer

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:docs` / R-03
- **Location:** `specs/frt_store.md:163`

**Issue.** App SQL runs on the single writer thread under the 2 s query limit, and `Preview` too. One app can block all writes and synchronization for 2 s, repeatedly.

**Evidence.** All places: specs/frt_store.md:163,178,246

**Fix.** Compute with `SELECT`, short writer budget.

**Test.** Second app writes meanwhile.

**At HEAD.** Fixed by a9aac48 (D1, D4).

### F-004 · Medium · The end of an approval depends on the clock

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `architecture` / `sub:docs` / R-04
- **Location:** `specs/frt_sync.md:245`

**Issue.** A time limit "ends" an approval, but no log entry for that is defined, and specs/frt_design_v1.md:685 forbids checks that depend on time. Two devices can judge a late yes differently.

**Fix.** Expiry as a log entry.

**Test.** Last yes races with expiry.

**At HEAD.** Still present (specs/frt_sync.md:304).

### F-005 · Low · Adding to a column also expects its old value

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:docs` / R-03
- **Location:** `specs/frt_store.md:171`

**Issue.** For `SET votes = votes + 1`, step 3 makes `add`, but step 4 makes every column used by `SET` an `expect`. Concurrent increments then conflict, though specs/frt_app.md:159 says never.

**Evidence.** All places: specs/frt_store.md:171-172 against specs/frt_app.md:159

**Fix.** Exclude columns that only `add` uses.

**Test.** Two offline increments.

**At HEAD.** Wording still present (specs/frt_store.md:283-284); the S1 plan has the right rule.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-001 (Only the build tool checks what a migration reads)

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-002 (Receipts of other devices are passed on without signature)
- `dom:concurrency-perf`: F-003 (SQL of apps can hold up the only writer)
- `dom:architecture`: F-004 (The end of an approval depends on the clock)
- `sub:docs`: F-005 (Adding to a column also expects its old value)

## 6. High-leverage tests to add

1. A package made without `frt` has a migration that reads a table of another app. The store must refuse it.
2. A forged receipt has no effect on log shortening or on "Received by everyone".

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** that the listed decisions are the user's.
