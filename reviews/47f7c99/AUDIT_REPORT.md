# Audit of `47f7c99` · ui u2 phase H: screen readers

Commit of 2026-12-31, range `47f7c99^..47f7c99`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 6 Medium, 1 Low

Screen readers can read windows, tabs, questions and the rows of apps, and can press things, and nothing is described without a reader. A second press can answer the next question, which the user has not heard yet (F-001). Correct apps can fall silent for the reader until it is switched off and on (F-002, F-003). The text about safety claims more than is true: over its bus, the UI service can reach the other programs that support screen readers (F-005). Since this commit, two scripts for planted mistakes do not work (F-006). All findings are still in the code of today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A press on one question can answer the next one | `crates/frt-shell/src/access.rs:285` |
| F-002 | Medium | Focus in a far row silences the whole pane | `crates/frt-ui/src/list.rs:1367` |
| F-003 | Medium | One refused update silences a pane for good | `crates/frt-ui/src/remote.rs:552` |
| F-004 | Medium | Limits for app trees bound neither time nor memory | `crates/frt-shell/src/elements.rs:156` |
| F-005 | Medium | The bus of screen readers does reach other programs | `crates/frt-broker/src/reader.rs:3` |
| F-006 | Medium | Both scripts that plant mistakes cannot build their copies anymore | `crates/frt-test/tests/mistakes.py:171` |
| F-007 | Low | A lost connection to the reader is not replaced | `crates/frt-broker/src/reader.rs:52` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+frt-shell+frt-ui+glue-bundle` | `crates/frt-broker/Cargo.toml` (2)<br>`crates/frt-broker/interfaces/shell.frt` (4)<br>`crates/frt-broker/src/bin/frt-b4-shell.rs` (24)<br>`crates/frt-broker/src/lib.rs` (1)<br>`crates/frt-broker/src/reader.rs` (162)<br>`crates/frt-broker/src/shell.rs` (50)<br>`crates/frt-broker/tests/shell.rs` (138)<br>`crates/frt-shell/Cargo.toml` (5)<br>`crates/frt-shell/interfaces/pane.frt` (121)<br>`crates/frt-shell/src/access.rs` (686)<br>`crates/frt-shell/src/chrome.rs` (31)<br>`crates/frt-shell/src/elements.rs` (434)<br>`crates/frt-shell/src/input.rs` (2)<br>`crates/frt-shell/src/lib.rs` (2)<br>`crates/frt-shell/src/prompt.rs` (56)<br>`crates/frt-shell/src/service.rs` (57)<br>`crates/frt-shell/tests/elements.rs` (515)<br>`crates/frt-shell/tests/reader/mod.rs` (277)<br>`crates/frt-shell/tests/readers.rs` (531)<br>`crates/frt-shell/tests/remote.rs` (8)<br>`crates/frt-ui/src/access.rs` (344)<br>`crates/frt-ui/src/frame.rs` (84)<br>`crates/frt-ui/src/host.rs` (54)<br>`crates/frt-ui/src/lib.rs` (1)<br>`crates/frt-ui/src/list.rs` (155)<br>`crates/frt-ui/src/remote.rs` (61)<br>`Cargo.toml` (7)<br>`crates/frt-sandbox/src/doc_check.rs` (10)<br>`crates/frt-sandbox/src/profiles.rs` (7)<br>`crates/frt/Cargo.toml` (2)<br>`crates/frt/tests/desk.rs` (102)<br>`tests/desk/run.sh` (4) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:deps` (low risk) | `Cargo.lock` (630)<br>`third_party/accesskit_unix/Cargo.toml` (30)<br>`third_party/accesskit_unix/README.md` (26)<br>`third_party/accesskit_unix/src/adapter.rs` (270)<br>`third_party/accesskit_unix/src/atspi/bus.rs` (527)<br>`third_party/accesskit_unix/src/atspi/interfaces/accessible.rs` (246)<br>`third_party/accesskit_unix/src/atspi/interfaces/action.rs` (51)<br>`third_party/accesskit_unix/src/atspi/interfaces/application.rs` (39)<br>`third_party/accesskit_unix/src/atspi/interfaces/cache.rs` (381)<br>`third_party/accesskit_unix/src/atspi/interfaces/component.rs` (76)<br>`third_party/accesskit_unix/src/atspi/interfaces/document.rs` (60)<br>`third_party/accesskit_unix/src/atspi/interfaces/editable_text.rs` (52)<br>`third_party/accesskit_unix/src/atspi/interfaces/hyperlink.rs` (63)<br>`third_party/accesskit_unix/src/atspi/interfaces/image.rs` (50)<br>`third_party/accesskit_unix/src/atspi/interfaces/mod.rs` (47)<br>`third_party/accesskit_unix/src/atspi/interfaces/selection.rs` (82)<br>`third_party/accesskit_unix/src/atspi/interfaces/text.rs` (163)<br>`third_party/accesskit_unix/src/atspi/interfaces/value.rs` (49)<br>`third_party/accesskit_unix/src/atspi/mod.rs` (13)<br>`third_party/accesskit_unix/src/atspi/object_address.rs` (45)<br>`third_party/accesskit_unix/src/atspi/object_id.rs` (79)<br>`third_party/accesskit_unix/src/context.rs` (269)<br>`third_party/accesskit_unix/src/executor.rs` (58)<br>`third_party/accesskit_unix/src/lib.rs` (15)<br>`third_party/accesskit_unix/src/util.rs` (31) | claims and pins |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/ui_u2_plan.md` (2)<br>`plans/ui_u2_results.md` (83)<br>`specs/frt_sandbox.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ui_u2_plan.md, section "12. H — Screen readers", as of 47f7c99^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Change `accesskit_unix` ([D6]): it gets both connections from outside. The broker opens them and watches `org.a11y.Status`. Only while a screen reader is active do apps get `AccessWanted(true)`. | `sub:frt-broker+frt-shell+frt-ui+glue-bundle` | Partial | F-007 | crates/frt-broker/src/reader.rs:52-66, crates/frt-broker/src/shell.rs:349-376 |
| R-02 | The tree of an app comes through a buffer. We check its size, the numbers and that it has no circles, and hang it below the node of its pane. An app cannot give its nodes the names of ours. | `sub:frt-broker+frt-shell+frt-ui+glue-bundle` | Partial | F-002, F-003, F-004 | crates/frt-shell/src/elements.rs:165-247 |
| R-03 | The parts that we draw ourselves (tabs, status, prompts) have a tree too, from Masonry. | `sub:frt-broker+frt-shell+frt-ui+glue-bundle` | Met | F-001 | crates/frt-shell/src/access.rs:135-327 |
| R-04 | Actions such as "press" go back to the app like a click. | `sub:frt-broker+frt-shell+frt-ui+glue-bundle` | Partial | F-001, F-002 | crates/frt-shell/src/access.rs:580-666 |
| R-05 | Exit check: A test program asks the desktop's interface for screen readers and finds window, tab, pane, list and row 9,000 by its name, presses its button, and the command arrives. Without a screen reader, no tree is made. | `sub:frt-broker+frt-shell+frt-ui+glue-bundle` | Met | — | crates/frt-shell/tests/readers.rs:157-213, 505-531 |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 47f7c99^:plans/ui_u2_plan.md`) | `sub:frt-broker+frt-shell+frt-ui+glue-bundle` | Partial | F-004, F-005 | plans/ui_u2_results.md:414, 419 |

