# Audit of `48e6c11` · update sync stores plan

Commit of 2026-12-23, range `48e6c11^..48e6c11`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium

The commit adapts the plan and the specifications to a newer fdb with rights for users. The statements about fdb that I compared with fdb `7017bb2` are right. Two gaps remain. One app can use the whole memory for live views (F-001), which is fixed today. A derived database keeps its data after its right was taken away, as long as nobody changes the original (F-002). This is still open, but not built.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | One app can use up the memory for all live views | `specs/frt_store.md:265` |
| F-002 | Medium | Taking away a right has no effect while the original is quiet | `specs/frt_store.md:327` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/sync_two_stores_plan.md` (27)<br>`specs/frt_design_v1.md` (49)<br>`specs/frt_ipc.md` (1)<br>`specs/frt_server.md` (2)<br>`specs/frt_store.md` (66)<br>`specs/frt_sync.md` (4)<br>`specs/frt_ui.md` (4) | R-01, R-02, R-03 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | claims about fdb hold | `sub:docs` | Met | — | The budget for views, the limits for index keys, `set_user`, `check_zset`, `Withheld`, the effect of `change_rights` on views and the ten commits match fdb `7017bb2` |
| R-02 | revoking takes effect at once | `sub:docs` | Partial | F-002 | Live queries end before the rights change (specs/frt_store.md:67-69), but a derived database waits for an event (:327) |
| R-03 | live views bounded per app | `sub:docs` | Partial | F-001 | The limit is named, but left open (specs/frt_store.md:44, :265) |

## 4. Canonical findings

### F-001 · Medium · One app can use up the memory for all live views

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-03
- **Location:** `specs/frt_store.md:265`

**Issue.** All apps share one budget for live views, and fdb does not divide it. With the usual settings, it is enough for four views, while each app may have 100 live queries. The commit defines no share for an app. The first app that opens four queries leaves nothing for the others.

**Evidence.** specs/frt_store.md:44 (256 MiB, each view reserves 64 MiB) → :264 (100 live queries per app) → :265 (open, fdb does not divide it). fdb `7017bb2`, docs/OPERATIONS.md:613 confirms that the budget is reserved and shared.

**Fix.** Give each app a pool of its own. A view above it ends only live queries of this app.

**Test.** One app opens live queries until it gets an error. A second app must still be able to open one.

**At HEAD.** Fixed in `09390a5` (`in_memory_view_user_budget_bytes`, 64 MiB for each app, specs/frt_store.md:375).

### F-002 · Medium · Taking away a right has no effect while the original is quiet

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:docs` / R-02
- **Location:** `specs/frt_store.md:327`

**Issue.** The source of the store checks the rights for every event, after it has read it. If nobody changes the original, no event comes. The derived database then stays readable without a limit, although its app has lost the right. The design says that losing a right takes effect at once.

**Evidence.** specs/frt_store.md:327 and specs/frt_design_v1.md:343 (the copy stays as it is until fdb ends the subscription) against specs/frt_design_v1.md:892 (rule P6). The source of fdb does it better: src/ingest/source.rs:476-490 at `7017bb2` checks the rights after each wait, also if no event came. The specification drops that.

**Fix.** Check after each wait too. When the store changes the rights of an app, it also ends all subscriptions of this app.

**Test.** Take away the right while the original is idle. Within a second, the store of the copy must hear of it and remove the copy.

**At HEAD.** Still present (specs/frt_store.md:461). Derived databases are not built.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-002 (Taking away a right has no effect while the original is quiet)

Nothing to do at HEAD: F-001

## 6. High-leverage tests to add

- Change the rights of one app while another app shares its view. The second one must lose no change and get no row that it may not read.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- specs/frt_store.md:69 ends the live queries of an app before its rights change. It does not say that new ones are refused in between. Views are not shared between apps any more, so this does not matter today.
- The link to the improvements of fdb points to a file that fdb got four minutes after this commit. It is not part of `7017bb2`.
