# Audit of `4b9a39b` · docs: how long honest apps wait during a real flood

Commit of 2027-01-01, range `4b9a39b^..4b9a39b`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The commit adds a table with the waiting times of honest apps during a real flood and changes the verdict in the table of limits. The new numbers fit the benchmark of `d631606`, and the verdict says openly that the limit is not shown to be met. The old paragraph above still claims something that never happened, and the new text does not say everything that the hostile app does F-001. This is still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The text still claims `Busy` answers that never came | `plans/ipc_results.md:169` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/ipc_results.md` (9) | R-01 |

## 3. Requirement compliance matrix

Source: the message of the commit.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | The numbers in `plans/ipc_results.md` say what the benchmark of `d631606` measures, and how | Partial | F-001 | The columns, the kinds of flood and the option `--quick` match crates/frt-sim/examples/ipc_times.rs:756-838 of `d631606`. The description of the old and the new load is not exact |

## 4. Canonical findings

### F-001 · Low · The text still claims `Busy` answers that never came

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:docs` / R-01
- **Location:** `plans/ipc_results.md:169`

**Issue.** The paragraph says that the hostile app "blasts 40-call bursts (`Busy`)". F-001 of `c3fcc81` showed that `Busy` never occurs in these runs. The new sentence below says that the hostile app waited for its answers. In fact, it slept for 200 µs and 400 ms between its calls. The new text also leaves out that the flooding app holds 40 regions, and that more apps that never read come during the whole run. So a reader cannot tell what the two rows of numbers measure.

**Evidence.** plans/ipc_results.md:169 (the old claim), 177 (the new sentence). crates/frt-sim/examples/ipc_times.rs:698-714 and 788-799 show the regions and the further apps.

**Fix.** Correct the old paragraph, and describe the new load in one sentence with its four threads, its regions and the apps that never read.

**Test.** None. This is text.

**At HEAD.** Still present (plans/ipc_results.md:169, 177).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:docs`: F-001 (The text still claims `Busy` answers that never came)

## 6. High-leverage tests to add

- Nothing new is needed.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- The numbers were not measured again. `reviews/REMEDIATION_STATE.md` names another run with 90,827 and 234,901 frames per second, about half of those in the table. So the values depend much on the load of the computer.