## 4. Canonical findings

### F-001 · Medium · A press on one question can answer the next one

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-broker+frt-shell+frt-ui+glue-bundle` / R-03, R-04
- **Location:** `crates/frt-shell/src/access.rs:285`

**Issue.** The dialog always has the number 0, and its texts and buttons are numbered by position. Two installation questions wait. The user presses "Allow" for A through the screen reader, and B takes its place with the same element for "Allow" and the same focus. So no focus change is sent, only changed names. If the user presses again after 0.5 s because nothing seemed to happen, B is installed without having been heard. `was_read()` even removes the rule that everything must have been seen. The same danger was handled for lines of a page (599-609), but not here.

**Evidence.** `on_prompt` replaces A by B (crates/frt-shell/src/asking.rs:32-35) → same ids and focus (crates/frt-shell/src/access.rs:285, 288, 291) → a focus update is sent only if the id differs (450) → `act_on_ours` calls `was_read` and `press_prompt` without a comparison (592-598) → `press` returns `yes()` (crates/frt-shell/src/prompt.rs:468-482, 624-626).

All places: crates/frt-shell/src/access.rs:285-291

**Fix.** Put the number of the question into the ids, or keep it with the heard elements and compare it on each press.

**Test.** Hear "Allow" of question 7, replace it by question 8, wait 1 s, press the old element; there must be no answer.

**At HEAD.** Still present (same lines)

**Checked.** The dialog always has the number 0 (access.rs:285), and a press is passed on without comparing the question (access.rs:592-598). For lines of a page, the same code does compare what was heard (access.rs:599-609). The new question is inactive for half a second. What a reader says when only the names change was not tried.

### F-002 · Medium · Focus in a far row silences the whole pane

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker+frt-shell+frt-ui+glue-bundle` / R-02, R-04
- **Location:** `crates/frt-ui/src/list.rs:1367`

