# Audit of `11839b5` · broker b3 phase E: limits, background and memory pressure

Commit of 2026-12-27, range `11839b5^..11839b5`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 1 Low

Limits for memory, the weight of hidden apps and the watching of memory pressure work as planned. If several apps are hidden at once while memory is very low, each of them ends the next one, without the planned pause of 2 s (F-001). This is still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Hiding several apps with little memory ends all of them | `crates/frt-broker/src/serve.rs:1312` |
| F-002 | Low | Doc comment of validate_state now describes a constant | `crates/frt-broker/src/state.rs:184` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+frt-package+frt-sandbox` | `crates/frt-broker/interfaces/broker.frt` (8)<br>`crates/frt-broker/src/bin/frt-b1-app.rs` (23)<br>`crates/frt-broker/src/install.rs` (43)<br>`crates/frt-broker/src/lib.rs` (7)<br>`crates/frt-broker/src/life.rs` (49)<br>`crates/frt-broker/src/offer.rs` (28)<br>`crates/frt-broker/src/pressure.rs` (175)<br>`crates/frt-broker/src/process.rs` (36)<br>`crates/frt-broker/src/serve.rs` (105)<br>`crates/frt-broker/src/state.rs` (24)<br>`crates/frt-broker/tests/b3.rs` (306)<br>`crates/frt-broker/tests/life.rs` (64)<br>`crates/frt-broker/tests/state_and_grants.rs` (59)<br>`crates/frt-package/src/manifest.rs` (2)<br>`crates/frt-package/tests/manifest.rs` (21)<br>`crates/frt-sandbox/src/systemd.rs` (17) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:docs` (low risk) | `plans/broker_b3_results.md` (47)<br>`specs/frt_broker.md` (6) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/broker_b3_plan.md, section "9. E — Limits, background and memory pressure", as of 11839b5^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **State:** `AppRecord` gets `limits: AppLimits?` with memory (64 MiB to 16 GiB), threads (8 to 1,024) and weight (1 to 100). Values outside are refused when writing and when reading. `InstalledApp` gets `allow_background`. The choices of an offer contain it next to `allow_jit`. | `sub:frt-broker+frt-package+frt-sandbox` | Met | — | crates/frt-broker/src/state.rs:186-201, 260; crates/frt-broker/interfaces/broker.frt:21, 36; crates/frt-broker/src/offer.rs:225-232, 285-296 |
| R-02 | `set_limits(app, limits)` on the worker, applied as in [D12]. | `sub:frt-broker+frt-package+frt-sandbox` | Met | — | crates/frt-broker/src/install.rs:479-488, 438 |
| R-03 | **With the right `background`,** a hidden app gets no `Suspend` and the weight 10, or its own if that is lower. Visible again: its normal weight. | `sub:frt-broker+frt-package+frt-sandbox` | Met | — | crates/frt-broker/src/life.rs:390-399, crates/frt-broker/src/serve.rs:1337-1350 |
| R-04 | **Memory pressure:** `pressure.rs` registers a trigger on `/proc/pressure/memory` while at least one app is frozen, and removes it afterwards. Then the kernel has nothing to watch while no app is hidden. | `sub:frt-broker+frt-package+frt-sandbox` | Met | — | crates/frt-broker/src/serve.rs:1368-1382, pressure.rs `watch` |
| R-05 | **At an event,** the broker ends the app that was hidden longest, with the reason `MemoryNeeded`. The next one ends only at the next event, so after 2 s at the earliest. Visible apps, apps in the background and stores are never ended this way. | `sub:frt-broker+frt-package+frt-sandbox` | Broken | F-001 | order and reason are right, but the 2 s spacing does not hold on the second path |
| R-06 | **Find the threshold:** start with 10% (200 ms in 2 s). Create real pressure inside a scope with a memory limit, and test the reaction in the broker with a trigger on this scope. **Never fill the memory of the whole computer for this.** | `sub:frt-broker+frt-package+frt-sandbox` | Met | — | changed to 1% plus a check of available memory, explained in the results |
| R-07 | Check once whether `systemctl --user daemon-reload` changes a written weight or a frozen group. If so, use `systemctl --user set-property --runtime` for the weight and note the cost. | `sub:frt-broker+frt-package+frt-sandbox` | Met | — | crates/frt-sandbox/src/systemd.rs:460, crates/frt-broker/src/process.rs:228-242 |
| R-08 | Exit check: A background app and a visible one that both compute on one processor share it about 1 to 10. An app over its memory limit ends with `OutOfMemory` and is not restarted, and the others go on. With three frozen apps and two pressure events, exactly the two longest hidden ones end, in the right order. | `sub:frt-broker+frt-package+frt-sandbox` | Met | — | crates/frt-broker/tests/b3.rs:1223, 1265, 1329 |
| R-09 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 11839b5^:plans/broker_b3_plan.md`) | `sub:frt-broker+frt-package+frt-sandbox` | Partial | F-001 | "One app ends each time" is true per check, but not for apps hidden together |

## 4. Canonical findings

### F-001 · Medium · Hiding several apps with little memory ends all of them

- **Severity / Confidence / Category / Slice / Req:** Medium / Confidence / `bug` / `sub:frt-broker+frt-package+frt-sandbox` / R-05
- **Location:** `crates/frt-broker/src/serve.rs:1312`

**Issue.** With less than 5% available, every `Freeze` ends one app, without any spacing. A user switches the workspace and hides 10 apps that all reach the 100 ms deadline. In one `tick_apps` pass, app 1 is frozen and killed. App 2 is frozen next. The memory of app 1 is not yet free, so `/proc/meminfo` is still low and app 2 is killed too, and so on. All 10 can end within about a millisecond, although one might have been enough. The plan says the next one ends "after 2 s at the earliest". Until A3, an ended app loses what is on its screen.

**Evidence.** crates/frt-broker/src/serve.rs:1413-1415 (loop over due apps) → 1312 Freeze → 1361 free_memory_if_very_low → crates/frt-broker/src/pressure.rs:116 is_very_low → 1353 free_memory → 1391 kill_app (does not wait for the end)

All places: crates/frt-broker/src/serve.rs:1312-1314 (also 1053)

**Fix.** Keep the time of the last `MemoryNeeded` kill and skip both paths for 2 s, or until that process has ended and memory was read again.

**Test.** With the fake meminfo at 4%, hide five `saving never` apps together. Exactly one ends within the first 2 s.

**At HEAD.** Still present (crates/frt-broker/src/serve.rs:1582-1584, 1290, 1630)

**Checked.** `Freeze` calls `free_memory_if_very_low` for each due app in one pass (serve.rs:1413, 1314), `kill_app` does not wait (serve.rs:1390), and nothing remembers the time of the last kill.

### F-002 · Low · Doc comment of validate_state now describes a constant

- **Severity / Confidence / Category / Slice / Req:** Low / Confidence / `architecture` / `sub:frt-broker+frt-package+frt-sandbox` / —
- **Location:** `crates/frt-broker/src/state.rs:184`

**Issue.** The new constants were inserted between `validate_state` and its doc comment. The docs now say that `APP_MEMORY` validates the state, and the function has none.

**Evidence.** crates/frt-broker/src/state.rs:184-186, function at 203

All places: crates/frt-broker/src/state.rs:184-186

**Fix.** Move the first line back above `validate_state`.

**Test.** None needed.

**At HEAD.** Still present (crates/frt-broker/src/state.rs, above `APP_MEMORY`)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker+frt-package+frt-sandbox`: F-001 (Hiding several apps with little memory ends all of them)
- `dom:architecture`: F-002 (Doc comment of validate_state now describes a constant)

## 6. High-leverage tests to add

1. The five-apps test from A. The existing test (crates/frt-broker/tests/b3.rs:1421) hides and starts apps one after another, so it cannot catch this.
2. Several apps starting quickly at 4% available: at most one hidden app ends per 2 s.
3. Hide and show a background app quickly while the worker is busy with `accept`. Its weight must end at 100.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- crates/frt-broker/src/process.rs:228-242: if an app is shown during the roughly 8 ms in which `systemctl set-property` writes the old weight, systemd may overwrite the new one until the worker handles the next `KeepWeight`. This depends on systemd's timing, which I did not test.
- The measured thresholds, the ratio of 10.4 to 1 and the wakeup counts.
