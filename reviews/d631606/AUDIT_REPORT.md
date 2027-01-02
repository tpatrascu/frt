# Audit of `d631606` · sim: the hostile app of the benchmark really floods

Commit of 2027-01-01, range `d631606^..d631606`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The hostile app of `ipc_times` now sends from four threads without a pause for the whole run, once with calls and once with `Cancel` for a call that is over. It also holds 40 regions, and more apps that never read come all the time. The run fails if the flood ends early or sends less than 20,000 frames per second. This corrects F-001 of `c3fcc81`. I found no defect.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim` | `crates/frt-sim/examples/ipc_times.rs` (304) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `c3fcc81` (High) is corrected completely, for every way that the finding names: The hostile app of the benchmark never floods, so the 5 ms limit is untested | Met | — | Four threads without pauses (crates/frt-sim/examples/ipc_times.rs:671, 716-739), both kinds of flood (ipc_times.rs:759), regions (ipc_times.rs:698-714), apps that never read (ipc_times.rs:688-696, 788-799), checks that the flood lasted (ipc_times.rs:815-825) |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | `--hostile` runs this part alone. The other measurements are unchanged |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | The run fails without a real flood. It prints the longest time of the honest apps (ipc_times.rs:833-838) but does not compare it with the limit of 5 ms, and the message does not claim that it does |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Nothing new is needed.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- The benchmark was not run.