**Issue.** At most 10,000 rows are described. With 20,000 rows, the user focuses a field in row 5 and scrolls to row 12,000. The described rows then start at 5,000. The focused row stays alive outside the view, but is filtered out, while the update still names it as focus. The UI service refuses the update, and the app stops describing itself (see F-007-003).

**Evidence.** Pinned row (crates/frt-ui/src/list.rs:1141-1165) → filter (1367-1371) → `focus: update.focus.0` (crates/frt-ui/src/access.rs:263) → "the focus is on something that is not there" (crates/frt-shell/src/elements.rs:232-234) → crates/frt-ui/src/remote.rs:548-554.

All places: crates/frt-ui/src/list.rs:1367-1371

**Fix.** Always describe the pinned row, or name the list as focus if the focused element is not told.

**Test.** Exactly this sequence, then find a visible row by name.

**At HEAD.** Still present (same lines)

**Checked.** The rows are filtered to the described part (list.rs:1370), and the focus is sent as it is (access.rs:263). The other side refuses a focus that is not among the elements (elements.rs:232).

### F-003 · Medium · One refused update silences a pane for good

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:frt-broker+frt-shell+frt-ui+glue-bundle` / R-02
- **Location:** `crates/frt-ui/src/remote.rs:552`

**Issue.** The contract says that after a refusal the old elements stay, and that the next update has to have all of them (crates/frt-shell/interfaces/pane.frt:295-297). The app never sends that next update, so the reader keeps reading old text until it is switched off and on. This also happens to correct apps: "it changes too often" with a large tree at a high frame rate, or 10,000 rows with long texts that exceed 16 MiB.

**Evidence.** `has_time` or `apply` refuses (crates/frt-shell/src/service.rs:1280-1294) → `say` calls `describe(false)` (crates/frt-ui/src/remote.rs:554) → nothing calls `describe(true)` until the next `AccessWanted`.

All places: crates/frt-ui/src/remote.rs:552-554

**Fix.** Try again after a short time with a complete tree, and with fewer rows if it was too large.

**Test.** Refuse one update, then expect a complete one and the current text.

**At HEAD.** Still present (same lines)

**Checked.** After a refusal, `say` calls `describe(false)` (remote.rs:554), and only the next `AccessWanted` turns it on again. The interface describes another way: the next update has to have all elements (pane.frt:295-296).

### F-004 · Medium · Limits for app trees bound neither time nor memory

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-broker+frt-shell+frt-ui+glue-bundle` / R-02
- **Location:** `crates/frt-shell/src/elements.rs:156`

**Issue.** An update is charged by the size of the tree that is already there plus 1,000, before it is looked at. A hostile app with an empty tree can send up to 3,000 updates of 16 MiB per second. Each is copied and decoded in the only thread of the UI service, and then refused. Refusals are not counted, although those of commits are. Accepted values of up to 64 KiB for each of 20,000 elements can also add up to about 1.3 GB, against a memory limit of 2 GiB for the service. All windows can stall, or the UI service is killed, while a reader is active. Line 419 of the results claims a limit of what the library can look at in time.

**Evidence.** `has_time` (crates/frt-shell/src/service.rs:1280) → copy (1290) → decode and apply (1291) → refusal without a count (1294); value limit crates/frt-shell/src/elements.rs:19-23; service limit crates/frt-broker/src/shell.rs:42-46.

All places: crates/frt-shell/src/elements.rs:156-162

**Fix.** Charge bytes and changed elements before copying, count refusals as commits do, and limit the total text of a pane.

**Test.** 16 MiB of invalid updates in a loop while the latency of another pane is measured. The present test changes one element per update (crates/frt-shell/tests/elements.rs:484-501).

**At HEAD.** Still present (same lines)

**Checked.** `has_time` counts the elements that are already there plus 1,000 (elements.rs:160), and the copy of up to 16 MiB is made after that (service.rs:1290). The amounts were calculated from the limits and not measured.

