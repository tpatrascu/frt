# Audit of `a152c14` · sync y3: implementation plan

Commit of 2026-12-27, range `a152c14^..a152c14`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Medium, 2 Low

The plan for Y3 covers the network, joining and leaving. The commit removes the check that no connection to a third party exists, without saying so (F-001); no check has taken its place. The plan had no way to leave a space (F-002) and a limit for memory below the largest message (F-003). Both are corrected in the code.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Check for connections to third parties silently removed | `specs/frt_sync.md:347` |
| F-002 | Medium | Leaving a space has no design and cannot work directly | `plans/sync_y3_plan.md:241` |
| F-003 | Medium | Largest message exceeds the connection's memory limit | `plans/sync_y3_plan.md:217` |
| F-004 | Low | Join rules contradict each other on restart and requests | `plans/sync_y3_plan.md:250` |
| F-005 | Low | Two checks of phase F cannot run as written | `plans/sync_y3_plan.md:244` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/sync_y3_plan.md` (351)<br>`specs/frt_sync.md` (2) | R-01, R-02, R-03, R-04 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The plan covers sync over a real network, with joining and leaving | `sub:docs` | Partial | F-002, F-004 | plans/sync_y3_plan.md:241, plans/sync_y3_plan.md:250 |
| R-02 | Acceptance criteria are kept, or the change is announced | `sub:docs` | Broken | F-001 | specs/frt_sync.md:347 |
| R-03 | Limits agree with each other | `sub:docs` | Broken | F-003 | plans/sync_y3_plan.md:64, plans/sync_y3_plan.md:217 |
| R-04 | Checks can run when the plan asks for them | `sub:docs` | Partial | F-005 | plans/sync_y3_plan.md:244, plans/sync_y3_plan.md:333 |

## 4. Canonical findings

### F-001 · Medium · Check for connections to third parties silently removed

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:docs` / R-02
- **Location:** `specs/frt_sync.md:347`

**Issue.** "A recording of the network shows no connection to a third party" disappears from the criterion. The message mentions only the move from laptops to Kubernetes. What remains is a test of settings and features, and one manual observation of 25 s. If a later iroh contacts a server by default, no check notices.

**Evidence.** specs/frt_sync.md:347 (before and after) → plans/sync_y3_plan.md:227 (settings only) → plans/sync_y3_plan.md:72 (observed once)

**Fix.** Restore the criterion; record the traffic in the test network and fail on any foreign address.

**Test.** Exactly that, with joining, sync and a reconnect.

**At HEAD.** Criterion still absent (specs/frt_sync.md:406). A word search for packet capture in crates and tests found nothing; the test network itself was not examined.

**Checked.** The diff of `specs/frt_sync.md` replaces "A recording of the network shows no connection to a third party" by a test on Kubernetes.

### F-002 · Medium · Leaving a space has no design and cannot work directly

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-01
- **Location:** `plans/sync_y3_plan.md:241`

**Issue.** `leave` is only a name in a list. A removal starts a new epoch, and its author creates the key. A device that removes itself would know the new key and not be shut out.

**Evidence.** plans/sync_y3_plan.md:241 → removal creates the key, plans/sync_y3_plan.md:186 → confirmed in plans/sync_y3_results.md:453 ("Not done: `Leave`")

**Fix.** The device sends a signed request, and an owner carries it out.

**Test.** After leaving, the device cannot decrypt a new change.

**At HEAD.** Fixed in phase G (plans/sync_y3_plan.md:315, plans/sync_y3_results.md:521)

### F-003 · Medium · Largest message exceeds the connection's memory limit

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-03
- **Location:** `plans/sync_y3_plan.md:217`

**Issue.** One message can have 4.5 MB, but at most 4 MB are received per connection, and "more is not read". The largest message never becomes complete, and sync of this space stands still.

**Evidence.** plans/sync_y3_plan.md:64 (4.5 MB) → plans/sync_y3_plan.md:217 (4 MB) → plans/sync_y3_plan.md:232 (the exit check demands both)

**Fix.** The limit must be at least the largest message.

**Test.** A message of the maximum size arrives.

**At HEAD.** Fixed in code (crates/frt-net/src/links.rs:110, `MAX_MESSAGE_BYTES`); the plan still says 4 MB (plans/sync_y3_plan.md:279)

### F-004 · Low · Join rules contradict each other on restart and requests

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `architecture` / `sub:docs` / R-01
- **Location:** `plans/sync_y3_plan.md:250`

**Issue.** Joining shall continue from the last saved part after a restart of either side, but the donor deletes its copy when the store opens. A stranger may send exactly one `JoinRequest`, but joining has two steps, look and join; the plan does not say that the second needs a new connection.

**Evidence.** plans/sync_y3_plan.md:188 → plans/sync_y3_plan.md:250; plans/sync_y3_plan.md:216 → plans/sync_y3_plan.md:248

**Fix.** Say that a restarted donor begins anew, and how the second step is sent.

**Test.** Restart the donor in the middle of a join.

**At HEAD.** The first is decided as "begins anew" (plans/sync_y3_results.md, phase B), but plans/sync_y3_plan.md:312 still promises either side; the second not checked

### F-005 · Low · Two checks of phase F cannot run as written

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:docs` / R-04
- **Location:** `plans/sync_y3_plan.md:244`

**Issue.** The exit check of F synchronizes two brokers over loopback, but contacts refuse loopback addresses. The list of checks also asks for `--test net-hostile` "from F", which only phase H builds.

**Evidence.** plans/sync_y3_plan.md:177 (loopback refused) → plans/sync_y3_plan.md:244; plans/sync_y3_plan.md:333 → plans/sync_y3_plan.md:259

**Fix.** Use another address of the computer in F, and write "from H".

**Test.** None needed.

**At HEAD.** Both acknowledged (plans/sync_y3_results.md:42, plans/sync_y3_results.md:485)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:docs`: F-001 (Check for connections to third parties silently removed)

**Tier 2: optional and polish (Medium, Low)**

- `sub:docs`: F-002 (Leaving a space has no design and cannot work directly); F-003 (Largest message exceeds the connection's memory limit)
- `dom:architecture`: F-004 (Join rules contradict each other on restart and requests)
- `dom:testing`: F-005 (Two checks of phase F cannot run as written)

## 6. High-leverage tests to add

traffic recording without foreign addresses; largest message over a real connection; donor restart during a join.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** nothing further.
