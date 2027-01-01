# Audit of `64a2ab9` · add specs/improvements_for_fdb2.md

Commit of 2026-12-27, range `64a2ab9^..64a2ab9`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 1 Low

The document lists nine changes in the store and in synchronization for the next part of the improvements of fdb, each with what it needs and when it is done. The memory for live views that all apps share can be used up by four apps (F-001). This was built like that.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Four apps can use up the live views of all others | `specs/improvements_for_fdb2.md:55` |
| F-002 | Low | The text counts three automatic improvements and names four | `specs/improvements_for_fdb2.md:22` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `specs/improvements_for_fdb2.md` (228) | R-01, R-02, R-03 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Each proposal names what it needs from fdb and when it is done | `sub:docs` | Met | — | nine sections with "Depends on" and "Done when" |
| R-02 | Limits hold between hostile apps | `sub:docs` | Partial | F-001 | specs/improvements_for_fdb2.md, section 2 |
| R-03 | References are valid | `sub:docs` | Met | — | 68 links and anchors, none broken |

## 4. Canonical findings

### F-001 · Medium · Four apps can use up the live views of all others

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-02
- **Location:** `specs/improvements_for_fdb2.md:55`

**Issue.** The proposal gives each app at most 64 MiB for its live views and all apps together about 256 MiB. Four hostile apps, or one publisher with four apps, open live queries until each has its 64 MiB. Every other app then gets `Busy` for a new live query, as long as the four go on. No share is reserved for an app. The same section wants tests that no app learns of the use of others, but a `Busy` that depends on this use says so.

**Evidence.** section 2, "Change in FRT", number 3 (shared limit "e.g., 256 MiB", 64 MiB for each user) → number 1 (`GlobalViewPool => Answer::Busy`)

**Fix.** Reserve a small part for each app that is running, for example 4 MiB, and share only the rest. 20 usual queries need about 3 MB. Or give up the largest views of the largest app first.

**Test.** Four apps fill their 64 MiB. A fifth one must still open 20 small live queries.

**At HEAD.** Still present (crates/frt-store/src/store.rs:170-171, crates/frt-store/src/answer.rs:71). The results of part C describe that a query got `Busy`.

### F-002 · Low · The text counts three automatic improvements and names four

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:docs` / R-01
- **Location:** `specs/improvements_for_fdb2.md:22`

**Issue.** "Three improvements take effect automatically" is followed by FI-30, FI-32, FI-36 and FI-37. Somebody who checks them after an update could leave one out.

**Fix.** Write "four".

**At HEAD.** Still present (specs/improvements_for_fdb2.md:22).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (Four apps can use up the live views of all others)
- `sub:docs`: F-002 (The text counts three automatic improvements and names four)

## 6. High-leverage tests to add

Four apps that fill their share next to a normal one, as in F-001.

## 7. Validation results and unverified areas

This commit was audited by the orchestrator alone, because it is small: the complete diff, the places that it refers to, and all links and anchors in the changed documents, which a script checked. Nothing was built or tested.

**Not verified:**

- The statements about fdb part 6, which was not built then.