### F-005 · Medium · The bus of screen readers does reach other programs

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-broker+frt-shell+frt-ui+glue-bundle` / R-06
- **Location:** `crates/frt-broker/src/reader.rs:3`

**Issue.** The comment says that the UI service gets nothing from which it could reach other programs, and the results say that no other service of the desktop is in reach (plans/ui_u2_results.md:414). On this bus every client may send to every other one: the standard configuration on this computer allows all destinations and names. A taken-over UI service could read and press things in every accessible program while a reader is active.

**Evidence.** `connect` gives a plain connection (crates/frt-broker/src/reader.rs:108-120) → passed on as it is (crates/frt-broker/src/shell.rs:349-359) → /usr/share/defaults/at-spi2/accessibility.conf:15, 22.

All places: crates/frt-broker/src/reader.rs:3-4

**Fix.** Describe the risk correctly in the comment, the results and specs/frt_sandbox.md:93, or put a filter between them.

**Test.** From the given connection, call a second accessible program; the result has to match the text.

**At HEAD.** Still present (same lines)

**Checked.** The connection is passed on without a filter (reader.rs:108-120). The configuration of this bus on this computer allows messages to all destinations. The results claim that "no other service of the desktop is in reach".

### F-006 · Medium · Both scripts that plant mistakes cannot build their copies anymore

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:frt-test` / —
- **Location:** `crates/frt-test/tests/mistakes.py:171`

**Issue.** Since this commit, the workspace needs `third_party/accesskit_unix` (Cargo.toml). Two scripts copy only `Cargo.toml`, `Cargo.lock`, `crates` and `specs`: this one and crates/frt-broker/tests/b3/mistakes.py:179. Cargo cannot load the workspace in such a copy, so no planted mistake can be checked, and also the unchanged copy fails.

**Evidence.** Cargo.toml `accesskit_unix = { path = "third_party/accesskit_unix" }` → used by crates/frt-shell → `cargo` in the copy ends with "no matching package named `accesskit_unix` found".

**Fix.** Copy `third_party` as well in both scripts, or copy whatever git knows.

**Test.** The check of the unchanged copy, which both scripts have, in the regular checks.

**At HEAD.** Still present (crates/frt-test/tests/mistakes.py:171, crates/frt-broker/tests/b3/mistakes.py:179)

**Checked.** This was tried on a copy of the sources of today outside of the repository. `cargo metadata` ends with an error without `third_party`, and succeeds with it.

### F-007 · Low · A lost connection to the reader is not replaced

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-broker+frt-shell+frt-ui+glue-bundle` / R-01
- **Location:** `crates/frt-broker/src/reader.rs:52`

**Issue.** After any error on its bus, the library drops the connection and only prints it. The broker gives a new one only if `PropertiesChanged` arrives and the address is different. If the bus starts again at the same address, FRT stays silent until the reader is switched off and on.

**Evidence.** third_party/accesskit_unix/src/context.rs:164-167 → no message to the broker; crates/frt-broker/src/reader.rs:55-59 compares only the address.

All places: crates/frt-broker/src/reader.rs:52-66

**Fix.** Let the UI service report the lost connection, and let the broker open another.

**Test.** Restart the test bus at the same path and expect a second `ReaderHere`.

**At HEAD.** Still present (same lines)

**Seams between subsystems.** The number of a question exists in the contract with the broker, but gets lost on the way to the screen reader and back (F-001). The library of apps and the UI service understand a refused update differently (F-003).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (A press on one question can answer the next one); F-004 (Limits for app trees bound neither time nor memory); F-005 (The bus of screen readers does reach other programs)
- `sub:frt-broker+frt-shell+frt-ui+glue-bundle`: F-002 (Focus in a far row silences the whole pane); F-003 (One refused update silences a pane for good); F-007 (A lost connection to the reader is not replaced)
- `sub:frt-test`: F-006 (Both scripts that plant mistakes cannot build their copies anymore)

## 6. High-leverage tests to add

1. Replace a question while its elements are held by the reader, with the same and with another number of texts; no old element may answer.
2. Random focus, scrolling and changes in lists above 10,000 rows, compared with a freshly described tree after each step.
3. Hostile updates (16 MiB, invalid, growing texts) with limits for memory and for the latency of other panes.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- How Orca announces a dialog whose names change under the same focus (F-001).
- Whether `org.a11y.Bus` really comes back at the same address without a signal on common desktops (F-007).
- `IsEnabled` may also be true for assistive programs that are not screen readers. Apps would then describe themselves without one.
- D was calculated from the limits in the code and not measured.
