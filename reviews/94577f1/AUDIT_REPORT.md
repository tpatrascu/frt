# Audit of `94577f1` · Merge branch 'main' into worktree-u2-phases-a-e

Commit of 2026-12-30, range `94577f1^..94577f1` (merge of `9209d91` and `d58b757`; only the resolution of conflicts is audited, the merged commits have reports of their own). Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Low

The merge brings the UI service (U2 phases A to E) together with synchronization and the app library. The profiles `Ui` and `Sync` exist side by side, and all checks of the sandbox are kept. The input test now waits for what it needs instead of a fixed time. With that, it became a little weaker (F-001) and can hang (F-002).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The input test accepts shortcuts that a text field has used | `crates/frt-shell/tests/input.rs:655` |
| F-002 | Low | Two waiting loops in the input test have no time limit | `crates/frt-shell/tests/input.rs:744` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:merge` | `Cargo.lock` (0)<br>`Cargo.toml` (0)<br>`crates/frt-broker/build.rs` (1)<br>`crates/frt-broker/src/install.rs` (0)<br>`crates/frt-broker/src/lib.rs` (0)<br>`crates/frt-escape/src/main.rs` (1)<br>`crates/frt-launch/src/main.rs` (0)<br>`crates/frt-sandbox/src/bpf.rs` (7)<br>`crates/frt-sandbox/src/bwrap.rs` (1)<br>`crates/frt-sandbox/src/doc_check.rs` (0)<br>`crates/frt-sandbox/src/profiles.rs` (2)<br>`crates/frt-shell/tests/input.rs` (41)<br>`crates/frt-sim/Cargo.toml` (0)<br>`crates/frt-sim/src/main.rs` (3)<br>`crates/frt/tests/desk.rs` (1)<br>`plans/implementation_order.md` (1)<br>`specs/frt_sandbox.md` (0)<br>`specs/frt_ui.md` (0)<br>`tests/desk/run.sh` (1) | R-01, R-02, R-03 |

## 3. Requirement compliance matrix

Source: derived from the message of the merge, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Nothing of either parent is lost | `sub:merge` | Met | — | `frt-sim` has all 18 tests; `bwrap.rs` keeps the rule about folders that can be written, now for `/db` and `/sync` |
| R-02 | The sandbox profiles of the UI and of the sync service exist side by side | `sub:merge` | Met | — | crates/frt-sandbox/src/bwrap.rs (`build_args`), crates/frt-sandbox/src/profiles.rs, crates/frt-launch/src/main.rs:92 |
| R-03 | The input test waits for what it needs and still checks the same | `sub:merge` | Partial | F-001, F-002 | crates/frt-shell/tests/input.rs:654-658, 740-777 |

## 4. Canonical findings

### F-001 · Low · The input test accepts shortcuts that a text field has used

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:merge` / R-03
- **Location:** `crates/frt-shell/tests/input.rs:655`

**Issue.** Before the merge, the test demanded that the app hears of no key at all while the user writes into a field. Now it only refuses letters without Ctrl. If Ctrl+V in a field were also given to the app as a shortcut, the text would be pasted and the app would do something else as well, and the test would pass. The message names only the waiting time as a change.

**Evidence.** `assert!(pane.keys().is_empty())` was removed → `turn_for` checks `!is_letter || it.modifiers.ctrl()` → the test itself strikes Ctrl+V in the field (`strike_with_control(KEY_V)`)

**Fix.** Collect the keys during the writing and demand that the list is empty at the end, as before.

**Test.** Give Ctrl+V to the app on purpose; the test must fail.

**At HEAD.** Still present (crates/frt-shell/tests/input.rs:656).

### F-002 · Low · Two waiting loops in the input test have no time limit

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `test-gap` / `sub:merge` / R-03
- **Location:** `crates/frt-shell/tests/input.rs:744`

**Issue.** The test waits until the number of commits stays the same for 200 ms, and until the list stays at its place. Both loops have no end. If a mistake makes the window draw without a pause, the test hangs instead of failing with a message. The other new loops do have a limit (`LONG`).

**Evidence.** crates/frt-shell/tests/input.rs:741-751 (`loop` that ends only with `now == before`) → the same pattern below, "Until the app has heard of everything"

**Fix.** Add the same `assert!(Instant::now() < end)` as in the other loops.

**Test.** Let the test window ask for a new frame for ever; the test must fail within `LONG`.

**At HEAD.** Still present (crates/frt-shell/tests/input.rs:742).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (The input test accepts shortcuts that a text field has used); F-002 (Two waiting loops in the input test have no time limit)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This merge was audited by the orchestrator alone, without another reviewer: the lines that are in neither parent, the lines of a parent that were dropped, and the resulting code around them. Nothing was built or tested. The numbers in the slice map count only lines of the merge itself.

**Not verified:**

- Whether files without a text conflict still fit together. The later commits build on this state, but the merge itself was not built here.
- That the changed test is stable on a busy computer.
