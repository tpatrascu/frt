# Audit of `5d55d22` · specs: live_query! checks keys, the store merges changes by the whole row

Commit of 2026-12-26, range `5d55d22^..5d55d22`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Low

The commit moves the check of keys from the store to `live_query!` and describes that the store merges changes by the whole row. The store spec, the runtime design and the plan for the app library describe the same division, and it follows D4 of the plan for live queries. Two details of the new rules in the plan do not work as written: the rule for one table has no case for `SELECT DISTINCT` (F-001), and the rule against endless snapshots misses large snapshots (F-002). The code that came later does both correctly. Only the text of the plans is still wrong today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The rule for keys refuses the right key of a `SELECT DISTINCT` | `plans/app_a1_plan.md:170` |
| F-002 | Low | A wrong key in a large snapshot would cause endless new snapshots | `plans/app_a1_plan.md:130` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/app_a1_plan.md` (21)<br>`specs/frt_design_v1.md` (4)<br>`specs/frt_store.md` (17) | R-01 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Specs and plan describe the same division of work | `sub:docs` | Met | F-001, F-002 | specs/frt_store.md:88-90 and 150-158, specs/frt_design_v1.md:500 and plans/app_a1_plan.md:166-175 agree with D4 in plans/store_s2_plan.md:119 |

## 4. Canonical findings

### F-001 · Low · The rule for keys refuses the right key of a `SELECT DISTINCT`

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:docs` / R-01
- **Location:** `plans/app_a1_plan.md:170`

**Issue.** For a query over one table without `GROUP BY`, the plan accepts a key only if it contains the primary key or a `UNIQUE`. `SELECT DISTINCT owner FROM tasks WHERE space = $space` falls under this rule. Its only sensible key is `(owner)`, which is unique because of `DISTINCT`. But the rule refuses it, and the result contains no primary key that the developer could use instead. Such a query is meant to work, because D1 of the plan for live queries names `DISTINCT` as a use for views. The row for everything else would accept it, but the first row matches before.

**Evidence.** plans/app_a1_plan.md:166-175 has no row for `DISTINCT`. plans/store_s2_plan.md:116 and the exit check at line 166 expect live queries with `DISTINCT`.

**Fix.** Add a row: with `DISTINCT`, the key is unique if it contains all columns of the result that are not fixed. With `DISTINCT ON`, it needs the columns named there.

**Test.** `SELECT DISTINCT list, title FROM tasks` with `key: (list, title)` must compile, and with `key: (list)` it must not.

**At HEAD.** The text is still the same (plans/app_a1_plan.md:170). The code does it right since `d502054` (crates/frt-app-schema/src/key.rs:91-98 and 128-130).

### F-002 · Low · A wrong key in a large snapshot would cause endless new snapshots

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:docs` / R-01
- **Location:** `plans/app_a1_plan.md:130`

**Issue.** The plan wants a wrong key to end the query, so that the app does not ask for snapshots again and again. But it ends the query only if the second row with the same key is in a `Snapshot`. In a `Delta`, the table asks for a new snapshot. According to the plan for live queries, a large snapshot continues as a `Delta`. So if a join with a wrong key has its first repeated key in the second part, the app asks for a new snapshot, gets the same parts, and asks again without end. Each round reads up to 16 MiB in the store.

**Evidence.** plans/app_a1_plan.md:130 distinguishes only `Delta` and `Snapshot`. plans/store_s2_plan.md:158 says about `Delta`: "A large snapshot continues like this".

**Fix.** Say that all parts of a snapshot count as the snapshot, and give the later parts a kind of their own.

**Test.** A join whose result needs two parts and repeats a key only in the second one must end the query after one snapshot.

**At HEAD.** The text is still the same in both plans (plans/app_a1_plan.md:130, plans/store_s2_plan.md:160). The code does it right: `Change::Snapshot` holds all batches since `5c73eee`, and `5a9e716` added the kind `More` for later parts (crates/frt-app/src/live.rs:621-634).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:docs`: F-001 (The rule for keys refuses the right key of a `SELECT DISTINCT`); F-002 (A wrong key in a large snapshot would cause endless new snapshots)

## 6. High-leverage tests to add

- None beyond those of F-001 and F-002. The commit changes only documents.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- For F-002: I read "continues like this" in the plan for live queries as the kind `Delta` on the wire. The author may have meant that the library joins the parts first, as the code does today.
